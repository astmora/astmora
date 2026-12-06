pub mod agent;
pub mod archive;
pub mod board;
pub mod collab;
pub mod credential;
mod cron;
pub mod db;
pub mod error;
pub mod fts;
pub mod paths;
pub mod schedule;
pub mod session;
pub mod task;
pub mod trace;

pub use agent::{
    default_review_enabled, infer_agent_category, normalize_acp_device_field, normalize_device_id,
    normalize_workspace_dir, resolve_acp_host_device, resolve_hands_device, AgentConfig,
    AgentStore, TriggerMode, HUB_AGENT_ID, LOCAL_ACP_DEVICE_SENTINEL,
};
pub use archive::{
    ArchiveStore, ArchivedSessionSummary, FailedTrajectorySample, FrictionEventRow, HistoryRow,
    KernelHealthDiagnosis, KernelHealthIssue, KernelMetricRow, KernelModelMetricSummary,
    NewFrictionEvent, NewHistoryEntry, NewKernelMetric, PackAuditLogRow, ReviewTicketRecord,
    RunEventRow, TelemetryPruneReport, TelemetryRetentionPolicy, TrainingCandidateSummary,
};
pub use board::{
    AttentionItem, AttentionMutation, BoardDag, BoardStore, CreateDagNodeSpec, CreateDagRequest,
    DagNode, DagNodeMutation, DagNodeStatus, DagStatus, WindowAttention,
};
pub use collab::{CollabStore, DirectLink, DirectLinkStatus};
pub use credential::{
    host_matches_allowlist, mask_secret_value, redact_secrets_in_text, CredentialAuditEntry,
    CredentialAuthPlacement, CredentialAuthSpec, CredentialFilter, CredentialKind,
    CredentialScope, CredentialStore, CredentialSummary, CredentialView, ResolvedCredential,
    TempSecretFile, UpsertCredentialRequest,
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
    is_triad_session_id, triad_role_goal, HotSession, SessionEngine, SessionEntry, SessionKind,
    SessionStatus, SessionStore, SessionSummary, BUILDER_SESSION_ID, COACH_SESSION_ID,
    GUARDIAN_SESSION_ID, MAIN_SESSION_ID, REVIEW_SESSION_ID,
};
pub use task::{
    CreateCompactTaskRequest, EnqueueTaskOutcome, HubTask, HubTaskKind, HubTaskStatus,
    HubTaskStore,
};
pub use trace::{
    build_sanitized_replay_bundle, build_session_trace_summary, scrub_replay_json_value,
    ErrorCodeCount, FrictionKindSummary, NewTraceSpan, ReplayFailurePoint, ReplayTrajectoryStep,
    SanitizedReplayBundle, SessionTraceSummary, TraceDiagnoseReport, TracePainSession,
    TraceSpanKind, TraceSpanRow, TraceSpanStatus,
};
