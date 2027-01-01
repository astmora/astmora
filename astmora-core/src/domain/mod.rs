pub mod agent;
pub mod archive;
pub mod board;
pub mod collab;
pub mod credential;
pub mod cron;
pub mod db;
pub mod error;
pub mod fts;
pub mod paths;
pub mod schedule;
pub mod session;
pub mod shared_memory;
pub mod task;
pub mod trace;

pub use agent::{
    infer_agent_category, is_builtin_system_agent_id, is_governance_agent_id,
    is_protected_system_agent_id, normalize_acp_device_field, normalize_agent_nickname,
    normalize_device_id, normalize_workspace_dir, resolve_acp_host_device, resolve_hands_device,
    AgentConfig, AgentStore, TriggerMode, APP_BUILDER_AGENT_ID, APP_BUILDER_PLUGIN_ID,
    AUDIT_OFFICER_ID, BUILTIN_SYSTEM_AGENT_IDS, BUILD_OFFICER_ID, GATE_OFFICER_ID,
    GOVERNANCE_AGENT_IDS, HUB_AGENT_ID, LOCAL_ACP_DEVICE_SENTINEL,
};
pub use archive::{
    ArchiveStore, ArchivedSessionSummary, FailedTrajectorySample, FrictionEventRow, HistoryRow,
    KernelHealthDiagnosis, KernelHealthIssue, KernelMetricRow, KernelModelMetricSummary,
    NewFrictionEvent, NewHistoryEntry, NewKernelMetric, ReviewTicketRecord, RunEventRow,
    TelemetryPruneReport, TelemetryRetentionPolicy, TrainingCandidateSummary,
};
pub use board::{
    is_ephemeral_board_session_id, AttentionItem, AttentionMutation, BoardDag, BoardStore,
    CreateDagNodeSpec, CreateDagRequest, DagNode, DagNodeExecMode, DagNodeMutation,
    DagNodePlanMeta, DagNodeStatus, DagStatus, SessionPlanPhase, SessionPlanState, WindowAttention,
};
pub use collab::{CollabStore, DirectLink, DirectLinkStatus};
pub use credential::{
    host_matches_allowlist, mask_secret_value, redact_secrets_in_text, CredentialAuditEntry,
    CredentialAuthPlacement, CredentialAuthSpec, CredentialFilter, CredentialKind, CredentialScope,
    CredentialStore, CredentialSummary, CredentialSyncMergeStats, CredentialSyncRecord,
    CredentialView, ResolvedCredential, TempSecretFile, UpsertCredentialRequest,
};
pub use db::{open_shared_in_memory, open_shared_sqlite, SharedSqlite};
pub use error::DomainError;
pub use fts::{build_fts_and_query, build_fts_or_query, build_fts_query, tokenize_for_fts};
pub use paths::{
    atomic_write_bytes, atomic_write_json, default_vault_dir, normalize_domain_slug,
    read_vault_path_config, register_workspace_vault_root, registered_workspace_vault_root,
    resolve_vault_dir_with_workspace, validate_id, vault_config_path, write_vault_path_config,
    DataPaths, VaultPathConfig, AI_VAULT_SUBDIR,
};
pub use schedule::{
    format_local_time, parse_run_at, CreateScheduleRequest, DelayUnit, Schedule, ScheduleDelay,
    ScheduleKind, ScheduleStatus, ScheduleStore, ScheduleTarget,
};
pub use session::{
    derive_session_title_from_text, hub_mind_role_goal, hub_mind_short_label,
    is_hub_introspection_session_id, is_hub_mind_session_id, is_internal_background_session_id,
    is_live_branch_session_id, is_mesh_ask_session_id, is_triad_session_id, HotSession,
    HubBrainRole, HubForkRole, SessionEngine, SessionEntry, SessionKind, SessionStatus,
    SessionStore, SessionSummary, BRAIN_OPS_SESSION_ID, BUILDER_SESSION_ID, COACH_SESSION_ID,
    EVOLVE_SESSION_PREFIX, GUARDIAN_SESSION_ID, HUB_MIND_SESSION_IDS, LIVE_BRANCH_PREFIX,
    MAIN_SESSION_ID, RETIRED_HUB_MIND_SESSION_IDS, REVIEW_SESSION_ID,
    SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS, SQL_EXCLUDE_INTERNAL_BACKGROUND_SESSIONS,
};
pub use shared_memory::{
    BranchFactInput, BranchMergeMode, BranchMergeRecord, BranchMergeStatus, NewBranchMerge,
    SharedFactRecord, SharedMemoryStore,
};
pub use task::{
    CreateCompactTaskRequest, EnqueueTaskOutcome, HubTask, HubTaskKind, HubTaskStatus, HubTaskStore,
};
pub use trace::{
    build_sanitized_replay_bundle, build_session_trace_summary, scrub_replay_json_value,
    ErrorCodeCount, FrictionKindSummary, NewTraceSpan, ReplayFailurePoint, ReplayTrajectoryStep,
    SanitizedReplayBundle, SessionTraceSummary, TraceDiagnoseReport, TracePainSession,
    TraceSpanKind, TraceSpanRow, TraceSpanStatus,
};
