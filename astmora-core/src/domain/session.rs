use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::llm::{AcpUsage, ImageAttachment, LlmMessage, MessageRole, ToolCall};

use super::{
    error::DomainError,
    paths::{atomic_write_json, validate_id, DataPaths},
};

pub const MAIN_SESSION_ID: &str = "main";
pub const REVIEW_SESSION_ID: &str = "review";
pub const GUARDIAN_SESSION_ID: &str = "guardian";
pub const BUILDER_SESSION_ID: &str = "builder";
/// Legacy alias preserved for backward-compatible session filtering & deserialization.
pub const COACH_SESSION_ID: &str = "coach";

pub fn is_triad_session_id(session_id: &str) -> bool {
    matches!(
        session_id,
        REVIEW_SESSION_ID | GUARDIAN_SESSION_ID | BUILDER_SESSION_ID | COACH_SESSION_ID
    )
}

pub fn triad_role_goal(session_id: &str) -> &'static str {
    match session_id {
        GUARDIAN_SESSION_ID => "守门 · 风险拦截与把关",
        BUILDER_SESSION_ID => "实作 · 隔离执行与自测",
        REVIEW_SESSION_ID | COACH_SESSION_ID => "审校 · 提案与最终复核",
        _ => "治理复核窗口",
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    #[default]
    Main,
    Fork,
    Compact,
    Background,
    #[serde(alias = "coach")]
    Review,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionEngine {
    #[default]
    Api,
    Acp {
        agent_id: String,
    },
}

impl SessionEngine {
    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("api") {
            return Ok(Self::Api);
        }
        if let Some(rest) = trimmed
            .strip_prefix("acp:")
            .or_else(|| trimmed.strip_prefix("ACP:"))
        {
            let agent_id = rest.trim();
            if agent_id.is_empty() {
                return Err(DomainError::InvalidInput(
                    "acp engine requires an agent id (e.g. 'acp:claude' or 'acp:codex')".into(),
                ));
            }
            return Ok(Self::Acp {
                agent_id: agent_id.to_owned(),
            });
        }
        Err(DomainError::InvalidInput(format!(
            "invalid engine '{raw}' (expected 'api' or 'acp:<agent_id>')"
        )))
    }

    pub fn as_spec(&self) -> String {
        match self {
            Self::Api => "api".to_owned(),
            Self::Acp { agent_id } => format!("acp:{agent_id}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    #[default]
    Active,
    Closed,
}

/// One message item inside a hot session JSON file (`sessions/<sid>.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionEntry {
    /// Global monotonic sequence number assigned by SQLite `chat_history`.
    pub seq: i64,
    pub role: MessageRole,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Tool name for tool-result entries (used for 0-token snapshot eviction & L1 folding).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Canonical file path touched by `read`/`write`/`edit` for 0-token eviction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_path: Option<String>,
    /// All canonical file paths touched by multi-file tools (e.g. `apply_patch`) for 0-token eviction.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub responses_output: Vec<Value>,
    pub created_at: DateTime<Utc>,
}

impl SessionEntry {
    pub fn to_llm_message(&self) -> LlmMessage {
        LlmMessage {
            role: self.role,
            content: self.content.clone(),
            images: self.images.clone(),
            reasoning_content: self.thinking.clone(),
            tool_calls: self.tool_calls.clone(),
            tool_call_id: self.tool_call_id.clone(),
            responses_output: self.responses_output.clone(),
        }
    }
}

/// Hot runtime state of a single session stored in `.data/agents/<agent_id>/sessions/<sid>.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HotSession {
    pub id: String,
    pub agent_id: String,
    pub kind: SessionKind,
    #[serde(default)]
    pub engine: SessionEngine,
    /// Optional legacy session-scoped target device ID (`None` = local device).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_device: Option<String>,
    /// Explicit P2P ACP compute-sharing peer device (`None` = local ACP, `Some(id)` = remote peer ACP).
    /// Independent from `AgentConfig::device_id` so ACP compute can be shared across devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_device: Option<String>,
    /// Execution host that owns the persisted `acp_session_id` (`None` = local, `Some(id)` = peer device).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_host_device: Option<String>,
    /// Persistent external ACP / Claude CLI session identifier used to resume multi-turn ACP windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_session_id: Option<String>,
    /// Optional session-scoped ACP permission/execution mode override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_mode: Option<String>,
    /// Optional session-scoped ACP sub-model override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_model: Option<String>,
    /// Latest real token usage reported by the external ACP engine (internal tool chains included).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_usage: Option<AcpUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Single capability mounted for this execution window (1 capability per window),
    /// e.g. `"coding"`, `"media-production[ffmpeg-assemble]"`, or `"session-compact"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    /// True when this Fork sub-session was spawned in detached non-blocking background mode.
    #[serde(default)]
    pub background: bool,
    /// Keep the hot JSON file on disk after completion instead of auto-cleaning it.
    #[serde(default)]
    pub keep_open: bool,
    #[serde(default)]
    pub status: SessionStatus,
    /// Rolling continuation summary updated by asynchronous hub compaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Highest `seq` already covered by completed compaction.
    #[serde(default)]
    pub watermark_seq: i64,
    /// Optional tool groups dynamically activated mid-session via `activate_tools`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activated_tool_groups: Vec<String>,
    #[serde(default)]
    pub entries: Vec<SessionEntry>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub agent_id: String,
    pub kind: SessionKind,
    pub engine: SessionEngine,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp_device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp_usage: Option<AcpUsage>,
    pub parent_session_id: Option<String>,
    pub goal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    pub background: bool,
    pub status: SessionStatus,
    pub entry_count: usize,
    pub watermark_seq: i64,
    pub updated_at: DateTime<Utc>,
}

impl HotSession {
    pub fn new_main(agent_id: impl Into<String>) -> Self {
        Self::new_main_with_engine(agent_id, SessionEngine::Api)
    }

    pub fn new_main_with_engine(agent_id: impl Into<String>, engine: SessionEngine) -> Self {
        let now = Utc::now();
        Self {
            id: MAIN_SESSION_ID.to_owned(),
            agent_id: agent_id.into(),
            kind: SessionKind::Main,
            engine,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: None,
            goal: None,
            cwd: None,
            capability: None,
            background: false,
            keep_open: false,
            status: SessionStatus::Active,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: Vec::new(),
            created_at: now,
            updated_at: now,
        }
    }

    pub fn new_triad(agent_id: impl Into<String>, session_id: &str) -> Self {
        let now = Utc::now();
        let canonical_id = match session_id {
            GUARDIAN_SESSION_ID => GUARDIAN_SESSION_ID,
            BUILDER_SESSION_ID => BUILDER_SESSION_ID,
            COACH_SESSION_ID => COACH_SESSION_ID,
            _ => REVIEW_SESSION_ID,
        };
        Self {
            id: canonical_id.to_owned(),
            agent_id: agent_id.into(),
            kind: SessionKind::Review,
            engine: SessionEngine::Api,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.to_owned()),
            goal: Some(triad_role_goal(canonical_id).to_owned()),
            cwd: None,
            capability: None,
            background: false,
            keep_open: true,
            status: SessionStatus::Active,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: Vec::new(),
            created_at: now,
            updated_at: now,
        }
    }

    /// Resolve the active execution engine for this session (falling back to the agent's default
    /// engine on `Main` sessions when the session itself hasn't pinned a specific engine).
    pub fn effective_engine(&self, agent_default_engine: &SessionEngine) -> SessionEngine {
        match &self.engine {
            SessionEngine::Acp { agent_id } => SessionEngine::Acp {
                agent_id: agent_id.clone(),
            },
            SessionEngine::Api if self.kind == SessionKind::Main => agent_default_engine.clone(),
            SessionEngine::Api => SessionEngine::Api,
        }
    }

    pub fn summary_view(&self) -> SessionSummary {
        SessionSummary {
            id: self.id.clone(),
            agent_id: self.agent_id.clone(),
            kind: self.kind,
            engine: self.engine.clone(),
            target_device: self.target_device.clone(),
            acp_device: self.acp_device.clone(),
            acp_session_id: self.acp_session_id.clone(),
            acp_mode: self.acp_mode.clone(),
            acp_model: self.acp_model.clone(),
            acp_usage: self.acp_usage.clone(),
            parent_session_id: self.parent_session_id.clone(),
            goal: self.goal.clone(),
            capability: self.capability.clone(),
            background: self.background,
            status: self.status,
            entry_count: self.entries.len(),
            watermark_seq: self.watermark_seq,
            updated_at: self.updated_at,
        }
    }

    /// Rough character-based token estimate for soft-watermark checks.
    pub fn estimated_tokens(&self) -> usize {
        let summary_chars = self.summary.as_deref().map(str::len).unwrap_or(0);
        let entry_chars: usize = self
            .entries
            .iter()
            .map(|e| {
                let text_chars = e.content.len()
                    + e.thinking.as_deref().map(str::len).unwrap_or(0)
                    + e.tool_calls
                        .iter()
                        .map(|c| c.name.len() + c.arguments.to_string().len())
                        .sum::<usize>();
                let raw_output_chars =
                    if e.content.is_empty() && e.tool_calls.is_empty() && !e.responses_output.is_empty() {
                        e.responses_output
                            .iter()
                            .map(|v| v.to_string().len())
                            .sum::<usize>()
                    } else {
                        0
                    };
                let image_chars = e.images.len().saturating_mul(3000);
                text_chars
                    .saturating_add(raw_output_chars)
                    .saturating_add(image_chars)
            })
            .sum();
        summary_chars.saturating_add(entry_chars) / 3
    }

    /// Compute a safe `watermark_seq` aligned strictly on a genuine `MessageRole::User` turn
    /// boundary, leaving at least `keep_recent_entries` untouched in the hot tail and NEVER
    /// splitting an `Assistant(tool_calls) -> Tool* -> Assistant` turn in half.
    /// Falls back to a clean completed `Assistant` round boundary for single-turn marathon sessions.
    /// Returns `None` if fewer than `min_compactable_entries` sit before the aligned boundary.
    pub fn compute_compact_watermark(
        &self,
        keep_recent_entries: usize,
        min_compactable_entries: usize,
    ) -> Option<i64> {
        if self.entries.len() < keep_recent_entries + min_compactable_entries {
            return None;
        }
        let raw_cutoff = self.entries.len().saturating_sub(keep_recent_entries);
        let mut cutoff_idx = raw_cutoff;
        // Walk backward to a clean real User turn boundary so the surviving tail never starts
        // with an orphaned Tool result or mid-turn Assistant message.
        while cutoff_idx > 0 && !is_turn_start_user(&self.entries[cutoff_idx]) {
            cutoff_idx -= 1;
        }
        if cutoff_idx >= min_compactable_entries && cutoff_idx > 0 {
            let candidate_seq = self.entries[cutoff_idx - 1].seq;
            return (candidate_seq > self.watermark_seq).then_some(candidate_seq);
        }

        // Single-turn marathon fallback: only one real User prompt exists at index 0, so walk
        // backward to a clean Assistant round boundary leaving at least `min_compactable_entries`
        // (and keeping `entries[0]` before or safely handled).
        let mut round_idx = raw_cutoff;
        while round_idx > 1 && self.entries[round_idx].role != MessageRole::Assistant {
            round_idx -= 1;
        }
        if round_idx >= min_compactable_entries
            && round_idx > 1
            && self.entries[round_idx].role == MessageRole::Assistant
        {
            let candidate_seq = self.entries[round_idx - 1].seq;
            if candidate_seq > self.watermark_seq {
                return Some(candidate_seq);
            }
        }
        None
    }

    /// Return any trailing `Assistant` `tool_calls` that lack corresponding `MessageRole::Tool`
    /// results (for example, after a mid-turn process crash).
    pub fn dangling_tail_tool_calls(&self) -> Vec<ToolCall> {
        let mut seen_tool_ids = HashSet::new();
        for entry in self.entries.iter().rev() {
            if entry.role == MessageRole::Tool {
                if let Some(ref cid) = entry.tool_call_id {
                    seen_tool_ids.insert(cid.as_str());
                }
                continue;
            }
            if is_synthetic_image_entry(entry) {
                continue;
            }
            if entry.role == MessageRole::Assistant && !entry.tool_calls.is_empty() {
                return entry
                    .tool_calls
                    .iter()
                    .filter(|c| !seen_tool_ids.contains(c.id.as_str()))
                    .cloned()
                    .collect();
            }
            break;
        }
        Vec::new()
    }
}

fn is_synthetic_image_entry(entry: &SessionEntry) -> bool {
    entry.role == MessageRole::User
        && (entry.content.starts_with("[Attached image(s) from read:")
            || entry.content.starts_with("[Attached image(s) from file_read:"))
}

fn is_turn_start_user(entry: &SessionEntry) -> bool {
    entry.role == MessageRole::User && !is_synthetic_image_entry(entry)
}

type SessionLockMap = Arc<std::sync::Mutex<HashMap<(String, String), Arc<Mutex<()>>>>>;

/// Concurrent-safe file-backed hot store for `.data/agents/<id>/sessions/*.json`.
#[derive(Clone)]
pub struct SessionStore {
    paths: DataPaths,
    locks: SessionLockMap,
}

impl SessionStore {
    pub fn new(paths: DataPaths) -> Self {
        Self {
            paths,
            locks: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    fn session_lock(&self, agent_id: &str, session_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.locks.lock().expect("session lock map poisoned");
        map.entry((agent_id.to_owned(), session_id.to_owned()))
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub async fn load_or_create_main(&self, agent_id: &str) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        let lock = self.session_lock(agent_id, MAIN_SESSION_ID);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, MAIN_SESSION_ID);
        if path.exists() {
            let raw = std::fs::read_to_string(&path)?;
            return Ok(serde_json::from_str(&raw)?);
        }
        let session = HotSession::new_main(agent_id);
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    pub async fn load_or_create_triad(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        if !is_triad_session_id(session_id) {
            return Err(DomainError::InvalidInput(format!(
                "invalid triad session id '{session_id}'"
            )));
        }
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        if path.exists() {
            let raw = std::fs::read_to_string(&path)?;
            return Ok(serde_json::from_str(&raw)?);
        }
        let session = HotSession::new_triad(agent_id, session_id);
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    pub async fn get(&self, agent_id: &str, session_id: &str) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        if !path.exists() {
            return Err(DomainError::SessionNotFound {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
            });
        }
        let raw = std::fs::read_to_string(&path)?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub async fn create(&self, session: &HotSession) -> Result<(), DomainError> {
        validate_id(&session.agent_id)?;
        validate_id(&session.id)?;
        let lock = self.session_lock(&session.agent_id, &session.id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(&session.agent_id, &session.id);
        atomic_write_json(&path, session)
    }

    pub async fn append_entries(
        &self,
        agent_id: &str,
        session_id: &str,
        new_entries: Vec<SessionEntry>,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        let mut session: HotSession = if path.exists() {
            serde_json::from_str(&std::fs::read_to_string(&path)?)?
        } else if session_id == MAIN_SESSION_ID {
            HotSession::new_main(agent_id)
        } else {
            return Err(DomainError::SessionNotFound {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
            });
        };
        session.entries.extend(new_entries);
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    /// Persist dynamically activated optional tool groups (e.g. `"web"`, `"browser"`,
    /// `"credential"`) on a hot session so subsequent tool rounds mount them automatically.
    pub async fn activate_tool_groups(
        &self,
        agent_id: &str,
        session_id: &str,
        groups: &[String],
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        let mut session: HotSession = if path.exists() {
            serde_json::from_str(&std::fs::read_to_string(&path)?)?
        } else if session_id == MAIN_SESSION_ID {
            HotSession::new_main(agent_id)
        } else {
            return Err(DomainError::SessionNotFound {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
            });
        };
        let mut changed = false;
        for raw in groups {
            let norm = raw.trim().to_ascii_lowercase();
            if !norm.is_empty() && !session.activated_tool_groups.iter().any(|x| x == &norm) {
                session.activated_tool_groups.push(norm);
                changed = true;
            }
        }
        if changed {
            session.updated_at = Utc::now();
            atomic_write_json(&path, &session)?;
        }
        Ok(session)
    }

    /// Model-driven context trimming (Freehand-inspired): replace verbose `Tool` result bodies in
    /// `[seq_from, seq_to]` (excluding the last 2 entries) with a concise summary marker while
    /// preserving `tool_call_id` / role pairing and leaving SQLite `ArchiveStore` untouched.
    pub async fn trim_tool_outputs(
        &self,
        agent_id: &str,
        session_id: &str,
        seq_from: i64,
        seq_to: i64,
        summary: &str,
    ) -> Result<(usize, usize), DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        if !path.exists() {
            return Err(DomainError::SessionNotFound {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
            });
        }
        let mut session: HotSession = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        let keep_tail_start = session.entries.len().saturating_sub(2);
        let clean_summary = summary.trim();
        let mut trimmed_count = 0usize;
        let mut saved_chars = 0usize;
        for (idx, entry) in session.entries.iter_mut().enumerate() {
            if idx >= keep_tail_start {
                break;
            }
            if entry.role == MessageRole::Tool
                && entry.seq >= seq_from
                && entry.seq <= seq_to
                && entry.content.len() > 160
            {
                let old_len = entry.content.len();
                let tname = entry.tool_name.as_deref().unwrap_or("tool");
                let replacement = if clean_summary.is_empty() {
                    format!("[trimmed seq={} ({tname})]", entry.seq)
                } else {
                    format!("[trimmed seq={} ({tname}): {clean_summary}]", entry.seq)
                };
                if replacement.len() < old_len {
                    saved_chars += old_len - replacement.len();
                    entry.content = replacement;
                    entry.images.clear();
                    trimmed_count += 1;
                }
            }
        }
        if trimmed_count > 0 {
            session.updated_at = Utc::now();
            atomic_write_json(&path, &session)?;
        }
        Ok((trimmed_count, saved_chars))
    }

    /// Persist or update the external ACP/CLI session ID and real usage telemetry
    /// (and optionally sync engine) on a hot session. Passing `acp_session_id: None` and
    /// `acp_usage: Some(None)` cleanly performs an ACP session rollover reset.
    pub async fn set_acp_state(
        &self,
        agent_id: &str,
        session_id: &str,
        engine: Option<SessionEngine>,
        acp_session_id: Option<String>,
        acp_usage: Option<Option<AcpUsage>>,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        if !path.exists() {
            return Err(DomainError::SessionNotFound {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
            });
        }
        let mut session: HotSession = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        if let Some(eng) = engine {
            session.engine = eng;
        }
        session.acp_session_id = acp_session_id;
        if let Some(usage) = acp_usage {
            session.acp_usage = usage;
        }
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    /// Update session-scoped ACP permission mode and/or sub-model overrides without resetting
    /// the live ACP session ID or conversation history.
    pub async fn set_acp_options(
        &self,
        agent_id: &str,
        session_id: &str,
        acp_mode: Option<Option<String>>,
        acp_model: Option<Option<String>>,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        if !path.exists() {
            return Err(DomainError::SessionNotFound {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
            });
        }
        let mut session: HotSession = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        if let Some(mode) = acp_mode {
            session.acp_mode = mode;
        }
        if let Some(model) = acp_model {
            session.acp_model = model;
        }
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    /// Bind or unbind a session's target execution device (`None` = server local).
    /// Changing the target device clears any persisted `acp_session_id` so the next ACP turn
    /// automatically rehydrates cloud context onto the new host via `bootstrap_prompt`.
    pub async fn set_target_device(
        &self,
        agent_id: &str,
        session_id: &str,
        target_device: Option<String>,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let normalized = target_device
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        let mut session: HotSession = if path.exists() {
            serde_json::from_str(&std::fs::read_to_string(&path)?)?
        } else if session_id == MAIN_SESSION_ID {
            HotSession::new_main(agent_id)
        } else {
            return Err(DomainError::SessionNotFound {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
            });
        };
        if session.target_device != normalized {
            session.target_device = normalized;
            session.acp_session_id = None;
            session.acp_host_device = None;
            session.acp_usage = None;
        }
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    /// Set or clear the session's P2P ACP compute-sharing device (`None` = local device).
    /// Also clears any legacy session-level `target_device` so explicit Local selection is never
    /// overridden, and resets `acp_session_id`/`acp_host_device` when the compute host changes.
    pub async fn set_acp_device(
        &self,
        agent_id: &str,
        session_id: &str,
        acp_device: Option<String>,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let normalized = crate::domain::agent::normalize_acp_device_field(acp_device.as_deref());
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        let mut session: HotSession = if path.exists() {
            serde_json::from_str(&std::fs::read_to_string(&path)?)?
        } else if session_id == MAIN_SESSION_ID {
            HotSession::new_main(agent_id)
        } else {
            return Err(DomainError::SessionNotFound {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
            });
        };
        let effective_prev = session
            .acp_device
            .as_deref()
            .or(session.target_device.as_deref());
        if effective_prev != normalized.as_deref() {
            session.acp_session_id = None;
            session.acp_host_device = None;
            session.acp_usage = None;
        }
        session.acp_device = normalized;
        session.target_device = None;
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    /// Record which execution host owns the session's current `acp_session_id`.
    pub async fn set_acp_host_device(
        &self,
        agent_id: &str,
        session_id: &str,
        acp_host_device: Option<String>,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        if !path.exists() {
            return Err(DomainError::SessionNotFound {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
            });
        }
        let mut session: HotSession = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        session.acp_host_device = acp_host_device;
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    /// Rewind hot session entries back to `seq <= max_seq`, clearing ACP state so the next
    /// turn cleanly resumes from the rewound point.
    pub async fn rewind_entries_to(
        &self,
        agent_id: &str,
        session_id: &str,
        max_seq: i64,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        if !path.exists() {
            return Err(DomainError::SessionNotFound {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
            });
        }
        let mut session: HotSession = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        session.entries.retain(|e| e.seq <= max_seq);
        if max_seq < session.watermark_seq {
            session.watermark_seq = max_seq.max(0);
            session.summary = None;
        } else if max_seq <= 0 || session.entries.is_empty() {
            session.summary = None;
        }
        session.acp_session_id = None;
        session.acp_usage = None;
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    /// Atomically apply an asynchronous hub compact patch strictly to `seq <= watermark_seq`,
    /// preserving every newer entry appended while compaction was running in parallel.
    pub async fn apply_compact_patch(
        &self,
        agent_id: &str,
        session_id: &str,
        watermark_seq: i64,
        evict_seqs: &[i64],
        fold_seqs: &[i64],
        new_summary: Option<String>,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        if !path.exists() {
            return Err(DomainError::SessionNotFound {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
            });
        }
        let mut session: HotSession = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        let mut remove_set: HashSet<i64> = evict_seqs
            .iter()
            .chain(fold_seqs.iter())
            .copied()
            .filter(|&s| s <= watermark_seq)
            .collect();

        // Bidirectional fixed-point cascade:
        // - Removing an Assistant(tool_calls) removes all paired Tool results (<= watermark_seq);
        // - Removing any Tool result removes its parent Assistant and all sibling Tool results
        //   (<= watermark_seq), so a compact patch never leaves dangling `tool_calls`.
        let mut call_to_assistant: HashMap<&str, i64> = HashMap::new();
        let mut assistant_to_tools: HashMap<i64, Vec<i64>> = HashMap::new();
        for entry in &session.entries {
            if entry.seq > watermark_seq {
                continue;
            }
            if entry.role == MessageRole::Assistant {
                for tc in &entry.tool_calls {
                    call_to_assistant.insert(tc.id.as_str(), entry.seq);
                }
            }
        }
        for entry in &session.entries {
            if entry.seq > watermark_seq || entry.role != MessageRole::Tool {
                continue;
            }
            if let Some(cid) = entry.tool_call_id.as_deref() {
                if let Some(&aseq) = call_to_assistant.get(cid) {
                    assistant_to_tools.entry(aseq).or_default().push(entry.seq);
                }
            }
        }
        loop {
            let mut added = false;
            let snapshot: Vec<i64> = remove_set.iter().copied().collect();
            for seq in snapshot {
                if let Some(tool_seqs) = assistant_to_tools.get(&seq) {
                    for &ts in tool_seqs {
                        if remove_set.insert(ts) {
                            added = true;
                        }
                    }
                }
            }
            for entry in &session.entries {
                if entry.seq <= watermark_seq
                    && entry.role == MessageRole::Tool
                    && remove_set.contains(&entry.seq)
                {
                    if let Some(cid) = entry.tool_call_id.as_deref() {
                        if let Some(&aseq) = call_to_assistant.get(cid) {
                            if remove_set.insert(aseq) {
                                added = true;
                            }
                        }
                    }
                }
            }
            if !added {
                break;
            }
        }

        // Preserve at least one real User message when no summary exists.
        let has_summary_after = new_summary
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            || session
                .summary
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
        if !has_summary_after {
            let surviving_real_user = session
                .entries
                .iter()
                .any(|e| !remove_set.contains(&e.seq) && is_turn_start_user(e));
            if !surviving_real_user {
                if let Some(first_user) = session.entries.iter().find(|e| is_turn_start_user(e)) {
                    remove_set.remove(&first_user.seq);
                }
            }
        }

        session.entries.retain(|e| !remove_set.contains(&e.seq));
        if let Some(summary) = new_summary {
            session.summary = Some(summary);
        }
        if watermark_seq > session.watermark_seq {
            session.watermark_seq = watermark_seq;
        }
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    /// Mark a kept-open non-main hot session as `Closed` without deleting its JSON file.
    pub async fn mark_closed(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        if !path.exists() {
            return Err(DomainError::SessionNotFound {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
            });
        }
        let mut session: HotSession = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        session.status = SessionStatus::Closed;
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    /// Close and remove a non-main hot session file (full history remains in SQLite `chat_history`).
    pub async fn close_and_remove(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<(), DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        if session_id == MAIN_SESSION_ID {
            return Err(DomainError::ProtectedMainSession);
        }
        let lock = self.session_lock(agent_id, session_id);
        {
            let _guard = lock.lock().await;
            let path = self.paths.session_json_path(agent_id, session_id);
            if !path.exists() {
                return Err(DomainError::SessionNotFound {
                    agent_id: agent_id.to_owned(),
                    session_id: session_id.to_owned(),
                });
            }
            std::fs::remove_file(&path)?;
        }
        // Evict the per-session lock entry once no other caller holds a reference to prevent unbounded growth.
        {
            let mut map = self.locks.lock().expect("session lock map poisoned");
            let key = (agent_id.to_owned(), session_id.to_owned());
            if let Some(existing) = map.get(&key) {
                if Arc::ptr_eq(existing, &lock) && Arc::strong_count(&lock) == 2 {
                    map.remove(&key);
                }
            }
        }
        Ok(())
    }

    /// Clean up orphaned temporary `compact-*.json` (and legacy `surgery-*.json`) hot session files
    /// left behind by a previous crash/restart. Full transcripts remain permanently archived in SQLite `chat_history`.
    pub async fn cleanup_orphan_compact_sessions(&self, agent_id: &str) -> Result<usize, DomainError> {
        validate_id(agent_id)?;
        let dir = self.paths.agent_sessions_dir(agent_id);
        if !dir.exists() {
            return Ok(0);
        }
        let mut stale_ids = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if stem.starts_with("compact-") || stem.starts_with("surgery-") {
                    stale_ids.push(stem.to_owned());
                }
            }
        }
        let mut removed = 0usize;
        for sid in stale_ids {
            if self.close_and_remove(agent_id, &sid).await.is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Clean up (or mark closed if `keep_open`) orphaned active `fork-*.json` hot session files
    /// left behind after an abrupt restart. Full transcripts stay archived in SQLite `chat_history`.
    pub async fn cleanup_orphan_fork_sessions(
        &self,
        agent_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        validate_id(agent_id)?;
        let dir = self.paths.agent_sessions_dir(agent_id);
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut stale = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if !stem.starts_with("fork-") {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(session) = serde_json::from_str::<HotSession>(&raw) {
                    if session.kind == SessionKind::Fork && session.status == SessionStatus::Active
                    {
                        stale.push((stem.to_owned(), session.keep_open));
                    }
                }
            }
        }
        let mut recovered = Vec::new();
        for (sid, keep_open) in stale {
            if keep_open {
                if self.mark_closed(agent_id, &sid).await.is_ok() {
                    recovered.push(sid);
                }
            } else if self.close_and_remove(agent_id, &sid).await.is_ok() {
                recovered.push(sid);
            }
        }
        Ok(recovered)
    }

    /// Clean up orphaned ephemeral `bg-*.json` background session files left behind after a restart.
    /// Full transcripts remain permanently archived in SQLite `chat_history`.
    pub async fn cleanup_orphan_background_sessions(
        &self,
        agent_id: &str,
    ) -> Result<usize, DomainError> {
        validate_id(agent_id)?;
        let dir = self.paths.agent_sessions_dir(agent_id);
        if !dir.exists() {
            return Ok(0);
        }
        let mut stale_ids = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if stem.starts_with("bg-") {
                    stale_ids.push(stem.to_owned());
                }
            }
        }
        let mut removed = 0usize;
        for sid in stale_ids {
            if self.close_and_remove(agent_id, &sid).await.is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Reclaim idle per-session mutex handles for closed/removed non-main sessions or deleted
    /// agents so long-running daemons maintain flat heap usage.
    pub fn sweep_unused_locks(&self) -> usize {
        let mut map = self.locks.lock().expect("session lock map poisoned");
        let before = map.len();
        map.retain(|(agent_id, session_id), lock| {
            if Arc::strong_count(lock) > 1 {
                return true;
            }
            if session_id == MAIN_SESSION_ID {
                return self.paths.agent_dir(agent_id).exists();
            }
            self.paths.session_json_path(agent_id, session_id).exists()
        });
        before.saturating_sub(map.len())
    }

    pub fn list(&self, agent_id: &str) -> Result<Vec<SessionSummary>, DomainError> {
        validate_id(agent_id)?;
        let dir = self.paths.agent_sessions_dir(agent_id);
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(session) = serde_json::from_str::<HotSession>(&raw) {
                    out.push(session.summary_view());
                }
            }
        }
        out.sort_by(|a, b| {
            (b.id == MAIN_SESSION_ID)
                .cmp(&(a.id == MAIN_SESSION_ID))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    fn mk_entry(seq: i64, content: &str) -> SessionEntry {
        SessionEntry {
            seq,
            role: MessageRole::User,
            content: content.to_owned(),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        }
    }

    #[tokio::test]
    async fn compact_patch_only_touches_entries_at_or_before_watermark() {
        let dir = tempdir().unwrap();
        let store = SessionStore::new(DataPaths::from_data_dir(dir.path()));
        store.load_or_create_main("intelligence-hub").await.unwrap();
        store
            .append_entries(
                "intelligence-hub",
                MAIN_SESSION_ID,
                vec![
                    mk_entry(1, "dead branch"),
                    mk_entry(2, "useful context"),
                    mk_entry(3, "new message after watermark"),
                ],
            )
            .await
            .unwrap();

        let patched = store
            .apply_compact_patch(
                "intelligence-hub",
                MAIN_SESSION_ID,
                2,
                &[1, 3], // seq 3 exceeds watermark=2 and MUST NOT be evicted
                &[2],
                Some("Condensed summary of seq 2".into()),
            )
            .await
            .unwrap();

        assert_eq!(patched.watermark_seq, 2);
        assert_eq!(patched.summary.as_deref(), Some("Condensed summary of seq 2"));
        assert_eq!(patched.entries.len(), 1);
        assert_eq!(patched.entries[0].seq, 3);
    }

    #[test]
    fn watermark_aligns_on_user_turn_boundary_without_splitting_tool_chains() {
        let mut s = HotSession::new_main("intelligence-hub");
        let entry = |seq: i64, role: MessageRole| SessionEntry {
            seq,
            role,
            content: format!("msg-{seq}"),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        };
        // Turn 1: [1(U), 2(A)], Turn 2: [3(U), 4(A+tools), 5(T), 6(T), 7(A)]
        s.entries = vec![
            entry(1, MessageRole::User),
            entry(2, MessageRole::Assistant),
            entry(3, MessageRole::User),
            entry(4, MessageRole::Assistant),
            entry(5, MessageRole::Tool),
            entry(6, MessageRole::Tool),
            entry(7, MessageRole::Assistant),
        ];
        // Even with keep_recent=2 (raw cutoff idx=5 at Tool seq=6), watermark walks back to Turn 1 end (seq=2)!
        assert_eq!(s.compute_compact_watermark(2, 2), Some(2));
    }

    #[tokio::test]
    async fn session_hardening_covers_dangling_calls_cascade_marathon_and_rewind() {
        let dir = tempdir().unwrap();
        let store = SessionStore::new(DataPaths::from_data_dir(dir.path()));
        store.load_or_create_main("intelligence-hub").await.unwrap();

        let tc = |id: &str| ToolCall {
            id: id.into(),
            name: "read".into(),
            arguments: serde_json::json!({"path": "a.rs"}),
        };
        let mk_role = |seq: i64, role: MessageRole, content: &str, tcs: Vec<ToolCall>, cid: Option<&str>| SessionEntry {
            seq,
            role,
            content: content.to_owned(),
            thinking: None,
            images: Vec::new(),
            tool_calls: tcs,
            tool_call_id: cid.map(ToOwned::to_owned),
            tool_name: cid.map(|_| "read".to_owned()),
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        };

        // Single-turn marathon with pair (2->3), pair (4->5), and dangling trailing call c3 at seq 6.
        let s = store
            .append_entries(
                "intelligence-hub",
                MAIN_SESSION_ID,
                vec![
                    mk_role(1, MessageRole::User, "marathon goal", vec![], None),
                    mk_role(2, MessageRole::Assistant, "", vec![tc("c1")], None),
                    mk_role(3, MessageRole::Tool, "out1", vec![], Some("c1")),
                    mk_role(4, MessageRole::Assistant, "", vec![tc("c2")], None),
                    mk_role(5, MessageRole::Tool, "out2", vec![], Some("c2")),
                    mk_role(6, MessageRole::Assistant, "", vec![tc("c3")], None),
                ],
            )
            .await
            .unwrap();

        let dangling = s.dangling_tail_tool_calls();
        assert_eq!(dangling.len(), 1);
        assert_eq!(dangling[0].id, "c3");

        // Marathon watermark falls back to assistant round boundary (before seq=4 => seq=3).
        assert_eq!(s.compute_compact_watermark(2, 2), Some(3));

        // Removing only Tool seq=3 MUST bidirectional-cascade and also remove parent Assistant seq=2,
        // while keeping User seq=1 alive since no summary exists.
        let patched = store
            .apply_compact_patch("intelligence-hub", MAIN_SESSION_ID, 3, &[1, 3], &[], None)
            .await
            .unwrap();
        let seqs: Vec<i64> = patched.entries.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 4, 5, 6]);

        // Set summary & higher watermark, then rewind to seq=4 => clears summary and syncs watermark.
        let _ = store
            .apply_compact_patch(
                "intelligence-hub",
                MAIN_SESSION_ID,
                5,
                &[],
                &[],
                Some("stale summary".into()),
            )
            .await
            .unwrap();
        let rewound = store
            .rewind_entries_to("intelligence-hub", MAIN_SESSION_ID, 4)
            .await
            .unwrap();
        assert_eq!(rewound.watermark_seq, 4);
        assert!(rewound.summary.is_none());
    }

    #[test]
    fn session_estimated_tokens_counts_images_and_preserves_text_estimate() {
        let mut s = HotSession::new_main("coder");
        s.summary = Some("s".repeat(30)); // 10 tokens
        s.entries.push(SessionEntry {
            seq: 1,
            role: MessageRole::User,
            content: "a".repeat(300), // 100 tokens
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        });
        assert_eq!(s.estimated_tokens(), 110);

        s.entries[0].images.push(ImageAttachment {
            mime_type: "image/png".into(),
            data_base64: "AAAA".into(),
        });
        assert_eq!(s.estimated_tokens(), 1110);

        s.entries.push(SessionEntry {
            seq: 2,
            role: MessageRole::Assistant,
            content: String::new(),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: vec![serde_json::json!({"type": "reasoning", "text": "r".repeat(270)})],
            created_at: Utc::now(),
        });
        assert!(s.estimated_tokens() > 1190);
    }
}
