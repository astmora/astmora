use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    domain::{DomainError, MAIN_SESSION_ID},
    llm::{CompletionRequest, LlmMessage, ResponseFormat},
    memory::{MemoryKind, MemoryRecord, MemoryScope, MemoryTier, MemoryWriteOptions},
};

use super::{
    engine::Runtime,
    tools::{allowed_memory_scopes, is_scope_allowed_for_agent},
};

type SessionKey = (String, String);

const DISTILL_LLM_TIMEOUT: Duration = Duration::from_secs(45);
const DEFAULT_IDLE_AFTER_SECS: u64 = 300;
const DEFAULT_MIN_NEW_USER_TURNS: usize = 2;
const DEFAULT_MIN_NEW_ENTRIES: usize = 4;
const DEFAULT_COOLDOWN_SECS: u64 = 600;
const DEFAULT_MAX_OPS_PER_RUN: usize = 3;
const DEFAULT_MAX_TRANSCRIPT_CHARS: usize = 12_000;
const MAX_DISTILLS_PER_SWEEP: usize = 2;
const MIN_DISTILL_CONFIDENCE: f32 = 0.70;

const DISTILL_SYSTEM_PROMPT: &str = r#"You are Astmora's conservative Memory Distiller.
Your job is to inspect a conversation excerpt and emit ONLY genuinely durable, reusable long-term memories.

STRICT RULES:
1. Extract ONLY:
   - Explicit user preferences, workflows, naming/style rules, or hard constraints ("user" scope).
   - Stable project architecture decisions, ports/endpoints, build/deploy invariants, or verified recurring fixes ("domain:<slug>" or "agent:<id>" scope).
2. NEVER store raw bash/test outputs ("test result: ok", "passed", stack traces), one-off debugging chatter, transient file reads, or facts already listed in Existing Active Memories.
3. If an existing memory is superseded/updated by newer facts, use action="supersede" with its exact "supersede_id".
4. If nothing meets this high bar, return {"operations": []}. Do NOT invent memories just to fill slots.
5. Output valid JSON object ONLY matching:
   {"operations": [{"action": "add"|"supersede"|"noop"|"forget", "scope": "user|agent:<id>|domain:<slug>", "kind": "fact|rule|todo", "tier": "hot|archive", "content": "...", "supersede_id": "...", "memory_id": "...", "pinned": false, "confidence": 0.9}]}"#;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryDistillConfig {
    pub enabled: bool,
    pub model_override: Option<String>,
    pub idle_after_secs: u64,
    pub min_new_user_turns: usize,
    pub min_new_entries: usize,
    pub cooldown_secs: u64,
    pub max_ops_per_run: usize,
    pub max_transcript_chars: usize,
}

impl Default for MemoryDistillConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            model_override: None,
            idle_after_secs: DEFAULT_IDLE_AFTER_SECS,
            min_new_user_turns: DEFAULT_MIN_NEW_USER_TURNS,
            min_new_entries: DEFAULT_MIN_NEW_ENTRIES,
            cooldown_secs: DEFAULT_COOLDOWN_SECS,
            max_ops_per_run: DEFAULT_MAX_OPS_PER_RUN,
            max_transcript_chars: DEFAULT_MAX_TRANSCRIPT_CHARS,
        }
    }
}

impl MemoryDistillConfig {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Default::default()
        }
    }

    pub fn from_env() -> Self {
        let enabled = std::env::var("ASTMORA_MEMORY_DISTILL")
            .ok()
            .map(|v| {
                !matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off" | "no"
                )
            })
            .unwrap_or(true);
        let model_override = std::env::var("ASTMORA_MEMORY_DISTILL_MODEL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let idle_after_secs = std::env::var("ASTMORA_MEMORY_DISTILL_IDLE_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|s| s.clamp(10, 86_400))
            .unwrap_or(DEFAULT_IDLE_AFTER_SECS);
        let min_new_user_turns = std::env::var("ASTMORA_MEMORY_DISTILL_MIN_USER_TURNS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(1, 20))
            .unwrap_or(DEFAULT_MIN_NEW_USER_TURNS);
        let cooldown_secs = std::env::var("ASTMORA_MEMORY_DISTILL_COOLDOWN_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|s| s.clamp(10, 86_400))
            .unwrap_or(DEFAULT_COOLDOWN_SECS);
        Self {
            enabled,
            model_override,
            idle_after_secs,
            min_new_user_turns,
            min_new_entries: DEFAULT_MIN_NEW_ENTRIES,
            cooldown_secs,
            max_ops_per_run: DEFAULT_MAX_OPS_PER_RUN,
            max_transcript_chars: DEFAULT_MAX_TRANSCRIPT_CHARS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DistillSkipReason {
    Disabled,
    UnsupportedMode,
    SessionActive,
    AlreadyDistilling,
    NotMainSession,
    NotIdleYet,
    CooldownActive,
    NoNewHistory,
    InsufficientTurns,
    LlmFailed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DistillReport {
    pub agent_id: String,
    pub session_id: String,
    pub executed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<DistillSkipReason>,
    pub scanned_entries: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_watermark_seq: Option<i64>,
    pub added: usize,
    pub superseded: usize,
    pub forgotten: usize,
    pub rejected_noise: usize,
}

impl DistillReport {
    fn skipped(agent_id: &str, session_id: &str, reason: DistillSkipReason) -> Self {
        Self {
            agent_id: agent_id.to_owned(),
            session_id: session_id.to_owned(),
            executed: false,
            skip_reason: Some(reason),
            scanned_entries: 0,
            new_watermark_seq: None,
            added: 0,
            superseded: 0,
            forgotten: 0,
            rejected_noise: 0,
        }
    }
}

#[derive(Default)]
struct DistillInner {
    active_sessions: HashSet<SessionKey>,
    last_attempt_at: HashMap<SessionKey, DateTime<Utc>>,
}

#[derive(Clone, Default)]
pub(super) struct DistillState {
    inner: Arc<Mutex<DistillInner>>,
}

impl DistillState {
    fn try_claim(&self, agent_id: &str, session_id: &str) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .active_sessions
            .insert((agent_id.to_owned(), session_id.to_owned()))
    }

    fn release(&self, agent_id: &str, session_id: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .active_sessions
            .remove(&(agent_id.to_owned(), session_id.to_owned()));
    }

    fn record_attempt(&self, agent_id: &str, session_id: &str, at: DateTime<Utc>) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .last_attempt_at
            .insert((agent_id.to_owned(), session_id.to_owned()), at);
    }

    fn last_attempt(&self, agent_id: &str, session_id: &str) -> Option<DateTime<Utc>> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .last_attempt_at
            .get(&(agent_id.to_owned(), session_id.to_owned()))
            .copied()
    }

    pub fn clear_session(&self, agent_id: &str, session_id: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let key = (agent_id.to_owned(), session_id.to_owned());
        guard.last_attempt_at.remove(&key);
    }

    pub fn prune_missing_agents(&self, live_agents: &HashSet<String>) -> usize {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let before = guard.last_attempt_at.len();
        guard
            .last_attempt_at
            .retain(|(aid, _), _| live_agents.contains(aid));
        before.saturating_sub(guard.last_attempt_at.len())
    }
}

struct DistillClaimGuard {
    state: DistillState,
    key: SessionKey,
}

impl Drop for DistillClaimGuard {
    fn drop(&mut self) {
        self.state.release(&self.key.0, &self.key.1);
    }
}

#[derive(Debug, Deserialize)]
struct DistillResponsePayload {
    #[serde(default)]
    operations: Vec<DistillOp>,
}

#[derive(Debug, Deserialize)]
struct DistillOp {
    #[serde(default)]
    action: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    tier: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    supersede_id: Option<String>,
    #[serde(default)]
    memory_id: Option<String>,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default)]
    confidence: Option<f32>,
}

impl Runtime {
    pub fn memory_distill_config(&self) -> MemoryDistillConfig {
        self.memory_distill_config
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn set_memory_distill_config(&self, cfg: MemoryDistillConfig) {
        if let Ok(mut guard) = self.memory_distill_config.write() {
            *guard = cfg;
        }
    }

    pub async fn distill_session_memory(
        &self,
        agent_id: &str,
        session_id: &str,
        force: bool,
    ) -> Result<DistillReport, DomainError> {
        let cfg = self.memory_distill_config();
        if !force {
            if !cfg.enabled {
                return Ok(DistillReport::skipped(
                    agent_id,
                    session_id,
                    DistillSkipReason::Disabled,
                ));
            }
            if self.is_shadow_mode()
                || self.is_draining()
            {
                return Ok(DistillReport::skipped(
                    agent_id,
                    session_id,
                    DistillSkipReason::UnsupportedMode,
                ));
            }
        }

        if self.is_session_active(agent_id, session_id) {
            return Ok(DistillReport::skipped(
                agent_id,
                session_id,
                DistillSkipReason::SessionActive,
            ));
        }

        if !self.distill_state.try_claim(agent_id, session_id) {
            return Ok(DistillReport::skipped(
                agent_id,
                session_id,
                DistillSkipReason::AlreadyDistilling,
            ));
        }
        let _claim_guard = DistillClaimGuard {
            state: self.distill_state.clone(),
            key: (agent_id.to_owned(), session_id.to_owned()),
        };
        let _bg_guard = self.begin_background_job();

        let agent = self.agents.get(agent_id)?;
        let now = Utc::now();
        let watermark = self.memory.get_distill_watermark(agent_id, session_id)?;

        if !force {
            let session = match self.sessions.get(agent_id, session_id).await {
                Ok(s) => s,
                Err(DomainError::SessionNotFound { .. }) => {
                    return Ok(DistillReport::skipped(
                        agent_id,
                        session_id,
                        DistillSkipReason::NoNewHistory,
                    ));
                }
                Err(e) => return Err(e),
            };
            if session.kind != crate::domain::SessionKind::Main {
                return Ok(DistillReport::skipped(
                    agent_id,
                    session_id,
                    DistillSkipReason::NotMainSession,
                ));
            }
            if (now - session.updated_at).num_seconds() < cfg.idle_after_secs as i64 {
                return Ok(DistillReport::skipped(
                    agent_id,
                    session_id,
                    DistillSkipReason::NotIdleYet,
                ));
            }
            if let Some(ref wm) = watermark {
                if (now - wm.last_distilled_at).num_seconds() < cfg.cooldown_secs as i64 {
                    return Ok(DistillReport::skipped(
                        agent_id,
                        session_id,
                        DistillSkipReason::CooldownActive,
                    ));
                }
            }
            if let Some(last_try) = self.distill_state.last_attempt(agent_id, session_id) {
                if (now - last_try).num_seconds() < cfg.cooldown_secs as i64 {
                    return Ok(DistillReport::skipped(
                        agent_id,
                        session_id,
                        DistillSkipReason::CooldownActive,
                    ));
                }
            }
        }

        let last_distilled_seq = watermark.map(|w| w.last_distilled_seq).unwrap_or(0);
        let mut rows = self
            .archive
            .get_slice(agent_id, session_id, last_distilled_seq, i64::MAX)?;
        if rows.is_empty() {
            return Ok(DistillReport::skipped(
                agent_id,
                session_id,
                DistillSkipReason::NoNewHistory,
            ));
        }
        if rows.len() > 80 {
            rows = rows.split_off(rows.len() - 80);
        }
        let max_seq = rows.last().map(|r| r.seq).unwrap_or(last_distilled_seq);
        let scanned_entries = rows.len();

        let (transcript, user_turns, non_empty) =
            build_sanitized_distill_transcript(&rows, cfg.max_transcript_chars);

        let insufficient = user_turns == 0
            || (!force
                && (user_turns < cfg.min_new_user_turns || non_empty < cfg.min_new_entries));
        if insufficient {
            let mut rep =
                DistillReport::skipped(agent_id, session_id, DistillSkipReason::InsufficientTurns);
            rep.scanned_entries = scanned_entries;
            return Ok(rep);
        }

        let allowed = allowed_memory_scopes(&agent, None).map_err(DomainError::InvalidInput)?;
        let existing_records = self.memory.list_recent(allowed.as_deref(), 40)?;
        let existing_block = format_existing_memories(&existing_records);

        let user_prompt = format!(
            "Agent ID: {}\nAllowed Scopes: {}\n\nExisting Active Memories:\n{}\n\nNew Conversation Excerpt (seq > {}):\n{}",
            agent.id,
            allowed
                .as_ref()
                .map(|s| s.join(", "))
                .unwrap_or_else(|| "all scopes".to_owned()),
            existing_block,
            last_distilled_seq,
            transcript
        );

        let model = cfg
            .model_override
            .as_deref()
            .or(agent.model.as_deref())
            .unwrap_or(&self.default_model)
            .to_owned();

        let req = CompletionRequest {
            model,
            agent_id: Some(agent.id.clone()),
            window_id: Some(format!("distill:{session_id}")),
            messages: vec![
                LlmMessage::system(DISTILL_SYSTEM_PROMPT),
                LlmMessage::user(user_prompt),
            ],
            tools: Vec::new(),
            tool_choice: None,
            reasoning_effort: None,
            max_output_tokens: Some(800),
            temperature: Some(0.1),
        };

        self.distill_state.record_attempt(agent_id, session_id, now);
        let llm_res = tokio::time::timeout(
            DISTILL_LLM_TIMEOUT,
            self.llm_client.complete_with_response_format(
                req,
                Some(ResponseFormat::JsonObject),
                None,
                None,
            ),
        )
        .await;

        let response = match llm_res {
            Ok(Ok(resp)) => resp,
            Ok(Err(err)) => {
                tracing::warn!(%err, agent_id, session_id, "memory distiller llm call failed");
                let mut rep =
                    DistillReport::skipped(agent_id, session_id, DistillSkipReason::LlmFailed);
                rep.scanned_entries = scanned_entries;
                return Ok(rep);
            }
            Err(_) => {
                tracing::warn!(agent_id, session_id, "memory distiller llm call timed out");
                let mut rep =
                    DistillReport::skipped(agent_id, session_id, DistillSkipReason::LlmFailed);
                rep.scanned_entries = scanned_entries;
                return Ok(rep);
            }
        };

        let ops = match parse_distill_ops(&response.content) {
            Ok(ops) => ops,
            Err(err) => {
                tracing::warn!(%err, agent_id, session_id, "memory distiller invalid JSON output");
                let mut rep =
                    DistillReport::skipped(agent_id, session_id, DistillSkipReason::LlmFailed);
                rep.scanned_entries = scanned_entries;
                return Ok(rep);
            }
        };

        let mut added = 0usize;
        let mut superseded = 0usize;
        let mut forgotten = 0usize;
        let mut rejected_noise = 0usize;
        let mut applied_ops = 0usize;

        for op in ops {
            if applied_ops >= cfg.max_ops_per_run {
                break;
            }
            let action = op.action.trim().to_ascii_lowercase();
            if action == "noop" || action.is_empty() {
                continue;
            }

            if action == "forget" {
                let Some(mem_id) = op
                    .memory_id
                    .as_deref()
                    .or(op.supersede_id.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    rejected_noise += 1;
                    continue;
                };
                match self.memory.forget_memory(mem_id, allowed.as_deref()) {
                    Ok(Some(_)) => {
                        forgotten += 1;
                        applied_ops += 1;
                    }
                    Ok(None) | Err(_) => {
                        rejected_noise += 1;
                    }
                }
                continue;
            }

            if action != "add" && action != "supersede" {
                rejected_noise += 1;
                continue;
            }

            let confidence = op.confidence.unwrap_or(0.85);
            let content = op.content.trim();
            if confidence < MIN_DISTILL_CONFIDENCE || is_noisy_distilled_content(content) {
                rejected_noise += 1;
                continue;
            }

            let scope_raw = if op.scope.trim().is_empty() {
                format!("agent:{}", agent.id)
            } else {
                op.scope.trim().to_owned()
            };
            let Ok(parsed_scope) = MemoryScope::parse(&scope_raw) else {
                rejected_noise += 1;
                continue;
            };
            if !is_scope_allowed_for_agent(&agent, &parsed_scope) {
                rejected_noise += 1;
                continue;
            }

            let kind = MemoryKind::parse(&op.kind);
            let tier = if op.tier.trim().is_empty() {
                MemoryTier::Hot
            } else {
                MemoryTier::parse(&op.tier)
            };

            let supersede_id = if action == "supersede" {
                op.supersede_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .and_then(|sid| {
                        self.memory
                            .get_record(sid)
                            .ok()
                            .flatten()
                            .filter(|r| r.scope == parsed_scope.as_key() && r.status == "active")
                            .map(|_| sid.to_owned())
                    })
            } else {
                None
            };

            let opts = MemoryWriteOptions {
                pinned: op.pinned,
                supersede_id,
                origin: Some("distiller".to_owned()),
                confidence: Some(confidence.clamp(0.0, 1.0)),
                tags: None,
            };

            match self
                .memory
                .write_memory_with_options(&parsed_scope, kind, content, tier, opts)
            {
                Ok((rec, verdict, _)) => {
                    if verdict == "ADD" {
                        added += 1;
                        applied_ops += 1;
                        self.spawn_embed_memory_record(rec.id, rec.content);
                    } else if verdict == "SUPERSEDE" {
                        superseded += 1;
                        applied_ops += 1;
                        self.spawn_embed_memory_record(rec.id, rec.content);
                    }
                }
                Err(_) => {
                    rejected_noise += 1;
                }
            }
        }

        self.memory
            .upsert_distill_watermark(agent_id, session_id, max_seq, applied_ops as u64)?;

        if applied_ops > 0 {
            let _ = self.archive.record_event(
                agent_id,
                session_id,
                "memory_distilled",
                &json!({
                    "watermark_seq": max_seq,
                    "added": added,
                    "superseded": superseded,
                    "forgotten": forgotten,
                    "rejected_noise": rejected_noise,
                }),
            );
        }

        Ok(DistillReport {
            agent_id: agent_id.to_owned(),
            session_id: session_id.to_owned(),
            executed: true,
            skip_reason: None,
            scanned_entries,
            new_watermark_seq: Some(max_seq),
            added,
            superseded,
            forgotten,
            rejected_noise,
        })
    }

    pub async fn run_idle_memory_distillation_sweep(
        &self,
        now: DateTime<Utc>,
    ) -> Result<usize, DomainError> {
        let cfg = self.memory_distill_config();
        if !cfg.enabled
            || self.is_shadow_mode()
            || self.is_draining()
        {
            return Ok(0);
        }

        let agents = self.agents.list()?;
        let mut eligible: Vec<(DateTime<Utc>, String, String)> = Vec::new();
        for agent in agents {
            let mut candidates: Vec<(String, DateTime<Utc>)> = self
                .sessions
                .list(&agent.id)
                .unwrap_or_default()
                .into_iter()
                .filter(|s| s.kind == crate::domain::SessionKind::Main)
                .map(|s| (s.id, s.updated_at))
                .collect();
            if !candidates.iter().any(|(id, _)| id == MAIN_SESSION_ID) {
                if let Ok(main_sess) = self.sessions.get(&agent.id, MAIN_SESSION_ID).await {
                    if main_sess.kind == crate::domain::SessionKind::Main {
                        candidates.push((main_sess.id, main_sess.updated_at));
                    }
                }
            }
            for (sid, updated_at) in candidates {
                if self.is_session_active(&agent.id, &sid) {
                    continue;
                }
                if (now - updated_at).num_seconds() < cfg.idle_after_secs as i64 {
                    continue;
                }
                if let Some(last_try) = self.distill_state.last_attempt(&agent.id, &sid) {
                    if (now - last_try).num_seconds() < cfg.cooldown_secs as i64 {
                        continue;
                    }
                }
                if let Ok(Some(wm)) = self.memory.get_distill_watermark(&agent.id, &sid) {
                    if (now - wm.last_distilled_at).num_seconds() < cfg.cooldown_secs as i64 {
                        continue;
                    }
                }
                eligible.push((updated_at, agent.id.clone(), sid));
            }
        }
        eligible.sort_by(|a, b| b.0.cmp(&a.0));

        let mut executed_count = 0usize;
        for (_, agent_id, session_id) in eligible {
            if executed_count >= MAX_DISTILLS_PER_SWEEP {
                break;
            }
            if let Ok(rep) = self
                .distill_session_memory(&agent_id, &session_id, false)
                .await
            {
                if rep.executed {
                    executed_count += 1;
                }
            }
        }
        Ok(executed_count)
    }
}

fn format_existing_memories(records: &[MemoryRecord]) -> String {
    if records.is_empty() {
        return "(none)".to_owned();
    }
    records
        .iter()
        .map(|r| {
            format!(
                "- [{} | {} | {} | {} | pinned={}] {}",
                r.id, r.scope, r.tier, r.kind, r.pinned, r.content
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn build_sanitized_distill_transcript(
    rows: &[crate::domain::HistoryRow],
    max_chars: usize,
) -> (String, usize, usize) {
    let mut lines = Vec::new();
    let mut user_turns = 0usize;
    let mut non_empty = 0usize;

    for row in rows {
        let role_tag = match row.role.as_str() {
            "user" => {
                if row.content.starts_with("[Attached image(s) from")
                    || row.content.starts_with("[Soul Takeover ")
                {
                    continue;
                }
                user_turns += 1;
                "USER"
            }
            "assistant" => "ASSISTANT",
            _ => continue,
        };

        let cleaned = strip_injected_tag_blocks(&row.content);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            continue;
        }
        non_empty += 1;
        let truncated: String = trimmed.chars().take(1_200).collect();
        lines.push(format!("[seq {}] {}: {}", row.seq, role_tag, truncated));
    }

    let mut total_chars = 0usize;
    let mut kept_rev = Vec::new();
    for line in lines.into_iter().rev() {
        let len = line.chars().count() + 1;
        if total_chars + len > max_chars && !kept_rev.is_empty() {
            break;
        }
        total_chars += len;
        kept_rev.push(line);
    }
    kept_rev.reverse();
    (kept_rev.join("\n"), user_turns, non_empty)
}

fn strip_injected_tag_blocks(raw: &str) -> String {
    let mut current = raw.to_owned();
    for tag in ["memory-recall", "kb-hints", "memory-delta", "board-state"] {
        current = strip_single_tag_block(&current, tag);
    }
    current
}

fn strip_single_tag_block(input: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(&open) {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + open.len()..];
        if let Some(end_rel) = after_open.find(&close) {
            rest = &after_open[end_rel + close.len()..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn parse_distill_ops(raw: &str) -> Result<Vec<DistillOp>, String> {
    let trimmed = raw.trim();
    let stripped = if let Some(after_fence) = trimmed.strip_prefix("```") {
        let body = after_fence
            .strip_prefix("json")
            .unwrap_or(after_fence)
            .trim();
        body.strip_suffix("```").unwrap_or(body).trim()
    } else {
        trimmed
    };

    if let Ok(parsed) = serde_json::from_str::<DistillResponsePayload>(stripped) {
        return Ok(parsed.operations);
    }
    if let (Some(start), Some(end)) = (stripped.find('{'), stripped.rfind('}')) {
        if start < end {
            if let Ok(parsed) =
                serde_json::from_str::<DistillResponsePayload>(&stripped[start..=end])
            {
                return Ok(parsed.operations);
            }
        }
    }
    Err("unable to parse distill operations JSON".to_owned())
}

fn is_noisy_distilled_content(content: &str) -> bool {
    let char_count = content.chars().count();
    if char_count < 8 || char_count > 500 {
        return true;
    }
    let lower = content.to_ascii_lowercase();
    const NOISE_PATTERNS: &[&str] = &[
        "test result: ok",
        "command exited with",
        "<memory-recall>",
        "</memory-recall>",
        "<kb-hints>",
        "</kb-hints>",
        "<memory-delta>",
        "stack backtrace:",
        "panicked at '",
        "running 0 tests",
    ];
    NOISE_PATTERNS.iter().any(|p| lower.contains(p))
}
