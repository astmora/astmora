use super::*;

pub(in crate::runtime) const MAX_TOOL_ROUNDS: usize = 32;
pub(in crate::runtime) const FORK_MAX_TOOL_ROUNDS: usize = 128;
pub(in crate::runtime) const MAX_COLLAB_HOPS: usize = 3;
pub(super) const BROADCAST_EVENT_CAPACITY: usize = 512;
pub(super) const DEFAULT_FORK_FANOUT_STAGGER_MS: u64 = 350;
const MAX_FORK_FANOUT_STAGGER_MS: u64 = 3_000;
const MAX_FORK_FANOUT_TOTAL_STAGGER_MS: u64 = 2_000;

pub(super) fn fork_fanout_stagger_delay_for_step(slot_index: usize, step_ms: u64) -> Duration {
    if slot_index == 0 || step_ms == 0 {
        return Duration::ZERO;
    }
    Duration::from_millis(
        (slot_index as u64)
            .saturating_mul(step_ms.min(MAX_FORK_FANOUT_STAGGER_MS))
            .min(MAX_FORK_FANOUT_TOTAL_STAGGER_MS),
    )
}

pub(super) fn fork_fanout_stagger_delay(slot_index: usize) -> Duration {
    if slot_index == 0 {
        return Duration::ZERO;
    }
    let step_ms = std::env::var("ASTMORA_FORK_STAGGER_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|v| v.min(MAX_FORK_FANOUT_STAGGER_MS))
        .unwrap_or(DEFAULT_FORK_FANOUT_STAGGER_MS);
    fork_fanout_stagger_delay_for_step(slot_index, step_ms)
}

/// Cross-agent call chain & hop counter propagated through `hub_orchestrate(delegate)`
/// and `collab_send(send)` to prevent synchronous deadlocks (cycles) and ping-pong storms.
#[derive(Clone, Debug, Default)]
pub(in crate::runtime) struct CollabTrace {
    pub hops: usize,
    pub chain: Vec<String>,
}

impl CollabTrace {
    pub fn contains(&self, agent_id: &str) -> bool {
        self.chain.iter().any(|id| id == agent_id)
    }

    pub fn next_hop(&self, from_agent_id: &str) -> Self {
        let mut chain = self.chain.clone();
        if !chain.iter().any(|id| id == from_agent_id) {
            chain.push(from_agent_id.to_owned());
        }
        Self {
            hops: self.hops + 1,
            chain,
        }
    }

    pub fn chain_display(&self) -> String {
        if self.chain.is_empty() {
            "(root)".to_owned()
        } else {
            self.chain.join(" -> ")
        }
    }
}

pub(super) type SessionKey = (String, String);

/// Per-session KV-cache-safe board digest ledger:
/// Records the exact `<board-state>` note pinned to each `user_seq` where board/roster state
/// changed, so prior turns replay byte-identically (100% KV prefix hit) while unchanged turns
/// inject 0 extra tokens and `messages[0]` is never mutated.
#[derive(Clone, Debug, Default)]
pub(super) struct SessionBoardDigestState {
    pub(super) watermark_seq: i64,
    pub(super) last_digest: Option<String>,
    pub(super) notes: HashMap<i64, String>,
}

/// Per-session frozen Hot Memory snapshot for `messages[0]`:
/// keeps the System Prompt prefix 100% byte-identical across turns even when `memory_write`
/// updates `memory.md`; any diffs after Turn 1 are surfaced cleanly via `<memory-delta>` tail notes.
#[derive(Clone, Debug)]
pub(super) struct SessionHotMemorySnapshot {
    pub(super) watermark_seq: i64,
    pub(super) kb_provider_id: Option<String>,
    pub(super) markdown: String,
    pub(super) last_seen_live_markdown: String,
}

pub(super) fn extract_hot_memory_lines(md: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in md.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("```") {
            continue;
        }
        let normalized = trimmed.to_owned();
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    out
}

pub(super) fn compute_hot_memory_delta(prev_markdown: &str, next_markdown: &str) -> Option<String> {
    if prev_markdown.trim() == next_markdown.trim() {
        return None;
    }
    let prev_lines = extract_hot_memory_lines(prev_markdown);
    let next_lines = extract_hot_memory_lines(next_markdown);
    let prev_set: HashSet<&str> = prev_lines.iter().map(String::as_str).collect();
    let next_set: HashSet<&str> = next_lines.iter().map(String::as_str).collect();

    let added: Vec<&str> = next_lines
        .iter()
        .map(String::as_str)
        .filter(|l| !prev_set.contains(l))
        .take(12)
        .collect();
    let removed: Vec<&str> = prev_lines
        .iter()
        .map(String::as_str)
        .filter(|l| !next_set.contains(l))
        .take(12)
        .collect();

    if added.is_empty() && removed.is_empty() {
        return None;
    }
    let mut out = vec!["<memory-delta>".to_owned()];
    for line in added {
        out.push(format!("+ {}", line.strip_prefix("- ").unwrap_or(line)));
    }
    for line in removed {
        out.push(format!("- {}", line.strip_prefix("- ").unwrap_or(line)));
    }
    out.push("</memory-delta>".to_owned());
    Some(out.join("\n"))
}

#[derive(Clone, Debug)]
pub(super) struct SteeringMessage {
    pub(super) content: String,
    pub(super) images: Vec<ImageAttachment>,
}

#[derive(Default)]
pub(super) struct CancelState {
    pub(super) active: HashMap<SessionKey, (u64, watch::Sender<bool>)>,
    pub(super) waiting_user_turns: HashMap<SessionKey, usize>,
}

pub(super) type SharedCancelState = Arc<Mutex<CancelState>>;
pub(super) type SessionTurnLockMap = Arc<Mutex<HashMap<SessionKey, Arc<AsyncMutex<()>>>>>;

pub(super) struct UserWaitGuard {
    pub(super) state: SharedCancelState,
    pub(super) idle_notify: Arc<Notify>,
    pub(super) key: SessionKey,
    pub(super) released: bool,
}

impl UserWaitGuard {
    pub(super) fn release(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        {
            let mut guard = self.state.lock().expect("cancel state poisoned");
            if let Some(count) = guard.waiting_user_turns.get_mut(&self.key) {
                if *count <= 1 {
                    guard.waiting_user_turns.remove(&self.key);
                } else {
                    *count -= 1;
                }
            }
        }
        self.idle_notify.notify_waiters();
    }
}

impl Drop for UserWaitGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// RAII guard tracking an in-flight detached background job (async delegation, background collab,
/// or background fork handoff) so `RuntimeStatus::idle_for_upgrade` and `Runtime::wait_until_idle`
/// never observe a false idle window.
pub(in crate::runtime) struct BackgroundJobGuard {
    pub(super) counter: Arc<AtomicU64>,
    pub(super) idle_notify: Arc<Notify>,
}

impl Drop for BackgroundJobGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
        self.idle_notify.notify_waiters();
    }
}

pub(super) struct SpeculativeHandle {
    pub(super) call: ToolCall,
    pub(super) handle: tokio::task::JoinHandle<ToolExecutionOutput>,
}

pub(super) fn take_matching_speculative(
    map: &Arc<Mutex<HashMap<String, SpeculativeHandle>>>,
    call: &ToolCall,
) -> Option<tokio::task::JoinHandle<ToolExecutionOutput>> {
    let mut guard = map.lock().expect("speculative map poisoned");
    let entry = guard.remove(&call.id)?;
    if entry.call.name == call.name && entry.call.arguments == call.arguments {
        Some(entry.handle)
    } else {
        entry.handle.abort();
        None
    }
}

pub(super) fn abort_speculative_handles(map: &Arc<Mutex<HashMap<String, SpeculativeHandle>>>) {
    let mut guard = map.lock().expect("speculative map poisoned");
    for (_, entry) in guard.drain() {
        entry.handle.abort();
    }
}

pub(super) fn collect_edited_paths_from_output(out: &ToolExecutionOutput, dst: &mut Vec<PathBuf>) {
    if !out.tool_paths.is_empty() {
        for raw in &out.tool_paths {
            let p = PathBuf::from(raw);
            if p.is_file() && !dst.contains(&p) {
                dst.push(p);
            }
        }
    } else if let Some(ref single) = out.tool_path {
        let p = PathBuf::from(single);
        if p.is_file() && !dst.contains(&p) {
            dst.push(p);
        }
    }
}

pub(in crate::runtime) fn classify_turn_error_outcome(err_text: &str) -> &'static str {
    let lower = err_text.to_ascii_lowercase();
    if lower.contains("cancelled") || lower.contains("canceled") {
        "cancelled"
    } else if lower.contains("timed out") || lower.contains("timeout") {
        "timeout"
    } else {
        "error"
    }
}

pub(in crate::runtime) fn emit_with_bus(
    bus: &broadcast::Sender<BroadcastEvent>,
    agent_id: &str,
    tx: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
    ev: RuntimeEvent,
) {
    let _ = bus.send(BroadcastEvent {
        agent_id: agent_id.to_owned(),
        event: ev.clone(),
    });
    if let Some(tx) = tx {
        let _ = tx.send(ev);
    }
}

pub(super) fn resolve_max_output_tokens_for_model_from(
    explicit_env: Option<&str>,
    model: &str,
    reasoning_effort: Option<&str>,
) -> u32 {
    const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 32_768;
    const GLM_LOW_DEFAULT_MAX_OUTPUT_TOKENS: u32 = 16_384;
    if let Some(explicit) = explicit_env.and_then(|v| v.trim().parse::<u32>().ok()) {
        return explicit.clamp(1024, 131_072);
    }
    let vendor = crate::llm::Vendor::resolve("", "", "", model);
    let is_low_or_default_effort = reasoning_effort
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none_or(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "low" | "minimal" | "none" | "off"
            )
        });
    if vendor == crate::llm::Vendor::Glm && is_low_or_default_effort {
        GLM_LOW_DEFAULT_MAX_OUTPUT_TOKENS
    } else {
        DEFAULT_MAX_OUTPUT_TOKENS
    }
}

pub(in crate::runtime) fn resolve_max_output_tokens_for_model(
    model: &str,
    reasoning_effort: Option<&str>,
) -> u32 {
    let explicit = std::env::var("ASTMORA_MAX_OUTPUT_TOKENS")
        .or_else(|_| std::env::var("ASTMORA_NEXT_MAX_OUTPUT_TOKENS"))
        .ok();
    resolve_max_output_tokens_for_model_from(explicit.as_deref(), model, reasoning_effort)
}

#[allow(dead_code)]
pub(super) fn resolve_max_output_tokens() -> u32 {
    resolve_max_output_tokens_for_model("", None)
}

pub(super) fn resolve_max_tool_rounds(kind: SessionKind, is_hub: bool) -> usize {
    match kind {
        SessionKind::Review => 24,
        SessionKind::Fork | SessionKind::Background => {
            std::env::var("ASTMORA_FORK_MAX_TOOL_ROUNDS")
                .or_else(|_| std::env::var("ASTMORA_MAX_TOOL_ROUNDS"))
                .ok()
                .and_then(|v| v.trim().parse::<usize>().ok())
                .map(|n| n.clamp(16, 256))
                .unwrap_or(FORK_MAX_TOOL_ROUNDS)
        }
        SessionKind::Main if !is_hub => std::env::var("ASTMORA_FORK_MAX_TOOL_ROUNDS")
            .or_else(|_| std::env::var("ASTMORA_MAX_TOOL_ROUNDS"))
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(16, 256))
            .unwrap_or(FORK_MAX_TOOL_ROUNDS),
        _ => std::env::var("ASTMORA_MAX_TOOL_ROUNDS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(8, 128))
            .unwrap_or(MAX_TOOL_ROUNDS),
    }
}

pub(in crate::runtime) fn resolve_max_turn_tokens_from(
    fork_env: Option<&str>,
    global_env: Option<&str>,
    kind: SessionKind,
) -> Option<u64> {
    let raw = match kind {
        SessionKind::Fork | SessionKind::Background => fork_env.or(global_env),
        _ => global_env,
    }?;
    raw.trim().parse::<u64>().ok().filter(|&n| n > 0)
}

pub(super) fn resolve_max_turn_tokens(kind: SessionKind) -> Option<u64> {
    let fork_env = std::env::var("ASTMORA_FORK_MAX_TURN_TOKENS").ok();
    let global_env = std::env::var("ASTMORA_MAX_TURN_TOKENS").ok();
    resolve_max_turn_tokens_from(fork_env.as_deref(), global_env.as_deref(), kind)
}

/// Resolve the soft wall-clock wrap-up budget (seconds) for a turn.
///
/// Specialist Single-True-Brain sessions (`!is_hub && session_id == BRAIN_OPS_SESSION_ID`) are
/// interactive coding brains that routinely handle multi-file refactors + builds, so they get a
/// generous 720s ceiling (warning at ~561s) instead of the 360s hub patrol timer that previously
/// aborted heavy coding turns at ~280s mid-edit. Specialist forks get 540s; Hub `brain-ops` and
/// other background patrols keep the snappy 360s default.
pub(in crate::runtime) fn resolve_wall_budget_secs_from(
    kind: SessionKind,
    session_id: &str,
    is_hub: bool,
    capability: Option<&str>,
    specialist_env: Option<&str>,
    bg_env: Option<&str>,
    fork_env: Option<&str>,
) -> Option<u64> {
    let parse = |raw: Option<&str>| {
        raw.and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&n| n >= 60)
    };
    match kind {
        SessionKind::Background => {
            if !is_hub && session_id == crate::domain::BRAIN_OPS_SESSION_ID {
                Some(parse(specialist_env).or_else(|| parse(bg_env)).unwrap_or(720))
            } else {
                Some(parse(bg_env).unwrap_or(360))
            }
        }
        SessionKind::Fork => Some(if is_hub {
            crate::domain::HubForkRole::from_capability(capability)
                .unwrap_or(crate::domain::HubForkRole::General)
                .default_timeout_secs()
        } else {
            parse(fork_env).unwrap_or(540)
        }),
        _ => None,
    }
}

pub(super) fn resolve_wall_budget_secs(
    kind: SessionKind,
    session_id: &str,
    is_hub: bool,
    capability: Option<&str>,
) -> Option<u64> {
    let specialist_env = std::env::var("ASTMORA_SPECIALIST_WALL_BUDGET_SECS").ok();
    let bg_env = std::env::var("ASTMORA_BG_WALL_BUDGET_SECS").ok();
    let fork_env = std::env::var("ASTMORA_FORK_WALL_BUDGET_SECS").ok();
    resolve_wall_budget_secs_from(
        kind,
        session_id,
        is_hub,
        capability,
        specialist_env.as_deref(),
        bg_env.as_deref(),
        fork_env.as_deref(),
    )
}

/// Resolve the execution engine and optional model name for a turn.
///
/// Rules:
/// - `acp:<id>` / `acp:<id>/<model>` explicitly selects `SessionEngine::Acp`.
/// - `api:` / `api:<model>` explicitly selects `SessionEngine::Api`.
/// - `auto` / `default` / `None` uses `agent.engine` on the primary `MAIN_SESSION_ID`
///   session (so a one-off ACP override on an API agent never traps `main` in ACP, while
///   explicit switches via `set_session_acp_config` also update `agent.engine`) and uses
///   `session.effective_engine(&agent.engine)` on per-session `chat-*` / `Fork` sessions.
/// - Plain `<model>` without prefix runs on that same default engine with `Some(<model>)`.
pub(in crate::runtime) fn resolve_turn_engine<'a>(
    agent: &AgentConfig,
    session: &HotSession,
    model_override: Option<&'a str>,
) -> (crate::domain::SessionEngine, Option<&'a str>) {
    let default_engine = if session.kind == SessionKind::Main && session.id == MAIN_SESSION_ID {
        agent.engine.clone()
    } else {
        session.effective_engine(&agent.engine)
    };

    match model_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) if raw.len() > 4 && raw[..4].eq_ignore_ascii_case("acp:") => {
            let rest = raw[4..].trim();
            let (acp_id, sub_model) = match rest.split_once('/') {
                Some((id, m)) if !m.trim().is_empty() => (id.trim(), Some(m.trim())),
                _ => (rest, None),
            };
            if acp_id.is_empty() {
                (default_engine, None)
            } else {
                (
                    crate::domain::SessionEngine::Acp {
                        agent_id: acp_id.to_owned(),
                    },
                    sub_model,
                )
            }
        }
        Some(raw) if raw.len() >= 4 && raw[..4].eq_ignore_ascii_case("api:") => {
            let m = raw[4..].trim();
            (
                crate::domain::SessionEngine::Api,
                (!m.is_empty()).then_some(m),
            )
        }
        Some(raw) if raw.eq_ignore_ascii_case("auto") || raw.eq_ignore_ascii_case("default") => {
            (default_engine, None)
        }
        Some(raw) => (default_engine, Some(raw)),
        None => (default_engine, None),
    }
}

/// Offload synchronous filesystem/ripgrep/walk tool work onto Tokio's blocking thread pool so
/// concurrent `join_all` read batches execute across real OS threads without stalling async
/// SSE/WebSocket worker threads.
pub(super) async fn run_blocking_tool<F>(f: F) -> ToolExecutionOutput
where
    F: FnOnce() -> ToolExecutionOutput + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(out) => out,
        Err(err) => ToolExecutionOutput::err(format!("blocking tool task failed: {err}")),
    }
}

pub(super) fn is_context_overflow_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    let has_limit_phrase = lower.contains("context_length_exceeded")
        || lower.contains("maximum context length")
        || lower.contains("context window")
        || lower.contains("prompt is too long")
        || lower.contains("input is too long")
        || lower.contains("too many tokens")
        || lower.contains("token limit")
        || lower.contains("exceeds the maximum")
        || lower.contains("reduce the length of the messages");
    if has_limit_phrase {
        return true;
    }
    (lower.contains("400") || lower.contains("413") || lower.contains("422"))
        && (lower.contains("context") || lower.contains("token") || lower.contains("too large"))
}

/// Adaptive escalation ladder for reasoning models that exhaust `max_output_tokens`
/// before emitting a tool call or answer (6,144 → 16,384 → 32,768 → None).
pub(in crate::runtime) fn escalate_output_ceiling_tokens(current: u32) -> Option<u32> {
    const MIN_ESCALATED_OUTPUT_TOKENS: u32 = 16_384;
    const MAX_ESCALATED_OUTPUT_TOKENS: u32 = 32_768;
    if current >= MAX_ESCALATED_OUTPUT_TOKENS {
        return None;
    }
    Some(
        current
            .saturating_mul(2)
            .clamp(MIN_ESCALATED_OUTPUT_TOKENS, MAX_ESCALATED_OUTPUT_TOKENS),
    )
}

/// Compute deterministic 12-hex (6-byte SHA-256) fingerprints of the LLM request prefix:
/// (system prompt text, serialized tool array). Pure, 0-token, used by `turn_loop` to detect
/// cross-round prefix breaks that would silently invalidate upstream KV caches even when the
/// vendor reports no `cached_tokens` field at all.
pub(super) fn compute_llm_prefix_hashes(
    messages: &[crate::llm::LlmMessage],
    tools: &[crate::llm::ToolDefinition],
) -> (String, String) {
    fn short_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(bytes);
        let mut out = String::with_capacity(12);
        for b in &digest[..6] {
            out.push_str(&format!("{b:02x}"));
        }
        out
    }
    let system_text = messages
        .first()
        .filter(|m| m.role == crate::llm::MessageRole::System)
        .map(|m| m.content.as_str())
        .unwrap_or("");
    (
        short_hex(system_text.as_bytes()),
        short_hex(serde_json::to_string(tools).unwrap_or_default().as_bytes()),
    )
}

/// Detect a stream that was cut off while the model was emitting tool-call arguments JSON
/// (typically because reasoning consumed the whole `max_output_tokens` budget first).
pub(in crate::runtime) fn is_truncated_tool_call_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("truncated tool call arguments json")
        || (lower.contains("truncated") && lower.contains("tool call"))
}

pub(super) fn prune_session_map<V>(
    map: &Mutex<HashMap<SessionKey, V>>,
    is_live: &impl Fn(&SessionKey) -> bool,
) -> usize {
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    let before = guard.len();
    guard.retain(|k, _| is_live(k));
    before.saturating_sub(guard.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_aware_max_output_tokens_caps_glm_low_effort_and_preserves_others() {
        assert_eq!(
            resolve_max_output_tokens_for_model_from(None, "glm-5.3", None),
            16_384
        );
        assert_eq!(
            resolve_max_output_tokens_for_model_from(None, "glm-5.3", Some("low")),
            16_384
        );
        assert_eq!(
            resolve_max_output_tokens_for_model_from(None, "glm-5.3", Some("high")),
            32_768
        );
        assert_eq!(
            resolve_max_output_tokens_for_model_from(None, "MiniMax-M3.1-Flash", None),
            32_768
        );
        assert_eq!(
            resolve_max_output_tokens_for_model_from(Some("16384"), "glm-5.3", Some("low")),
            16_384
        );
    }

    #[test]
    fn escalate_output_ceiling_tokens_follows_clamped_doubling_ladder() {
        assert_eq!(escalate_output_ceiling_tokens(6_144), Some(16_384));
        assert_eq!(escalate_output_ceiling_tokens(16_384), Some(32_768));
        assert_eq!(escalate_output_ceiling_tokens(32_768), None);
        assert_eq!(escalate_output_ceiling_tokens(40_000), None);
        assert_eq!(escalate_output_ceiling_tokens(12_000), Some(24_000));
        assert_eq!(escalate_output_ceiling_tokens(24_000), Some(32_768));
        assert_eq!(escalate_output_ceiling_tokens(1), Some(16_384));
        assert_eq!(escalate_output_ceiling_tokens(20_000), Some(32_768));
    }

    #[test]
    fn compute_llm_prefix_hashes_is_deterministic_12_hex_and_sensitive() {
        use crate::llm::{LlmMessage, ToolDefinition};
        let sys = LlmMessage::system("stable system prompt");
        let user = LlmMessage::user("hello");
        let tool = ToolDefinition {
            name: "read".into(),
            description: "d".into(),
            parameters: serde_json::json!({"type":"object"}),
        };
        let is_12_lower_hex = |s: &str| {
            s.len() == 12
                && s.chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        };
        let (s1, t1) = compute_llm_prefix_hashes(&[sys.clone(), user.clone()], &[tool.clone()]);
        let (s2, t2) = compute_llm_prefix_hashes(&[sys.clone(), user.clone()], &[tool.clone()]);
        assert_eq!((s1.clone(), t1.clone()), (s2, t2), "must be deterministic");
        assert!(
            is_12_lower_hex(&s1) && is_12_lower_hex(&t1),
            "s={s1} t={t1}"
        );
        // Non-system first message -> empty system fingerprint input, still 12 hex.
        let (s_none, _) = compute_llm_prefix_hashes(&[user.clone()], &[tool.clone()]);
        assert!(is_12_lower_hex(&s_none) && s_none != s1);
        // System change -> only system hash changes; tools change -> only tools hash changes.
        let (s3, t3) = compute_llm_prefix_hashes(
            &[LlmMessage::system("other"), user.clone()],
            &[tool.clone()],
        );
        assert_ne!(s3, s1);
        assert_eq!(t3, t1);
        let mut tool2 = tool.clone();
        tool2.description = "changed".into();
        let (s4, t4) = compute_llm_prefix_hashes(&[sys, user], &[tool2]);
        assert_eq!(s4, s1);
        assert_ne!(t4, t1);
        // Empty tools is a valid, deterministic fingerprint.
        let (_, t_empty) = compute_llm_prefix_hashes(&[], &[]);
        assert!(is_12_lower_hex(&t_empty));
    }

    #[test]
    fn is_truncated_tool_call_error_matches_only_truncation_of_tool_calls() {
        assert!(is_truncated_tool_call_error(
            "upstream stream truncated tool call arguments JSON"
        ));
        assert!(is_truncated_tool_call_error(
            "Stream Truncated: Tool Call arguments cut off"
        ));
        assert!(!is_truncated_tool_call_error(
            "upstream stream truncated content"
        ));
        assert!(!is_truncated_tool_call_error("tool call failed: exit 1"));
        assert!(!is_truncated_tool_call_error("context_length_exceeded"));
        assert!(!is_truncated_tool_call_error(""));
    }

    #[test]
    fn resolve_turn_engine_main_session_recovers_to_agent_engine_after_oneoff_acp_override() {
        use crate::domain::SessionEngine;

        let mut api_agent = AgentConfig::default_hub();
        api_agent.engine = SessionEngine::Api;

        // Simulate `main` after a one-off `model_override: Some("acp:acp-beta")` persisted
        // `session.engine = Acp { acp-beta }` while `agent.engine` stayed `Api`.
        let mut main_after_acp = HotSession::new_main_with_engine(
            &api_agent.id,
            SessionEngine::Acp {
                agent_id: "acp-beta".into(),
            },
        );
        main_after_acp.id = MAIN_SESSION_ID.into();

        // Plain API model override or None must return to `agent.engine` (`Api`), not stay trapped in ACP.
        assert_eq!(
            resolve_turn_engine(&api_agent, &main_after_acp, Some("glm-5.3")),
            (SessionEngine::Api, Some("glm-5.3"))
        );
        assert_eq!(
            resolve_turn_engine(&api_agent, &main_after_acp, None),
            (SessionEngine::Api, None)
        );
        // Explicit `acp:` override still selects ACP.
        assert_eq!(
            resolve_turn_engine(&api_agent, &main_after_acp, Some("acp:acp-alpha/o3-pro")),
            (
                SessionEngine::Acp {
                    agent_id: "acp-alpha".into(),
                },
                Some("o3-pro")
            )
        );
    }

    #[test]
    fn resolve_wall_budget_gives_specialist_brain_ops_and_forks_headroom() {
        // Specialist Single True Brain (`brain-ops`) gets 720s (not premature 360s/280s abort)
        assert_eq!(
            resolve_wall_budget_secs_from(
                SessionKind::Background,
                crate::domain::BRAIN_OPS_SESSION_ID,
                false,
                Some("hub_mind"),
                None,
                None,
                None,
            ),
            Some(720)
        );
        // Hub `brain-ops` keeps snappy 360s default
        assert_eq!(
            resolve_wall_budget_secs_from(
                SessionKind::Background,
                crate::domain::BRAIN_OPS_SESSION_ID,
                true,
                Some("hub_mind"),
                None,
                None,
                None,
            ),
            Some(360)
        );
        // Specialist fork gets 540s
        assert_eq!(
            resolve_wall_budget_secs_from(
                SessionKind::Fork,
                "fork-1",
                false,
                None,
                None,
                None,
                None,
            ),
            Some(540)
        );
        // Explicit specialist env override wins
        assert_eq!(
            resolve_wall_budget_secs_from(
                SessionKind::Background,
                crate::domain::BRAIN_OPS_SESSION_ID,
                false,
                None,
                Some("900"),
                Some("300"),
                None,
            ),
            Some(900)
        );
    }
}
