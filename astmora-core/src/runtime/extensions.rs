use std::{
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    domain::{AgentConfig, HotSession, SessionKind},
    llm::{AcpAgentInfo, AcpError, AcpEvent, AcpTurnOutcome, AcpTurnRequest, ToolDefinition},
};
use tokio::sync::{mpsc, watch};

use super::{
    engine::TurnOutcome,
    security::{ReviewStageSpec, RiskLevel},
    tools::{ToolExecutionOutput, ToolSafetyClass},
};

/// Originating client device metadata attached to an interactive chat turn so device-oriented
/// tools (`device_control`, browser open, etc.) default to operating on the computer/phone where
/// the user sent the message instead of the remote server host.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TurnOriginDevice {
    pub device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

/// Context passed to external `ToolProvider` implementations and `RuntimeHook` interceptors.
#[derive(Clone, Debug)]
pub struct ToolContext {
    pub agent: AgentConfig,
    pub session_id: String,
    pub session_kind: SessionKind,
    pub base_cwd: PathBuf,
    pub workspace_root: PathBuf,
    pub origin_device: Option<TurnOriginDevice>,
}

/// Declarative visibility bitmask specifying which `intelligence-hub` execution planes may
/// mount a custom tool exposed by a `ToolProvider`.
///
/// Letting host providers declare scopes removes the need to hardcode upper-layer business tool
/// names inside `astmora-core`'s context assembler, and guarantees new hub control-plane tools
/// can never silently leak into worker forks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct HubToolScope(u8);

impl HubToolScope {
    /// Not mounted on any confined hub plane (remains available only to un-confined sessions).
    pub const NONE: Self = Self(0);
    /// Hub decision main session (`ConsumerApp` `sessions/main.json`).
    pub const MAIN_DECISION: Self = Self(1 << 0);
    /// Fixed ops back-brain (`brain-ops`) and generic confined hub background sessions.
    pub const OPS_BRAIN: Self = Self(1 << 1);
    /// Ephemeral gatekeeper review background sessions (`bg-gatekeeper-*`).
    pub const GATEKEEPER: Self = Self(1 << 2);
    /// Hub `Research` context fork (`role:research`).
    pub const FORK_RESEARCH: Self = Self(1 << 3);
    /// Hub `Forge` context fork (`role:forge`).
    pub const FORK_FORGE: Self = Self(1 << 4);
    /// Hub `Action` context fork (`role:action`).
    pub const FORK_ACTION: Self = Self(1 << 5);
    /// Hub `General` context fork (`role:general`).
    pub const FORK_GENERAL: Self = Self(1 << 6);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, flag: Self) -> bool {
        (self.0 & flag.0) == flag.0 && flag.0 != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for HubToolScope {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Declarative progressive-loading policy for an external tool owned by a [`ToolProvider`].
///
/// Replaces hardcoded upper-layer tool names inside `astmora-core`'s context assembler: each host
/// provider declares whether a tool is mounted immediately at Round 0 or deferred under an
/// activation group (`activate_tools`) while preserving KV-cache prefix invariance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolActivationPolicy {
    /// Mounted immediately at Round 0 whenever returned by `tools_for_session_with_id`.
    Resident,
    /// Deferred on lean surfaces until the named group (e.g. `"browser"`, `"device"`, `"memory"`,
    /// `"orchestration"`, `"group"`) is baseline-active or explicitly activated via `activate_tools`.
    DeferredGroup {
        group: &'static str,
        network_gated: bool,
    },
}

/// Extension socket for host applications to register native domain tools
/// (e.g. Android device autopilot, WeChat channel tools, `ask_choice` interactive cards)
/// directly into `astmora-core` without modifying kernel source code.
#[async_trait]
pub trait ToolProvider: Send + Sync {
    /// Unique provider identifier (used for idempotent replacement / unregistration).
    fn id(&self) -> &str;

    /// Return additional tool definitions available for the given agent & session kind.
    fn tools_for_session(&self, agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition>;

    /// Optional session-ID-aware override (used by fixed triad governance windows `review` / `guardian` / `builder`).
    fn tools_for_session_with_id(
        &self,
        agent: &AgentConfig,
        kind: SessionKind,
        _session_id: &str,
    ) -> Vec<ToolDefinition> {
        self.tools_for_session(agent, kind)
    }

    /// Optional declarative hub-plane access scope for tools owned by this provider.
    ///
    /// Return `Some(scope)` for tools owned by this provider to govern which `intelligence-hub`
    /// planes (`MAIN_DECISION`, `OPS_BRAIN`, `GATEKEEPER`, `FORK_*`) may see the tool without
    /// hardcoding its name in `astmora-core`. Return `None` for tools not owned by this provider
    /// (or to defer to the kernel's default surface rules).
    fn hub_tool_scope(&self, _name: &str) -> Option<HubToolScope> {
        None
    }

    /// Optional progressive-activation policy for a tool owned by this provider.
    ///
    /// Return `Some(policy)` for tools owned by this provider so `astmora-core` can defer and
    /// tail-append them under `activate_tools` without hardcoding host tool names.
    /// Return `None` for tools not owned by this provider (unresolved tools default to `Resident`).
    fn tool_activation_policy(
        &self,
        _name: &str,
        _agent: &AgentConfig,
        _session: &HotSession,
    ) -> Option<ToolActivationPolicy> {
        None
    }

    /// Return `true` when executing `name` requires outbound network access and must therefore be
    /// blocked when `SecurityPolicy::disable_network` is active.
    fn requires_network(&self, _name: &str) -> bool {
        false
    }

    /// Extract vault credential IDs referenced by a call to `name` so the kernel enforces
    /// per-credential `require_approval` policies uniformly for host-provided tools too.
    fn referenced_credential_ids(&self, _name: &str, _arguments: &Value) -> Vec<String> {
        Vec::new()
    }

    /// Concurrency & speculative pre-execution safety class for a custom tool.
    /// Defaults to `ExclusiveSerial` for maximum safety.
    fn classify_safety(&self, _name: &str, _arguments: &Value) -> ToolSafetyClass {
        ToolSafetyClass::ExclusiveSerial
    }

    /// Execute the named tool if owned by this provider; return `None` if unhandled.
    async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolExecutionOutput>;
}

/// Structured approval request emitted by a hook (`ProjectHookRunner`, `PluginHookRunner`,
/// or host `RuntimeHook`) and executed by the unified Astmora Review Flow Engine.
#[derive(Clone, Debug)]
pub struct ToolApprovalPrompt {
    pub source: String,
    pub category: Option<String>,
    pub flow: String,
    pub risk: RiskLevel,
    pub title: String,
    pub summary: String,
    pub reason: String,
    pub approval_key: String,
    pub details: Option<Value>,
    pub allowed_decisions: Vec<String>,
    pub stages: Vec<ReviewStageSpec>,
    pub timeout_secs: Option<u64>,
    pub approved_arguments: Value,
    pub downgrade_label: Option<String>,
    pub downgrade_arguments: Option<Value>,
}

/// Decision returned by `RuntimeHook::before_tool_call`.
#[derive(Clone, Debug)]
pub enum ToolHookDecision {
    /// Proceed with execution using the supplied (original or rewritten) JSON arguments.
    Allow(Value),
    /// Pause execution and route through the unified Astmora Review Flow Engine.
    AskApproval(Box<ToolApprovalPrompt>),
    /// Block execution and return a structured error message to the model
    /// (e.g. Phase 2 approval gate, directory sandbox, or policy violation).
    Deny(String),
}

/// Optional session-level execution plane override declared by a host [`RuntimeHook`]
/// (e.g. zero-tool background text jobs or confined gatekeeper review windows) without
/// hardcoding upper-layer session ID prefixes inside `astmora-core`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionPlaneOverride {
    /// Expose zero tools (e.g. pure text-generation background jobs).
    ZeroTools,
    /// Confine the background session to the `HubToolScope::GATEKEEPER` plane.
    Gatekeeper,
    /// Confine the background session to the `HubToolScope::OPS_BRAIN` plane.
    OpsBrain,
}

/// Host-supplied living constitution section injected into both API system prompts and
/// ACP live guide sync bundles without hardcoding product markdown paths inside `astmora-core`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionConstitution {
    pub heading: String,
    pub content: String,
}

/// Extension socket for host applications to intercept runtime lifecycle & tool execution
/// (approval gates, OS sandbox checks, audit logging, custom prompt overlays, post-processing).
#[async_trait]
pub trait RuntimeHook: Send + Sync {
    /// Unique hook identifier (used for idempotent replacement / unregistration).
    fn id(&self) -> &str;

    /// Optional extra system-prompt section appended by the host application.
    fn extra_system_prompt(&self, _agent: &AgentConfig, _kind: SessionKind) -> Option<String> {
        None
    }

    /// Session-ID-aware extra system-prompt override (allows group sessions & 1v1 sessions to
    /// inject tailored group context without bloating unrelated sessions).
    fn extra_system_prompt_for_session(
        &self,
        agent: &AgentConfig,
        kind: SessionKind,
        _session_id: &str,
    ) -> Option<String> {
        self.extra_system_prompt(agent, kind)
    }

    /// Optional session-level execution plane override for host-managed background sessions.
    fn session_plane_override(
        &self,
        _agent: &AgentConfig,
        _session: &HotSession,
    ) -> Option<SessionPlaneOverride> {
        None
    }

    /// Optional living constitution section (heading + markdown body) hot-loaded for a session
    /// across both API prompts and ACP live sync bundles.
    fn session_constitution(
        &self,
        _agent: &AgentConfig,
        _session_id: &str,
        _kind: SessionKind,
        _workspace_root: &Path,
    ) -> Option<SessionConstitution> {
        None
    }

    /// Intercept right before any built-in or external tool runs.
    async fn before_tool_call(
        &self,
        _ctx: &ToolContext,
        _name: &str,
        arguments: &Value,
    ) -> ToolHookDecision {
        ToolHookDecision::Allow(arguments.clone())
    }

    /// Observe or transform a tool's output before persistence and event broadcast.
    async fn after_tool_call(
        &self,
        _ctx: &ToolContext,
        _name: &str,
        _arguments: &Value,
        output: ToolExecutionOutput,
    ) -> ToolExecutionOutput {
        output
    }

    /// Observe completion of a conversational turn.
    async fn on_turn_complete(&self, _agent: &AgentConfig, _outcome: &TurnOutcome) {}
}

/// Environment & capabilities metadata of a peer device bound to an agent or session,
/// supplied by the host application via [`RemoteWorkspaceExecutor::device_context`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteDeviceContext {
    pub device_id: String,
    pub name: String,
    pub os: Option<String>,
    pub workspace: Option<String>,
    pub default_cwd: Option<String>,
    pub full_disk: bool,
    pub online: bool,
    pub available_acp_agents: Vec<String>,
}

/// Host-provided executor for transparently routing built-in workspace tools
/// (`read`, `glob`, `grep`, `write`, `edit`, `apply_patch`, `bash`) to a session-bound remote device CLI.
#[async_trait]
pub trait RemoteWorkspaceExecutor: Send + Sync {
    async fn execute(
        &self,
        device_id: &str,
        ctx: &ToolContext,
        tool_name: &str,
        arguments: &Value,
    ) -> ToolExecutionOutput;

    /// Optional metadata describing the remote device (OS, name, workspace/full-disk scope,
    /// online status, and available ACP agents) so system prompts accurately reflect the target host.
    fn device_context(&self, _device_id: &str) -> Option<RemoteDeviceContext> {
        None
    }
}

/// Host-provided executor for running ACP turns over a Remote ACP channel on a registered device.
#[async_trait]
pub trait RemoteAcpExecutor: Send + Sync {
    fn list_agents(&self, device_id: &str) -> Vec<AcpAgentInfo>;

    async fn probe_agent(&self, device_id: &str, acp_agent: &str) -> Option<AcpAgentInfo>;

    async fn run_turn(
        &self,
        device_id: &str,
        request: AcpTurnRequest,
        events: Option<mpsc::UnboundedSender<AcpEvent>>,
        cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<AcpTurnOutcome, AcpError>;

    async fn close_window(&self, device_id: &str, agent_id: &str, window_id: &str);
}

// ============================================================================
// Pluggable Knowledge Base SPI (`KnowledgeProvider`)
// ============================================================================

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct KnowledgeCapabilities {
    #[serde(default)]
    pub supports_vector: bool,
    #[serde(default)]
    pub supports_toc: bool,
    #[serde(default)]
    pub supports_deep_research: bool,
    #[serde(default)]
    pub supports_sync_dir: bool,
    #[serde(default)]
    pub supports_memory_loop: bool,
}

/// Scope envelope describing the active agent, workspace, and session for Knowledge Base routing.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryScopeContext {
    pub agent_id: String,
    #[serde(default)]
    pub is_hub: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default)]
    pub owned_projects: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub skills: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PreTurnRecallRequest {
    pub scope: MemoryScopeContext,
    pub query: String,
    #[serde(default = "default_pre_turn_memory_limit")]
    pub memory_limit: usize,
    #[serde(default = "default_pre_turn_kb_limit")]
    pub kb_limit: usize,
}

fn default_pre_turn_memory_limit() -> usize {
    5
}

fn default_pre_turn_kb_limit() -> usize {
    2
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct KnowledgeHit {
    pub doc_id: String,
    pub collection_id: String,
    #[serde(default)]
    pub collection_name: String,
    pub title: String,
    /// `imported` (user-provided authoritative source) or `distilled` (promoted from verified memory).
    #[serde(default)]
    pub authority: String,
    pub section_id: String,
    #[serde(default)]
    pub heading_path: String,
    #[serde(default)]
    pub line_start: usize,
    #[serde(default)]
    pub line_end: usize,
    #[serde(default)]
    pub l0_summary: String,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub score: f32,
    /// Cross-linked memory caveats/warnings discovered via shared entities in the Memory-KB loop.
    #[serde(default)]
    pub memory_caveats: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KnowledgeSearchRequest {
    pub scope: MemoryScopeContext,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
    /// Optional directory/file path prefix (e.g. `"projects/acme/"` or `"infra/db"`),
    /// scoping hybrid search to a single subtree (L0/L1/L2 progressive context retrieval).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_prefix: Option<String>,
    #[serde(default = "default_kb_limit")]
    pub limit: usize,
}

fn default_kb_limit() -> usize {
    6
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KnowledgeTreeRequest {
    pub scope: MemoryScopeContext,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_prefix: Option<String>,
    #[serde(default = "default_kb_tree_depth")]
    pub depth: usize,
    #[serde(default = "default_kb_tree_include_docs")]
    pub include_docs: bool,
}

fn default_kb_tree_depth() -> usize {
    2
}

fn default_kb_tree_include_docs() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KnowledgeSectionRequest {
    pub doc_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading_query: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct KnowledgeSectionContent {
    pub doc_id: String,
    pub title: String,
    #[serde(default)]
    pub authority: String,
    pub section_id: String,
    #[serde(default)]
    pub heading_path: String,
    #[serde(default)]
    pub line_start: usize,
    #[serde(default)]
    pub line_end: usize,
    pub content: String,
    #[serde(default)]
    pub toc: Vec<Value>,
    #[serde(default)]
    pub memory_caveats: Vec<String>,
}

/// Pluggable Knowledge Base SPI (implemented by `astmora-mind` KB module or any external KB).
#[async_trait]
pub trait KnowledgeProvider: Send + Sync {
    fn id(&self) -> &str;

    fn capabilities(&self) -> KnowledgeCapabilities {
        KnowledgeCapabilities::default()
    }

    /// Tiny summary of mounted KB collections (titles + 1-line descriptions, never raw document bodies).
    async fn mounted_collections_summary(
        &self,
        scope: &MemoryScopeContext,
    ) -> Result<String, String>;

    /// Fast (<200ms) high-confidence KB section pointers injected into the current user turn tail.
    async fn pre_turn_hints(&self, req: &PreTurnRecallRequest)
        -> Result<Vec<KnowledgeHit>, String>;

    /// Hybrid FTS5 + vector + TOC search over Knowledge Base (`kb_search`).
    async fn search(&self, req: &KnowledgeSearchRequest) -> Result<Vec<KnowledgeHit>, String>;

    /// Browse hierarchical KB collections & directory tree with compact L0/L1 abstracts (`kb_tree`).
    async fn browse_tree(&self, _req: &KnowledgeTreeRequest) -> Result<Value, String> {
        Err("kb_tree is not supported by the active knowledge provider".to_owned())
    }

    /// Read a specific document section or TOC (`kb_read_section`).
    async fn read_section(
        &self,
        req: &KnowledgeSectionRequest,
    ) -> Result<KnowledgeSectionContent, String>;

    /// Multi-document synthesis with citations (`kb_deep_research`).
    async fn deep_research(&self, _req: &KnowledgeSearchRequest) -> Result<String, String> {
        Err("kb_deep_research is not supported by the active knowledge provider".to_owned())
    }
}

#[derive(Default)]
struct ExtensionRegistryInner {
    tool_providers: Vec<Arc<dyn ToolProvider>>,
    hooks: Vec<Arc<dyn RuntimeHook>>,
    remote_workspace: Option<Arc<dyn RemoteWorkspaceExecutor>>,
    remote_acp: Option<Arc<dyn RemoteAcpExecutor>>,
    knowledge_provider: Option<Arc<dyn KnowledgeProvider>>,
}

/// Thread-safe, lock-across-await-free registry shared between `Runtime` and `ContextManager`.
#[derive(Clone, Default)]
pub struct ExtensionRegistry {
    inner: Arc<RwLock<ExtensionRegistryInner>>,
}

impl ExtensionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_tool_provider(&self, provider: Arc<dyn ToolProvider>) {
        let mut guard = self.inner.write().expect("extension registry poisoned");
        let id = provider.id().to_owned();
        if let Some(slot) = guard.tool_providers.iter_mut().find(|p| p.id() == id) {
            *slot = provider;
        } else {
            guard.tool_providers.push(provider);
        }
    }

    pub fn unregister_tool_provider(&self, id: &str) -> bool {
        let mut guard = self.inner.write().expect("extension registry poisoned");
        let before = guard.tool_providers.len();
        guard.tool_providers.retain(|p| p.id() != id);
        guard.tool_providers.len() < before
    }

    pub fn register_hook(&self, hook: Arc<dyn RuntimeHook>) {
        let mut guard = self.inner.write().expect("extension registry poisoned");
        let id = hook.id().to_owned();
        if let Some(slot) = guard.hooks.iter_mut().find(|h| h.id() == id) {
            *slot = hook;
        } else {
            guard.hooks.push(hook);
        }
    }

    pub fn unregister_hook(&self, id: &str) -> bool {
        let mut guard = self.inner.write().expect("extension registry poisoned");
        let before = guard.hooks.len();
        guard.hooks.retain(|h| h.id() != id);
        guard.hooks.len() < before
    }

    pub fn set_remote_workspace_executor(
        &self,
        executor: Option<Arc<dyn RemoteWorkspaceExecutor>>,
    ) {
        let mut guard = self.inner.write().expect("extension registry poisoned");
        guard.remote_workspace = executor;
    }

    pub fn remote_workspace_executor(&self) -> Option<Arc<dyn RemoteWorkspaceExecutor>> {
        let guard = self.inner.read().expect("extension registry poisoned");
        guard.remote_workspace.clone()
    }

    pub fn set_remote_acp_executor(&self, executor: Option<Arc<dyn RemoteAcpExecutor>>) {
        let mut guard = self.inner.write().expect("extension registry poisoned");
        guard.remote_acp = executor;
    }

    pub fn remote_acp_executor(&self) -> Option<Arc<dyn RemoteAcpExecutor>> {
        let guard = self.inner.read().expect("extension registry poisoned");
        guard.remote_acp.clone()
    }

    pub fn set_knowledge_provider(&self, provider: Option<Arc<dyn KnowledgeProvider>>) {
        let mut guard = self.inner.write().expect("extension registry poisoned");
        guard.knowledge_provider = provider;
    }

    pub fn knowledge_provider(&self) -> Option<Arc<dyn KnowledgeProvider>> {
        let guard = self.inner.read().expect("extension registry poisoned");
        guard.knowledge_provider.clone()
    }

    pub fn list_tool_provider_ids(&self) -> Vec<String> {
        let guard = self.inner.read().expect("extension registry poisoned");
        guard
            .tool_providers
            .iter()
            .map(|p| p.id().to_owned())
            .collect()
    }

    pub fn list_hook_ids(&self) -> Vec<String> {
        let guard = self.inner.read().expect("extension registry poisoned");
        guard.hooks.iter().map(|h| h.id().to_owned()).collect()
    }

    pub fn extra_tool_definitions(
        &self,
        agent: &AgentConfig,
        kind: SessionKind,
    ) -> Vec<ToolDefinition> {
        self.extra_tool_definitions_for_session(agent, kind, "")
    }

    pub fn extra_tool_definitions_for_session(
        &self,
        agent: &AgentConfig,
        kind: SessionKind,
        session_id: &str,
    ) -> Vec<ToolDefinition> {
        let providers = self.snapshot_providers();
        if providers.is_empty() {
            return Vec::new();
        }
        let mut defs = Vec::new();
        for provider in providers {
            for def in provider.tools_for_session_with_id(agent, kind, session_id) {
                if !defs
                    .iter()
                    .any(|existing: &ToolDefinition| existing.name == def.name)
                {
                    defs.push(def);
                }
            }
        }
        defs
    }

    pub fn resolve_hub_tool_scope(&self, name: &str) -> Option<HubToolScope> {
        let providers = self.snapshot_providers();
        for provider in providers {
            if let Some(scope) = provider.hub_tool_scope(name) {
                return Some(scope);
            }
        }
        None
    }

    pub fn resolve_tool_activation_policy(
        &self,
        name: &str,
        agent: &AgentConfig,
        session: &HotSession,
    ) -> ToolActivationPolicy {
        let providers = self.snapshot_providers();
        for provider in providers {
            if let Some(policy) = provider.tool_activation_policy(name, agent, session) {
                return policy;
            }
        }
        ToolActivationPolicy::Resident
    }

    pub fn tool_requires_network(&self, name: &str) -> bool {
        let providers = self.snapshot_providers();
        providers.iter().any(|p| p.requires_network(name))
    }

    pub fn collect_referenced_credential_ids(&self, name: &str, arguments: &Value) -> Vec<String> {
        let providers = self.snapshot_providers();
        let mut ids = Vec::new();
        for provider in providers {
            for id in provider.referenced_credential_ids(name, arguments) {
                let clean = id.trim();
                if !clean.is_empty() && !ids.iter().any(|x| x == clean) {
                    ids.push(clean.to_owned());
                }
            }
        }
        ids
    }

    pub fn classify_external_tool_safety(
        &self,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolSafetyClass> {
        let providers = self.snapshot_providers();
        if providers.is_empty() {
            return None;
        }
        // Only classify when a provider claims the tool; default fallback stays ExclusiveSerial.
        for provider in providers {
            let class = provider.classify_safety(name, arguments);
            if class != ToolSafetyClass::ExclusiveSerial {
                return Some(class);
            }
        }
        None
    }

    pub fn extra_system_prompts(&self, agent: &AgentConfig, kind: SessionKind) -> Vec<String> {
        self.extra_system_prompts_for_session(agent, kind, "")
    }

    pub fn extra_system_prompts_for_session(
        &self,
        agent: &AgentConfig,
        kind: SessionKind,
        session_id: &str,
    ) -> Vec<String> {
        let hooks = self.snapshot_hooks();
        if hooks.is_empty() {
            return Vec::new();
        }
        hooks
            .into_iter()
            .filter_map(|h| h.extra_system_prompt_for_session(agent, kind, session_id))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect()
    }

    pub fn resolve_session_plane_override(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
    ) -> Option<SessionPlaneOverride> {
        let hooks = self.snapshot_hooks();
        for hook in hooks {
            if let Some(plane) = hook.session_plane_override(agent, session) {
                return Some(plane);
            }
        }
        None
    }

    pub fn resolve_session_constitution(
        &self,
        agent: &AgentConfig,
        session_id: &str,
        kind: SessionKind,
        workspace_root: &Path,
    ) -> Option<SessionConstitution> {
        let hooks = self.snapshot_hooks();
        for hook in hooks {
            if let Some(constitution) =
                hook.session_constitution(agent, session_id, kind, workspace_root)
            {
                if !constitution.content.trim().is_empty() {
                    return Some(constitution);
                }
            }
        }
        None
    }

    pub async fn run_before_tool_hooks(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> ToolHookDecision {
        let hooks = self.snapshot_hooks();
        if hooks.is_empty() {
            return ToolHookDecision::Allow(arguments.clone());
        }
        let mut current_args = arguments.clone();
        for hook in hooks {
            match hook.before_tool_call(ctx, name, &current_args).await {
                ToolHookDecision::Allow(next_args) => current_args = next_args,
                ToolHookDecision::AskApproval(prompt) => {
                    return ToolHookDecision::AskApproval(prompt);
                }
                ToolHookDecision::Deny(reason) => return ToolHookDecision::Deny(reason),
            }
        }
        ToolHookDecision::Allow(current_args)
    }

    pub async fn run_after_tool_hooks(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
        mut output: ToolExecutionOutput,
    ) -> ToolExecutionOutput {
        let hooks = self.snapshot_hooks();
        for hook in hooks {
            output = hook.after_tool_call(ctx, name, arguments, output).await;
        }
        output
    }

    pub async fn execute_external_tool(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolExecutionOutput> {
        let providers = self.snapshot_providers();
        for provider in providers {
            if let Some(output) = provider.execute(ctx, name, arguments).await {
                return Some(output);
            }
        }
        None
    }

    pub async fn notify_turn_complete(&self, agent: &AgentConfig, outcome: &TurnOutcome) {
        let hooks = self.snapshot_hooks();
        for hook in hooks {
            hook.on_turn_complete(agent, outcome).await;
        }
    }

    fn snapshot_providers(&self) -> Vec<Arc<dyn ToolProvider>> {
        let guard = self.inner.read().expect("extension registry poisoned");
        guard.tool_providers.clone()
    }

    fn snapshot_hooks(&self) -> Vec<Arc<dyn RuntimeHook>> {
        let guard = self.inner.read().expect("extension registry poisoned");
        guard.hooks.clone()
    }
}
