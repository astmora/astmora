use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, RwLock,
    },
    time::Duration,
};

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, watch, Mutex as AsyncMutex, Notify};

use crate::{
    capability::{CanonicalModelTarget, CapabilityRegistry},
    domain::{
        AgentConfig, AgentStore, ArchiveStore, BoardStore, CollabStore, CredentialStore,
        DomainError, HotSession, HubTaskKind, HubTaskStatus, HubTaskStore, NewHistoryEntry,
        NewKernelMetric, ReviewTicketRecord, ScheduleStore, SessionEntry, SessionKind,
        SessionStore, SharedMemoryStore, TelemetryPruneReport, TelemetryRetentionPolicy,
        TraceSpanKind, TraceSpanStatus, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    llm::{
        AcpRuntime, CompletionRequest, ImageAttachment, LlmClient, LlmHub, LlmStreamEvent,
        MessageRole, ToolCall,
    },
    memory::{
        apply_rerank_scores, contextualize_recall_query, MemoryEmbedder, MemoryHotBudget,
        MemoryMaintenanceReport, MemoryReranker, MemoryStore, MemoryWriteOptions,
    },
};

use crate::runtime::{
    checkpoint::{
        CheckpointStore, CheckpointSummary, RewindReport, RewindUndoSummary, UndoRewindReport,
    },
    compact::CompactPolicy,
    context::{
        AssembleOptions, AssembledContext, ContextManager, EmergencyPrefixAnchor,
        ResolvedCapabilitySnapshot,
    },
    distill::{DistillState, MemoryDistillConfig},
    events::{BroadcastEvent, RuntimeEvent},
    extensions::{
        ExtensionRegistry, KnowledgeProvider, KnowledgeSearchRequest, KnowledgeSectionRequest,
        MemoryScopeContext, PreTurnRecallRequest, RemoteAcpExecutor,
        RemoteWorkspaceExecutor, RuntimeHook, ToolApprovalPrompt, ToolContext, ToolHookDecision,
        ToolProvider, TurnOriginDevice,
    },
    fork::ForkRegistry,
    hooks::{ProjectHookRunner, PROJECT_HOOKS_EXTENSION_ID},
    lifecycle::RuntimeLifecycle,
    loop_guard::{DoomLoopDetector, LoopGuardAction},
    mcp::McpClientManager,
    mcp_bridge::{McpBridgeContext, McpHandsMode},
    patch::{commit_apply_patch, prepare_apply_patch},
    plugin_hooks::PluginBeforeOutcome,
    policy_file::{
        load_layered_project_policy, persist_project_approval_key, resolve_policy_file_path,
        scaffold_project_policy_template, HookRule, LoadedProjectPolicy,
    },
    pty::PtyManager,
    sandbox::{probe_sandbox_status, SandboxConfig, SandboxStatus},
    scheduler::SchedulerState,
    security::{
        evaluate_tool_security, ApprovalBroker, ApprovalDecision, ApprovalRequest, GuardVerdict,
        PermissionMode, ReviewStageSpec, RiskLevel, SecurityPolicy,
    },
    symbols::execute_symbols_with_lsp,
    tools::{
        allowed_memory_scopes, attach_path_ambiguity_warning_public, classify_tool_safety,
        execute_bash_streaming, execute_edit, execute_glob, execute_grep, execute_read,
        execute_write, parse_write_memory_args, resolve_path, ToolExecutionOutput, ToolSafetyClass,
    },
    trace::TraceCollector,
};

mod bridge_ops;
mod helpers;
mod maintenance;
mod round_batch;
mod session_ops;
#[cfg(test)]
mod tests;
mod tool_dispatch;
mod tool_exec_builtin;
mod tool_security;
mod turn_control;
mod turn_loop;

#[cfg(test)]
pub(in crate::runtime) use helpers::resolve_max_turn_tokens_from;
use helpers::*;
pub(in crate::runtime) use helpers::{
    classify_turn_error_outcome, emit_with_bus, escalate_output_ceiling_tokens,
    is_truncated_tool_call_error, resolve_max_output_tokens_for_model, resolve_turn_engine,
    BackgroundJobGuard, CollabTrace, MAX_COLLAB_HOPS,
};

/// Explicit orthogonal kernel execution policy governing front/back plane separation,
/// fork defaults, and local capability forging without coupling `astmora-core` to any
/// upper-layer product name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimePolicy {
    /// Separate fast non-mutating front-brain (`main`) sessions from async back-brain
    /// (`brain-ops`) execution planes, default main-session forks to background, and route
    /// delegations to `back_brain`.
    pub split_front_back_planes: bool,
    /// Permit local mutation of capability assets (`save_blueprint`, `write_skill`,
    /// `write_script`, `write_ui`).
    pub allow_local_forge: bool,
    /// Permit registering local `stdio` MCP commands via `capability_forge(connect_mcp)`
    /// (when `false`, only `https://` MCP endpoints are allowed).
    pub allow_stdio_mcp_forge: bool,
}

impl Default for RuntimePolicy {
    fn default() -> Self {
        Self::standalone()
    }
}

impl RuntimePolicy {
    /// All-in-one local kernel preset (CLI / tests / full local forging).
    pub const fn standalone() -> Self {
        Self {
            split_front_back_planes: false,
            allow_local_forge: true,
            allow_stdio_mcp_forge: true,
        }
    }

    /// Managed multi-plane workbench preset (split front/back brain planes, read-only local
    /// registry, HTTPS-only MCP connect).
    pub const fn managed_workbench() -> Self {
        Self {
            split_front_back_planes: true,
            allow_local_forge: false,
            allow_stdio_mcp_forge: false,
        }
    }

    pub const fn from_mode(mode: RuntimeMode) -> Self {
        match mode {
            RuntimeMode::Standalone => Self::standalone(),
            RuntimeMode::ConsumerApp => Self::managed_workbench(),
        }
    }

    pub const fn as_mode(self) -> RuntimeMode {
        if self.split_front_back_planes {
            RuntimeMode::ConsumerApp
        } else {
            RuntimeMode::Standalone
        }
    }
}

/// Legacy preset selector mapping to [`RuntimePolicy::standalone`] or
/// [`RuntimePolicy::managed_workbench`]. Prefer [`RuntimePolicy`] for new code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeMode {
    /// All-in-one local kernel (CLI / tests / backwards compatibility).
    #[default]
    Standalone,
    /// Managed multi-plane workbench preset (`RuntimePolicy::managed_workbench()`).
    ConsumerApp,
}

impl RuntimeMode {
    pub const fn policy(self) -> RuntimePolicy {
        RuntimePolicy::from_mode(self)
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct EnduranceSweepReport {
    pub prefix_anchors_removed: usize,
    pub capability_snapshots_removed: usize,
    pub board_digests_removed: usize,
    pub hot_memory_snapshots_removed: usize,
    pub steering_queues_removed: usize,
    pub turn_locks_removed: usize,
    pub session_store_locks_removed: usize,
    pub scheduler_agents_removed: usize,
    pub distill_attempts_removed: usize,
}

impl EnduranceSweepReport {
    pub fn total_removed(&self) -> usize {
        self.prefix_anchors_removed
            + self.capability_snapshots_removed
            + self.board_digests_removed
            + self.hot_memory_snapshots_removed
            + self.steering_queues_removed
            + self.turn_locks_removed
            + self.session_store_locks_removed
            + self.scheduler_agents_removed
            + self.distill_attempts_removed
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct EnduranceMaintenanceReport {
    pub ran_at: DateTime<Utc>,
    pub sweep: EnduranceSweepReport,
    pub memory: MemoryMaintenanceReport,
    pub backfilled_embeddings: usize,
    pub telemetry: TelemetryPruneReport,
}

type SessionRecalledMemoryMap = Arc<Mutex<HashMap<SessionKey, Vec<(String, String)>>>>;

#[derive(Clone)]
pub struct Runtime {
    pub(in crate::runtime) llm_client: Arc<dyn LlmClient>,
    pub(in crate::runtime) acp: AcpRuntime,
    pub(in crate::runtime) default_model: String,
    pub(in crate::runtime) agents: AgentStore,
    pub(in crate::runtime) sessions: SessionStore,
    pub(in crate::runtime) archive: ArchiveStore,
    pub(in crate::runtime) memory: MemoryStore,
    pub(in crate::runtime) tasks: HubTaskStore,
    pub(in crate::runtime) board: BoardStore,
    pub(in crate::runtime) schedules: ScheduleStore,
    pub(in crate::runtime) collab: CollabStore,
    pub(in crate::runtime) shared_memory: SharedMemoryStore,
    pub(in crate::runtime) credentials: CredentialStore,
    pub(in crate::runtime) capabilities: CapabilityRegistry,
    pub(in crate::runtime) capability_search: crate::capability::CapabilitySearchIndex,
    pub(in crate::runtime) context: ContextManager,
    pub(in crate::runtime) compact_policy: CompactPolicy,
    pub(in crate::runtime) workspace_root: PathBuf,
    pub(in crate::runtime) forks: ForkRegistry,
    pub(in crate::runtime) scheduler_state: SchedulerState,
    pub(in crate::runtime) mcp: McpClientManager,
    pub(in crate::runtime) extensions: ExtensionRegistry,
    checkpoints: CheckpointStore,
    session_trees: crate::runtime::session_tree::SessionTreeStore,
    pub(in crate::runtime) worktrees: crate::runtime::worktree::WorktreeManager,
    pub(in crate::runtime) lsp: crate::runtime::lsp::LspManager,
    pub(in crate::runtime) codemode_store: crate::runtime::codemode::CodemodeStore,
    security_policy: Arc<RwLock<SecurityPolicy>>,
    project_hooks: Arc<RwLock<Vec<HookRule>>>,
    policy_loaded_files: Arc<RwLock<Vec<PathBuf>>>,
    approvals: ApprovalBroker,
    pub(in crate::runtime) credential_prompts:
        crate::runtime::credential_ops::CredentialPromptBroker,
    ptys: PtyManager,
    mcp_bridge: Arc<Mutex<Option<(String, String)>>>,
    events_tx: broadcast::Sender<BroadcastEvent>,
    next_turn_id: Arc<AtomicU64>,
    cancel_state: SharedCancelState,
    active_background_jobs: Arc<AtomicU64>,
    idle_notify: Arc<Notify>,
    session_turn_locks: SessionTurnLockMap,
    prefix_anchors: Arc<Mutex<HashMap<SessionKey, EmergencyPrefixAnchor>>>,
    session_capability_snapshots: Arc<Mutex<HashMap<SessionKey, ResolvedCapabilitySnapshot>>>,
    session_board_digests: Arc<Mutex<HashMap<SessionKey, SessionBoardDigestState>>>,
    session_hot_memory_snapshots: Arc<Mutex<HashMap<SessionKey, SessionHotMemorySnapshot>>>,
    last_turn_recalled_memories: SessionRecalledMemoryMap,
    session_origin_devices: Arc<Mutex<HashMap<SessionKey, TurnOriginDevice>>>,
    steering_queues: Arc<Mutex<HashMap<SessionKey, VecDeque<SteeringMessage>>>>,
    board_context_mode_override: Arc<RwLock<Option<crate::runtime::board_ops::BoardContextMode>>>,
    runtime_policy: Arc<RwLock<RuntimePolicy>>,
    capability_plugin_enabled: Arc<AtomicBool>,
    disabled_plugins: Arc<RwLock<HashSet<String>>>,
    extra_hook_plugins: Arc<RwLock<Vec<String>>>,
    auto_activate_plugins: Arc<AtomicBool>,
    max_turn_tokens_override: Arc<AtomicU64>,
    pub(in crate::runtime) memory_embedder: Arc<RwLock<MemoryEmbedder>>,
    pub(in crate::runtime) memory_reranker: Arc<RwLock<MemoryReranker>>,
    pub(in crate::runtime) memory_distill_config: Arc<RwLock<MemoryDistillConfig>>,
    pub(in crate::runtime) distill_state: DistillState,
    last_maintenance_report: Arc<Mutex<Option<EnduranceMaintenanceReport>>>,
    pub(in crate::runtime) lifecycle: RuntimeLifecycle,
    decision_router: Arc<RwLock<crate::runtime::decision_router::DecisionRouter>>,
    pub(in crate::runtime) wave_dispatch_locks:
        Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    pub(in crate::runtime) high_risk_turns: Arc<Mutex<HashSet<SessionKey>>>,
}

#[derive(Clone, Debug)]
pub struct TurnRequest {
    pub agent_id: String,
    pub session_id: String,
    pub message: String,
    pub images: Vec<ImageAttachment>,
    pub model_override: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TurnOutcome {
    pub agent_id: String,
    pub session_id: String,
    pub assistant_seq: Option<i64>,
    pub content: String,
}

impl Runtime {
    #[allow(clippy::too_many_arguments)]
    pub fn from_llm_hub(
        llm: &LlmHub,
        agents: AgentStore,
        sessions: SessionStore,
        archive: ArchiveStore,
        memory: MemoryStore,
        tasks: HubTaskStore,
        schedules: ScheduleStore,
        collab: CollabStore,
        capabilities: CapabilityRegistry,
        compact_policy: CompactPolicy,
        workspace_root: impl Into<PathBuf>,
    ) -> Self {
        let workspace_root = workspace_root.into();
        let extensions = ExtensionRegistry::new();
        let credentials =
            CredentialStore::from_shared(agents.paths().data_dir(), memory.shared_db())
                .or_else(|_| {
                    CredentialStore::open(agents.paths().data_dir(), agents.paths().db_path())
                })
                .unwrap_or_else(|_| {
                    CredentialStore::open_in_memory().expect("in-memory credentials")
                });
        let runtime_policy = Arc::new(RwLock::new(RuntimePolicy::standalone()));
        let capability_plugin_enabled = Arc::new(AtomicBool::new(true));
        let disabled_plugins = Arc::new(RwLock::new(HashSet::new()));
        let context = ContextManager::new(
            memory.clone(),
            capabilities.clone(),
            compact_policy,
            &workspace_root,
        )
        .with_extensions(extensions.clone())
        .with_credentials(credentials.clone())
        .with_runtime_policy_handle(runtime_policy.clone())
        .with_capability_plugin_handle(capability_plugin_enabled.clone())
        .with_disabled_plugins_handle(disabled_plugins.clone());
        let (events_tx, _) = broadcast::channel(BROADCAST_EVENT_CAPACITY);
        let checkpoints = CheckpointStore::new(agents.paths().data_dir());
        let session_trees =
            crate::runtime::session_tree::SessionTreeStore::new(agents.paths().data_dir());
        let worktrees = crate::runtime::worktree::WorktreeManager::new(agents.paths().data_dir());
        let board = BoardStore::from_shared(memory.shared_db())
            .or_else(|_| BoardStore::open(agents.paths().db_path()))
            .unwrap_or_else(|_| BoardStore::open_in_memory().expect("in-memory board"));
        let shared_memory = SharedMemoryStore::from_shared(memory.shared_db())
            .or_else(|_| SharedMemoryStore::open(agents.paths().db_path()))
            .unwrap_or_else(|_| {
                SharedMemoryStore::open_in_memory().expect("in-memory shared_memory")
            });
        let loaded_policy = load_layered_project_policy(&workspace_root, true, true);
        for warn in &loaded_policy.warnings {
            tracing::warn!(error = %warn, "project security policy warning");
        }
        context.set_network_disabled(loaded_policy.policy.disable_network);
        if !loaded_policy.hooks.is_empty() {
            extensions.register_hook(Arc::new(ProjectHookRunner::new(
                &workspace_root,
                loaded_policy.hooks.clone(),
            )));
        }
        Self {
            llm_client: llm.api().clone(),
            acp: llm.acp().clone(),
            default_model: llm.api().default_model(),
            agents,
            sessions,
            archive,
            memory,
            tasks,
            board,
            schedules,
            collab,
            shared_memory: shared_memory.clone(),
            credentials: credentials.clone(),
            capabilities,
            context,
            compact_policy,
            workspace_root,
            forks: ForkRegistry::default(),
            scheduler_state: SchedulerState::default(),
            mcp: McpClientManager::new().with_credentials(credentials),
            extensions,
            checkpoints,
            session_trees,
            worktrees,
            lsp: crate::runtime::lsp::LspManager::new(),
            codemode_store: crate::runtime::codemode::CodemodeStore::new(),
            security_policy: Arc::new(RwLock::new(loaded_policy.policy)),
            project_hooks: Arc::new(RwLock::new(loaded_policy.hooks)),
            policy_loaded_files: Arc::new(RwLock::new(loaded_policy.loaded_files)),
            approvals: ApprovalBroker::new(),
            credential_prompts: crate::runtime::credential_ops::CredentialPromptBroker::new(),
            ptys: PtyManager::new(),
            mcp_bridge: Arc::new(Mutex::new(None)),
            events_tx,
            next_turn_id: Arc::new(AtomicU64::new(1)),
            cancel_state: Arc::new(Mutex::new(CancelState::default())),
            active_background_jobs: Arc::new(AtomicU64::new(0)),
            idle_notify: Arc::new(Notify::new()),
            session_turn_locks: Arc::new(Mutex::new(HashMap::new())),
            prefix_anchors: Arc::new(Mutex::new(HashMap::new())),
            session_capability_snapshots: Arc::new(Mutex::new(HashMap::new())),
            session_board_digests: Arc::new(Mutex::new(HashMap::new())),
            session_hot_memory_snapshots: Arc::new(Mutex::new(HashMap::new())),
            last_turn_recalled_memories: Arc::new(Mutex::new(HashMap::new())),
            session_origin_devices: Arc::new(Mutex::new(HashMap::new())),
            steering_queues: Arc::new(Mutex::new(HashMap::new())),
            board_context_mode_override: Arc::new(RwLock::new(None)),
            runtime_policy,
            capability_plugin_enabled,
            disabled_plugins,
            extra_hook_plugins: Arc::new(RwLock::new(parse_extra_hook_plugins_env())),
            auto_activate_plugins: Arc::new(AtomicBool::new(parse_auto_activate_plugins_env())),
            max_turn_tokens_override: Arc::new(AtomicU64::new(0)),
            memory_embedder: Arc::new(RwLock::new(MemoryEmbedder::from_env())),
            memory_reranker: Arc::new(RwLock::new(MemoryReranker::from_env())),
            capability_search: crate::capability::CapabilitySearchIndex::new(),
            memory_distill_config: Arc::new(RwLock::new(MemoryDistillConfig::from_env())),
            distill_state: DistillState::default(),
            last_maintenance_report: Arc::new(Mutex::new(None)),
            lifecycle: RuntimeLifecycle::from_env(),
            decision_router: Arc::new(RwLock::new(
                crate::runtime::decision_router::DecisionRouter::from_env(),
            )),
            wave_dispatch_locks: Arc::new(Mutex::new(HashMap::new())),
            high_risk_turns: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_custom_client(
        llm_client: Arc<dyn LlmClient>,
        acp: AcpRuntime,
        default_model: impl Into<String>,
        agents: AgentStore,
        sessions: SessionStore,
        archive: ArchiveStore,
        memory: MemoryStore,
        tasks: HubTaskStore,
        capabilities: CapabilityRegistry,
        compact_policy: CompactPolicy,
        workspace_root: impl Into<PathBuf>,
    ) -> Self {
        let workspace_root = workspace_root.into();
        let extensions = ExtensionRegistry::new();
        let shared_db = memory.shared_db();
        let schedules = ScheduleStore::from_shared(shared_db.clone())
            .or_else(|_| ScheduleStore::open(agents.paths().db_path()))
            .unwrap_or_else(|_| ScheduleStore::open_in_memory().expect("in-memory schedules"));
        let collab = CollabStore::from_shared(shared_db.clone())
            .or_else(|_| CollabStore::open(agents.paths().db_path()))
            .unwrap_or_else(|_| CollabStore::open_in_memory().expect("in-memory collab"));
        let credentials =
            CredentialStore::from_shared(agents.paths().data_dir(), shared_db.clone())
                .or_else(|_| CredentialStore::open(agents.paths().data_dir(), agents.paths().db_path()))
                .unwrap_or_else(|_| {
                    CredentialStore::open_in_memory().expect("in-memory credentials")
                });
        let runtime_policy = Arc::new(RwLock::new(RuntimePolicy::standalone()));
        let capability_plugin_enabled = Arc::new(AtomicBool::new(true));
        let disabled_plugins = Arc::new(RwLock::new(HashSet::new()));
        let context = ContextManager::new(
            memory.clone(),
            capabilities.clone(),
            compact_policy,
            &workspace_root,
        )
        .with_extensions(extensions.clone())
        .with_credentials(credentials.clone())
        .with_runtime_policy_handle(runtime_policy.clone())
        .with_capability_plugin_handle(capability_plugin_enabled.clone())
        .with_disabled_plugins_handle(disabled_plugins.clone());
        let (events_tx, _) = broadcast::channel(BROADCAST_EVENT_CAPACITY);
        let checkpoints = CheckpointStore::new(agents.paths().data_dir());
        let session_trees =
            crate::runtime::session_tree::SessionTreeStore::new(agents.paths().data_dir());
        let worktrees = crate::runtime::worktree::WorktreeManager::new(agents.paths().data_dir());
        let board = BoardStore::from_shared(shared_db.clone())
            .or_else(|_| BoardStore::open(agents.paths().db_path()))
            .unwrap_or_else(|_| BoardStore::open_in_memory().expect("in-memory board"));
        let shared_memory = SharedMemoryStore::from_shared(shared_db)
            .or_else(|_| SharedMemoryStore::open(agents.paths().db_path()))
            .unwrap_or_else(|_| {
                SharedMemoryStore::open_in_memory().expect("in-memory shared_memory")
            });
        Self {
            llm_client,
            acp,
            default_model: default_model.into(),
            agents,
            sessions,
            archive,
            memory,
            tasks,
            board,
            schedules,
            collab,
            shared_memory,
            credentials: credentials.clone(),
            capabilities,
            context,
            compact_policy,
            workspace_root,
            forks: ForkRegistry::default(),
            scheduler_state: SchedulerState::default(),
            mcp: McpClientManager::new().with_credentials(credentials),
            extensions,
            checkpoints,
            session_trees,
            worktrees,
            lsp: crate::runtime::lsp::LspManager::new(),
            codemode_store: crate::runtime::codemode::CodemodeStore::new(),
            security_policy: Arc::new(RwLock::new(SecurityPolicy::workspace_write())),
            project_hooks: Arc::new(RwLock::new(Vec::new())),
            policy_loaded_files: Arc::new(RwLock::new(Vec::new())),
            approvals: ApprovalBroker::new(),
            credential_prompts: crate::runtime::credential_ops::CredentialPromptBroker::new(),
            ptys: PtyManager::new(),
            mcp_bridge: Arc::new(Mutex::new(None)),
            events_tx,
            next_turn_id: Arc::new(AtomicU64::new(1)),
            cancel_state: Arc::new(Mutex::new(CancelState::default())),
            active_background_jobs: Arc::new(AtomicU64::new(0)),
            idle_notify: Arc::new(Notify::new()),
            session_turn_locks: Arc::new(Mutex::new(HashMap::new())),
            prefix_anchors: Arc::new(Mutex::new(HashMap::new())),
            session_capability_snapshots: Arc::new(Mutex::new(HashMap::new())),
            session_board_digests: Arc::new(Mutex::new(HashMap::new())),
            session_hot_memory_snapshots: Arc::new(Mutex::new(HashMap::new())),
            last_turn_recalled_memories: Arc::new(Mutex::new(HashMap::new())),
            session_origin_devices: Arc::new(Mutex::new(HashMap::new())),
            steering_queues: Arc::new(Mutex::new(HashMap::new())),
            board_context_mode_override: Arc::new(RwLock::new(None)),
            runtime_policy,
            capability_plugin_enabled,
            disabled_plugins,
            extra_hook_plugins: Arc::new(RwLock::new(Vec::new())),
            auto_activate_plugins: Arc::new(AtomicBool::new(false)),
            max_turn_tokens_override: Arc::new(AtomicU64::new(0)),
            memory_embedder: Arc::new(RwLock::new(MemoryEmbedder::disabled())),
            memory_reranker: Arc::new(RwLock::new(MemoryReranker::disabled())),
            capability_search: crate::capability::CapabilitySearchIndex::new(),
            memory_distill_config: Arc::new(RwLock::new(MemoryDistillConfig::disabled())),
            distill_state: DistillState::default(),
            last_maintenance_report: Arc::new(Mutex::new(None)),
            lifecycle: RuntimeLifecycle::for_test(),
            decision_router: Arc::new(RwLock::new(
                crate::runtime::decision_router::DecisionRouter::new(
                    crate::runtime::decision_router::DecisionRouterConfig::disabled(),
                ),
            )),
            wave_dispatch_locks: Arc::new(Mutex::new(HashMap::new())),
            high_risk_turns: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub fn runtime_policy(&self) -> RuntimePolicy {
        self.runtime_policy
            .read()
            .map(|g| *g)
            .unwrap_or_else(|_| RuntimePolicy::standalone())
    }

    pub fn set_runtime_policy(&self, policy: RuntimePolicy) {
        if let Ok(mut guard) = self.runtime_policy.write() {
            *guard = policy;
        }
    }

    pub fn with_runtime_policy(self, policy: RuntimePolicy) -> Self {
        self.set_runtime_policy(policy);
        self
    }

    pub fn runtime_mode(&self) -> RuntimeMode {
        self.runtime_policy().as_mode()
    }

    /// Record (or clear) the originating client device for an interactive session so tools
    /// default to acting on the computer/phone where the user sent the latest message.
    pub fn set_session_origin_device(
        &self,
        agent_id: &str,
        session_id: &str,
        origin: Option<TurnOriginDevice>,
    ) {
        let key = (agent_id.to_owned(), session_id.to_owned());
        let mut guard = self
            .session_origin_devices
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match origin {
            Some(dev) if !dev.device_id.trim().is_empty() => {
                guard.insert(key, dev);
            }
            _ => {
                guard.remove(&key);
            }
        }
    }

    pub fn get_session_origin_device(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Option<TurnOriginDevice> {
        let key = (agent_id.to_owned(), session_id.to_owned());
        let guard = self
            .session_origin_devices
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.get(&key).cloned()
    }

    /// Shared handle to per-session origin device store (safe for hooks without Arc cycles).
    pub fn session_origin_device_store(
        &self,
    ) -> Arc<Mutex<HashMap<(String, String), TurnOriginDevice>>> {
        Arc::clone(&self.session_origin_devices)
    }

    pub fn set_runtime_mode(&self, mode: RuntimeMode) {
        self.set_runtime_policy(mode.policy());
    }

    pub fn with_runtime_mode(self, mode: RuntimeMode) -> Self {
        self.set_runtime_mode(mode);
        self
    }

    #[cfg(test)]
    pub(in crate::runtime) fn set_max_turn_tokens_override(&self, cap: Option<u64>) {
        self.max_turn_tokens_override
            .store(cap.unwrap_or(0), Ordering::Relaxed);
    }

    pub fn capability_plugin_enabled(&self) -> bool {
        self.capability_plugin_enabled.load(Ordering::Relaxed)
    }

    pub fn set_capability_plugin_enabled(&self, enabled: bool) {
        self.capability_plugin_enabled
            .store(enabled, Ordering::Relaxed);
    }

    pub fn with_capability_plugin_enabled(self, enabled: bool) -> Self {
        self.set_capability_plugin_enabled(enabled);
        self
    }

    pub fn disabled_plugins(&self) -> HashSet<String> {
        self.disabled_plugins
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn set_disabled_plugins(&self, ids: HashSet<String>) {
        if let Ok(mut guard) = self.disabled_plugins.write() {
            *guard = ids
                .into_iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
        }
    }

    pub fn extra_hook_plugins(&self) -> Vec<String> {
        self.extra_hook_plugins
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn set_extra_hook_plugins(&self, ids: Vec<String>) {
        if let Ok(mut guard) = self.extra_hook_plugins.write() {
            *guard = ids
                .into_iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
        }
    }

    pub fn auto_activate_plugins(&self) -> bool {
        self.auto_activate_plugins.load(Ordering::Relaxed)
    }

    pub fn set_auto_activate_plugins(&self, enabled: bool) {
        self.auto_activate_plugins.store(enabled, Ordering::Relaxed);
    }

    pub fn board_context_mode(&self) -> crate::runtime::board_ops::BoardContextMode {
        if let Ok(guard) = self.board_context_mode_override.read() {
            if let Some(mode) = *guard {
                return mode;
            }
        }
        crate::runtime::board_ops::BoardContextMode::from_env()
    }

    pub fn set_board_context_mode(
        &self,
        mode: Option<crate::runtime::board_ops::BoardContextMode>,
    ) {
        if let Ok(mut guard) = self.board_context_mode_override.write() {
            *guard = mode;
        }
    }

    pub fn tool_surface(&self) -> crate::runtime::tool_defs::ToolSurfaceMode {
        self.context.tool_surface()
    }

    /// Returns the live default API model ID (reflecting runtime updates on `ApiLlmClient`,
    /// falling back to the startup snapshot for lightweight mock clients).
    pub fn live_default_model(&self) -> String {
        self.llm_client
            .configured_default_model()
            .unwrap_or_else(|| self.default_model.clone())
    }

    /// Compute the candidate API model ID that `run_session_loop` will request for this turn.
    pub fn candidate_api_model_for_session(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        model_override: Option<&str>,
    ) -> String {
        model_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                session
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                (agent.engine == crate::domain::SessionEngine::Api
                    || crate::domain::is_hub_mind_session_id(&session.id))
                .then_some(agent.model.as_deref())
                .flatten()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            })
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| self.live_default_model())
    }

    /// Check whether the given ACP agent ID is runnable for this `(agent, session)` either via
    /// a configured remote ACP host device or local ACP CLI detection.
    pub fn is_acp_engine_available_for_session(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        acp_id: &str,
    ) -> bool {
        let has_remote_host = crate::domain::agent::resolve_acp_host_device(
            agent.device_id.as_deref(),
            session.target_device.as_deref(),
            session.acp_device.as_deref(),
        )
        .is_some();
        if has_remote_host {
            return self.extensions.remote_acp_executor().is_some();
        }
        self.acp.get_agent(acp_id).is_some_and(|info| info.available)
    }

    /// Check whether the runtime's API LLM client can currently resolve `model`
    /// (or the configured default API model when `model` is empty).
    pub async fn can_resolve_api_model(&self, model: &str) -> bool {
        self.llm_client.can_resolve_model(model).await
    }

    /// Resolve the effective turn engine + optional model override, automatically falling back
    /// background/hub-mind/fork sessions from `Api` to `agent.engine` (`Acp`) when the agent's
    /// primary engine is ACP and no routable API model exists for the turn (preventing
    /// `model not found: <default>` on ACP-only setups while keeping hybrid ACP-main + API-ops
    /// setups unchanged).
    pub async fn resolve_effective_turn_engine<'a>(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        model_override: Option<&'a str>,
    ) -> (crate::domain::SessionEngine, Option<&'a str>) {
        let explicit_api_prefix = model_override
            .map(str::trim)
            .is_some_and(|raw| raw.len() >= 4 && raw[..4].eq_ignore_ascii_case("api:"));
        let (engine, effective_model) = resolve_turn_engine(agent, session, model_override);
        if engine != crate::domain::SessionEngine::Api || explicit_api_prefix {
            return (engine, effective_model);
        }
        if matches!(session.kind, SessionKind::Background | SessionKind::Fork) {
            if let crate::domain::SessionEngine::Acp { ref agent_id } = agent.engine {
                let candidate_api_model =
                    self.candidate_api_model_for_session(agent, session, effective_model);
                if !self.llm_client.can_resolve_model(&candidate_api_model).await
                    && self.is_acp_engine_available_for_session(agent, session, agent_id)
                {
                    tracing::info!(
                        agent_id = %agent.id,
                        session_id = %session.id,
                        acp_agent = %agent_id,
                        missing_api_model = %candidate_api_model,
                        "falling back background/fork session from unconfigured API model to agent ACP engine"
                    );
                    return (agent.engine.clone(), None);
                }
            }
        }
        (engine, effective_model)
    }

    pub fn set_tool_surface(&self, mode: crate::runtime::tool_defs::ToolSurfaceMode) {
        self.context.set_tool_surface(mode);
    }

    pub fn decision_router(&self) -> crate::runtime::decision_router::DecisionRouter {
        self.decision_router
            .read()
            .expect("decision_router rwlock poisoned")
            .clone()
    }

    pub fn decision_router_config(&self) -> crate::runtime::decision_router::DecisionRouterConfig {
        self.decision_router().config().clone()
    }

    pub fn set_decision_router_config(
        &self,
        config: crate::runtime::decision_router::DecisionRouterConfig,
    ) {
        *self
            .decision_router
            .write()
            .expect("decision_router rwlock poisoned") =
            crate::runtime::decision_router::DecisionRouter::new(config);
    }

    pub fn with_decision_router_config(
        self,
        config: crate::runtime::decision_router::DecisionRouterConfig,
    ) -> Self {
        self.set_decision_router_config(config);
        self
    }

    pub(in crate::runtime) fn is_high_risk_turn(&self, agent_id: &str, session_id: &str) -> bool {
        self.high_risk_turns
            .lock()
            .expect("high_risk_turns mutex poisoned")
            .contains(&(agent_id.to_owned(), session_id.to_owned()))
    }

    pub fn worktrees(&self) -> &crate::runtime::worktree::WorktreeManager {
        &self.worktrees
    }

    pub fn lsp(&self) -> &crate::runtime::lsp::LspManager {
        &self.lsp
    }

    pub fn credentials(&self) -> &CredentialStore {
        &self.credentials
    }

    /// Replace the credential vault store (e.g. to bind to a caller-managed shared SQLite handle).
    pub fn with_credentials(mut self, store: CredentialStore) -> Self {
        self.credentials = store.clone();
        self.context = self.context.with_credentials(store.clone());
        self.mcp = self.mcp.with_credentials(store);
        self
    }

    pub fn git_status(&self) -> Option<crate::runtime::git::GitRepoStatus> {
        crate::runtime::git::inspect_repo_status(&self.workspace_root)
    }

    pub fn diff_checkpoint(
        &self,
        agent_id: &str,
        session_id: &str,
        checkpoint_id: Option<&str>,
    ) -> Result<(CheckpointSummary, Vec<crate::runtime::git::DiffFile>), String> {
        self.checkpoints
            .diff_checkpoint(agent_id, session_id, checkpoint_id)
    }

    pub fn agents(&self) -> &AgentStore {
        &self.agents
    }

    /// LLM client used by this runtime (for health sensors / routing introspection).
    pub fn llm_client(&self) -> &Arc<dyn LlmClient> {
        &self.llm_client
    }

    pub fn sessions(&self) -> &SessionStore {
        &self.sessions
    }

    pub fn archive(&self) -> &ArchiveStore {
        &self.archive
    }

    pub fn memory(&self) -> &MemoryStore {
        &self.memory
    }

    pub fn memory_embedder(&self) -> MemoryEmbedder {
        self.memory_embedder
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| MemoryEmbedder::disabled())
    }

    pub fn set_memory_embedder(&self, embedder: MemoryEmbedder) {
        if let Ok(mut guard) = self.memory_embedder.write() {
            *guard = embedder;
        }
    }

    pub fn memory_reranker(&self) -> MemoryReranker {
        self.memory_reranker
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| MemoryReranker::disabled())
    }

    pub fn set_memory_reranker(&self, reranker: MemoryReranker) {
        if let Ok(mut guard) = self.memory_reranker.write() {
            *guard = reranker;
        }
    }

    pub(in crate::runtime) fn has_active_turns(&self) -> bool {
        self.cancel_state
            .lock()
            .map(|g| !g.active.is_empty())
            .unwrap_or(false)
    }

    pub fn last_maintenance_report(&self) -> Option<EnduranceMaintenanceReport> {
        self.last_maintenance_report
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn tasks(&self) -> &HubTaskStore {
        &self.tasks
    }

    pub fn board(&self) -> &BoardStore {
        &self.board
    }

    pub fn shared_memory(&self) -> &SharedMemoryStore {
        &self.shared_memory
    }

    pub fn schedules(&self) -> &ScheduleStore {
        &self.schedules
    }

    pub fn collab(&self) -> &CollabStore {
        &self.collab
    }

    pub fn mcp(&self) -> &McpClientManager {
        &self.mcp
    }

    /// Access the extension registry (`ToolProvider` + `RuntimeHook` sockets).
    pub fn extensions(&self) -> &ExtensionRegistry {
        &self.extensions
    }

    /// Snapshot the active runtime security policy (`PermissionMode`, writable roots, sandbox & approval flags).
    pub fn security_policy(&self) -> SecurityPolicy {
        self.security_policy
            .read()
            .expect("security policy rwlock poisoned")
            .clone()
    }

    /// Replace the active runtime security policy dynamically (used by CLI/TUI/RPC/Web hosts and tests).
    pub fn set_security_policy(&self, policy: SecurityPolicy) {
        self.context.set_network_disabled(policy.disable_network);
        *self
            .security_policy
            .write()
            .expect("security policy rwlock poisoned") = policy;
    }

    /// Return probed host OS sandbox status (`linux-landlock` vs graceful `policy-only` fallback).
    pub fn sandbox_status(&self) -> SandboxStatus {
        probe_sandbox_status()
    }

    /// Return the canonical project policy path (`<workspace>/.astmora/policy.yaml` or existing variant).
    pub fn project_policy_path(&self) -> PathBuf {
        resolve_policy_file_path(&self.workspace_root)
    }

    /// Return the list of policy files merged during the most recent load/reload.
    pub fn policy_loaded_files(&self) -> Vec<PathBuf> {
        self.policy_loaded_files
            .read()
            .expect("policy loaded files rwlock poisoned")
            .clone()
    }

    /// Snapshot currently active declarative `.astmora/policy.yaml` hooks.
    pub fn project_hooks(&self) -> Vec<HookRule> {
        self.project_hooks
            .read()
            .expect("project hooks rwlock poisoned")
            .clone()
    }

    /// Reload layered global + project `.astmora/policy.yaml` security policy & deterministic hooks.
    /// Preserves the runtime's interactive-approval flag if the policy files didn't explicitly disable it.
    pub fn reload_project_policy(&self) -> LoadedProjectPolicy {
        self.load_project_policy_from_workspace(true, true)
    }

    /// Load layered policy & hooks with explicit control over global/env layering (ideal for tests).
    pub fn load_project_policy_from_workspace(
        &self,
        include_global: bool,
        apply_env_overrides: bool,
    ) -> LoadedProjectPolicy {
        let prev_interactive = self.security_policy().allow_interactive_approvals;
        let mut loaded =
            load_layered_project_policy(&self.workspace_root, include_global, apply_env_overrides);
        if prev_interactive && !loaded.policy.allow_interactive_approvals {
            loaded.policy.allow_interactive_approvals = true;
        }
        self.set_security_policy(loaded.policy.clone());
        *self
            .project_hooks
            .write()
            .expect("project hooks rwlock poisoned") = loaded.hooks.clone();
        *self
            .policy_loaded_files
            .write()
            .expect("policy loaded files rwlock poisoned") = loaded.loaded_files.clone();
        if loaded.hooks.is_empty() {
            self.extensions.unregister_hook(PROJECT_HOOKS_EXTENSION_ID);
        } else {
            self.extensions
                .register_hook(Arc::new(ProjectHookRunner::new(
                    &self.workspace_root,
                    loaded.hooks.clone(),
                )));
        }
        loaded
    }

    /// Scaffold a commented `.astmora/policy.yaml` starter template in `workspace_root`.
    pub fn scaffold_project_policy(&self) -> Result<(PathBuf, bool), String> {
        scaffold_project_policy_template(&self.workspace_root)
    }

    /// Add `approval_key` to active in-memory `SecurityPolicy` and atomically persist it
    /// into `<workspace>/.astmora/policy.yaml`.
    pub fn grant_project_approval_key(&self, approval_key: &str) -> Result<PathBuf, String> {
        {
            let mut guard = self
                .security_policy
                .write()
                .expect("security policy rwlock poisoned");
            guard.add_allowed_approval_key(approval_key);
        }
        let path = persist_project_approval_key(&self.workspace_root, approval_key)?;
        {
            let mut loaded = self
                .policy_loaded_files
                .write()
                .expect("policy loaded files rwlock poisoned");
            if !loaded.iter().any(|p| p == &path) {
                loaded.push(path.clone());
            }
        }
        Ok(path)
    }

    /// List currently pending interactive security approval requests across all sessions.
    pub fn list_pending_approvals(&self) -> Vec<ApprovalRequest> {
        self.approvals.list_pending()
    }

    /// Deliver an approval decision (`AllowOnce` / `AllowSession` / `AllowProject` / `Downgrade` / `Deny`)
    /// to a suspended tool call.
    pub fn resolve_approval(&self, approval_id: &str, decision: ApprovalDecision) -> bool {
        self.approvals.resolve(approval_id, decision)
    }

    /// Deliver an approval decision while enforcing `allowed_decisions` constraints.
    pub fn resolve_approval_checked(
        &self,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> Result<bool, String> {
        self.approvals.resolve_checked(approval_id, decision)
    }

    /// Register a host-initiated interactive approval request (e.g. cross-group remote control
    /// authorization) into the unified `ApprovalBroker` and immediately broadcast
    /// `RuntimeEvent::ApprovalRequired` to all connected Desktop / Web / Android UI clients.
    pub fn register_external_approval(
        &self,
        req: ApprovalRequest,
    ) -> (
        ApprovalRequest,
        tokio::sync::oneshot::Receiver<ApprovalDecision>,
    ) {
        let (registered, rx) = self.approvals.create_review_request(req);
        let _ = self.events_tx.send(BroadcastEvent {
            agent_id: registered.agent_id.clone(),
            event: RuntimeEvent::ApprovalRequired {
                session_id: registered.session_id.clone(),
                approval_id: registered.id.clone(),
                tool_name: registered.tool_name.clone(),
                risk: registered.risk,
                reason: registered.reason.clone(),
                summary: registered.summary.clone(),
                approval_key: registered.approval_key.clone(),
                source: registered.source.clone(),
                category: registered.category.clone(),
                title: registered.title.clone(),
                flow: registered.flow.clone(),
                stage_index: registered.stage_index,
                stage_total: registered.stage_total,
                stage_label: registered.stage_label.clone(),
                details: registered.details.clone(),
                allowed_decisions: registered.allowed_decisions.clone(),
                downgrade_label: registered.downgrade_label.clone(),
            },
        });
        (registered, rx)
    }

    /// Await the decision for an external interactive approval registered via
    /// [`Self::register_external_approval`], broadcasting `RuntimeEvent::ApprovalResolved`
    /// upon approval, denial, cancellation, or timeout so all client popups auto-dismiss.
    pub async fn wait_external_approval(
        &self,
        registered: &ApprovalRequest,
        rx: tokio::sync::oneshot::Receiver<ApprovalDecision>,
        cancel_rx: &mut watch::Receiver<bool>,
        timeout: Duration,
    ) -> Result<ApprovalDecision, String> {
        let outcome = self
            .approvals
            .wait_decision(&registered.id, rx, cancel_rx, timeout)
            .await;
        let (decision, reason) = match &outcome {
            Ok(dec) => {
                let r = match dec {
                    ApprovalDecision::Deny { reason } | ApprovalDecision::Downgrade { reason } => {
                        reason.clone()
                    }
                    _ => None,
                };
                (dec.clone(), r)
            }
            Err(err) => (
                ApprovalDecision::Deny {
                    reason: Some(err.clone()),
                },
                Some(err.clone()),
            ),
        };
        let _ = self.events_tx.send(BroadcastEvent {
            agent_id: registered.agent_id.clone(),
            event: RuntimeEvent::ApprovalResolved {
                session_id: registered.session_id.clone(),
                approval_id: registered.id.clone(),
                tool_name: registered.tool_name.clone(),
                decision,
                reason,
            },
        });
        outcome
    }

    /// Persist and broadcast a proactive assistant message directly into an agent's session
    /// (e.g. Shaniu companion greeting, weather care, or authorized job completion report in
    /// `intelligence-hub/main`), immediately delivering `RuntimeEvent::Done` to connected
    /// Astmora App / Web SSE clients and preserving full conversational continuity.
    pub async fn deliver_proactive_assistant_message(
        &self,
        agent_id: &str,
        session_id: &str,
        content: &str,
    ) -> Result<i64, DomainError> {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            return Err(DomainError::InvalidInput(
                "proactive assistant message cannot be empty".into(),
            ));
        }
        let turn_lock = self.session_turn_lock(agent_id, session_id);
        let res = {
            let _turn_guard = turn_lock.lock().await;
            self.deliver_proactive_assistant_message_locked(agent_id, session_id, trimmed)
                .await
        };
        self.cleanup_turn_lock_if_idle(agent_id, session_id, &turn_lock);
        res
    }

    /// Same as `deliver_proactive_assistant_message`, but skips delivery (`Ok(None)`) when the
    /// target session is currently mid-turn or ends with an unanswered `user` entry (such as an
    /// unconsumed `[Background Fork Completed]` callback or interrupted user turn), so organic
    /// outreach never interleaves with active chat or hijacks a pending turn as its reply.
    pub async fn deliver_proactive_assistant_message_if_idle(
        &self,
        agent_id: &str,
        session_id: &str,
        content: &str,
    ) -> Result<Option<i64>, DomainError> {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            return Err(DomainError::InvalidInput(
                "proactive assistant message cannot be empty".into(),
            ));
        }
        let turn_lock = self.session_turn_lock(agent_id, session_id);
        let res = match turn_lock.try_lock() {
            Ok(_turn_guard) => {
                if self.is_session_active(agent_id, session_id) {
                    Ok(None)
                } else {
                    let session = if session_id == MAIN_SESSION_ID {
                        self.sessions.load_or_create_main(agent_id).await?
                    } else {
                        self.sessions.get(agent_id, session_id).await?
                    };
                    if session
                        .entries
                        .last()
                        .is_some_and(|e| e.role == MessageRole::User)
                    {
                        Ok(None)
                    } else {
                        self.deliver_proactive_assistant_message_to_session(
                            agent_id, &session, trimmed,
                        )
                        .await
                        .map(Some)
                    }
                }
            }
            Err(_) => Ok(None),
        };
        self.cleanup_turn_lock_if_idle(agent_id, session_id, &turn_lock);
        res
    }

    async fn deliver_proactive_assistant_message_locked(
        &self,
        agent_id: &str,
        session_id: &str,
        trimmed: &str,
    ) -> Result<i64, DomainError> {
        let session = if session_id == MAIN_SESSION_ID {
            self.sessions.load_or_create_main(agent_id).await?
        } else {
            self.sessions.get(agent_id, session_id).await?
        };
        self.deliver_proactive_assistant_message_to_session(agent_id, &session, trimmed)
            .await
    }

    async fn deliver_proactive_assistant_message_to_session(
        &self,
        agent_id: &str,
        session: &HotSession,
        trimmed: &str,
    ) -> Result<i64, DomainError> {
        let now = Utc::now();
        let seq = self.archive.append_with_origin(
            &NewHistoryEntry {
                agent_id,
                session_id: &session.id,
                session_kind: session.kind,
                role: MessageRole::Assistant,
                content: trimmed,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            },
            Some("proactive"),
        )?;
        let entry = SessionEntry {
            seq,
            role: MessageRole::Assistant,
            content: trimmed.to_owned(),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        };
        self.sessions
            .append_out_of_band_entries(agent_id, &session.id, vec![entry])
            .await?;
        let _ = self.events_tx.send(BroadcastEvent {
            agent_id: agent_id.to_owned(),
            event: RuntimeEvent::Done {
                agent_id: agent_id.to_owned(),
                session_id: session.id.clone(),
                assistant_seq: Some(seq),
                content: trimmed.to_owned(),
            },
        });
        Ok(seq)
    }

    /// List persisted platform review tickets (`review_tickets` table, newest first).
    pub fn list_review_tickets(
        &self,
        agent_id: Option<&str>,
        status: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ReviewTicketRecord>, DomainError> {
        self.archive.list_review_tickets(agent_id, status, limit)
    }

    /// Fetch a single persisted platform review ticket by ID.
    pub fn get_review_ticket(&self, id: &str) -> Result<Option<ReviewTicketRecord>, DomainError> {
        self.archive.get_review_ticket(id)
    }

    /// Clear cached per-session `AllowSession` grants for a specific `(agent_id, session_id)`.
    pub fn clear_session_approvals(&self, agent_id: &str, session_id: &str) {
        self.approvals.clear_session(agent_id, session_id);
    }

    /// Register a host-provided `ToolProvider` (replaces any existing provider with the same ID).
    pub fn register_tool_provider(&self, provider: Arc<dyn ToolProvider>) {
        self.extensions.register_tool_provider(provider);
    }

    /// Remove a previously registered `ToolProvider` by ID.
    pub fn unregister_tool_provider(&self, id: &str) -> bool {
        self.extensions.unregister_tool_provider(id)
    }

    /// Register a host-provided `RuntimeHook` (approval gates, sandbox checks, custom prompts, audit).
    pub fn register_hook(&self, hook: Arc<dyn RuntimeHook>) {
        self.extensions.register_hook(hook);
    }

    /// Remove a previously registered `RuntimeHook` by ID.
    pub fn unregister_hook(&self, id: &str) -> bool {
        self.extensions.unregister_hook(id)
    }

    /// Install or clear a host-provided executor for transparently routing built-in workspace
    /// tools (`read`/`glob`/`grep`/`write`/`edit`/`bash`) to a session-bound remote device CLI.
    pub fn set_remote_workspace_executor(
        &self,
        executor: Option<Arc<dyn RemoteWorkspaceExecutor>>,
    ) {
        self.extensions.set_remote_workspace_executor(executor);
    }

    pub fn capabilities(&self) -> &CapabilityRegistry {
        &self.capabilities
    }

    pub fn context(&self) -> &ContextManager {
        &self.context
    }

    pub fn compact_policy(&self) -> CompactPolicy {
        self.compact_policy
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn checkpoints(&self) -> &CheckpointStore {
        &self.checkpoints
    }

    /// Subscribe to the runtime-wide real-time event stream (foreground turns, background forks,
    /// callback deliveries, and asynchronous compaction lifecycle).
    pub fn subscribe_events(&self) -> broadcast::Receiver<BroadcastEvent> {
        self.events_tx.subscribe()
    }

    pub(in crate::runtime) fn events_bus(&self) -> broadcast::Sender<BroadcastEvent> {
        self.events_tx.clone()
    }

    pub(in crate::runtime) fn publish_event(
        &self,
        agent_id: &str,
        tx: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
        ev: RuntimeEvent,
    ) {
        emit_with_bus(&self.events_tx, agent_id, tx, ev);
    }

    /// Signal immediate cancellation for an in-flight session turn or background fork.
    pub fn stop(&self, agent_id: &str, session_id: &str) -> bool {
        let state = self.cancel_state.lock().expect("cancel state poisoned");
        if let Some((_, tx)) = state
            .active
            .get(&(agent_id.to_owned(), session_id.to_owned()))
        {
            let _ = tx.send(true);
            true
        } else {
            false
        }
    }

    /// Broadcast cancellation to every currently active turn, background fork, compact worker,
    /// and scheduled background session (used during graceful server shutdown).
    pub fn stop_all(&self) -> usize {
        let state = self.cancel_state.lock().expect("cancel state poisoned");
        let mut count = 0usize;
        for (_, tx) in state.active.values() {
            let _ = tx.send(true);
            count += 1;
        }
        drop(state);
        self.ptys.close_all();
        count
    }

    pub fn is_session_active(&self, agent_id: &str, session_id: &str) -> bool {
        let state = self.cancel_state.lock().expect("cancel state poisoned");
        let key = (agent_id.to_owned(), session_id.to_owned());
        state.active.contains_key(&key)
            || state.waiting_user_turns.get(&key).copied().unwrap_or(0) > 0
    }

    pub fn is_agent_active(&self, agent_id: &str) -> bool {
        let state = self.cancel_state.lock().expect("cancel state poisoned");
        state.active.keys().any(|(a, _)| a == agent_id)
            || state
                .waiting_user_turns
                .iter()
                .any(|((a, _), count)| a == agent_id && *count > 0)
    }

    /// Deduplicated `(agent_id, session_id)` keys that currently hold a live in-flight turn
    /// (`cancel_state.active`) or a waiting user turn (`waiting_user_turns` with `count > 0`).
    /// A blank / `None` `agent_filter` matches every agent.
    pub(in crate::runtime) fn active_session_keys(
        &self,
        agent_filter: Option<&str>,
    ) -> Vec<(String, String)> {
        let state = self.cancel_state.lock().expect("cancel state poisoned");
        let filter = agent_filter.map(str::trim).filter(|s| !s.is_empty());
        let mut keys: Vec<(String, String)> = Vec::new();
        for key in state.active.keys() {
            if filter.is_some_and(|f| key.0 != f) {
                continue;
            }
            if !keys.contains(key) {
                keys.push(key.clone());
            }
        }
        for (key, count) in state.waiting_user_turns.iter() {
            if *count == 0 || filter.is_some_and(|f| key.0 != f) {
                continue;
            }
            if !keys.contains(key) {
                keys.push(key.clone());
            }
        }
        keys
    }

    pub fn active_turn_count(&self) -> usize {
        let state = self.cancel_state.lock().expect("cancel state poisoned");
        state.active.len() + state.waiting_user_turns.values().sum::<usize>()
    }

    pub(in crate::runtime) fn begin_background_job(&self) -> BackgroundJobGuard {
        self.active_background_jobs.fetch_add(1, Ordering::AcqRel);
        BackgroundJobGuard {
            counter: self.active_background_jobs.clone(),
            idle_notify: self.idle_notify.clone(),
        }
    }

    pub fn active_background_jobs(&self) -> usize {
        self.active_background_jobs.load(Ordering::Acquire) as usize
    }

    pub(in crate::runtime) fn notify_idle_change(&self) {
        self.idle_notify.notify_waiters();
    }
}

fn parse_extra_hook_plugins_env() -> Vec<String> {
    std::env::var("ASTMORA_EXTRA_PLUGINS")
        .ok()
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_auto_activate_plugins_env() -> bool {
    match std::env::var("ASTMORA_AUTO_ACTIVATE_PLUGINS") {
        Ok(raw) => !matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        ),
        Err(_) => true,
    }
}
