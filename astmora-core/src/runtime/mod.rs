pub mod ast_engine;
pub mod bash_condenser;
pub mod board_ops;
pub mod checkpoint;
pub mod codemode;
pub mod compact;
pub mod context;
pub mod credential_ops;
pub mod decision_router;
pub mod distill;
pub mod edit_engine;
pub mod engine;
pub mod events;
pub mod extensions;
mod fork;
pub mod git;
pub mod guide;
#[cfg(feature = "evals")]
pub mod harness_eval;
pub mod hooks;
pub mod hub_ops;
#[cfg(feature = "evals")]
pub mod kernel_bench;
pub mod lifecycle;
pub mod loop_guard;
pub mod lsp;
pub mod mcp;
pub mod mcp_bridge;
#[cfg(feature = "evals")]
pub mod memory_bench;
mod meta_tools;
pub mod patch;
pub mod plugin_hooks;
pub mod policy_file;
pub mod prompt;
pub mod prune;
pub mod pty;
pub mod related_tests;
pub mod sandbox;
pub mod scheduler;
pub mod security;
pub mod session_tree;
pub mod steering;
pub mod symbols;
mod tool_defs;
pub mod tool_pipeline;
pub mod tools;
pub mod tournament;
pub mod trace;
pub mod wave_scheduler;
pub mod web;
pub mod worktree;

#[cfg(test)]
mod acp_parity_tests;
#[cfg(test)]
mod coding_upgrade_tests;
#[cfg(test)]
mod decision_plan_tests;
#[cfg(test)]
mod tests;

pub use ast_engine::{AstCallEdge, AstHoverInfo, AstLang, AstReference, AstSymbolSpan};
pub use board_ops::{BoardContextMode, BoardCounts, BoardSnapshot, WindowAttentionView};
pub use checkpoint::{
    CheckpointStore, CheckpointSummary, FileSnapshot, RewindReport, RewindUndoSummary,
    TurnCheckpoint, UndoRewindReport,
};
pub use codemode::CodemodeStore;
pub use compact::{
    render_compact_prompt, CompactPolicy, SessionHealthReport, SESSION_COMPACT_CAPABILITY_ID,
};
pub use context::{
    AssembleOptions, AssembledContext, ContextBudget, ContextManager, ContextPolicy,
    EmergencyPrefixAnchor,
};
pub use credential_ops::{
    CredentialFieldSpec, CredentialPromptBroker, CredentialPromptRequest,
    CredentialPromptResolution,
};
pub use decision_router::{
    interpret_systemone_response, parse_explicit_route_command, DecisionRouteInput,
    DecisionRouteResult, DecisionRouter, DecisionRouterConfig, IntentRoute, RecentTurnDigest,
    DEFAULT_PLAN_MAX_PARALLEL_WINDOWS,
};
pub use distill::{DistillReport, DistillSkipReason, MemoryDistillConfig};
pub use engine::{
    EnduranceMaintenanceReport, EnduranceSweepReport, Runtime, RuntimeMode, RuntimePolicy,
    TurnOutcome, TurnRequest,
};
pub use events::{BroadcastEvent, RuntimeEvent};
pub use extensions::{
    ExtensionRegistry, HubToolScope, KnowledgeCapabilities, KnowledgeHit, KnowledgeProvider,
    KnowledgeSearchRequest, KnowledgeSectionContent, KnowledgeSectionRequest,
    KnowledgeTreeRequest, MemoryScopeContext, PreTurnRecallRequest, RemoteAcpExecutor,
    RemoteDeviceContext, RemoteWorkspaceExecutor, RuntimeHook, SessionConstitution,
    SessionPlaneOverride, ToolActivationPolicy, ToolApprovalPrompt, ToolContext, ToolHookDecision,
    ToolProvider, TurnOriginDevice,
};
pub use fork::{ForkRunRecord, ForkRunStatus};
pub use git::{
    DiffFile, DiffHunk, DiffLine, DiffLineKind, GitCommitSummary, GitFileKind, GitFileStatus,
    GitRepoStatus, GitWorktreeListEntry,
};
pub use guide::{
    agent_guide_path, append_evolution_clause, apply_guide_evolution_op,
    build_live_guide_sync_bundle, build_live_guide_sync_bundle_with_constitution,
    classify_context_route, default_guide_path, generate_default_guide_template, guides_dir,
    load_agent_guide, restore_guide_snapshot, write_agent_guide, GuideClauseOp,
    GuideEvolutionOutcome, LoadedGuide, RouteChannel, RouteDecision, EVOLUTION_SECTION_HEADING,
    MAX_EVOLUTION_CLAUSES,
};
#[cfg(feature = "evals")]
pub use harness_eval::{
    run_harness_eval, run_tier2_golden_eval, EvalSuiteScope, GoldenCaseSpec, GoldenManifest,
    HarnessEvalOptions, HarnessEvalReport, Tier2CaseOutcome, Tier2EvalReport,
};
pub use hooks::{ProjectHookRunner, PROJECT_HOOKS_EXTENSION_ID};
#[cfg(feature = "evals")]
pub use kernel_bench::{run_sealed_kernel_bench, KernelBenchReport, KernelBenchScenarioOutcome};
pub use lifecycle::{
    process_panic_count, read_soul_snapshot, record_process_panic, soul_snapshot_path,
    write_soul_snapshot, PendingTaskCarryover, RuntimeStatus, SoulSnapshot,
};
pub use loop_guard::{DoomLoopDetector, LoopGuardAction};
pub use lsp::{EditDiagnostic, LspLanguage, LspManager};
pub use mcp_bridge::{McpBridgeContext, McpBridgeResponse, McpHandsMode, MCP_PROTOCOL_VERSION};
#[cfg(feature = "evals")]
pub use memory_bench::{
    run_live_memory_cognitive_bench, run_memory_endurance_bench, LiveCaseOutcome,
    LiveMemoryBenchReport, MemoryBenchConfig, MemoryBenchReport, MemoryBenchScenarioOutcome,
};
pub use policy_file::{
    glob_match, load_layered_project_policy, persist_project_approval_key,
    persist_project_policy_snapshot, resolve_policy_file_path, scaffold_project_policy_template,
    HookEvent, HookRule, LoadedProjectPolicy, PolicyFileConfig,
};
pub use pty::PtyManager;
pub use related_tests::find_related_tests_hint;
pub use sandbox::{probe_sandbox_status, SandboxConfig, SandboxLevel, SandboxStatus};
pub use meta_tools::ProvisionProjectTeamSpec;
pub use scheduler::SchedulerConfig;
pub use security::{
    detect_mutating_git_command, is_read_only_git_guard_env_enabled, ApprovalBroker,
    ApprovalDecision, ApprovalRequest, GuardVerdict, MutatingGitViolation, PermissionMode,
    ReviewStageSpec, RiskLevel, SecurityPolicy, READ_ONLY_GIT_GUARD_ENV,
};
pub use session_tree::{
    BranchMutationResult, BranchSummaryView, SessionBranchNode, SessionTreeStore,
};
pub use steering::{
    classify_turn_intent, evaluate_focus_nudge, is_discovery_bash_command,
    is_non_coding_walkthrough_category, is_readonly_bash_command, TurnFrictionTracker, TurnIntent,
};
pub use symbols::{DiagnosticEntry, SourceLang, SymbolEntry};
pub use tool_defs::{bridge_hands_tool_definitions, bridge_tool_definitions, ToolSurfaceMode};
pub use tool_pipeline::{
    classify_tool_error_code, enrich_tool_error_output, finalize_and_record_tool_output,
    recovery_hint_for_error, ToolErrorCode,
};
pub use tools::{ToolExecutionOutput, ToolSafetyClass};
pub use tournament::{
    run_turn_with_tournament, CandidateEvidence, TournamentMode, TournamentSummary,
    TOURNAMENT_MODE_ENV,
};
pub use trace::{
    classify_raw_tool_error_code, summarize_tool_args_json, summarize_tool_output_json,
    TraceCollector,
};
pub use wave_scheduler::{
    nodes_conflict, normalize_scope_path, path_prefix_overlaps, select_dispatchable_wave_nodes,
    PlanDagNodeInput, WaveDispatchReport, WaveDispatchedNode, WaveSelection,
};
pub use web::{
    execute_web_fetch, execute_web_search, inspect_web_providers, WebFetchOutcome,
    WebRuntimeContext, WebSearchHit, WebSearchOutcome,
};
pub use worktree::{
    DevBranchCommit, DevBranchStatus, WorktreeFinalizeOutcome, WorktreeManager,
    WorktreeMergeResult, WorktreeRecord, WorktreeRemoveResult, WorktreeStatus, EVOLVE_DEV_BRANCH,
};
