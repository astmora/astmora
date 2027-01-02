use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, RwLock,
    },
};

use serde::Serialize;

use crate::{
    capability::{
        parse_capability_id, CanonicalModelTarget, CapabilityRegistry, SkillResolutionTrace,
    },
    domain::{
        AgentConfig, CredentialFilter, CredentialStore, DomainError, HotSession, SessionEngine,
        SessionKind, MAIN_SESSION_ID,
    },
    llm::{LlmMessage, MessageRole, ToolDefinition},
    memory::MemoryStore,
};

use crate::runtime::{
    compact::CompactPolicy,
    engine::{RuntimeMode, RuntimePolicy},
    extensions::{ExtensionRegistry, RemoteDeviceContext},
    prompt::{
        compile_system_prompt_with_constitution, format_center_host_split_context_lines,
        format_remote_device_context_lines, render_agent_role_section,
        ACP_AGENT_ENGINE_ADAPTER_NOTE, ACP_HUB_ENGINE_ADAPTER_NOTE, HUB_DECISION_MAIN_DISCIPLINE,
        HUB_MAIN_SESSION_DISCIPLINE,
    },
    prune::{
        estimate_message_image_tokens, estimate_message_text_tokens, estimate_text_tokens,
        estimate_tool_defs_tokens, prune_entries_with_frozen_prefix, prune_entries_with_stats,
        sanitize_tool_call_pairs, PruneOptions, DEFAULT_L1_KEEP_RECENT_ENTRIES,
        DEFAULT_L1_KEEP_RECENT_IMAGES,
    },
    tool_defs::{
        append_optional_tool_group, pluggable_knowledge_tool_definitions,
        tool_definitions_for_profile, ToolAssemblyProfile, ToolSurfaceMode,
    },
};

mod assemble;
mod emergency;
mod rehydrate;
mod repo_map;
#[cfg(test)]
mod tests;

pub(crate) use repo_map::repo_path_priority_tier;

pub(crate) fn is_lean_task_window(agent: &AgentConfig, session: &HotSession) -> bool {
    !agent.is_hub
        && !matches!(session.kind, SessionKind::Compact | SessionKind::Background)
        && (session.kind == SessionKind::Fork || session.id != MAIN_SESSION_ID)
}

pub(crate) fn is_lean_surface_window(
    agent: &AgentConfig,
    session: &HotSession,
    surface: ToolSurfaceMode,
) -> bool {
    is_lean_task_window(agent, session)
        || (!agent.is_hub && session.kind == SessionKind::Main && surface == ToolSurfaceMode::Lean)
}

const DEFAULT_HARD_WATERMARK_RATIO: f32 = 0.90;
/// Base Fork hysteresis cap for 128K-class windows; larger 200K/256K+ models scale up
/// proportionally (~60% of `context_tokens`) so coding forks avoid premature thrashing.
const DEFAULT_FORK_HYSTERESIS_CAP_TOKENS: usize = 56_000;
/// Hysteresis recovery target when hard-watermark emergency trimming triggers: trim down to ~68%
/// of the conversation hard budget so ~32% runway stays strictly append-only at 98%+ KV cache hit.
const EMERGENCY_RECOVERY_RATIO_NUM: usize = 68;
const EMERGENCY_RECOVERY_RATIO_DEN: usize = 100;

pub(super) fn fork_hysteresis_cap_tokens_for(context_tokens: usize) -> usize {
    if let Some(explicit) = std::env::var("ASTMORA_FORK_TRIM_CAP_TOKENS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n >= 2_000)
    {
        return explicit;
    }
    if context_tokens > 128_000 {
        (((context_tokens as f32) * 0.60) as usize).max(DEFAULT_FORK_HYSTERESIS_CAP_TOKENS)
    } else {
        DEFAULT_FORK_HYSTERESIS_CAP_TOKENS
    }
}
const DEFAULT_HOT_MEMORY_MAX_RATIO: f32 = 0.15;
const MIN_HOT_MEMORY_BUDGET_TOKENS: usize = 1024;
const MAX_HOT_MEMORY_BUDGET_TOKENS: usize = 16_000;
pub(super) const ACP_MEMORY_BUDGET_TOKENS: usize = 2400;
pub(super) const ACP_REHYDRATION_TAIL_ENTRIES: usize = 20;
pub(super) const ACP_REHYDRATION_TAIL_BUDGET_TOKENS: usize = 6000;
pub(super) const ACP_REHYDRATION_SINGLE_ENTRY_MAX_TOKENS: usize = 1500;

/// Tunable context budget & pruning policy owned by `ContextManager`.
#[derive(Clone, Copy, Debug)]
pub struct ContextPolicy {
    pub compact: CompactPolicy,
    pub hard_watermark_ratio: f32,
    pub hot_memory_max_ratio: f32,
    pub keep_recent_entries_l1: usize,
    pub keep_recent_images: usize,
    /// When `true` (default), normal turns emit history strictly append-only without mutating
    /// previously-sent messages so upstream KV prefix caching stays near 98-99%.
    pub preserve_prompt_cache: bool,
    /// Default tool exposure policy (`Lean` defers secondary tool groups behind `activate_tools`).
    pub tool_surface: ToolSurfaceMode,
}

impl Default for ContextPolicy {
    fn default() -> Self {
        Self::from_compact_policy(CompactPolicy::default())
    }
}

impl ContextPolicy {
    pub fn from_compact_policy(compact: CompactPolicy) -> Self {
        let hard_watermark_ratio = std::env::var("ASTMORA_NEXT_HARD_WATERMARK")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .map(|r| r.clamp(0.50, 0.98))
            .unwrap_or(DEFAULT_HARD_WATERMARK_RATIO)
            .max((compact.soft_watermark_ratio + 0.05).min(0.98));

        let preserve_prompt_cache = std::env::var("ASTMORA_PRESERVE_PROMPT_CACHE")
            .ok()
            .map(|v| {
                !matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off" | "no" | "disabled"
                )
            })
            .unwrap_or(true);

        Self {
            compact,
            hard_watermark_ratio,
            hot_memory_max_ratio: DEFAULT_HOT_MEMORY_MAX_RATIO,
            keep_recent_entries_l1: DEFAULT_L1_KEEP_RECENT_ENTRIES,
            keep_recent_images: DEFAULT_L1_KEEP_RECENT_IMAGES,
            preserve_prompt_cache,
            tool_surface: ToolSurfaceMode::from_env(),
        }
    }

    pub fn hard_threshold_tokens(&self) -> usize {
        self.hard_threshold_for(self.compact.context_tokens)
    }

    pub fn hard_threshold_for(&self, context_tokens: usize) -> usize {
        ((context_tokens as f32) * self.hard_watermark_ratio).max(1.0) as usize
    }

    pub fn soft_threshold_for(&self, context_tokens: usize) -> usize {
        self.compact.soft_threshold_for(context_tokens)
    }

    pub fn hot_memory_budget_tokens(&self) -> usize {
        self.hot_memory_budget_for(self.compact.context_tokens)
    }

    pub fn hot_memory_budget_for(&self, context_tokens: usize) -> usize {
        let scaled = ((context_tokens as f32) * self.hot_memory_max_ratio) as usize;
        if context_tokens < MIN_HOT_MEMORY_BUDGET_TOKENS * 2 {
            scaled.max(128)
        } else {
            scaled.clamp(MIN_HOT_MEMORY_BUDGET_TOKENS, MAX_HOT_MEMORY_BUDGET_TOKENS)
        }
    }

    pub fn normal_prune_options(&self) -> PruneOptions {
        if self.preserve_prompt_cache {
            PruneOptions::append_only()
        } else {
            PruneOptions {
                keep_recent_entries: self.keep_recent_entries_l1,
                keep_recent_image_messages: self.keep_recent_images,
                ..PruneOptions::default()
            }
        }
    }
}

/// Detailed itemized token & purification telemetry produced by `ContextManager::assemble`.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ContextBudget {
    pub context_tokens: usize,
    pub soft_threshold_tokens: usize,
    pub hard_threshold_tokens: usize,
    pub system_static_tokens: usize,
    pub capability_tokens: usize,
    pub tools_tokens: usize,
    pub summary_tokens: usize,
    pub hot_memory_tokens: usize,
    pub entries_raw_tokens: usize,
    pub entries_tokens: usize,
    pub images_tokens: usize,
    pub pruned_saved_tokens: usize,
    pub total_tokens: usize,
    pub usage_ratio: f32,
    pub soft_exceeded: bool,
    pub hard_exceeded: bool,
    pub stale_file_snapshots: usize,
    pub folded_tool_outputs: usize,
    pub folded_image_messages: usize,
    pub hot_memory_truncated: bool,
    pub emergency_trimmed: bool,
    pub emergency_dropped_messages: usize,
    pub mounted_capabilities: Vec<String>,
    /// Per-skill model-aware resolution traces recorded during capability mounting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolved_skills: Vec<SkillResolutionTrace>,
}

/// Session-pinned capability rendering snapshot protecting upstream KV Prefix Cache (98%+ hit rate):
/// prevents background plugin upgrades or newly promoted trained variants from mutating `messages[0]`
/// mid-conversation; refreshes atomically on new session, Fork window, model change, or compaction.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedCapabilitySnapshot {
    pub session_watermark_seq: i64,
    pub model_key: String,
    pub capability_prompt: String,
    pub mounted_capabilities: Vec<String>,
    pub resolutions: Vec<SkillResolutionTrace>,
}

impl ContextBudget {
    /// Tokens directly belonging to dynamic session state (`summary + hot_memory + entries + images`).
    pub fn dynamic_and_conversation_tokens(&self) -> usize {
        self.summary_tokens + self.hot_memory_tokens + self.entries_tokens + self.images_tokens
    }

    /// Effective token measure used for soft-watermark compaction checks:
    /// uses full `total_tokens` on real model windows and falls back to compactable dynamic tokens
    /// when `context_tokens` is smaller than fixed static overhead (e.g. synthetic low-threshold tests).
    pub fn effective_watermark_tokens(&self) -> usize {
        let fixed = self.system_static_tokens + self.tools_tokens;
        if self.context_tokens > fixed.saturating_mul(2) {
            self.total_tokens
        } else {
            self.dynamic_and_conversation_tokens()
        }
    }
}

/// Sticky prefix-cut anchor installed ONLY when a session genuinely crosses the hard watermark.
/// Freezing `(prune_upto_seq, drop_before_seq, preserve_first_user_seq)` prevents per-round
/// sliding-window KV-cache thrashing: entries `<= prune_upto_seq` render byte-identically across
/// subsequent rounds while newer entries append verbatim at 98%+ KV cache hit rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmergencyPrefixAnchor {
    /// `session.watermark_seq` when this anchor was captured (auto-invalidated after compaction).
    pub session_watermark_seq: i64,
    /// Entries with `seq <= prune_upto_seq` are deterministically emergency-pruned in isolation.
    pub prune_upto_seq: i64,
    /// Optional lower bound: entries with `seq < drop_before_seq` are omitted (except
    /// `preserve_first_user_seq` when pinned).
    pub drop_before_seq: Option<i64>,
    /// Optional initial real user task prompt `seq` pinned at index 0 when trimming a single-turn
    /// marathon session with no rolling summary.
    pub preserve_first_user_seq: Option<i64>,
    /// Whether emergency pruning inside the frozen prefix preserves up to `keep_recent_reads`
    /// distinct non-stale `read` snapshots (`true` normally; `false` only on tight-overflow fallback).
    pub preserve_recent_reads: bool,
}

/// Parameters controlling a single context assembly pass.
#[derive(Clone, Debug, Default)]
pub struct AssembleOptions<'a> {
    pub available_acp_agents: &'a [String],
    pub allow_fork: bool,
    pub explicit_capability_prompt: Option<&'a str>,
    /// Optional resolved model context window (tokens) overriding default `CompactPolicy`.
    pub context_tokens_override: Option<usize>,
    /// Optional turn-pinned hot memory markdown so mid-turn `memory_write` calls do not mutate
    /// the system prompt (`messages[0]`) and invalidate the entire conversation KV cache.
    pub pinned_hot_memory: Option<&'a str>,
    /// Optional sticky emergency prefix anchor carried across rounds after a hard-watermark cut.
    pub emergency_anchor: Option<EmergencyPrefixAnchor>,
    /// Optional per-`user_seq` ephemeral tail notes (e.g. `<board-state>` change snapshots) pinned
    /// to the user turn where each change occurred so `messages[0]` and all prior turns stay 100%
    /// byte-identical for cross-turn KV prefix caching without polluting stored chat transcripts.
    pub user_turn_notes: Option<&'a std::collections::HashMap<i64, String>>,
    /// Normalized target model/engine used for 5-level model-aware skill variant routing.
    pub model_target: Option<&'a CanonicalModelTarget>,
    /// Optional session-pinned capability snapshot protecting KV prefix cache mid-session.
    pub pinned_capability_snapshot: Option<&'a ResolvedCapabilitySnapshot>,
    /// Optional output-token budget reserved out of `context_tokens` when computing hard limits.
    pub max_output_tokens_reserve: Option<usize>,
    /// Optional forced emergency trim target ratio (0.25..=0.85) used on context-overflow recovery.
    pub force_emergency_trim_ratio: Option<f32>,
    /// Optional explicit override for tool surface mode (`Lean` vs `Full`).
    pub tool_surface_override: Option<ToolSurfaceMode>,
    /// When `true` (high-confidence System One `chat` fast path), omit tool definitions so pure
    /// casual chat / simple Q&A turns incur zero tool schema token overhead.
    pub chat_fast_path: bool,
}

/// Ready-to-send LLM context package plus itemized budget telemetry.
#[derive(Clone, Debug)]
pub struct AssembledContext {
    pub system_prompt: String,
    pub messages: Vec<LlmMessage>,
    pub tools: Vec<ToolDefinition>,
    pub budget: ContextBudget,
    /// Active or newly installed hysteresis emergency anchor (to persist across subsequent rounds).
    pub emergency_anchor: Option<EmergencyPrefixAnchor>,
    /// Fresh or reused session-pinned capability snapshot for KV cache stability.
    pub capability_snapshot: Option<ResolvedCapabilitySnapshot>,
}

/// Centralized Context Manager unifying layered prompt compilation, dual-speed capability pack
/// mounting, budget-capped hot memory injection, 0-Token pruning (files/tools/images), itemized
/// token accounting, and hard-watermark emergency overflow protection.
#[derive(Clone)]
pub struct ContextManager {
    memory: MemoryStore,
    capabilities: CapabilityRegistry,
    policy: ContextPolicy,
    workspace_root: PathBuf,
    extensions: ExtensionRegistry,
    credentials: Option<CredentialStore>,
    runtime_policy: Arc<RwLock<RuntimePolicy>>,
    capability_plugin_enabled: Arc<AtomicBool>,
    disabled_plugins: Arc<RwLock<HashSet<String>>>,
    tool_surface: Arc<RwLock<ToolSurfaceMode>>,
    network_disabled: Arc<AtomicBool>,
}

impl ContextManager {
    pub fn new(
        memory: MemoryStore,
        capabilities: CapabilityRegistry,
        compact_policy: CompactPolicy,
        workspace_root: impl Into<PathBuf>,
    ) -> Self {
        let policy = ContextPolicy::from_compact_policy(compact_policy);
        let initial_surface = policy.tool_surface;
        Self {
            memory,
            capabilities,
            policy,
            workspace_root: workspace_root.into(),
            extensions: ExtensionRegistry::new(),
            credentials: None,
            runtime_policy: Arc::new(RwLock::new(RuntimePolicy::standalone())),
            capability_plugin_enabled: Arc::new(AtomicBool::new(true)),
            disabled_plugins: Arc::new(RwLock::new(HashSet::new())),
            tool_surface: Arc::new(RwLock::new(initial_surface)),
            network_disabled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn with_policy(
        memory: MemoryStore,
        capabilities: CapabilityRegistry,
        policy: ContextPolicy,
        workspace_root: impl Into<PathBuf>,
    ) -> Self {
        let initial_surface = policy.tool_surface;
        Self {
            memory,
            capabilities,
            policy,
            workspace_root: workspace_root.into(),
            extensions: ExtensionRegistry::new(),
            credentials: None,
            runtime_policy: Arc::new(RwLock::new(RuntimePolicy::standalone())),
            capability_plugin_enabled: Arc::new(AtomicBool::new(true)),
            disabled_plugins: Arc::new(RwLock::new(HashSet::new())),
            tool_surface: Arc::new(RwLock::new(initial_surface)),
            network_disabled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn with_extensions(mut self, extensions: ExtensionRegistry) -> Self {
        self.extensions = extensions;
        self
    }

    pub fn with_credentials(mut self, credentials: CredentialStore) -> Self {
        self.credentials = Some(credentials);
        self
    }

    pub fn with_runtime_policy_handle(mut self, policy: Arc<RwLock<RuntimePolicy>>) -> Self {
        self.runtime_policy = policy;
        self
    }

    pub fn with_runtime_mode_handle(mut self, mode: Arc<RwLock<RuntimeMode>>) -> Self {
        let initial = mode.read().map(|g| g.policy()).unwrap_or_default();
        self.runtime_policy = Arc::new(RwLock::new(initial));
        self
    }

    pub fn with_capability_plugin_handle(mut self, enabled: Arc<AtomicBool>) -> Self {
        self.capability_plugin_enabled = enabled;
        self
    }

    pub fn with_disabled_plugins_handle(mut self, disabled: Arc<RwLock<HashSet<String>>>) -> Self {
        self.disabled_plugins = disabled;
        self
    }

    fn current_runtime_policy(&self) -> RuntimePolicy {
        self.runtime_policy
            .read()
            .map(|g| *g)
            .unwrap_or_default()
    }

    pub fn tool_surface(&self) -> ToolSurfaceMode {
        self.tool_surface
            .read()
            .map(|g| *g)
            .unwrap_or(self.policy.tool_surface)
    }

    pub fn set_tool_surface(&self, mode: ToolSurfaceMode) {
        if let Ok(mut guard) = self.tool_surface.write() {
            *guard = mode;
        }
    }

    pub fn set_network_disabled(&self, disabled: bool) {
        self.network_disabled.store(disabled, Ordering::Release);
    }

    pub fn is_network_disabled(&self) -> bool {
        self.network_disabled.load(Ordering::Acquire)
    }

    fn current_capability_plugin_enabled(&self) -> bool {
        self.capability_plugin_enabled.load(Ordering::Relaxed)
    }

    fn current_disabled_plugins(&self) -> HashSet<String> {
        self.disabled_plugins
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn policy(&self) -> ContextPolicy {
        self.policy
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Snapshot raw hot memory markdown for an agent (used to pin `messages[0]` across rounds of a
    /// single multi-tool turn so mid-turn `memory_write` calls do not invalidate KV prefix cache).
    pub fn load_hot_memory(&self, agent: &AgentConfig) -> Result<String, DomainError> {
        self.memory.render_agent_hot_context(agent)
    }

    fn resolve_device_context_by_id(&self, device_id: &str) -> RemoteDeviceContext {
        self.extensions
            .remote_workspace_executor()
            .and_then(|exec| exec.device_context(device_id))
            .unwrap_or_else(|| RemoteDeviceContext {
                name: device_id.to_owned(),
                device_id: device_id.to_owned(),
                online: false,
                ..Default::default()
            })
    }

    pub(super) fn resolve_remote_device_context(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        _prefer_acp_device: bool,
    ) -> Option<RemoteDeviceContext> {
        let device_id = crate::domain::agent::resolve_hands_device(
            agent.device_id.as_deref(),
            session.target_device.as_deref(),
        )?;
        Some(self.resolve_device_context_by_id(&device_id))
    }

    fn resolve_local_cwd_for_context(&self, agent: &AgentConfig, session: &HotSession) -> PathBuf {
        if let Some(cwd) = session.cwd.as_deref() {
            let p = PathBuf::from(cwd);
            if p.is_dir() {
                return p;
            }
        }
        if let Some(ws) = agent.workspace.as_deref() {
            let p = super::tools::resolve_path(ws, &self.workspace_root);
            if p.is_dir() {
                return p;
            }
        }
        if let Some(first_project) = agent.owned_projects.first() {
            let p = super::tools::resolve_path(first_project, &self.workspace_root);
            if p.is_dir() {
                return p;
            }
        }
        self.workspace_root.clone()
    }

    fn resolve_acp_env_lines(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
    ) -> (bool, Vec<String>) {
        let hands_device = crate::domain::agent::resolve_hands_device(
            agent.device_id.as_deref(),
            session.target_device.as_deref(),
        );
        let acp_host = crate::domain::agent::resolve_acp_host_device(
            agent.device_id.as_deref(),
            session.target_device.as_deref(),
            session.acp_device.as_deref(),
        );
        let is_split = acp_host != hands_device;
        let compute_label = match acp_host.as_deref() {
            Some(id) => self.resolve_device_context_by_id(id).name,
            None => "center-host".to_owned(),
        };
        let include_host_paths = hands_device.is_none();
        let mut lines = if let Some(ref dev_id) = hands_device {
            let dev_ctx = self.resolve_device_context_by_id(dev_id);
            format_remote_device_context_lines(&dev_ctx, true, is_split, Some(&compute_label))
        } else if is_split {
            let default_cwd = self.resolve_local_cwd_for_context(agent, session);
            format_center_host_split_context_lines(
                std::env::consts::OS,
                &self.workspace_root,
                &default_cwd,
                &compute_label,
            )
        } else {
            Vec::new()
        };
        if let Some(ws) = agent
            .workspace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            lines.push(format!("- default_work_dir: `{ws}`"));
        }
        (include_host_paths, lines)
    }

    pub(crate) fn capability_snapshot_model_key(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        model_target: Option<&CanonicalModelTarget>,
    ) -> String {
        use std::hash::{Hash, Hasher};
        let remote_device = self.resolve_remote_device_context(agent, session, false);
        let include_host_paths = remote_device.is_none();
        let disabled_plugins = self.current_disabled_plugins();
        let session_mcp_servers = super::mcp::resolve_session_mcp_servers_with_caps(
            self.memory.paths(),
            Some(&self.capabilities),
            Some(&disabled_plugins),
            agent,
            session,
        );
        let mcp_section = if session.kind != SessionKind::Compact {
            super::mcp::render_mcp_prompt_section(&session_mcp_servers)
        } else {
            String::new()
        };
        let in_worktree_session = session.cwd.as_deref().is_some_and(|c| {
            c.contains("/.astmora/worktrees/") || c.contains("\\.astmora\\worktrees\\")
        });
        let effective_prompt_workspace = if in_worktree_session {
            session
                .cwd
                .as_deref()
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .unwrap_or_else(|| self.workspace_root.clone())
        } else {
            self.workspace_root.clone()
        };
        let is_lean_task = is_lean_task_window(agent, session);
        let has_activated_cred = session
            .activated_tool_groups
            .iter()
            .any(|g| g.eq_ignore_ascii_case("credential"));
        let has_saved_creds = self.credentials.as_ref().is_some_and(|creds| {
            creds
                .list_for_agent(agent, &CredentialFilter::default())
                .map(|v| !v.is_empty())
                .unwrap_or(false)
        });
        let mut capability_hints = agent.plugins.join(" ").to_ascii_lowercase();
        if !agent.extra_skills.is_empty() {
            capability_hints.push(' ');
            capability_hints.push_str(&agent.extra_skills.join(" ").to_ascii_lowercase());
        }
        if let Some(cap) = session.capability.as_deref() {
            capability_hints.push(' ');
            capability_hints.push_str(&cap.to_ascii_lowercase());
        }
        let is_ops_agent = agent
            .effective_category()
            .eq_ignore_ascii_case("operations");
        let cap_wants_cred = is_ops_agent
            || capability_hints.contains("ssh")
            || capability_hints.contains("ops")
            || capability_hints.contains("cred")
            || capability_hints.contains("deploy")
            || capability_hints.contains("database");
        let include_credential_tool = has_saved_creds || cap_wants_cred || has_activated_cred;

        let base_model_key = model_target
            .map(CanonicalModelTarget::display_key)
            .unwrap_or_else(|| "generic".to_owned());
        let scoped_base = if include_host_paths {
            base_model_key
        } else {
            format!("{base_model_key}:remote")
        };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut has_extra = false;
        if !mcp_section.is_empty() {
            mcp_section.hash(&mut h);
            has_extra = true;
        }
        if is_lean_task || !agent.is_hub {
            let local_cwd = self.resolve_local_cwd_for_context(agent, session);
            let map_ws = if local_cwd.is_dir() {
                local_cwd
            } else {
                effective_prompt_workspace
            };
            is_lean_task.hash(&mut h);
            self.tool_surface().as_str().hash(&mut h);
            map_ws.hash(&mut h);
            has_extra = true;
        }
        // NOTE: Intentionally do NOT hash `session.activated_tool_groups` here!
        // `activate_tools` appends newly enabled tool schemas at the tail of `tools[]`,
        // while `ResolvedCapabilitySnapshot` renders `messages[0]` (repo map + scoped skills).
        // Hashing `activated_tool_groups` would invalidate the snapshot mid-session, re-run
        // `render_compact_repo_map`, and silently mutate `messages[0]` (nuking KV cache).
        if include_credential_tool {
            include_credential_tool.hash(&mut h);
            has_extra = true;
        }
        if has_extra {
            format!("{scoped_base}:ctx={:x}", h.finish())
        } else {
            scoped_base
        }
    }

    /// Lightweight helper to inspect live context budget for session health & diagnostics.
    /// Automatically dispatches between stateless API assembly and stateful ACP telemetry.
    pub fn inspect_budget(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        available_acp_agents: &[String],
    ) -> Result<ContextBudget, DomainError> {
        self.inspect_budget_with_context_tokens(agent, session, available_acp_agents, None)
    }

    /// Same as [`inspect_budget`](Self::inspect_budget) with an optional resolved model
    /// `context_tokens` override for API sessions.
    pub fn inspect_budget_with_context_tokens(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        available_acp_agents: &[String],
        context_tokens_override: Option<usize>,
    ) -> Result<ContextBudget, DomainError> {
        match session.effective_engine(&agent.engine) {
            SessionEngine::Acp {
                agent_id: acp_agent,
            } => self
                .assemble_acp_inspection(agent, session, &acp_agent)
                .map(|a| a.budget),
            SessionEngine::Api => {
                let assembled = self.assemble(
                    agent,
                    session,
                    AssembleOptions {
                        available_acp_agents,
                        allow_fork: matches!(
                            session.kind,
                            SessionKind::Main | SessionKind::Background
                        ),
                        context_tokens_override,
                        ..Default::default()
                    },
                )?;
                Ok(assembled.budget)
            }
        }
    }

    /// Assemble an accurate inspection view & budget report for a stateful ACP session.
    /// Unlike API sessions, external ACP agents run their own built-in tools + `mcpServers`
    /// (`tools_tokens = 0`) and report real internal context usage via `session.acp_usage`.
    pub fn assemble_acp_inspection(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        acp_agent: &str,
    ) -> Result<AssembledContext, DomainError> {
        let (identity, cap_prompt, mounted_capabilities, scoped, hot_memory, hot_memory_truncated) =
            self.collect_acp_static_sections(agent, session, acp_agent)?;

        let mut system_sections = vec![identity.clone()];
        if !cap_prompt.trim().is_empty() {
            system_sections.push(cap_prompt.clone());
        }
        if !scoped.trim().is_empty() {
            system_sections.push(scoped.clone());
        }
        if !hot_memory.trim().is_empty() {
            system_sections.push(format!(
                "## Relevant Workspace & Agent Memory\n{}",
                hot_memory.trim()
            ));
        }
        let summary_text = session
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("");
        if !summary_text.is_empty() {
            system_sections.push(format!(
                "## Prior Session Continuation Summary\n{summary_text}"
            ));
        }
        let system_prompt = system_sections.join("\n\n");

        let system_static_tokens = estimate_text_tokens(&identity);
        let capability_tokens = estimate_text_tokens(&cap_prompt) + estimate_text_tokens(&scoped);
        let summary_tokens = estimate_text_tokens(summary_text);
        let hot_memory_tokens = estimate_text_tokens(&hot_memory);

        let messages: Vec<LlmMessage> =
            session.entries.iter().map(|e| e.to_llm_message()).collect();
        let entries_raw_tokens: usize = messages.iter().map(estimate_message_text_tokens).sum();
        let images_tokens: usize = messages.iter().map(estimate_message_image_tokens).sum();

        let context_tokens = session
            .acp_usage
            .as_ref()
            .and_then(|u| u.context_size)
            .map(|n| n as usize)
            .filter(|&n| n > 0)
            .unwrap_or(self.policy.compact.context_tokens);
        let soft_threshold =
            ((context_tokens as f32) * self.policy.compact.soft_watermark_ratio).max(1.0) as usize;
        let hard_threshold =
            ((context_tokens as f32) * self.policy.hard_watermark_ratio).max(1.0) as usize;

        let estimated_local_total = system_static_tokens
            + capability_tokens
            + summary_tokens
            + hot_memory_tokens
            + entries_raw_tokens
            + images_tokens;
        let total_tokens = session
            .acp_usage
            .as_ref()
            .and_then(|u| u.used_tokens)
            .map(|n| n as usize)
            .unwrap_or(estimated_local_total);
        let usage_ratio = if context_tokens == 0 {
            0.0
        } else {
            (total_tokens as f32) / (context_tokens as f32)
        };

        let budget = ContextBudget {
            context_tokens,
            soft_threshold_tokens: soft_threshold,
            hard_threshold_tokens: hard_threshold,
            system_static_tokens,
            capability_tokens,
            tools_tokens: 0,
            summary_tokens,
            hot_memory_tokens,
            entries_raw_tokens,
            entries_tokens: entries_raw_tokens,
            images_tokens,
            pruned_saved_tokens: 0,
            total_tokens,
            usage_ratio,
            soft_exceeded: total_tokens >= soft_threshold,
            hard_exceeded: total_tokens >= hard_threshold,
            stale_file_snapshots: 0,
            folded_tool_outputs: 0,
            folded_image_messages: 0,
            hot_memory_truncated,
            emergency_trimmed: false,
            emergency_dropped_messages: 0,
            mounted_capabilities,
            resolved_skills: Vec::new(),
        };

        Ok(AssembledContext {
            system_prompt,
            messages,
            tools: Vec::new(),
            budget,
            emergency_anchor: None,
            capability_snapshot: None,
        })
    }
}
