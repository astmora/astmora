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
pub const EVOLVE_SESSION_PREFIX: &str = "evolve-";
pub const BRAIN_OPS_SESSION_ID: &str = "brain-ops";
pub const HUB_MIND_SESSION_IDS: [&str; 1] = [BRAIN_OPS_SESSION_ID];
pub const RETIRED_HUB_MIND_SESSION_IDS: [&str; 7] = [
    "mind-tactical",
    "mind-ops",
    "mind-strategy",
    "brain-research",
    "brain-dispatch",
    "brain-action",
    "brain-forge",
];

/// Permanent single-responsibility execution brain role under the Intelligence Hub (`brain-ops`).
/// All interactive execution roles now run as memory-shared context-forked branches (`HubForkRole`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HubBrainRole {
    Ops,
}

impl HubBrainRole {
    pub fn from_session_id(session_id: &str) -> Option<Self> {
        match session_id.trim() {
            BRAIN_OPS_SESSION_ID => Some(Self::Ops),
            _ => None,
        }
    }

    pub const fn session_id(self) -> &'static str {
        match self {
            Self::Ops => BRAIN_OPS_SESSION_ID,
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Ops => "后台记录",
        }
    }

    pub const fn role_goal(self) -> &'static str {
        match self {
            Self::Ops => "持续在线，所有设备与窗口共享记忆",
        }
    }
}

/// Dynamic memory-shared execution roles for Context Fork branches launched by `intelligence-hub`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HubForkRole {
    Research,
    Action,
    Forge,
    General,
}

impl HubForkRole {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "research" | "read" | "investigate" => Some(Self::Research),
            "action" | "exec" | "act" => Some(Self::Action),
            "forge" | "build" | "capability" => Some(Self::Forge),
            "general" | "default" => Some(Self::General),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Research => "research",
            Self::Action => "action",
            Self::Forge => "forge",
            Self::General => "general",
        }
    }

    pub fn capability_tag(self) -> String {
        format!("role:{}", self.as_str())
    }

    pub fn encode_capability(self, plugin_cap: Option<&str>) -> String {
        match plugin_cap.map(str::trim).filter(|s| !s.is_empty()) {
            Some(cap) if !cap.starts_with("role:") => format!("role:{}+{cap}", self.as_str()),
            _ => self.capability_tag(),
        }
    }

    pub fn from_capability(cap: Option<&str>) -> Option<Self> {
        let raw = cap?.trim();
        let rest = raw.strip_prefix("role:")?;
        let role = rest.split('+').next()?.trim();
        Self::parse(role)
    }

    pub fn plugin_capability(cap: Option<&str>) -> Option<&str> {
        let raw = cap?.trim();
        if raw.is_empty() {
            return None;
        }
        if let Some(rest) = raw.strip_prefix("role:") {
            return rest
                .split_once('+')
                .map(|(_, pack)| pack.trim())
                .filter(|s| !s.is_empty());
        }
        Some(raw)
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Research => "情报调研",
            Self::Action => "事务行动",
            Self::Forge => "能力锻造",
            Self::General => "并行任务",
        }
    }

    pub const fn default_timeout_secs(self) -> u64 {
        match self {
            Self::Research => 240,
            Self::Forge => 300,
            Self::Action | Self::General => 480,
        }
    }

    /// True when this fork role is forbidden from directly mutating workspace files or running
    /// mutating shell commands (`Research` and `Forge`). Note that `Forge` still mutates capability
    /// packs and expert blueprints through structured forging tools — use `is_strictly_read_only()`
    /// when checking whether the role has zero side-effect tools.
    pub const fn denies_workspace_fs_write(self) -> bool {
        matches!(self, Self::Research | Self::Forge)
    }

    /// True only when this fork role has strictly read-only inspection tools (`Research`).
    pub const fn is_strictly_read_only(self) -> bool {
        matches!(self, Self::Research)
    }

    /// Back-compat alias for `denies_workspace_fs_write()`.
    pub const fn is_read_only(self) -> bool {
        self.denies_workspace_fs_write()
    }
}

pub const LIVE_BRANCH_PREFIX: &str = "bg-live-";

pub fn is_hub_mind_session_id(session_id: &str) -> bool {
    HubBrainRole::from_session_id(session_id).is_some()
}

/// Ephemeral concurrent live branches auto-forked from any agent's Single True Brain (`brain-ops`)
/// when multiple windows/devices message that agent simultaneously. They inherit the agent's
/// exact tool surface, constitution, and sanitized history, run lock-free in parallel, and
/// auto-Squash-Merge their exchange back into `brain-ops`.
pub fn is_live_branch_session_id(session_id: &str) -> bool {
    session_id.trim().starts_with(LIVE_BRANCH_PREFIX)
}

/// One-shot ephemeral cross-device Q&A sessions minted by the mesh `rpc_ask_agent`
/// handler (`mesh-ask-` prefix + sanitized chain-id fragment).
pub fn is_mesh_ask_session_id(session_id: &str) -> bool {
    session_id.trim().starts_with("mesh-ask-")
}

/// Single source of truth for identifying system introspection & maintenance sessions
/// (fixed/retired hub brains, `mind-*`, `bg-*`, `compact-*`, `evolve-*`, and Triad windows).
/// Intentionally keeps `fork-*` outside this set so business/specialist work forks remain visible
/// to friction monitors.
pub fn is_hub_introspection_session_id(session_id: &str) -> bool {
    let s = session_id.trim();
    is_hub_mind_session_id(s)
        || RETIRED_HUB_MIND_SESSION_IDS.contains(&s)
        || s.starts_with("brain-")
        || s.starts_with("mind-")
        || s.starts_with("bg-")
        || s.starts_with("compact-")
        || s.starts_with(EVOLVE_SESSION_PREFIX)
        || is_triad_session_id(s)
}

/// Broader internal-noise session predicate used by 0-Token homeostasis windows:
/// matches every `is_hub_introspection_session_id` plus `fork-*` sub-sessions.
pub fn is_internal_background_session_id(session_id: &str) -> bool {
    let s = session_id.trim();
    is_hub_introspection_session_id(s) || s.starts_with("fork-")
}

/// SQL predicate fragment excluding hub introspection & Triad maintenance sessions (`session_id` column).
pub const SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS: &str = "\
    session_id NOT LIKE 'brain-%' \
    AND session_id NOT LIKE 'mind-%' \
    AND session_id NOT LIKE 'bg-%' \
    AND session_id NOT LIKE 'compact-%' \
    AND session_id NOT LIKE 'evolve-%' \
    AND session_id NOT IN ('review', 'guardian', 'builder', 'coach')";

/// SQL predicate fragment excluding all internal background sessions (including `fork-%`).
pub const SQL_EXCLUDE_INTERNAL_BACKGROUND_SESSIONS: &str = "\
    session_id NOT LIKE 'brain-%' \
    AND session_id NOT LIKE 'mind-%' \
    AND session_id NOT LIKE 'bg-%' \
    AND session_id NOT LIKE 'compact-%' \
    AND session_id NOT LIKE 'evolve-%' \
    AND session_id NOT LIKE 'fork-%' \
    AND session_id NOT IN ('review', 'guardian', 'builder', 'coach')";

pub fn hub_mind_short_label(session_id: &str) -> &'static str {
    HubBrainRole::from_session_id(session_id)
        .map(HubBrainRole::short_label)
        .unwrap_or("后台记录")
}

pub fn hub_mind_role_goal(session_id: &str) -> &'static str {
    HubBrainRole::from_session_id(session_id)
        .map(HubBrainRole::role_goal)
        .unwrap_or("持续在线，所有设备与窗口共享记忆")
}

/// Matches legacy Triad session IDs (`review`/`guardian`/`builder`/`coach`/`evolve-*`)
/// retained strictly to exclude historical rows from telemetry, archiving, and hooks.
pub fn is_triad_session_id(session_id: &str) -> bool {
    matches!(
        session_id,
        REVIEW_SESSION_ID | GUARDIAN_SESSION_ID | BUILDER_SESSION_ID | COACH_SESSION_ID
    ) || session_id
        .strip_prefix(EVOLVE_SESSION_PREFIX)
        .is_some_and(|rest| !rest.trim().is_empty())
}

const SYSTEM_TITLE_SKIP_PREFIXES: &[&str] = &[
    "[Delegation Completed]",
    "[Background Fork Completed]",
    "[Scheduled ",
    "[定时任务]",
    "[System ",
    "[Soul Takeover ",
    "[Attention Gate]",
    "[Triad ",
];

/// Derive a clean single-line session title from an arbitrary user prompt.
pub fn derive_session_title_from_text(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if SYSTEM_TITLE_SKIP_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
    {
        return None;
    }
    let mut collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    loop {
        let stripped = collapsed
            .strip_prefix("## ")
            .or_else(|| collapsed.strip_prefix("# "))
            .or_else(|| collapsed.strip_prefix("> "))
            .or_else(|| collapsed.strip_prefix("- "))
            .or_else(|| collapsed.strip_prefix("* "));
        match stripped {
            Some(rest) => collapsed = rest.trim_start().to_owned(),
            None => break,
        }
    }
    let clean = collapsed.trim();
    if clean.is_empty() {
        return None;
    }
    let mut chars = clean.chars();
    let head: String = chars.by_ref().take(32).collect();
    if chars.next().is_some() {
        Some(format!("{head}…"))
    } else {
        Some(head)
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
    /// Terminal for migrated-away conversations: business has moved to a successor session.
    /// Patrol/auto-compact/issue-dispatch must never schedule work on a retired session
    /// (unlike `Closed`, it is not warm-reusable and will not be reopened by issue routing).
    Retired,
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
    /// Optional window-scoped API model override (`None` = inherit agent default / triad config).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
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
    /// `SessionEntry::seq` values appended out-of-band (e.g. proactive companion messages,
    /// non-turn schedule wakes, or deferred fork callbacks) while an external `acp_session_id`
    /// was active and therefore not yet observed by that live ACP session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acp_pending_sync_seqs: Vec<i64>,
    /// Short SHA-256 fingerprint of the latest live `(agent.name, GUIDE.md, Hub constitution)`
    /// already synchronized into `acp_session_id`. When the hash changes (or is `None` on a legacy
    /// resumed ACP session), `run_acp_session_turn` hot-injects `<system-guide-sync>` once so
    /// already-open ACP sessions stay 100% equivalent to API turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_synced_guide_hash: Option<String>,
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
    /// e.g. `"product-experience"`, `"incident-diagnostician"`, or `"session-compact"`.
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
    pub model: Option<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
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
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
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

    pub fn new_hub_mind(agent_id: impl Into<String>, session_id: &str) -> Self {
        let now = Utc::now();
        let canonical = HubBrainRole::from_session_id(session_id)
            .map(HubBrainRole::session_id)
            .unwrap_or_else(|| session_id.trim());
        Self {
            id: canonical.to_owned(),
            agent_id: agent_id.into(),
            kind: SessionKind::Background,
            engine: SessionEngine::Api,
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: None,
            goal: Some(hub_mind_role_goal(canonical).to_owned()),
            cwd: None,
            capability: Some("hub_mind".to_owned()),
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

    /// Ephemeral same-account mesh Q&A session (`mesh-ask-*`): Background-kind so it
    /// stays out of chat-facing session lists, marked `background` for lifecycle
    /// cleanup (no historical transcript is meant to persist).
    pub fn new_mesh_ask(agent_id: impl Into<String>, session_id: &str) -> Self {
        let now = Utc::now();
        Self {
            id: session_id.trim().to_owned(),
            agent_id: agent_id.into(),
            kind: SessionKind::Background,
            engine: SessionEngine::Api,
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: None,
            goal: None,
            cwd: None,
            capability: None,
            background: true,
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

    /// Resolve the active execution engine for this session (falling back to the agent's default
    /// engine on `Main` sessions when the session itself hasn't pinned a specific engine).
    pub fn effective_engine(&self, agent_default_engine: &SessionEngine) -> SessionEngine {
        match &self.engine {
            SessionEngine::Acp { agent_id } => SessionEngine::Acp {
                agent_id: agent_id.clone(),
            },
            SessionEngine::Api if self.kind == SessionKind::Main && self.id == MAIN_SESSION_ID => {
                agent_default_engine.clone()
            }
            SessionEngine::Api => SessionEngine::Api,
        }
    }

    pub fn summary_view(&self) -> SessionSummary {
        let title = self
            .goal
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                if self.id != MAIN_SESSION_ID
                    && !is_triad_session_id(&self.id)
                    && !is_hub_mind_session_id(&self.id)
                {
                    self.entries
                        .iter()
                        .filter(|e| e.role == MessageRole::User)
                        .find_map(|e| derive_session_title_from_text(&e.content))
                } else {
                    None
                }
            });
        SessionSummary {
            id: self.id.clone(),
            agent_id: self.agent_id.clone(),
            kind: self.kind,
            engine: self.engine.clone(),
            model: self.model.clone(),
            target_device: self.target_device.clone(),
            acp_device: self.acp_device.clone(),
            acp_session_id: self.acp_session_id.clone(),
            acp_mode: self.acp_mode.clone(),
            acp_model: self.acp_model.clone(),
            acp_usage: self.acp_usage.clone(),
            parent_session_id: self.parent_session_id.clone(),
            title,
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
                let raw_output_chars = if e.content.is_empty()
                    && e.tool_calls.is_empty()
                    && !e.responses_output.is_empty()
                {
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
            || entry
                .content
                .starts_with("[Attached image(s) from file_read:"))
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

    pub async fn load_or_create_hub_mind(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        if !is_hub_mind_session_id(session_id) {
            return Err(DomainError::InvalidInput(format!(
                "invalid hub mind session id '{session_id}'"
            )));
        }
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        if path.exists() {
            let raw = std::fs::read_to_string(&path)?;
            if raw.trim().is_empty() {
                // Auto-heal 0-byte corrupted hub mind session file instead of crashing forever.
                let bak = path.with_extension(format!(
                    "json.corrupt-{}",
                    Utc::now().format("%Y%m%d%H%M%S")
                ));
                let _ = std::fs::copy(&path, &bak);
                let session = HotSession::new_hub_mind(agent_id, session_id);
                atomic_write_json(&path, &session)?;
                return Ok(session);
            }
            let mut session: HotSession = serde_json::from_str(&raw)?;
            let mut migrated = false;
            if session.parent_session_id.is_some() {
                session.parent_session_id = None;
                migrated = true;
            }
            if session
                .goal
                .as_deref()
                .is_some_and(|g| g.starts_with("运维进化脑"))
            {
                session.goal = Some(hub_mind_role_goal(&session.id).to_owned());
                migrated = true;
            }
            if migrated {
                atomic_write_json(&path, &session)?;
            }
            return Ok(session);
        }
        let session = HotSession::new_hub_mind(agent_id, session_id);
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

    /// One-shot ephemeral sessions (`mesh-ask-*`) created on demand for synchronous
    /// cross-device Q&A: first access materializes the session file, later accesses
    /// load it. Restricted to the `mesh-ask-` prefix so long-lived user/business
    /// sessions never silently auto-spawn from a stray id.
    pub async fn get_or_create_mesh_ask(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        if !is_mesh_ask_session_id(session_id) {
            return Err(DomainError::InvalidInput(format!(
                "get_or_create_mesh_ask only accepts `mesh-ask-*` session ids, got `{session_id}`"
            )));
        }
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        if path.exists() {
            let raw = std::fs::read_to_string(&path)?;
            return Ok(serde_json::from_str(&raw)?);
        }
        let session = HotSession::new_mesh_ask(agent_id, session_id);
        atomic_write_json(&path, &session)?;
        Ok(session)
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
        self.append_entries_internal(agent_id, session_id, new_entries, false)
            .await
    }

    /// Append out-of-band entries (e.g. proactive companion messages, non-turn schedule wakes,
    /// or deferred fork callbacks) that bypassed the active ACP loop. When an `acp_session_id`
    /// is live, their `seq` values are queued in `acp_pending_sync_seqs` so the next resumed
    /// ACP turn includes them as immediate prior context.
    pub async fn append_out_of_band_entries(
        &self,
        agent_id: &str,
        session_id: &str,
        new_entries: Vec<SessionEntry>,
    ) -> Result<HotSession, DomainError> {
        self.append_entries_internal(agent_id, session_id, new_entries, true)
            .await
    }

    async fn append_entries_internal(
        &self,
        agent_id: &str,
        session_id: &str,
        new_entries: Vec<SessionEntry>,
        mark_acp_pending: bool,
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
        if mark_acp_pending && session.acp_session_id.is_some() {
            for entry in &new_entries {
                if !session.acp_pending_sync_seqs.contains(&entry.seq) {
                    session.acp_pending_sync_seqs.push(entry.seq);
                }
            }
            session.acp_pending_sync_seqs.sort_unstable();
        }
        session.entries.extend(new_entries);
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    /// Clear delivered out-of-band sequence markers after a resumed ACP turn succeeds,
    /// preserving any newer out-of-band sequences appended concurrently mid-turn.
    pub async fn clear_acp_pending_sync_seqs(
        &self,
        agent_id: &str,
        session_id: &str,
        delivered_seqs: &[i64],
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
        if delivered_seqs.is_empty() || session.acp_pending_sync_seqs.is_empty() {
            return Ok(session);
        }
        let before = session.acp_pending_sync_seqs.len();
        session
            .acp_pending_sync_seqs
            .retain(|seq| !delivered_seqs.contains(seq));
        if session.acp_pending_sync_seqs.len() != before {
            session.updated_at = Utc::now();
            atomic_write_json(&path, &session)?;
        }
        Ok(session)
    }

    /// Persist the latest `GUIDE.md` / persona / constitution hash already synchronized into the
    /// live ACP session so subsequent turns skip redundant sync unless a file changes.
    pub async fn set_acp_synced_guide_hash(
        &self,
        agent_id: &str,
        session_id: &str,
        hash: Option<String>,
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
        if session.acp_synced_guide_hash != hash {
            session.acp_synced_guide_hash = hash;
            session.updated_at = Utc::now();
            atomic_write_json(&path, &session)?;
        }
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
        if session.acp_session_id.is_none() {
            session.acp_pending_sync_seqs.clear();
            session.acp_synced_guide_hash = None;
        }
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

    /// Bind or clear a window-scoped API model override (`None` = inherit agent default).
    pub async fn set_model(
        &self,
        agent_id: &str,
        session_id: &str,
        model: Option<String>,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let normalized = model
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"));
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
        if session.model != normalized {
            session.model = normalized;
            session.updated_at = Utc::now();
            atomic_write_json(&path, &session)?;
        }
        Ok(session)
    }

    /// Trim older entries from a persistent hot window on a clean `MessageRole::User` turn
    /// boundary, keeping at most `max_entries` entries (or retaining the full final turn if it
    /// alone exceeds `max_entries`). Leaves SQLite `ArchiveStore` history completely intact.
    pub async fn trim_entries_on_user_boundary(
        &self,
        agent_id: &str,
        session_id: &str,
        max_entries: usize,
    ) -> Result<usize, DomainError> {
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
        if max_entries == 0 {
            let removed = session.entries.len();
            if removed > 0 || !session.acp_pending_sync_seqs.is_empty() {
                session.entries.clear();
                session.acp_pending_sync_seqs.clear();
                session.updated_at = Utc::now();
                atomic_write_json(&path, &session)?;
            }
            return Ok(removed);
        }
        if session.entries.len() <= max_entries {
            return Ok(0);
        }
        let target_start = session.entries.len().saturating_sub(max_entries);
        let cut = session.entries[target_start..]
            .iter()
            .position(is_turn_start_user)
            .map(|offset| target_start + offset)
            .or_else(|| {
                session.entries[..target_start]
                    .iter()
                    .rposition(is_turn_start_user)
            })
            .unwrap_or(0);
        if cut == 0 {
            return Ok(0);
        }
        session.entries.drain(0..cut);
        session
            .acp_pending_sync_seqs
            .retain(|seq| session.entries.iter().any(|e| e.seq == *seq));
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(cut)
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
            session.acp_pending_sync_seqs.clear();
            session.acp_synced_guide_hash = None;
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
            session.acp_pending_sync_seqs.clear();
            session.acp_synced_guide_hash = None;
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
        session.acp_pending_sync_seqs.clear();
        session.acp_synced_guide_hash = None;
        session.acp_usage = None;
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    /// Replace hot session entries and rolling summary when branching or switching branches in the
    /// non-destructive Session Tree (`/tree`), resetting ACP cursor state cleanly.
    pub async fn replace_entries_and_summary(
        &self,
        agent_id: &str,
        session_id: &str,
        entries: Vec<SessionEntry>,
        summary: Option<String>,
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
        let max_seq = entries.iter().map(|e| e.seq).max().unwrap_or(0);
        session.entries = entries;
        session.summary = summary;
        if max_seq < session.watermark_seq {
            session.watermark_seq = max_seq.max(0);
        }
        session.acp_session_id = None;
        session.acp_pending_sync_seqs.clear();
        session.acp_synced_guide_hash = None;
        session.acp_usage = None;
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    /// Remove specific entries by `seq` from a hot session (and `acp_pending_sync_seqs`)
    /// without resetting the live ACP session state. Used when rolling back an unanswered
    /// system-injected prompt (e.g. a timed-out main-event digest) prior to retry.
    pub async fn remove_entries_by_seq(
        &self,
        agent_id: &str,
        session_id: &str,
        seqs: &[i64],
    ) -> Result<usize, DomainError> {
        if seqs.is_empty() {
            return Ok(0);
        }
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;
        let path = self.paths.session_json_path(agent_id, session_id);
        if !path.exists() {
            return Ok(0);
        }
        let mut session: HotSession = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        let before = session.entries.len();
        session.entries.retain(|e| !seqs.contains(&e.seq));
        let removed = before.saturating_sub(session.entries.len());
        let pending_before = session.acp_pending_sync_seqs.len();
        session
            .acp_pending_sync_seqs
            .retain(|seq| !seqs.contains(seq));
        if removed > 0 || session.acp_pending_sync_seqs.len() != pending_before {
            session.updated_at = Utc::now();
            atomic_write_json(&path, &session)?;
        }
        Ok(removed)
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
        let has_summary_after = new_summary.as_deref().is_some_and(|s| !s.trim().is_empty())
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
        session
            .acp_pending_sync_seqs
            .retain(|seq| !remove_set.contains(seq));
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

    /// Reopen a closed/archived session (or refresh an active one) and optionally update its `goal`
    /// when reusing a warm window for a related follow-up task.
    pub async fn reopen_and_update_goal(
        &self,
        agent_id: &str,
        session_id: &str,
        new_goal: Option<&str>,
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
        session.status = SessionStatus::Active;
        if let Some(goal) = new_goal.map(str::trim).filter(|g| !g.is_empty()) {
            session.goal = Some(goal.to_owned());
        }
        session.updated_at = Utc::now();
        atomic_write_json(&path, &session)?;
        Ok(session)
    }

    /// Populate `session.goal` only when it is currently empty/blank.
    pub async fn set_goal_if_empty(
        &self,
        agent_id: &str,
        session_id: &str,
        goal: &str,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        let clean = goal.trim();
        if clean.is_empty() {
            return self.get(agent_id, session_id).await;
        }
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
        if session.goal.as_deref().map(str::trim).unwrap_or("").is_empty() {
            session.goal = Some(clean.to_owned());
            session.updated_at = Utc::now();
            atomic_write_json(&path, &session)?;
        }
        Ok(session)
    }

    /// Mark a kept-open non-main hot session as `Retired` (business migrated elsewhere).
    /// Unlike `Closed`, a retired session is terminal for scheduling: patrol/auto-compact and
    /// issue-window reuse must skip it. Idempotent for already-retired sessions.
    pub async fn mark_retired(
        &self,
        agent_id: &str,
        session_id: &str,
        note: Option<&str>,
    ) -> Result<HotSession, DomainError> {
        validate_id(agent_id)?;
        validate_id(session_id)?;
        if session_id == MAIN_SESSION_ID || is_hub_mind_session_id(session_id) {
            return Err(DomainError::ProtectedMainSession);
        }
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
        if session.status == SessionStatus::Retired && note.is_none() {
            return Ok(session);
        }
        session.status = SessionStatus::Retired;
        if let Some(text) = note.map(str::trim).filter(|t| !t.is_empty()) {
            session.goal = Some(format!("{}{}", session.goal.as_deref().unwrap_or(""), text));
        }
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
        if session_id == MAIN_SESSION_ID || is_hub_mind_session_id(session_id) {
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
    pub async fn cleanup_orphan_compact_sessions(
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

    /// Prune aged closed ephemeral `fork-*.json` hot files older than `retention_hours` while
    /// preserving active forks, fresh reusable forks, main/chat/brain sessions, and full SQLite
    /// `chat_history` records.
    pub async fn prune_aged_closed_fork_sessions(
        &self,
        agent_id: &str,
        retention_hours: i64,
        max_remove: usize,
    ) -> Result<usize, DomainError> {
        validate_id(agent_id)?;
        if retention_hours <= 0 || max_remove == 0 {
            return Ok(0);
        }
        let dir = self.paths.agent_sessions_dir(agent_id);
        if !dir.exists() {
            return Ok(0);
        }
        let cutoff = Utc::now() - chrono::Duration::hours(retention_hours);
        let mut expired: Vec<(DateTime<Utc>, String)> = Vec::new();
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
                    if session.kind == SessionKind::Fork
                        && session.status == SessionStatus::Closed
                        && session.updated_at < cutoff
                    {
                        expired.push((session.updated_at, stem.to_owned()));
                    }
                }
            }
        }
        expired.sort_by_key(|(ts, _)| *ts);
        let mut removed = 0usize;
        for (_, sid) in expired.into_iter().take(max_remove) {
            if self.close_and_remove(agent_id, &sid).await.is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Clean up orphaned ephemeral `bg-*.json` and `job-*.json` background session files left
    /// behind after a restart or completed autonomy job. Full transcripts remain permanently
    /// archived in SQLite `chat_history`.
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
                if stem.starts_with("bg-") || stem.starts_with("job-") {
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
        assert_eq!(
            patched.summary.as_deref(),
            Some("Condensed summary of seq 2")
        );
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
        let mk_role =
            |seq: i64, role: MessageRole, content: &str, tcs: Vec<ToolCall>, cid: Option<&str>| {
                SessionEntry {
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
                }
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
            responses_output: vec![
                serde_json::json!({"type": "reasoning", "text": "r".repeat(270)}),
            ],
            created_at: Utc::now(),
        });
        assert!(s.estimated_tokens() > 1190);
    }

    #[test]
    fn legacy_triad_session_ids_remain_excluded_from_introspection() {
        assert!(is_triad_session_id("review"));
        assert!(is_triad_session_id("guardian"));
        assert!(is_triad_session_id("builder"));
        assert!(is_triad_session_id("evolve-intelligence-hub"));
        assert!(!is_triad_session_id("main"));
    }

    #[tokio::test]
    async fn trim_entries_on_user_boundary_preserves_complete_turns_and_tool_chains() {
        let dir = tempdir().unwrap();
        let store = SessionStore::new(DataPaths::from_data_dir(dir.path()));
        store
            .load_or_create_hub_mind("intelligence-hub", BRAIN_OPS_SESSION_ID)
            .await
            .unwrap();

        let mk_role_entry = |seq: i64, role: MessageRole, tool_calls: Vec<ToolCall>, call_id: Option<&str>| SessionEntry {
            seq,
            role,
            content: format!("entry-{seq}"),
            thinking: None,
            images: Vec::new(),
            tool_calls,
            tool_call_id: call_id.map(ToOwned::to_owned),
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        };
        let tc1 = ToolCall {
            id: "call_1".into(),
            name: "hub_overview".into(),
            arguments: Value::Null,
        };
        let tc2 = ToolCall {
            id: "call_2".into(),
            name: "hub_manage_tasks".into(),
            arguments: Value::Null,
        };

        // Turn 1: seq 1(U) 2(A+tc) 3(T) 4(A)
        // Turn 2: seq 5(U) 6(A+tc) 7(T) 8(A)
        // Turn 3: seq 9(U) 10(A)
        store
            .append_entries(
                "intelligence-hub",
                BRAIN_OPS_SESSION_ID,
                vec![
                    mk_role_entry(1, MessageRole::User, vec![], None),
                    mk_role_entry(2, MessageRole::Assistant, vec![tc1], None),
                    mk_role_entry(3, MessageRole::Tool, vec![], Some("call_1")),
                    mk_role_entry(4, MessageRole::Assistant, vec![], None),
                    mk_role_entry(5, MessageRole::User, vec![], None),
                    mk_role_entry(6, MessageRole::Assistant, vec![tc2.clone()], None),
                    mk_role_entry(7, MessageRole::Tool, vec![], Some("call_2")),
                    mk_role_entry(8, MessageRole::Assistant, vec![], None),
                    mk_role_entry(9, MessageRole::User, vec![], None),
                    mk_role_entry(10, MessageRole::Assistant, vec![], None),
                ],
            )
            .await
            .unwrap();

        // max_entries = 5 => target_start = 5 (Assistant seq=6), aligns forward to seq=9 (User).
        let removed = store
            .trim_entries_on_user_boundary("intelligence-hub", BRAIN_OPS_SESSION_ID, 5)
            .await
            .unwrap();
        assert_eq!(removed, 8);
        let after = store
            .get("intelligence-hub", BRAIN_OPS_SESSION_ID)
            .await
            .unwrap();
        let seqs: Vec<i64> = after.entries.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![9, 10]);

        // If the final turn itself is longer than max_entries, keep that entire turn intact.
        store
            .append_entries(
                "intelligence-hub",
                BRAIN_OPS_SESSION_ID,
                vec![
                    mk_role_entry(11, MessageRole::User, vec![], None),
                    mk_role_entry(12, MessageRole::Assistant, vec![tc2], None),
                    mk_role_entry(13, MessageRole::Tool, vec![], Some("call_2")),
                    mk_role_entry(14, MessageRole::Tool, vec![], Some("call_2")),
                    mk_role_entry(15, MessageRole::Assistant, vec![], None),
                ],
            )
            .await
            .unwrap();
        let removed2 = store
            .trim_entries_on_user_boundary("intelligence-hub", BRAIN_OPS_SESSION_ID, 3)
            .await
            .unwrap();
        assert_eq!(removed2, 2); // drops Turn 3 (seq 9,10), keeps full Turn 4 (seq 11..=15)
        let after2 = store
            .get("intelligence-hub", BRAIN_OPS_SESSION_ID)
            .await
            .unwrap();
        let seqs2: Vec<i64> = after2.entries.iter().map(|e| e.seq).collect();
        assert_eq!(seqs2, vec![11, 12, 13, 14, 15]);
    }

    #[tokio::test]
    async fn hub_mind_sessions_bootstrap_idempotently_and_reject_retire_or_delete() {
        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path());
        let store = SessionStore::new(paths.clone());

        for sid in HUB_MIND_SESSION_IDS {
            let s = store
                .load_or_create_hub_mind("intelligence-hub", sid)
                .await
                .unwrap();
            assert_eq!(s.id, sid);
            assert!(s.keep_open);
            assert!(!s.background);
            assert_eq!(s.capability.as_deref(), Some("hub_mind"));
            assert_eq!(s.model, None);
        }

        store
            .append_entries(
                "intelligence-hub",
                BRAIN_OPS_SESSION_ID,
                vec![mk_entry(1, "persistent ops note")],
            )
            .await
            .unwrap();
        let reloaded = store
            .load_or_create_hub_mind("intelligence-hub", BRAIN_OPS_SESSION_ID)
            .await
            .unwrap();
        assert_eq!(reloaded.entries.len(), 1);

        // Create an orphan bg-* file and run cleanup_orphan_background_sessions:
        let mut bg = HotSession::new_main("intelligence-hub");
        bg.id = "bg-orphan-1234".into();
        bg.kind = SessionKind::Background;
        store.create(&bg).await.unwrap();

        let cleaned = store
            .cleanup_orphan_background_sessions("intelligence-hub")
            .await
            .unwrap();
        assert_eq!(cleaned, 1);
        assert!(paths
            .session_json_path("intelligence-hub", BRAIN_OPS_SESSION_ID)
            .exists());
        assert!(!paths
            .session_json_path("intelligence-hub", "bg-orphan-1234")
            .exists());

        for sid in HUB_MIND_SESSION_IDS {
            let del_err = store
                .close_and_remove("intelligence-hub", sid)
                .await
                .unwrap_err();
            assert!(matches!(del_err, DomainError::ProtectedMainSession));
            let ret_err = store
                .mark_retired("intelligence-hub", sid, Some("nope"))
                .await
                .unwrap_err();
            assert!(matches!(ret_err, DomainError::ProtectedMainSession));
        }
    }

    #[test]
    fn derive_session_title_cleans_markdown_truncates_and_skips_system_wakes() {
        assert_eq!(derive_session_title_from_text("   \n  ").as_deref(), None);
        assert_eq!(
            derive_session_title_from_text("[Delegation Completed] done").as_deref(),
            None
        );
        assert_eq!(
            derive_session_title_from_text("## > -  修复手机新建会话标题显示\n第二行补充")
                .as_deref(),
            Some("修复手机新建会话标题显示 第二行补充")
        );
        let long_text = "一二三四五六七八九十甲乙丙丁戊己庚辛壬癸子丑寅卯辰巳午未申酉戌亥超长部分";
        let derived = derive_session_title_from_text(long_text).unwrap();
        assert!(derived.ends_with('…'));
        assert_eq!(derived.chars().count(), 33);
    }

    #[test]
    fn summary_view_derives_title_from_goal_or_first_user_entry() {
        let mut chat = HotSession::new_main("agent-a");
        chat.id = "chat-11223344".into();
        chat.entries = vec![
            mk_entry(1, "[System focus] ignored"),
            mk_entry(2, "# 排查登录接口超时"),
        ];
        assert_eq!(
            chat.summary_view().title.as_deref(),
            Some("排查登录接口超时")
        );

        chat.goal = Some("  显式目标标题 ".into());
        assert_eq!(chat.summary_view().title.as_deref(), Some("显式目标标题"));

        let mut main = HotSession::new_main("agent-a");
        main.entries = vec![mk_entry(1, "主会话用户消息")];
        assert_eq!(main.summary_view().title, None);

        let mut mind = HotSession::new_main("intelligence-hub");
        mind.id = BRAIN_OPS_SESSION_ID.into();
        mind.entries = vec![mk_entry(1, "常驻脑用户消息")];
        assert_eq!(mind.summary_view().title, None);
    }

    #[tokio::test]
    async fn set_goal_if_empty_populates_once_without_overwriting() {
        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path());
        let store = SessionStore::new(paths);

        let mut chat = HotSession::new_main("agent-a");
        chat.id = "chat-aabbccdd".into();
        store.create(&chat).await.unwrap();

        let first = store
            .set_goal_if_empty("agent-a", "chat-aabbccdd", "  自动标题  ")
            .await
            .unwrap();
        assert_eq!(first.goal.as_deref(), Some("自动标题"));

        let second = store
            .set_goal_if_empty("agent-a", "chat-aabbccdd", "新标题不应覆盖")
            .await
            .unwrap();
        assert_eq!(second.goal.as_deref(), Some("自动标题"));
    }

    #[test]
    fn hub_fork_role_write_semantics_and_system_session_ssot() {
        assert!(HubForkRole::Research.is_strictly_read_only());
        assert!(HubForkRole::Research.denies_workspace_fs_write());
        assert!(!HubForkRole::Forge.is_strictly_read_only());
        assert!(HubForkRole::Forge.denies_workspace_fs_write());
        assert!(!HubForkRole::Action.denies_workspace_fs_write());
        assert!(!HubForkRole::General.denies_workspace_fs_write());

        for sid in [
            "brain-ops",
            "brain-research",
            "mind-strategy",
            "bg-companion-1234",
            "compact-001",
            "evolve-intelligence-hub",
            "review",
            "guardian",
            "builder",
            "coach",
        ] {
            assert!(is_hub_introspection_session_id(sid), "{sid} should be introspection");
            assert!(is_internal_background_session_id(sid), "{sid} should be internal bg");
        }
        assert!(!is_hub_introspection_session_id("fork-abc123"));
        assert!(is_internal_background_session_id("fork-abc123"));
        assert!(!is_hub_introspection_session_id("main"));
        assert!(!is_internal_background_session_id("chat-1234"));
    }
}
