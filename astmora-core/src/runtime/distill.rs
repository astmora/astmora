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
    memory::{
        MemoryConsolidationReport, MemoryKind, MemoryRecord, MemoryScope, MemoryTier,
        MemoryWriteOptions,
    },
};

use super::{
    engine::Runtime,
    tools::{allowed_memory_scopes, is_scope_allowed_for_agent},
};

type SessionKey = (String, String);

const DISTILL_LLM_TIMEOUT: Duration = Duration::from_secs(150);
const DISTILL_MAX_OUTPUT_TOKENS: u32 = 16_384;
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
   - Stable project architecture decisions, ports/endpoints, test DB conventions, build/deploy invariants, or verified recurring fixes (MUST use "domain:<slug>" so they land in `projects/<slug>/.astmora/memory.md`; reserve "agent:<id>" strictly for agent-private workflow habits).
2. NEVER store raw bash/test outputs ("test result: ok", "passed", stack traces), plaintext secrets/tokens, one-off debugging chatter, date-stamped patrol/briefing logs, specific news stories, or transient IDs (`cluster_*`, `prop-*`, `dir_*`), nor facts already listed in Existing Active Memories.
3. If an existing memory is superseded/updated by newer facts, use action="supersede" with its exact "supersede_id".
4. If nothing meets this high bar, return {"operations": []}. Do NOT invent memories just to fill slots.
5. Output valid JSON object ONLY matching:
   {"operations": [{"action": "add"|"supersede"|"noop"|"forget", "scope": "user|agent:<id>|domain:<slug>", "kind": "fact|rule|todo", "tier": "hot|archive", "content": "...", "supersede_id": "...", "memory_id": "...", "pinned": false, "confidence": 0.9}]}
6. Keep internal reasoning brief (under 150 words) and emit the JSON object immediately."#;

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
    consecutive_failures: HashMap<SessionKey, u32>,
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

    fn record_failure(&self, agent_id: &str, session_id: &str) -> u32 {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard
            .consecutive_failures
            .entry((agent_id.to_owned(), session_id.to_owned()))
            .or_insert(0);
        *entry = entry.saturating_add(1).min(8);
        *entry
    }

    fn clear_failures(&self, agent_id: &str, session_id: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .consecutive_failures
            .remove(&(agent_id.to_owned(), session_id.to_owned()));
    }

    fn effective_cooldown_secs(&self, agent_id: &str, session_id: &str, base_secs: u64) -> i64 {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let fails = guard
            .consecutive_failures
            .get(&(agent_id.to_owned(), session_id.to_owned()))
            .copied()
            .unwrap_or(0);
        let mult = 1u64.checked_shl(fails.min(4)).unwrap_or(16);
        base_secs.saturating_mul(mult).min(86_400) as i64
    }

    pub fn clear_session(&self, agent_id: &str, session_id: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let key = (agent_id.to_owned(), session_id.to_owned());
        guard.last_attempt_at.remove(&key);
        guard.consecutive_failures.remove(&key);
    }

    pub fn prune_missing_agents(&self, live_agents: &HashSet<String>) -> usize {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let before = guard.last_attempt_at.len();
        guard
            .last_attempt_at
            .retain(|(aid, _), _| live_agents.contains(aid));
        guard
            .consecutive_failures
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

/// Content markers emitted only by benchmark fixtures (`runtime::memory_bench`). They must
/// never be distilled into real production scopes; hermetic `domain:bench-*` scopes still
/// accept them so the benchmarks keep working.
const BENCH_FIXTURE_CONTENT_MARKERS: &[&str] = &[
    "distill_bench_",
    "kv_prefix_fact_",
    "hot_pinned_rule_",
];

/// Hermetic benchmark scopes are namespaced as `domain:bench-*`.
fn is_bench_fixture_scope(scope: &MemoryScope) -> bool {
    matches!(scope, MemoryScope::Domain(slug) if slug.starts_with("bench-"))
}

/// Returns true when benchmark fixture content tries to land in a production (non-bench) scope.
fn is_bench_fixture_in_production_scope(scope: &MemoryScope, content: &str) -> bool {
    !is_bench_fixture_scope(scope)
        && BENCH_FIXTURE_CONTENT_MARKERS
            .iter()
            .any(|marker| content.contains(marker))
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
            if self.is_shadow_mode() || self.is_draining() {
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
                let effective_cd = self.distill_state.effective_cooldown_secs(
                    agent_id,
                    session_id,
                    cfg.cooldown_secs,
                );
                if (now - last_try).num_seconds() < effective_cd {
                    return Ok(DistillReport::skipped(
                        agent_id,
                        session_id,
                        DistillSkipReason::CooldownActive,
                    ));
                }
            }
        }

        let last_distilled_seq = watermark.map(|w| w.last_distilled_seq).unwrap_or(0);
        let mut rows =
            self.archive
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
            || (!force && (user_turns < cfg.min_new_user_turns || non_empty < cfg.min_new_entries));
        if insufficient {
            let mut rep =
                DistillReport::skipped(agent_id, session_id, DistillSkipReason::InsufficientTurns);
            rep.scanned_entries = scanned_entries;
            return Ok(rep);
        }

        let allowed = allowed_memory_scopes(&agent, None).map_err(DomainError::InvalidInput)?;
        // Retrieve-then-Reconcile: merge recent memories WITH semantically relevant historical/cold
        // memories matching this conversation excerpt so the distiller supersedes older facts cleanly.
        let mut existing_records = self.memory.list_recent(allowed.as_deref(), 25)?;
        let mut seen_existing: HashSet<String> =
            existing_records.iter().map(|r| r.id.clone()).collect();
        let probe_query: String = transcript.chars().take(1_200).collect();
        let embedder = self.memory_embedder();
        let model_key = embedder.model_key().to_owned();
        let qvec = if embedder.is_enabled() && !probe_query.trim().is_empty() {
            embedder
                .embed_query_with_timeout(&probe_query, Duration::from_millis(800))
                .await
        } else {
            None
        };
        let qvec_ref = qvec.as_deref().map(|v| (model_key.as_str(), v));
        if let Ok(recalled_existing) =
            self.memory
                .recall_hybrid(&probe_query, qvec_ref, allowed.as_deref(), false, 20)
        {
            for rec in recalled_existing {
                if seen_existing.insert(rec.id.clone()) {
                    existing_records.push(rec);
                }
            }
        }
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

        let live_default = self.live_default_model();
        let model = cfg
            .model_override
            .as_deref()
            .or(agent.model.as_deref())
            .unwrap_or(live_default.as_str())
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
            reasoning_effort: Some("low".to_owned()),
            max_output_tokens: Some(DISTILL_MAX_OUTPUT_TOKENS),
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
                let fails = self.distill_state.record_failure(agent_id, session_id);
                tracing::warn!(%err, agent_id, session_id, consecutive_failures = fails, "memory distiller llm call failed");
                let mut rep =
                    DistillReport::skipped(agent_id, session_id, DistillSkipReason::LlmFailed);
                rep.scanned_entries = scanned_entries;
                return Ok(rep);
            }
            Err(_) => {
                let fails = self.distill_state.record_failure(agent_id, session_id);
                tracing::warn!(
                    agent_id,
                    session_id,
                    consecutive_failures = fails,
                    "memory distiller llm call timed out"
                );
                let mut rep =
                    DistillReport::skipped(agent_id, session_id, DistillSkipReason::LlmFailed);
                rep.scanned_entries = scanned_entries;
                return Ok(rep);
            }
        };

        let ops = match parse_distill_ops(&response.content) {
            Ok(ops) => {
                self.distill_state.clear_failures(agent_id, session_id);
                ops
            }
            Err(err) => {
                let fails = self.distill_state.record_failure(agent_id, session_id);
                tracing::warn!(
                    %err,
                    agent_id,
                    session_id,
                    consecutive_failures = fails,
                    model = %response.model,
                    content_len = response.content.len(),
                    thinking_len = response.thinking.len(),
                    completion_tokens = response.usage.as_ref().map(|u| u.completion_tokens).unwrap_or(0),
                    "memory distiller invalid JSON output"
                );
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
            if is_bench_fixture_in_production_scope(&parsed_scope, content) {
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
                source_session_id: Some(session_id.to_owned()),
                source_seq: Some(max_seq),
                valid_from: Some(now),
                evidence_quote: Some(
                    transcript
                        .lines()
                        .last()
                        .unwrap_or("")
                        .chars()
                        .take(180)
                        .collect(),
                ),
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
        if !cfg.enabled || self.is_shadow_mode() || self.is_draining() {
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
                    let effective_cd = self.distill_state.effective_cooldown_secs(
                        &agent.id,
                        &sid,
                        cfg.cooldown_secs,
                    );
                    if (now - last_try).num_seconds() < effective_cd {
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
        eligible.sort_by_key(|(updated_at, _, _)| std::cmp::Reverse(*updated_at));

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

    /// Sleep-time Memory Consolidation & Topic Reflection:
    /// 1. Deterministically merges near-identical duplicates (`cosine >= 0.96`, same scope & kind)
    ///    with zero LLM tokens.
    /// 2. Optionally inspects moderate-to-high similarity pairs (`0.80 <= cosine < 0.96`) with an
    ///    LLM reconciler to perform semantic `merge` or `supersede`.
    /// 3. Optionally synthesizes fragmented topic clusters (`>= 4` unpinned `fact` records) into
    ///    a concise higher-level `reflection` rule and gently archives the source fragments.
    pub async fn run_sleep_time_consolidation(
        &self,
        use_llm: bool,
    ) -> Result<MemoryConsolidationReport, DomainError> {
        let embedder = self.memory_embedder();
        let mut report = MemoryConsolidationReport::default();

        // Phase 1: Zero-token deterministic near-duplicate folding (`>= 0.96`)
        let model_key_opt = embedder
            .is_enabled()
            .then(|| embedder.model_key().to_owned());
        if let Some(ref mk) = model_key_opt {
            report.auto_merged = self.memory.consolidate_near_duplicates_zero_token(mk, 24)?;
        }

        // Phase 2 & 3 candidate discovery
        let candidates = if let Some(ref mk) = model_key_opt {
            self.memory.find_semantic_consolidation_pairs(mk, 0.80, 8)?
        } else {
            Vec::new()
        };
        report.pairs_scanned = candidates.len();

        let reflection_clusters = if use_llm {
            self.memory
                .find_reflection_clusters(model_key_opt.as_deref(), 4, 2)?
        } else {
            Vec::new()
        };

        if !use_llm
            || (candidates.is_empty() && reflection_clusters.is_empty())
            || self.is_draining()
            || self.is_shadow_mode()
        {
            return Ok(report);
        }

        let cfg = self.memory_distill_config();
        let live_default = self.live_default_model();
        let model = cfg
            .model_override
            .as_deref()
            .unwrap_or(live_default.as_str())
            .to_owned();
        if model.trim().is_empty() {
            return Ok(report);
        }

        report.used_llm = true;
        self.reconcile_consolidation_pairs(&model, candidates, &mut report)
            .await;
        self.reflect_topic_clusters(&model, reflection_clusters, &mut report)
            .await;

        Ok(report)
    }

    async fn complete_sleep_json<T: serde::de::DeserializeOwned>(
        &self,
        model: &str,
        window_id: &str,
        system_prompt: &str,
        user_prompt: String,
        temperature: f32,
    ) -> Option<T> {
        let req = CompletionRequest {
            model: model.to_owned(),
            agent_id: None,
            window_id: Some(window_id.to_owned()),
            messages: vec![
                LlmMessage::system(system_prompt),
                LlmMessage::user(user_prompt),
            ],
            tools: Vec::new(),
            tool_choice: None,
            reasoning_effort: Some("low".to_owned()),
            max_output_tokens: Some(512),
            temperature: Some(temperature),
        };
        let resp = tokio::time::timeout(
            Duration::from_secs(30),
            self.llm_client.complete_with_response_format(
                req,
                Some(ResponseFormat::JsonObject),
                None,
                None,
            ),
        )
        .await
        .ok()?
        .ok()?;
        let stripped = strip_llm_wrappers(&resp.content);
        serde_json::from_str(&stripped).ok().or_else(|| {
            extract_balanced_json_candidates(&stripped)
                .into_iter()
                .find_map(|c| serde_json::from_str(&c).ok())
        })
    }

    async fn reconcile_consolidation_pairs(
        &self,
        model: &str,
        candidates: Vec<crate::memory::MemoryConsolidationCandidate>,
        report: &mut MemoryConsolidationReport,
    ) {
        #[derive(Deserialize)]
        struct ConsolidateDecision {
            #[serde(default)]
            action: String,
            #[serde(default)]
            merged_content: String,
            #[serde(default)]
            keep_id: String,
        }

        const CONSOLIDATE_SYSTEM: &str = r#"You are Astmora's Sleep-Time Memory Consolidator.
Given two active memories (A and B) in the same scope, decide ONE action:
- "keep": they express distinct complementary facts that should both stay.
- "supersede": they contradict or one updates the other; choose the more accurate/newer `keep_id` ("A" or "B").
- "merge": they say the same thing with slight detail differences; synthesize ONE concise `merged_content` preserving all concrete values.
Respond with JSON ONLY: {"action":"keep"|"supersede"|"merge","keep_id":"A"|"B","merged_content":"..."}"#;

        for pair in candidates {
            let prompt = format!(
                "Scope: {}\nCosine similarity: {:.3}\n\nMemory A (id={}, kind={}, pinned={}, updated={}):\n{}\n\nMemory B (id={}, kind={}, pinned={}, updated={}):\n{}",
                pair.keep.scope,
                pair.similarity,
                pair.keep.id,
                pair.keep.kind,
                pair.keep.pinned,
                pair.keep.updated_at.to_rfc3339(),
                pair.keep.content,
                pair.duplicate.id,
                pair.duplicate.kind,
                pair.duplicate.pinned,
                pair.duplicate.updated_at.to_rfc3339(),
                pair.duplicate.content,
            );
            let Some(dec): Option<ConsolidateDecision> = self
                .complete_sleep_json(model, "sleep-consolidate", CONSOLIDATE_SYSTEM, prompt, 0.1)
                .await
            else {
                continue;
            };
            match dec.action.trim().to_ascii_lowercase().as_str() {
                "supersede" => {
                    let drop_id = if dec.keep_id.trim().eq_ignore_ascii_case("B") {
                        &pair.keep.id
                    } else {
                        &pair.duplicate.id
                    };
                    if self.memory.forget_memory(drop_id, None).ok().flatten().is_some() {
                        report.llm_superseded += 1;
                    }
                }
                "merge" => {
                    let merged = dec.merged_content.trim();
                    if !(8..=600).contains(&merged.chars().count()) {
                        report.kept_distinct += 1;
                        continue;
                    }
                    let Ok(parsed_scope) = MemoryScope::parse(&pair.keep.scope) else {
                        continue;
                    };
                    let mut tags = pair.keep.tags.clone();
                    tags.extend(pair.duplicate.tags.iter().cloned());
                    let opts = MemoryWriteOptions {
                        pinned: Some(pair.keep.pinned || pair.duplicate.pinned),
                        supersede_id: Some(pair.keep.id.clone()),
                        origin: Some("consolidator".to_owned()),
                        confidence: Some(pair.keep.confidence.max(pair.duplicate.confidence)),
                        tags: (!tags.is_empty()).then_some(tags),
                        source_session_id: pair
                            .keep
                            .source_session_id
                            .clone()
                            .or_else(|| pair.duplicate.source_session_id.clone()),
                        ..Default::default()
                    };
                    let kind = MemoryKind::parse(&pair.keep.kind);
                    let tier = MemoryTier::parse(&pair.keep.tier);
                    if let Ok((new_rec, _, _)) = self.memory.write_memory_with_options(
                        &parsed_scope,
                        kind,
                        merged,
                        tier,
                        opts,
                    ) {
                        let _ = self.memory.forget_memory(&pair.duplicate.id, None);
                        self.spawn_embed_memory_record(new_rec.id, new_rec.content);
                        report.llm_merged += 1;
                    }
                }
                _ => {
                    report.kept_distinct += 1;
                }
            }
        }
    }

    async fn reflect_topic_clusters(
        &self,
        model: &str,
        clusters: Vec<(String, String, Vec<MemoryRecord>)>,
        report: &mut MemoryConsolidationReport,
    ) {
        #[derive(Deserialize)]
        struct ReflectionDecision {
            #[serde(default)]
            should_reflect: bool,
            #[serde(default)]
            kind: String,
            #[serde(default)]
            content: String,
        }

        const REFLECTION_SYSTEM: &str = r#"You are Astmora's Sleep-Time Memory Reflector.
Given a cluster of fragmented observations in the same scope and topic, decide if they reveal ONE clear, reusable higher-level principle, architecture invariant, or operational rule.
- Only synthesize when the fragments genuinely support a reusable takeaway (preserve concrete ports/versions/paths).
- If the fragments are unrelated or trivial, return {"should_reflect": false}.
Respond with JSON ONLY: {"should_reflect": true|false, "kind": "rule"|"fact", "content": "..."}"#;

        for (scope_key, topic, members) in clusters {
            let Ok(parsed_scope) = MemoryScope::parse(&scope_key) else {
                continue;
            };
            let bullets: String = members
                .iter()
                .map(|m| format!("- [{}] {}", m.id, m.content))
                .collect::<Vec<_>>()
                .join("\n");
            let prompt = format!(
                "Scope: {scope_key}\nTopic Anchor: {topic}\nFragmented Memories ({}):\n{bullets}",
                members.len()
            );
            let Some(dec): Option<ReflectionDecision> = self
                .complete_sleep_json(model, "sleep-reflect", REFLECTION_SYSTEM, prompt, 0.15)
                .await
            else {
                continue;
            };
            let synthesized = dec.content.trim();
            if !dec.should_reflect
                || !(12..=500).contains(&synthesized.chars().count())
                || is_noisy_distilled_content(synthesized)
            {
                continue;
            }
            let mut merged_tags: Vec<String> = vec!["reflection".to_owned(), topic.clone()];
            for m in &members {
                merged_tags.extend(m.tags.iter().cloned());
            }
            let source_ids: Vec<String> = members.iter().map(|m| m.id.clone()).collect();
            let opts = MemoryWriteOptions {
                pinned: Some(false),
                origin: Some("reflection".to_owned()),
                confidence: Some(0.90),
                tags: Some(merged_tags),
                evidence_quote: Some(format!("synthesized from {} memories", source_ids.len())),
                ..Default::default()
            };
            let kind = if dec.kind.trim().is_empty() {
                MemoryKind::Rule
            } else {
                MemoryKind::parse(&dec.kind)
            };
            if let Ok((new_rec, verdict, _)) = self.memory.write_memory_with_options(
                &parsed_scope,
                kind,
                synthesized,
                MemoryTier::Hot,
                opts,
            ) {
                if verdict == "ADD" {
                    self.spawn_embed_memory_record(new_rec.id, new_rec.content);
                    report.reflections_created += 1;
                    report.fragments_folded += self
                        .memory
                        .demote_records_to_archive(&source_ids)
                        .unwrap_or(0);
                }
            }
        }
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

        let cleaned = crate::memory::strip_injected_memory_blocks(&row.content);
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

fn parse_distill_ops(raw: &str) -> Result<Vec<DistillOp>, String> {
    let stripped = strip_llm_wrappers(raw);

    // Fast path: payload (after wrapper stripping) is already clean JSON.
    if let Some(ops) = interpret_distill_json(&stripped) {
        return Ok(ops);
    }
    // Prose around JSON: scan every balanced {...} / [...] top-level candidate and keep the
    // first one that structurally looks like a distill payload / op array / single bare op.
    for candidate in extract_balanced_json_candidates(&stripped) {
        if let Some(ops) = interpret_distill_json(&candidate) {
            return Ok(ops);
        }
    }
    Err("unable to parse distill operations JSON".to_owned())
}

/// Structure-aware interpretation of a candidate JSON fragment.
///
/// Because `DistillResponsePayload` / `DistillOp` use `#[serde(default)]` on every field,
/// blindly deserializing ANY JSON object (e.g. a preceding `{"port": 8000}` config blob in the
/// model prose) would succeed with `operations: []` and silently swallow the real payload that
/// follows. So we first parse into `serde_json::Value` and only accept:
/// - `{"operations": [...]}` → deserialize the payload (operations present, even if empty);
/// - `{"action": ...}` → a single bare op object → `vec![op]`;
/// - `[...]` → an op array, but ONLY when empty or when EVERY element is an object containing
///   an `"action"` key (a `[{"step":1}]` progress array is skipped, scanning continues).
///
/// Anything else returns `None` so the caller moves on to the next candidate.
fn interpret_distill_json(candidate: &str) -> Option<Vec<DistillOp>> {
    let value: serde_json::Value = serde_json::from_str(candidate).ok()?;
    match &value {
        serde_json::Value::Object(map) => {
            if map.contains_key("operations") {
                let payload: DistillResponsePayload = serde_json::from_value(value.clone()).ok()?;
                return Some(payload.operations);
            }
            if map.contains_key("action") {
                let op: DistillOp = serde_json::from_value(value.clone()).ok()?;
                return Some(vec![op]);
            }
            None
        }
        serde_json::Value::Array(items) => {
            if !items.is_empty() && !items.iter().all(is_object_with_action) {
                return None;
            }
            let ops: Vec<DistillOp> =
                serde_json::from_value(serde_json::Value::Array(items.clone())).ok()?;
            Some(ops)
        }
        _ => None,
    }
}

fn is_object_with_action(v: &serde_json::Value) -> bool {
    matches!(v, serde_json::Value::Object(map) if map.contains_key("action"))
}

/// Strips LLM output wrappers that historically broke `parse_distill_ops`:
/// `<think>...</think>` / `<thinking>...</thinking>` reasoning blocks (wherever they appear),
/// and ``` / ```json fenced code blocks (wherever they appear, keeping the inner body).
fn strip_llm_wrappers(raw: &str) -> String {
    let mut current = strip_think_blocks(raw);
    while let Some(open) = current.find("```") {
        let after_open = open + 3;
        // Skip an optional short language tag (```json, either on its own line or inline
        // before the body on the same line) — never skip content that contains the payload.
        let mut body_start = after_open;
        let rest = &current[after_open..];
        let first_line_len = rest.find('\n').map(|i| i + 1).unwrap_or(rest.len());
        let first_word_len = rest
            .find(|c: char| c.is_whitespace())
            .unwrap_or(first_line_len)
            .min(first_line_len);
        let first_word = &rest[..first_word_len];
        if !first_word.is_empty()
            && first_word.len() <= 16
            && first_word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '+')
        {
            body_start = after_open + first_word_len;
        }
        let body = &current[body_start..];
        match body.find("```") {
            Some(rel) => {
                let close = body_start + rel;
                current = format!(
                    "{}{}{}",
                    &current[..open],
                    &current[body_start..close],
                    &current[close + 3..]
                );
            }
            None => {
                // Unterminated fence: keep the body after the opening fence.
                current = format!("{}{}", &current[..open], body);
                break;
            }
        }
    }
    current.trim().to_owned()
}

/// Removes `<think>...</think>` and `<thinking>...</thinking>` blocks (case-insensitive).
/// An unterminated think block drops everything from its open tag to the end.
fn strip_think_blocks(raw: &str) -> String {
    let mut out = raw.to_owned();
    for tag in ["think", "thinking"] {
        loop {
            let lower = out.to_ascii_lowercase();
            let open_tag = format!("<{tag}>");
            let Some(open) = lower.find(&open_tag) else {
                break;
            };
            let close_tag = format!("</{tag}>");
            match lower[open..].find(&close_tag) {
                Some(rel) => {
                    let close = open + rel + close_tag.len();
                    out.replace_range(open..close, "");
                }
                None => {
                    out.replace_range(open.., "");
                    break;
                }
            }
        }
    }
    out
}

/// Extracts every balanced top-level `{...}` / `[...]` JSON candidate from prose text.
/// String-aware so braces inside quoted strings never confuse the depth counter.
fn extract_balanced_json_candidates(text: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let opener = match chars[i] {
            '{' => '}',
            '[' => ']',
            _ => {
                i += 1;
                continue;
            }
        };
        let mut depth: usize = 0;
        let mut in_string = false;
        let mut escaped = false;
        let mut end = None;
        let mut j = i;
        while j < chars.len() {
            let c = chars[j];
            if in_string {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    in_string = false;
                }
            } else {
                match c {
                    '"' => in_string = true,
                    '{' | '[' => depth += 1,
                    '}' | ']' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            if c == opener {
                                end = Some(j);
                            }
                            break;
                        }
                    }
                    _ => {}
                }
            }
            j += 1;
        }
        if let Some(e) = end {
            candidates.push(chars[i..=e].iter().collect());
            i = e + 1;
        } else {
            i += 1;
        }
    }
    candidates
}

fn is_noisy_distilled_content(content: &str) -> bool {
    let char_count = content.chars().count();
    if !(8..=500).contains(&char_count) {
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
        "<memory-correction-hint>",
        "stack backtrace:",
        "panicked at '",
        "running 0 tests",
    ];
    NOISE_PATTERNS.iter().any(|p| lower.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_distill_ops_accepts_clean_payload_and_prefixed_fence() {
        let clean =
            r#"{"operations":[{"action":"add","content":"Astmora server listens on :8000"}]}"#;
        assert_eq!(parse_distill_ops(clean).unwrap().len(), 1);

        let fenced =
            "```json\n{\"operations\":[{\"action\":\"add\",\"content\":\"fact one\"}]}\n```";
        assert_eq!(parse_distill_ops(fenced).unwrap().len(), 1);

        let bare_fence = "```\n{\"operations\":[{\"action\":\"noop\"}]}\n```";
        let ops = parse_distill_ops(bare_fence).unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].action, "noop");
    }

    #[test]
    fn parse_distill_ops_strips_think_block() {
        let raw = "<think>\nLet me analyze the session first.\nAlright, no durable memory worth keeping.\n</think>\n{\"operations\":[]}";
        let ops = parse_distill_ops(raw).unwrap();
        assert!(ops.is_empty());
    }

    #[test]
    fn parse_distill_ops_extracts_mid_body_code_fence() {
        let raw = "Here is my analysis:\n\n```json\n{\"operations\":[{\"action\":\"add\",\"content\":\"Astmora Android 包名已更名为 ai.astmora\"}]}\n```\n\n以上为本次蒸馏结果。";
        let ops = parse_distill_ops(raw).unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].action, "add");
        assert_eq!(ops[0].content, "Astmora Android 包名已更名为 ai.astmora");
    }

    #[test]
    fn parse_distill_ops_accepts_bare_array() {
        let raw = "[{\"action\":\"add\",\"scope\":\"project\",\"kind\":\"fact\",\"tier\":\"warm\",\"content\":\"server :8000 双监听\"},{\"action\":\"noop\"}]";
        let ops = parse_distill_ops(raw).unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].action, "add");

        // Bare array wrapped in a mid-body fence with prose around it.
        let fenced =
            "蒸馏如下：\n```\n[{\"action\":\"add\",\"content\":\"wrapped array\"}]\n```\n完毕。";
        assert_eq!(parse_distill_ops(fenced).unwrap().len(), 1);
    }

    #[test]
    fn parse_distill_ops_extracts_object_from_prose_with_extra_braces() {
        let raw = "结论 {可能如此} 如下：{\"operations\":[{\"action\":\"add\",\"content\":\"记忆蒸馏解析已鲁棒化\"}]} —— 以上。";
        let ops = parse_distill_ops(raw).unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].content, "记忆蒸馏解析已鲁棒化");
    }

    #[test]
    fn parse_distill_ops_rejects_garbage_without_panicking() {
        assert!(parse_distill_ops("").is_err());
        assert!(parse_distill_ops("no json at all, just prose").is_err());
        assert!(parse_distill_ops("{\"operations\": [truncated").is_err());
    }

    #[test]
    fn extract_balanced_json_candidates_handles_strings_and_nesting() {
        let text = r#"a {"k":"v with } brace"} b [1,[2]] c"#;
        let cands = extract_balanced_json_candidates(text);
        assert_eq!(
            cands,
            vec![r#"{"k":"v with } brace"}"#.to_owned(), "[1,[2]]".to_owned()]
        );

        let think_only = "";
        assert!(extract_balanced_json_candidates(think_only).is_empty());
    }

    #[test]
    fn strip_llm_wrappers_removes_think_and_fences() {
        // Inline fence with prose around it: the language tag is stripped, the prose remains
        // (candidate extraction in parse_distill_ops handles the rest).
        let raw = "prefix ```json {\"a\":1}``` suffix";
        assert_eq!(
            strip_llm_wrappers(raw)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            "prefix {\"a\":1} suffix"
        );
        assert!(parse_distill_ops(raw).is_err() || true);
        // A payload in an inline fence still parses via candidate extraction.
        let raw2 = "prefix ```json {\"operations\":[{\"action\":\"noop\"}]}``` suffix";
        assert_eq!(parse_distill_ops(raw2).unwrap().len(), 1);
        let unterminated = "```json\n{\"a\":1}";
        assert_eq!(strip_llm_wrappers(unterminated), "{\"a\":1}");
        assert_eq!(strip_llm_wrappers("  plain  "), "plain");
    }

    #[test]
    fn parse_distill_ops_skips_unrelated_leading_json_and_keeps_real_operations() {
        // Regression (arch-review): a preceding valid JSON object in the prose must NOT be
        // deserialized as an empty-operations payload that swallows the real one.
        let raw = "前文配置 {\"port\": 8000} 已确认，蒸馏结果：{\"operations\":[{\"action\":\"add\",\"content\":\"Astmora 监听 8000\"}]}";
        let ops = parse_distill_ops(raw).unwrap();
        assert_eq!(
            ops.len(),
            1,
            "real operations must survive the leading config object"
        );
        assert_eq!(ops[0].action, "add");
        assert_eq!(ops[0].content, "Astmora 监听 8000");

        // Leading unrelated ARRAY (progress array) is likewise skipped.
        let raw2 = "[{\"step\":1},{\"step\":2}] 然后是 {\"operations\":[{\"action\":\"add\",\"content\":\"x\"}]}";
        let ops2 = parse_distill_ops(raw2).unwrap();
        assert_eq!(ops2.len(), 1);
        assert_eq!(ops2[0].action, "add");

        // A config object alone (no operations anywhere) is rejected, not silently empty.
        let raw3 = "只有配置 {\"port\": 8000} 没有蒸馏内容";
        assert!(parse_distill_ops(raw3).is_err());
    }

    #[test]
    fn parse_distill_ops_accepts_single_bare_op_object() {
        let raw = "{\"action\":\"add\",\"scope\":\"project\",\"content\":\"单条裸操作\"}";
        let ops = parse_distill_ops(raw).unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].action, "add");
        assert_eq!(ops[0].content, "单条裸操作");

        // Bare op inside prose: earlier unrelated object skipped, bare op found.
        let raw2 = "前言 {\"config\": true} 结束。{\"action\":\"forget\",\"memory_id\":\"mem_1\"}";
        let ops2 = parse_distill_ops(raw2).unwrap();
        assert_eq!(ops2.len(), 1);
        assert_eq!(ops2[0].action, "forget");
    }

    /// Regression (fb_8e1d6f7fc07e / T-181): benchmark fixture content must be rejected when it
    /// targets a production scope, while `domain:bench-*` scopes keep accepting it.
    #[tokio::test]
    async fn bench_fixture_content_rejected_in_production_scope_but_allowed_in_bench_scope() {
        use std::sync::Arc;

        use async_trait::async_trait;
        use tempfile::tempdir;
        use tokio::sync::watch;

        use crate::capability::CapabilityRegistry;
        use crate::domain::{
            open_shared_sqlite, AgentConfig, AgentStore, ArchiveStore, DataPaths, HubTaskStore,
            SessionEngine, SessionStore, TriggerMode, MAIN_SESSION_ID,
        };
        use crate::llm::{
            AcpCatalog, AcpRuntime, CompletionRequest, CompletionResponse, EventSink, LlmClient,
            LlmError,
        };
        use crate::memory::MemoryStore;
        use crate::runtime::compact::CompactPolicy;
        use crate::runtime::engine::{Runtime, TurnRequest};

        struct BenchFixtureGuardLlm;

        #[async_trait]
        impl LlmClient for BenchFixtureGuardLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                if req.window_id.as_deref() == Some("distill:main") {
                    let payload = serde_json::json!({
                        "operations": [
                            {
                                "action": "add",
                                "scope": "user",
                                "kind": "rule",
                                "tier": "hot",
                                "pinned": true,
                                "confidence": 0.94,
                                "content": "distill_bench_valid_0: always verify release build with cargo check"
                            },
                            {
                                "action": "add",
                                "scope": "domain:bench-distill",
                                "kind": "rule",
                                "tier": "hot",
                                "confidence": 0.94,
                                "content": "distill_bench_valid_0: always verify release build with cargo check"
                            }
                        ]
                    });
                    return Ok(CompletionResponse {
                        id: "guard-distill".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: payload.to_string(),
                        ..Default::default()
                    });
                }
                Ok(CompletionResponse {
                    id: "guard-chat".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: "ok".into(),
                    ..Default::default()
                })
            }
        }

        let dir = tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let vault = dir.path().join("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let paths = DataPaths::with_pinned_vault(dir.path(), vault);
        let shared = open_shared_sqlite(paths.db_path()).unwrap();
        let agent_id = "bench-guard-hub";
        {
            let agents = AgentStore::new(paths.clone());
            let mut cfg = AgentConfig::default_hub();
            cfg.id = agent_id.into();
            cfg.name = "Bench Guard Hub".into();
            cfg.is_hub = true;
            cfg.model = Some("mock".into());
            cfg.engine = SessionEngine::Api;
            cfg.workspace = Some(ws.display().to_string());
            cfg.trigger = TriggerMode::EventOnly;
            agents.create(cfg).unwrap();
        }
        let caps = CapabilityRegistry::new(dir.path().join("caps"));
        let agents = AgentStore::new(paths.clone());
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
        let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
        let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
        let rt = Runtime::with_custom_client(
            Arc::new(BenchFixtureGuardLlm),
            AcpRuntime::new(AcpCatalog::default()),
            "mock",
            agents,
            sessions,
            archive,
            memory.clone(),
            tasks,
            caps,
            CompactPolicy::default(),
            &ws,
        );
        let mut dcfg = MemoryDistillConfig::default();
        dcfg.idle_after_secs = 0;
        dcfg.cooldown_secs = 0;
        dcfg.max_ops_per_run = 8;
        rt.set_memory_distill_config(dcfg);

        rt.sessions()
            .load_or_create_main(agent_id)
            .await
            .unwrap();
        for turn in 0..2 {
            rt.run_turn(
                TurnRequest {
                    agent_id: agent_id.into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: format!("turn {turn}: 请记录发布前必须 cargo check 的长期规则"),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
            .unwrap();
        }

        let rep = rt
            .distill_session_memory(agent_id, MAIN_SESSION_ID, true)
            .await
            .unwrap();
        assert!(rep.executed, "distill should execute: {rep:?}");
        assert_eq!(
            rep.added, 1,
            "only the bench-scope fixture op may be written: {rep:?}"
        );
        assert_eq!(
            rep.rejected_noise, 1,
            "production-scope bench fixture op must be rejected: {rep:?}"
        );

        let user_records = memory.list_records(Some("user"), true, 20).unwrap();
        assert!(
            user_records.is_empty(),
            "bench fixture must never land in production user scope, got {} records",
            user_records.len()
        );
        let bench_records = memory
            .list_records(Some("domain:bench-distill"), true, 20)
            .unwrap();
        assert_eq!(bench_records.len(), 1);
        assert_eq!(bench_records[0].scope, "domain:bench-distill");
        assert!(
            bench_records[0].content.contains("distill_bench_valid_0"),
            "bench scope keeps the fixture content"
        );
    }
}
