use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc, Mutex, RwLock, Weak,
    },
    time::{Duration, Instant},
};

use chrono::Utc;
use serde_json::{json, Value};
use tokio::sync::{broadcast, Notify};
use uuid::Uuid;

use crate::{
    bus::{
        notices::{AttentionLevel, NewNotice, ServiceNoticeLevel},
        AttentionBus, BusGatekeeperBridge, ChoiceCard, ChoiceStatus, GatekeeperState,
    },
    config::ConfigStore,
    devices::DeviceHub,
    domain::{
        hub_mind_short_label, is_hub_mind_session_id, DomainError, HotSession, HubBrainRole,
        HubForkRole, SessionEngine, SessionKind, SessionStatus, SharedSqlite, BRAIN_OPS_SESSION_ID,
        HUB_AGENT_ID, HUB_MIND_SESSION_IDS, MAIN_SESSION_ID, RETIRED_HUB_MIND_SESSION_IDS,
    },
    plugins::PluginRegistry,
    runtime::{
        ApprovalRequest, BroadcastEvent, ForkRunStatus, RiskLevel, Runtime, RuntimeEvent,
        ToolProvider, TurnOutcome, TurnRequest,
    },
};

use super::directives::{
    CreateDirectiveInput, DirectiveReportTransition, DirectiveStatus, DirectiveStore,
    EnqueueMainEventInput, HubDirectiveRecord, MainEventKind, MainEventRecord, MainEventSeverity,
};
use super::feedback::{
    is_trivial_feedback_group_chatter, sanitize_anomaly_text, severity_priority, FeedbackRecord,
    FeedbackStore, FeedbackSubmitOutcome, SubmitFeedbackInput,
};
use super::scope_lock::ScopeLockRegistry;
use super::store::{
    approval_red_line_reason, HubAutonomyPolicy, HubDecisionKind, HubDecisionRecord,
    HubDecisionStatus, HubDecisionStore, HubGatekeeperPolicy,
};
use super::tools::HubControlToolProvider;

const INCIDENT_COOLDOWN_SECS: u64 = 600;
const MAIN_EVENT_DIGEST_PREFIX: &str = "[事件 · 执行脑回报汇总]";
const MAIN_DIGEST_TIMEOUT_API_SECS: u64 = 180;
const MAIN_DIGEST_TIMEOUT_ACP_SECS: u64 = 240;
const MAX_HUB_EPHEMERAL_WORKERS: usize = 3;
const DEFAULT_HUB_BG_WORKER_MODEL: &str = "MiniMax-M4";

/// Autonomous/system directive sources on `intelligence-hub` that execute in isolated, stateless
/// ephemeral `bg-worker-*` sessions rather than occupying the Single True Brain (`brain-ops`).
pub(crate) fn is_ephemeral_hub_directive_source(source: &str) -> bool {
    matches!(
        source.trim(),
        "autonomy_evolution_patrol"
            | "autonomy_ops_heal"
            | "autonomy_long_term"
            | "autonomy_plugin_event"
            | "sensor_anomaly"
            | "feedback_group"
            | "feedback_group_watcher"
            | "evolve_dev_review"
            | "pulse"
    )
}

fn ephemeral_worker_slug(source: &str) -> &'static str {
    match source.trim() {
        "autonomy_evolution_patrol" => "patrol",
        "autonomy_ops_heal" | "sensor_anomaly" => "heal",
        "autonomy_long_term" => "longterm",
        "autonomy_plugin_event" => "plugin",
        "feedback_group" | "feedback_group_watcher" => "triage",
        "evolve_dev_review" => "review",
        "pulse" => "pulse",
        _ => "job",
    }
}

#[derive(Clone, Debug)]
struct ActiveDirectiveSlot {
    directive_id: String,
    priority: i64,
    preempted: Arc<AtomicBool>,
    worker_session_id: String,
    title: String,
    source: String,
    started_at: String,
}

#[derive(Clone, Debug)]
struct P0OwnerBridgeEntry {
    agent_id: String,
    caller_session_id: String,
    exec_session_id: String,
    started_at: String,
}

/// Execution slot allocated for an interactive `P0 OwnerLive` turn on ANY agent:
/// - `PrimaryBrain`: that agent's `brain-ops` is free (or just preempted a background directive)
///   → run directly on `brain-ops` with zero fork overhead and 100% KV cache reuse.
/// - `AutoFork`: another live owner window is currently executing on that agent's `brain-ops`
///   → immediately run on an isolated cloned `bg-live-<8hex>` branch in true parallel and
///   auto-Squash-Merge back into that agent's `brain-ops` on completion!
pub enum P0ExecAllocation {
    PrimaryBrain {
        guard: P0OwnerBridgeGuard,
    },
    AutoFork {
        branch_session_id: String,
        guard: P0OwnerBridgeGuard,
    },
}

/// RAII guard tracking an active interactive `P0 OwnerLive` bridge from any tab (`main`/`chat-*`)
/// onto an agent's `brain-ops` or concurrent `bg-live-*` auto-fork.
pub struct P0OwnerBridgeGuard {
    svc: HubControlService,
    agent_id: String,
    caller_session_id: String,
    exec_session_id: String,
}

impl Drop for P0OwnerBridgeGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.svc.0.p0_owner_bridges.lock() {
            let key = (self.agent_id.clone(), self.caller_session_id.clone());
            if map
                .get(&key)
                .is_some_and(|e| e.exec_session_id == self.exec_session_id)
            {
                map.remove(&key);
            }
        }
        self.svc.emit_agent_brains_updated(&self.agent_id);
        self.svc.notify_directive_bus();
    }
}

fn select_unanswered_main_digest_seqs(
    rows: &[crate::domain::HistoryRow],
    min_seq_exclusive: i64,
) -> Vec<i64> {
    let mut stale_seqs = Vec::new();
    if min_seq_exclusive > 0 {
        let tail_slice: Vec<_> = rows.iter().filter(|r| r.seq > min_seq_exclusive).collect();
        let has_reply = tail_slice
            .iter()
            .any(|r| r.role == "assistant" || r.role == "tool");
        if !has_reply {
            for row in tail_slice {
                if row.role == "user"
                    && row
                        .content
                        .trim_start()
                        .starts_with(MAIN_EVENT_DIGEST_PREFIX)
                {
                    stale_seqs.push(row.seq);
                }
            }
        }
    } else {
        for row in rows.iter().rev() {
            if row.role == "user"
                && row
                    .content
                    .trim_start()
                    .starts_with(MAIN_EVENT_DIGEST_PREFIX)
            {
                stale_seqs.push(row.seq);
            } else {
                break;
            }
        }
    }
    stale_seqs
}

fn is_silent_background_source(source: &str) -> bool {
    let s = source.trim();
    s.starts_with("autonomy_")
        || s == "sensor_anomaly"
        || s == "hub_direct"
        || s == "feedback_group"
        || s == "specialist_local_reflect"
}

fn resolve_directive_event_severity(
    directive_source: &str,
    status: DirectiveStatus,
    urgent: bool,
) -> MainEventSeverity {
    if urgent || status == DirectiveStatus::WaitingDecision {
        MainEventSeverity::Urgent
    } else if matches!(
        directive_source.trim(),
        "autonomy_evolution_patrol" | "specialist_local_reflect" | "sensor_anomaly"
    ) {
        // Background self-evolution, local reflection, and 0-token anomaly self-heal patrols stay
        // non-intrusive even on failure so unconfigured models or broken infra never spam the
        // owner's main chat window (real escalations use `waiting_decision` + `urgent`).
        MainEventSeverity::Silent
    } else if status == DirectiveStatus::Failed {
        MainEventSeverity::Normal
    } else if is_silent_background_source(directive_source) {
        MainEventSeverity::Silent
    } else {
        MainEventSeverity::Normal
    }
}

pub(crate) fn is_deterministic_model_config_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("model not found")
        || lower.contains("not installed or available")
        || lower.contains("no remote acp executor")
        || lower.contains("missing api key")
}

struct InFlightKeyGuard {
    inner: Arc<HubControlInner>,
    key: String,
}

impl Drop for InFlightKeyGuard {
    fn drop(&mut self) {
        if let Ok(mut keys) = self.inner.in_flight_keys.lock() {
            keys.remove(&self.key);
        }
    }
}

pub(crate) fn incident_dedupe_key(agent_id: &str, category: &str, title: &str) -> String {
    let bytes = title.as_bytes();
    for (idx, b) in bytes.iter().enumerate() {
        if *b == b'#' {
            let digits: String = title[idx + 1..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if !digits.is_empty() && digits.len() <= 6 {
                return format!("incident:issue:{digits}");
            }
        }
    }
    let trimmed = title.trim();
    let stripped = trimmed
        .rfind("连续失败")
        .and_then(|pos| {
            let tail = trimmed[pos + "连续失败".len()..].trim();
            if tail.ends_with('次') {
                Some(trimmed[..pos].trim())
            } else {
                None
            }
        })
        .unwrap_or(trimmed);
    let norm_title: String = stripped.chars().take(48).collect();
    format!(
        "incident:{}:{}:{}",
        agent_id.trim(),
        category.trim(),
        norm_title
    )
}

/// #87 缺陷②：判断一条会话尾部记录是否为「未获回复的委派回调」。
/// 会话历史按 seq 倒序返回（最新在前），尾部=第一条；回调正文由 fork 回调
/// 管线写入（`[Delegation Completed]` / `[Background Fork Completed]` 前缀）。
pub(crate) fn has_replayed_callback_tail_in_db(
    db: &SharedSqlite,
    session_id: &str,
    tail_seq: i64,
) -> bool {
    let cutoff = (Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
    let Ok(conn) = db.lock() else {
        return true; // fail closed to avoid replay loops if DB lock poisoned
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT payload_json FROM run_events
         WHERE agent_id = ?1 AND session_id = ?2
           AND kind = 'delegation_callback_replayed'
           AND created_at >= ?3
         ORDER BY id DESC LIMIT 50",
    ) else {
        return false;
    };
    let Ok(rows) = stmt.query_map(
        rusqlite::params![HUB_AGENT_ID, session_id, cutoff],
        |row| row.get::<_, String>(0),
    ) else {
        return false;
    };
    for payload in rows.flatten() {
        if let Ok(v) = serde_json::from_str::<Value>(&payload) {
            if v["tail_seq"].as_i64() == Some(tail_seq) {
                return true;
            }
        }
    }
    false
}
pub(crate) fn is_unresponded_callback_tail(
    tail_role: &str,
    tail_content: &str,
    next_role: Option<&str>,
) -> bool {
    if tail_role != "user" {
        return false;
    }
    let is_callback = tail_content.contains("[Delegation Completed]")
        || tail_content.contains("[Background Fork Completed]");
    if !is_callback {
        return false;
    }
    // 倒序列表里紧随其后的（即时间上更早的）一条不参与判定：尾部本身是 user
    // 回调即可判定「助手未回复」——若助手已回复，最后一条必是 assistant。
    // next_role 仅用于防御性校验（供测试断言语义）。
    let _ = next_role;
    true
}

/// #87 缺陷①：run_events `hub_delegated` 在途委派账本条目（重启排空 fail-safe 的扫描对象）。
#[derive(Clone, Debug)]
pub(crate) struct DelegationLedgerEntry {
    pub task_id: String,
    pub target_agent_id: String,
    /// 委派发起时所在的中枢脑会话（`hub_delegated` 事件的 session_id）。
    pub callback_session_id: String,
    pub task_text: String,
    pub created_at: String,
}

/// #87 缺陷① fail-safe 状态词：在途 delegation / brain turn 因重启被取消时的可恢复标记，
/// 复用 Triad run 的 `aborted_on_restart` 语义先例（triad/mod.rs recover_on_startup 同词）。
pub(crate) const DELEGATION_ABORTED_ON_RESTART: &str = "delegation_aborted_on_restart";

/// 纯函数核心（#87 缺陷①）：判定哪些在途委派因重启丢失，须标记 `aborted_on_restart`
/// 并交由重启后恢复器 `recover_aborted_delegations_on_restart` 自动续派，而非静默丢失：
/// - `delivered_task_ids`：已回投完成回调（`fork_callback_delivered` 的 fork_session_ids /
///   `collab_reply` 的 task_id）的委派 → 已闭环，不判丢失；
/// - `already_marked_task_ids`：已落 `delegation_aborted_on_restart` 标记的委派 →
   /// 幂等防重（重启循环 / 并发双跑不会触发第二次续派）。
pub(crate) fn classify_lost_delegations(
    delegated: &[DelegationLedgerEntry],
    delivered_task_ids: &HashSet<String>,
    already_marked_task_ids: &HashSet<String>,
) -> Vec<DelegationLedgerEntry> {
    delegated
        .iter()
        .filter(|e| !e.task_id.trim().is_empty())
        .filter(|e| !delivered_task_ids.contains(&e.task_id))
        .filter(|e| !already_marked_task_ids.contains(&e.task_id))
        .cloned()
        .collect()
}

#[derive(Clone)]
pub struct HubControlService(pub(super) Arc<HubControlInner>);

pub(super) struct HubControlInner {
    pub db: SharedSqlite,
    pub runtime: Runtime,
    pub bus: AttentionBus,
    pub config: ConfigStore,
    pub decisions: HubDecisionStore,
    pub directives: DirectiveStore,
    pub feedback: FeedbackStore,
    pub plugins: PluginRegistry,
    pub workspace_root: PathBuf,
    pub devices: DeviceHub,
    pub(super) groups: RwLock<Option<crate::groups::GroupManager>>,
    pub(super) autonomy_kernel: RwLock<Option<crate::autonomy::AutonomyKernel>>,
    pub(super) task_center: RwLock<Option<crate::tasks::TaskCenterService>>,
    policy: RwLock<HubGatekeeperPolicy>,
    pub(super) autonomy_policy: RwLock<HubAutonomyPolicy>,
    pub scope_locks: ScopeLockRegistry,
    bus_notify: Arc<Notify>,
    active_brain_directives: Mutex<HashMap<(String, String), ActiveDirectiveSlot>>,
    active_ephemeral_workers: Mutex<HashMap<String, ActiveDirectiveSlot>>,
    p0_owner_bridges: Mutex<HashMap<(String, String), P0OwnerBridgeEntry>>,
    main_digest_in_flight: Mutex<HashSet<String>>,
    main_digest_retry: Mutex<HashMap<String, (u32, Option<Instant>)>>,
    in_flight_keys: Mutex<HashSet<String>>,
    incident_cooldowns: Mutex<HashMap<String, Instant>>,
    approval_reviewing: Mutex<HashSet<String>>,
    approval_escalated_meta: Mutex<HashMap<String, (Option<String>, Option<String>)>>,
    pub(super) router_quota_cache:
        Mutex<Option<(Instant, Option<super::router_quota::RouterQuotaSnapshot>)>>,
    pub(super) dirty_repo_cache: Mutex<Option<(Instant, Vec<super::sensor::DirtyRepoDebt>)>>,
    last_anomaly_scan_at: Mutex<Option<Instant>>,
    last_anomaly_dispatch_at: Mutex<Option<Instant>>,
    anomaly_scan_in_flight: AtomicBool,
    evolution_mode: AtomicU8,
    feedback_group_poll_in_flight: AtomicBool,
    last_feedback_group_poll_at: Mutex<Option<Instant>>,
}

struct DirectiveExecutionGuard {
    svc: HubControlService,
    agent_id: String,
    brain_sid: String,
    directive_id: String,
}

impl Drop for DirectiveExecutionGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.svc.0.active_brain_directives.lock() {
            let key = (self.agent_id.clone(), self.brain_sid.clone());
            if map.get(&key).is_some_and(|v| v.directive_id == self.directive_id) {
                map.remove(&key);
            }
        }
        self.svc.emit_agent_brains_updated(&self.agent_id);
        self.svc.notify_directive_bus();
    }
}

struct EphemeralWorkerGuard {
    svc: HubControlService,
    worker_sid: String,
    directive_id: String,
}

impl Drop for EphemeralWorkerGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.svc.0.active_ephemeral_workers.lock() {
            if map
                .get(&self.worker_sid)
                .is_some_and(|v| v.directive_id == self.directive_id)
            {
                map.remove(&self.worker_sid);
            }
        }
        self.svc.emit_brains_updated();
        self.svc.notify_directive_bus();
    }
}

struct DigestFlagGuard {
    svc: HubControlService,
    agent_id: String,
}

impl Drop for DigestFlagGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.svc.0.main_digest_in_flight.lock() {
            set.remove(&self.agent_id);
        }
        self.svc.notify_directive_bus();
    }
}

struct HubControlRuntimeHook;

#[async_trait::async_trait]
impl astmora_core::runtime::RuntimeHook for HubControlRuntimeHook {
    fn id(&self) -> &str {
        "hub-control-runtime-hook"
    }

    fn session_plane_override(
        &self,
        agent: &astmora_core::domain::AgentConfig,
        session: &astmora_core::domain::HotSession,
    ) -> Option<astmora_core::runtime::SessionPlaneOverride> {
        if !agent.is_hub || session.kind != astmora_core::domain::SessionKind::Background {
            return None;
        }
        let cap = session.capability.as_deref().map(str::trim);
        if cap == Some("hub_gatekeeper") || session.id.starts_with("bg-gatekeeper-") {
            Some(astmora_core::runtime::SessionPlaneOverride::Gatekeeper)
        } else if cap == Some("hub_bg_worker") || session.id.starts_with("bg-worker-") {
            Some(astmora_core::runtime::SessionPlaneOverride::OpsBrain)
        } else {
            None
        }
    }

    fn session_constitution(
        &self,
        agent: &astmora_core::domain::AgentConfig,
        session_id: &str,
        kind: astmora_core::domain::SessionKind,
        workspace_root: &Path,
    ) -> Option<astmora_core::runtime::SessionConstitution> {
        if !agent.is_hub {
            return None;
        }
        super::mind::load_hub_constitution_for_session(workspace_root, session_id, kind)
    }
}

impl HubControlService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: SharedSqlite,
        runtime: Runtime,
        bus: AttentionBus,
        config: ConfigStore,
        plugins: PluginRegistry,
        workspace_root: PathBuf,
        devices: DeviceHub,
    ) -> Result<Self, DomainError> {
        let decisions = HubDecisionStore::from_shared(db.clone())?;
        let directives = DirectiveStore::from_shared(db.clone())?;
        let feedback = FeedbackStore::from_shared(db.clone())?;
        let initial_policy = HubDecisionStore::load_policy(&config);
        let initial_autonomy_policy = HubDecisionStore::load_autonomy_policy(&config);
        runtime.register_hook(Arc::new(HubControlRuntimeHook));
        Ok(Self(Arc::new(HubControlInner {
            db,
            runtime,
            bus,
            config,
            decisions,
            directives,
            feedback,
            plugins,
            workspace_root,
            devices,
            groups: RwLock::new(None),
            autonomy_kernel: RwLock::new(None),
            task_center: RwLock::new(None),
            policy: RwLock::new(initial_policy),
            autonomy_policy: RwLock::new(initial_autonomy_policy),
            scope_locks: ScopeLockRegistry::new(),
            bus_notify: Arc::new(Notify::new()),
            active_brain_directives: Mutex::new(HashMap::new()),
            active_ephemeral_workers: Mutex::new(HashMap::new()),
            p0_owner_bridges: Mutex::new(HashMap::new()),
            main_digest_in_flight: Mutex::new(HashSet::new()),
            main_digest_retry: Mutex::new(HashMap::new()),
            in_flight_keys: Mutex::new(HashSet::new()),
            incident_cooldowns: Mutex::new(HashMap::new()),
            approval_reviewing: Mutex::new(HashSet::new()),
            approval_escalated_meta: Mutex::new(HashMap::new()),
            router_quota_cache: Mutex::new(None),
            dirty_repo_cache: Mutex::new(None),
            last_anomaly_scan_at: Mutex::new(Some(Instant::now())),
            last_anomaly_dispatch_at: Mutex::new(None),
            anomaly_scan_in_flight: AtomicBool::new(false),
            evolution_mode: AtomicU8::new(crate::autonomy::EvolutionMode::resolve_from_env().to_u8()),
            feedback_group_poll_in_flight: AtomicBool::new(false),
            last_feedback_group_poll_at: Mutex::new(None),
        })))
    }

    pub fn evolution_mode(&self) -> crate::autonomy::EvolutionMode {
        crate::autonomy::EvolutionMode::from_u8(self.0.evolution_mode.load(Ordering::SeqCst))
    }

    pub fn set_evolution_mode(&self, mode: crate::autonomy::EvolutionMode) {
        self.0.evolution_mode.store(mode.to_u8(), Ordering::SeqCst);
        if let Some(kernel) = self.autonomy_kernel() {
            kernel.set_evolution_mode(mode);
        }
    }

    pub fn workspace_root(&self) -> &Path {
        &self.0.workspace_root
    }

    pub fn policy(&self) -> HubGatekeeperPolicy {
        self.0
            .policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn update_policy(
        &self,
        next: HubGatekeeperPolicy,
    ) -> Result<HubGatekeeperPolicy, DomainError> {
        let saved = HubDecisionStore::save_policy(&self.0.config, next)?;
        {
            let mut guard = self.0.policy.write().unwrap_or_else(|e| e.into_inner());
            *guard = saved.clone();
        }
        self.0.bus.emit_gatekeeper_updated();
        Ok(saved)
    }

    pub fn autonomy_policy(&self) -> HubAutonomyPolicy {
        self.0
            .autonomy_policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn update_autonomy_policy(
        &self,
        next: HubAutonomyPolicy,
    ) -> Result<HubAutonomyPolicy, DomainError> {
        let saved = HubDecisionStore::save_autonomy_policy(&self.0.config, next)?;
        // Mirror policy switches into the autonomy kernel so disabling autonomy or self-evolution
        // takes effect immediately on the background pump.
        if let Some(kernel) = self.autonomy_kernel() {
            kernel.sync_policy_flags(
                saved.enabled,
                saved.allow_self_evolution,
                saved.auto_promote_long_term,
            );
            kernel.sync_patrol_policy(
                saved.proactive_patrol_enabled,
                saved.proactive_patrol_idle_mins,
                saved.proactive_patrol_daily_cap,
            );
        }
        {
            let mut guard = self
                .0
                .autonomy_policy
                .write()
                .unwrap_or_else(|e| e.into_inner());
            *guard = saved.clone();
        }
        if saved.fixed_brain_windows {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let svc = self.clone();
                handle.spawn(async move {
                    svc.ensure_fixed_brains_bootstrapped().await;
                });
            }
        }
        self.0.bus.emit_gatekeeper_updated();
        Ok(saved)
    }

    pub fn decisions(&self) -> &HubDecisionStore {
        &self.0.decisions
    }

    pub fn directives(&self) -> &DirectiveStore {
        &self.0.directives
    }

    pub fn feedback(&self) -> &FeedbackStore {
        &self.0.feedback
    }

    pub fn scope_locks(&self) -> &ScopeLockRegistry {
        &self.0.scope_locks
    }

    /// Allocates an execution session for an interactive `P0 OwnerLive` turn on ANY agent
    /// (Hub or specialist):
    /// - When that agent's `brain-ops` is free (or running a lower-priority background directive
    ///   that gets preempted immediately), allocates `PrimaryBrain` (`brain-ops`).
    /// - When ANOTHER owner window/device is already actively executing on that agent's
    ///   `brain-ops`, allocates an immediate concurrent `AutoFork` (`bg-live-<8hex>`) so
    ///   multi-window requests NEVER block in a serial queue — and auto-Squash-Merge back!
    pub fn acquire_p0_exec_target(&self, agent_id: &str, caller_session_id: &str) -> P0ExecAllocation {
        let aid = if agent_id.trim().is_empty() {
            HUB_AGENT_ID.to_owned()
        } else {
            agent_id.trim().to_owned()
        };
        let caller = caller_session_id.trim().to_owned();
        let preempted_directive = self.preempt_agent_brain_for_owner(&aid);
        let now = Utc::now().to_rfc3339();
        let key = (aid.clone(), caller.clone());
        let mut map = self
            .0
            .p0_owner_bridges
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let another_owner_holds_brain = map.values().any(|e| {
            e.agent_id == aid
                && e.exec_session_id == BRAIN_OPS_SESSION_ID
                && e.caller_session_id != caller
        });
        let same_owner_holds_brain = map
            .get(&key)
            .is_some_and(|e| e.exec_session_id == BRAIN_OPS_SESSION_ID);
        let runtime_brain_busy_untracked = !preempted_directive
            && !same_owner_holds_brain
            && self.0.runtime.is_session_active(&aid, BRAIN_OPS_SESSION_ID);

        if caller != BRAIN_OPS_SESSION_ID && (another_owner_holds_brain || runtime_brain_busy_untracked) {
            let branch_sid = format!(
                "{}{}",
                astmora_core::domain::LIVE_BRANCH_PREFIX,
                &Uuid::new_v4().simple().to_string()[..8]
            );
            map.insert(
                key,
                P0OwnerBridgeEntry {
                    agent_id: aid.clone(),
                    caller_session_id: caller.clone(),
                    exec_session_id: branch_sid.clone(),
                    started_at: now,
                },
            );
            drop(map);
            self.emit_agent_brains_updated(&aid);
            tracing::info!(
                agent_id = %aid,
                caller_session_id = %caller,
                branch_session_id = %branch_sid,
                "multi-window concurrency: auto-forking live Single-Brain branch"
            );
            P0ExecAllocation::AutoFork {
                branch_session_id: branch_sid.clone(),
                guard: P0OwnerBridgeGuard {
                    svc: self.clone(),
                    agent_id: aid,
                    caller_session_id: caller,
                    exec_session_id: branch_sid,
                },
            }
        } else {
            map.insert(
                key,
                P0OwnerBridgeEntry {
                    agent_id: aid.clone(),
                    caller_session_id: caller.clone(),
                    exec_session_id: BRAIN_OPS_SESSION_ID.to_owned(),
                    started_at: now,
                },
            );
            drop(map);
            self.emit_agent_brains_updated(&aid);
            P0ExecAllocation::PrimaryBrain {
                guard: P0OwnerBridgeGuard {
                    svc: self.clone(),
                    agent_id: aid,
                    caller_session_id: caller,
                    exec_session_id: BRAIN_OPS_SESSION_ID.to_owned(),
                },
            }
        }
    }

    /// Marks a direct `brain-ops` session on `agent_id` as currently bridged.
    pub fn enter_p0_owner_bridge(&self, agent_id: &str, caller_session_id: &str) -> P0OwnerBridgeGuard {
        let aid = if agent_id.trim().is_empty() {
            HUB_AGENT_ID.to_owned()
        } else {
            agent_id.trim().to_owned()
        };
        let sid = caller_session_id.trim().to_owned();
        if let Ok(mut map) = self.0.p0_owner_bridges.lock() {
            map.insert(
                (aid.clone(), sid.clone()),
                P0OwnerBridgeEntry {
                    agent_id: aid.clone(),
                    caller_session_id: sid.clone(),
                    exec_session_id: BRAIN_OPS_SESSION_ID.to_owned(),
                    started_at: Utc::now().to_rfc3339(),
                },
            );
        }
        self.emit_agent_brains_updated(&aid);
        P0OwnerBridgeGuard {
            svc: self.clone(),
            agent_id: aid,
            caller_session_id: sid,
            exec_session_id: BRAIN_OPS_SESSION_ID.to_owned(),
        }
    }

    /// Returns the active execution session (`brain-ops` or `bg-live-*`) currently serving
    /// `(agent_id, caller_session_id)` so `steer` / `stop` target the exact right branch.
    pub fn resolve_p0_bridge_target(&self, agent_id: &str, caller_session_id: &str) -> Option<String> {
        let aid = if agent_id.trim().is_empty() {
            HUB_AGENT_ID
        } else {
            agent_id.trim()
        };
        let sid = caller_session_id.trim();
        self.0
            .p0_owner_bridges
            .lock()
            .ok()
            .and_then(|map| {
                map.get(&(aid.to_owned(), sid.to_owned()))
                    .map(|e| e.exec_session_id.clone())
            })
    }

    pub fn list_active_live_branches_for_agent(&self, agent_id: &str) -> Vec<Value> {
        let aid = if agent_id.trim().is_empty() {
            HUB_AGENT_ID
        } else {
            agent_id.trim()
        };
        let Ok(map) = self.0.p0_owner_bridges.lock() else {
            return Vec::new();
        };
        let mut out: Vec<Value> = map
            .values()
            .filter(|e| {
                e.agent_id == aid
                    && astmora_core::domain::is_live_branch_session_id(&e.exec_session_id)
            })
            .map(|e| {
                json!({
                    "session_id": e.exec_session_id,
                    "caller_session_id": e.caller_session_id,
                    "started_at": e.started_at,
                    "running": true,
                })
            })
            .collect();
        out.sort_by(|a, b| {
            a["started_at"]
                .as_str()
                .unwrap_or("")
                .cmp(b["started_at"].as_str().unwrap_or(""))
        });
        out
    }

    /// Preempts any lower-priority (`priority < 90`) background directive currently executing on
    /// `(agent_id, brain-ops)` so an interactive `P0 OwnerLive` turn gets immediate access.
    /// The preempted directive is cleanly requeued (never marked Failed).
    pub fn preempt_agent_brain_for_owner(&self, agent_id: &str) -> bool {
        let aid = if agent_id.trim().is_empty() {
            HUB_AGENT_ID
        } else {
            agent_id.trim()
        };
        let key = (aid.to_owned(), BRAIN_OPS_SESSION_ID.to_owned());
        let preempt_flag = self
            .0
            .active_brain_directives
            .lock()
            .ok()
            .and_then(|map| {
                map.get(&key)
                    .filter(|slot| slot.priority < 90)
                    .map(|slot| slot.preempted.clone())
            });
        let Some(flag) = preempt_flag else {
            return false;
        };
        flag.store(true, Ordering::SeqCst);
        let stopped = self.0.runtime.stop(aid, BRAIN_OPS_SESSION_ID);
        tracing::info!(
            agent_id = %aid,
            stopped,
            "P0 OwnerLive preempted lower-priority directive on agent brain-ops"
        );
        true
    }

    pub fn list_active_ephemeral_workers(&self) -> Vec<Value> {
        let Ok(map) = self.0.active_ephemeral_workers.lock() else {
            return Vec::new();
        };
        let mut out: Vec<Value> = map
            .values()
            .map(|slot| {
                json!({
                    "session_id": slot.worker_session_id,
                    "directive_id": slot.directive_id,
                    "title": slot.title,
                    "source": slot.source,
                    "priority": slot.priority,
                    "started_at": slot.started_at,
                    "running": true,
                })
            })
            .collect();
        out.sort_by(|a, b| {
            a["started_at"]
                .as_str()
                .unwrap_or("")
                .cmp(b["started_at"].as_str().unwrap_or(""))
        });
        out
    }

    /// Wires `GroupManager` so the built-in 「问题与优化反馈群」 (`lgrp_feedback_triage`) routes
    /// direct owner posts into `intelligence-hub/brain-ops` and allows hub/specialists to post
    /// triage & closure updates back to the group timeline.
    pub fn attach_groups(&self, groups: crate::groups::GroupManager) {
        let weak: Weak<HubControlInner> = Arc::downgrade(&self.0);
        groups.attach_feedback_owner_handler(Arc::new(move |seq, sender_name, body| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let svc = HubControlService(inner);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    svc.handle_owner_feedback_group_message(seq, &sender_name, &body)
                        .await;
                });
            }
        }));
        if let Ok(mut guard) = self.0.groups.write() {
            *guard = Some(groups);
        }
    }

    pub(super) fn attached_groups(&self) -> Option<crate::groups::GroupManager> {
        self.0.groups.read().ok().and_then(|g| g.clone())
    }

    /// Wires `HubControlService` and `AutonomyKernel` together atomically:
    /// 1. Stores the kernel handle;
    /// 2. Syncs persisted `HubAutonomyPolicy` flags (`enabled`, `allow_self_evolution`,
    ///    `auto_promote_long_term`) before the pump begins ticking;
    /// 3. Attaches cycle-safe (`Weak`) `directive_dispatcher`, `router_quota_probe`, and
    ///    `feedback_escalator` callbacks.
    pub fn attach_autonomy_kernel(&self, kernel: crate::autonomy::AutonomyKernel) {
        let policy = self.autonomy_policy();
        kernel.sync_policy_flags(
            policy.enabled,
            policy.allow_self_evolution,
            policy.auto_promote_long_term,
        );
        kernel.sync_patrol_policy(
            policy.proactive_patrol_enabled,
            policy.proactive_patrol_idle_mins,
            policy.proactive_patrol_daily_cap,
        );
        kernel.set_evolution_mode(self.evolution_mode());
        kernel.attach_directive_dispatcher(self.directive_dispatcher());
        kernel.attach_queued_directive_dispatcher(self.queued_directive_dispatcher());
        kernel.attach_router_quota_probe(self.router_quota_probe());
        kernel.attach_feedback_escalator(self.feedback_escalator());
        kernel.attach_proposal_notifier(self.proposal_notifier());
        kernel.attach_feedback_group_poller(self.feedback_group_poller());
        if let Ok(mut guard) = self.0.autonomy_kernel.write() {
            *guard = Some(kernel);
        }
    }

    /// Cycle-safe (`Weak`) callback invoked periodically by `AutonomyKernel` in `Maintainer` mode
    /// to watch the configured Feedback Group and turn reported anomalies & user feedback into
    /// `/tasks` work-order cards.
    pub fn feedback_group_poller(&self) -> crate::autonomy::pump::FeedbackGroupPoller {
        let weak: Weak<HubControlInner> = Arc::downgrade(&self.0);
        Arc::new(move || {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let svc = HubControlService(inner);
            if !svc.evolution_mode().is_maintainer() {
                return;
            }
            let policy = svc.autonomy_policy();
            if !policy.feedback_group_enabled || policy.effective_feedback_group_id().is_none() {
                return;
            }
            let interval = Duration::from_secs(policy.feedback_group_poll_mins.max(1) * 60);
            let due = svc
                .0
                .last_feedback_group_poll_at
                .lock()
                .ok()
                .map(|g| g.map(|t| t.elapsed() >= interval).unwrap_or(true))
                .unwrap_or(false);
            if !due {
                return;
            }
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    if let Err(err) = svc.poll_feedback_group_once(false).await {
                        tracing::debug!(error = %err, "scheduled feedback-group poll skipped/failed");
                    }
                });
            }
        })
    }

    fn read_feedback_watermark(&self, key: &str) -> Option<String> {
        let conn = self.0.db.lock().ok()?;
        let _ = conn.execute_batch(crate::autonomy::schema::AUTONOMY_SCHEMA_SQL);
        conn.query_row(
            "SELECT value FROM autonomy_watermarks WHERE key = ?1",
            rusqlite::params![key],
            |r| r.get::<_, String>(0),
        )
        .ok()
    }

    fn write_feedback_watermark(&self, key: &str, value: &str) {
        if let Ok(conn) = self.0.db.lock() {
            let _ = conn.execute_batch(crate::autonomy::schema::AUTONOMY_SCHEMA_SQL);
            let now = Utc::now().to_rfc3339();
            let _ = conn.execute(
                "INSERT INTO autonomy_watermarks (key, value, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                rusqlite::params![key, value, now],
            );
        }
    }

    pub fn feedback_group_status_snapshot(&self) -> Value {
        let policy = self.autonomy_policy();
        let effective_gid = policy.effective_feedback_group_id().unwrap_or_default();
        let last_seen_seq = if effective_gid.is_empty() {
            0
        } else {
            self.read_feedback_watermark(&format!("feedback_group_watcher_seq:{effective_gid}"))
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0)
        };
        let last_poll_at = self.read_feedback_watermark("feedback_group_last_poll_at");
        json!({
            "evolution_mode": self.evolution_mode().as_str(),
            "enabled": policy.feedback_group_enabled,
            "group_id": policy.feedback_group_id,
            "effective_group_id": effective_gid,
            "poll_mins": policy.feedback_group_poll_mins,
            "last_seen_seq": last_seen_seq,
            "last_poll_at": last_poll_at,
        })
    }

    /// Maintainer-only watcher: incrementally reads new messages from the configured cross-device
    /// Feedback Group (0-Token when idle), turns structured client `[Astmora异常上报]` reports
    /// directly into deduplicated `/tasks` bugfix cards, and dispatches substantive human feedback
    /// messages to `intelligence-hub/brain-ops` to triage & create tasks.
    pub async fn poll_feedback_group_once(&self, force: bool) -> Result<Value, String> {
        if !self.evolution_mode().is_maintainer() {
            return Err("仅官方研发机（maintainer 模式）支持巡检反馈群自动建工单".to_owned());
        }
        let policy = self.autonomy_policy();
        if !force && !policy.feedback_group_enabled {
            return Ok(json!({
                "ok": true,
                "skipped": true,
                "reason": "feedback_group_disabled",
            }));
        }
        let Some(group_id) = policy.effective_feedback_group_id() else {
            return Err("尚未配置反馈群 ID（请在智能中枢面板选择反馈群或设置 ASTMORA_OFFICIAL_FEEDBACK_GROUP_ID）".to_owned());
        };
        let Some(groups) = self.attached_groups() else {
            return Err("群聊服务尚未挂载".to_owned());
        };
        if self
            .0
            .feedback_group_poll_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Ok(json!({
                "ok": true,
                "skipped": true,
                "reason": "already_polling",
            }));
        }
        struct PollGuard<'a>(&'a AtomicBool);
        impl Drop for PollGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let _guard = PollGuard(&self.0.feedback_group_poll_in_flight);
        if let Ok(mut g) = self.0.last_feedback_group_poll_at.lock() {
            *g = Some(Instant::now());
        }

        let wm_key = format!("feedback_group_watcher_seq:{group_id}");
        let cursor_before = self
            .read_feedback_watermark(&wm_key)
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);

        let page = groups.list_events_readonly(&group_id, cursor_before, 60).await?;
        let now_str = Utc::now().to_rfc3339();
        self.write_feedback_watermark("feedback_group_last_poll_at", &now_str);

        let mut new_events: Vec<_> = page
            .events
            .into_iter()
            .filter(|ev| ev.seq > cursor_before && ev.kind == astmora_mesh::proto::EVENT_MESSAGE)
            .collect();
        let max_seq = new_events
            .iter()
            .map(|e| e.seq)
            .max()
            .unwrap_or(cursor_before)
            .max(page.latest_seq);

        // On first attach to an older busy group, avoid flooding `/tasks` with ancient backlog:
        // inspect only the most recent 10 messages.
        if cursor_before == 0 && !force && new_events.len() > 10 {
            let split_at = new_events.len() - 10;
            new_events = new_events.split_off(split_at);
        }

        let mut anomaly_tickets_created: usize = 0;
        let mut anomaly_deduplicated: usize = 0;
        let mut human_messages: Vec<Value> = Vec::new();
        let scanned = new_events.len();

        for ev in new_events {
            if ev
                .payload
                .get("maintainer_ack")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                continue;
            }
            if let Some(anom) = ev.payload.get("astmora_anomaly").and_then(Value::as_object) {
                let title = anom
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| ev.body.lines().next().unwrap_or("客户端异常上报"))
                    .to_owned();
                let detail = anom
                    .get("detail")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(ev.body.trim())
                    .to_owned();
                let category = anom
                    .get("category")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let severity = anom
                    .get("severity")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let fingerprint = anom
                    .get("fingerprint")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let evidence = json!({
                    "source": "feedback_group_anomaly",
                    "group_id": group_id,
                    "group_seq": ev.seq,
                    "sender_node_id": ev.sender_node_id,
                    "sender_name": ev.sender_name,
                    "app_version": anom.get("app_version").cloned().unwrap_or(Value::Null),
                    "os": anom.get("os").cloned().unwrap_or(Value::Null),
                    "arch": anom.get("arch").cloned().unwrap_or(Value::Null),
                });
                match self
                    .submit_feedback(SubmitFeedbackInput {
                        title,
                        detail,
                        category,
                        severity,
                        fingerprint,
                        project: Some("astmora".to_owned()),
                        evidence: Some(evidence),
                        reporter_agent_id: format!("client:{}", ev.sender_node_id),
                        reporter_name: if ev.sender_name.trim().is_empty() {
                            "外部客户端".to_owned()
                        } else {
                            format!("客户端 · {}", ev.sender_name.trim())
                        },
                        existing_group_seq: Some(ev.seq),
                    })
                    .await
                {
                    Ok(FeedbackSubmitOutcome::Accepted { .. }) => {
                        anomaly_tickets_created += 1;
                    }
                    Ok(FeedbackSubmitOutcome::Deduplicated { .. }) => {
                        anomaly_deduplicated += 1;
                    }
                    _ => {}
                }
                continue;
            }

            // Skip generic agent messages without `astmora_anomaly` to avoid feedback loops.
            let is_agent = ev
                .payload
                .get("sender_type")
                .and_then(Value::as_str)
                .is_some_and(|s| s == "agent");
            if is_agent || is_trivial_feedback_group_chatter(&ev.body) {
                continue;
            }
            human_messages.push(json!({
                "seq": ev.seq,
                "sender_name": ev.sender_name,
                "created_at": ev.created_at,
                "body": ev.body.chars().take(600).collect::<String>(),
            }));
        }

        let mut watcher_directive_id: Option<String> = None;
        if !human_messages.is_empty() {
            let msgs_json =
                serde_json::to_string_pretty(&human_messages).unwrap_or_else(|_| "[]".to_owned());
            let goal = format!(
                "【反馈群定时巡检 · 用户反馈转工单】\n\
                 你在官方研发机模式定时巡检跨端反馈群 `{group_id}`，新收到 {} 条用户反馈消息：\n\
                 ```json\n{msgs_json}\n```\n\n\
                 请执行以下精简分诊（<= 5 轮工具调用）：\n\
                 1. 先调 `work_task(action=\"list\", kind=\"bugfix\", limit=20)` 查看已有工单，严禁重复建单；\n\
                 2. 忽略纯闲聊/寒暄；对明确的产品 Bug、体验痛点或优化诉求，调用 `work_task(action=\"create\", title=..., goal=..., kind=\"bugfix\"|\"feature\", source=\"feedback_group_watcher\", priority=\"p1\"|\"p2\", steps=[...])` 在研发机任务中心创建工单卡（在 goal/metadata 标明来源群 `{group_id}` 与对应 `seq`）；\n\
                 3. 如已有同类活跃工单，改用 `work_task(action=\"add_retrospective\", ...)` 补充用户复现线索；\n\
                 4. 完成后调用 `directive_report(status=\"done\", summary=...)` 收口。",
                human_messages.len()
            );
            if let Ok(dir) = self.dispatch_directive(CreateDirectiveInput {
                agent_id: Some(HUB_AGENT_ID.to_owned()),
                target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
                title: format!(
                    "反馈群巡检：{} 条用户反馈待分诊建单",
                    human_messages.len()
                ),
                goal,
                context: Some(json!({
                    "group_id": group_id,
                    "cursor_before": cursor_before,
                    "cursor_after": max_seq,
                    "human_feedback_count": human_messages.len(),
                })),
                priority: Some(50),
                source: Some("feedback_group_watcher".to_owned()),
            }) {
                watcher_directive_id = Some(dir.id);
            }
        }

        if max_seq > cursor_before {
            self.write_feedback_watermark(&wm_key, &max_seq.to_string());
        }
        if anomaly_tickets_created > 0 || watcher_directive_id.is_some() {
            self.0.bus.emit_gatekeeper_updated();
        }

        Ok(json!({
            "ok": true,
            "group_id": group_id,
            "scanned": scanned,
            "anomaly_tickets_created": anomaly_tickets_created,
            "anomaly_deduplicated": anomaly_deduplicated,
            "human_feedback_count": human_messages.len(),
            "watcher_directive_id": watcher_directive_id,
            "cursor_before": cursor_before,
            "cursor_after": max_seq,
        }))
    }

    pub fn attach_task_center(&self, task_center: crate::tasks::TaskCenterService) {
        if let Ok(mut guard) = self.0.task_center.write() {
            *guard = Some(task_center);
        }
    }

    pub(super) fn attached_task_center(&self) -> Option<crate::tasks::TaskCenterService> {
        self.0.task_center.read().ok().and_then(|g| g.clone())
    }

    /// Cycle-safe (`Weak`) callback used by `AutonomyKernel` to deliver newly filed back-brain
    /// construction/improvement proposals into Hub's `MainEventInbox` AND mirror them as unified
    /// `evolution` task cards (low-risk proposals auto-execute in isolated worktrees to reach `review`).
    pub fn proposal_notifier(&self) -> crate::autonomy::pump::ProposalNotifier {
        let weak: Weak<HubControlInner> = Arc::downgrade(&self.0);
        Arc::new(move |proposal| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let _ = inner.directives.enqueue_main_event(EnqueueMainEventInput {
                agent_id: HUB_AGENT_ID.to_owned(),
                kind: MainEventKind::DecisionNeeded,
                source_brain: BRAIN_OPS_SESSION_ID.to_owned(),
                directive_id: proposal.id.clone(),
                title: format!("后脑建设建议：[{}] {}", proposal.category, proposal.title),
                summary: if proposal.expected_benefit.is_empty() {
                    proposal.summary.clone()
                } else {
                    format!("{}（预期收益：{}）", proposal.summary, proposal.expected_benefit)
                },
                payload: json!({
                    "proposal_id": proposal.id,
                    "category": proposal.category,
                    "target_agent_id": proposal.target_agent_id,
                    "risk_level": proposal.risk_level,
                    "expected_benefit": proposal.expected_benefit,
                }),
                // Keep proposal notifications silent so they never interrupt active focus or
                // late-night rest; front-brain & Shaniu companion surface them gently in briefings.
                severity: MainEventSeverity::Silent,
            });
            inner.bus.emit_gatekeeper_updated();

            if let Some(tc) = inner.task_center.read().ok().and_then(|g| g.clone()) {
                let prop = proposal.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        let _ = tc
                            .create_from_evolution_proposal(
                                &prop.title,
                                &prop.summary,
                                &prop.evidence_markdown,
                                &prop.action_plan,
                                &prop.category,
                                &prop.target_agent_id,
                                &prop.work_dir,
                                &prop.expected_benefit,
                                &prop.risk_level,
                                prop.supersedes_gene_id.as_deref(),
                                Some(&prop.id),
                                true,
                            )
                            .await;
                    });
                }
            }
        })
    }

    /// Cycle-safe (`Weak`) callback used by `AutonomyKernel` to escalate exhausted suspended jobs
    /// into the Unified Task Center through the 0-Token deduplication gateway.
    pub fn feedback_escalator(&self) -> crate::autonomy::pump::FeedbackEscalator {
        let weak: Weak<HubControlInner> = Arc::downgrade(&self.0);
        Arc::new(move |input| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let svc = HubControlService(inner);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = svc.submit_feedback(input).await;
                });
            }
        })
    }

    fn build_feedback_triage_goal(&self, rec: &FeedbackRecord) -> String {
        let open_list = self.0.feedback.open_summary_for_prompt(10);
        let agents_roster: Vec<Value> = self
            .0
            .runtime
            .agents()
            .list()
            .unwrap_or_default()
            .into_iter()
            .filter(|a| !a.is_hub)
            .map(|a| {
                json!({
                    "id": a.id,
                    "name": a.display_name(),
                    "category": a.effective_category(),
                    "owned_projects": a.owned_projects,
                })
            })
            .collect();
        let proj_line = if rec.project.is_empty() {
            "（未指定）".to_owned()
        } else {
            rec.project.clone()
        };
        let ev_str = serde_json::to_string_pretty(&rec.evidence).unwrap_or_else(|_| "{}".into());
        let open_str = serde_json::to_string_pretty(&open_list).unwrap_or_else(|_| "[]".into());
        let roster_str =
            serde_json::to_string_pretty(&agents_roster).unwrap_or_else(|_| "[]".into());
        format!(
            "【统一任务中心 · 故障/优化工单分诊】\n\
             - feedback_id: `{}`\n\
             - 上报人: {} (`{}`)\n\
             - 严重级别: `{}` | 分类: `{}` | 关联项目: {}\n\
             - 指纹: `{}` | 累计命中: {} 次\n\
             - 标题: {}\n\
             - 详情:\n{}\n\
             - 证据/上下文:\n```json\n{}\n```\n\n\
             ### 当前活跃反馈台账（防重复建单）\n```json\n{}\n```\n\
             ### 可派发专家名单（按领域/项目动态路由）\n```json\n{}\n```\n\n\
             ### 4 级分流与闭环处置规程\n\
             1. **L1 规则/习惯/记忆问题**（`triage_level=\"L1_rule\"`）：先查清根因，用自进化或记忆规则修复后，调用 `report_feedback(action=\"resolve\", feedback_id=\"{}\", triage_level=\"L1_rule\", summary=...)` 自动回群结案；\n\
             2. **L2 能力/技能/插件缺口**（`triage_level=\"L2_forge\"`）：先 `report_feedback(action=\"triage\", feedback_id=\"{}\", triage_level=\"L2_forge\", summary=...)`，再开 `session_open(role=\"forge\", background=true)` 锻造补齐；\n\
             3. **L3 真实代码/产品/UI 缺陷**（`triage_level=\"L3_ticket\"`）：优先选定归属责任专家（如 Astmora 平台缺陷派 `proj-astmora`，项目缺陷按 `owned_projects` 匹配），调用 `report_feedback(action=\"triage\", feedback_id=\"{}\", triage_level=\"L3_ticket\", assigned_agent_id=\"<专家ID>\", dispatch_goal=\"<清晰可执行的修复与验收目标>\", summary=...)` —— 系统将**自动把任务直达该专家后脑（`brain-ops`）行动，并在专家修完后自动回群结案**；若挂载了外部 PM MCP 也可顺手同步建看板单；\n\
             4. **L4 需主人拍板/涉安全或生产发版**（`triage_level=\"L4_owner\"`）：调用 `report_feedback(action=\"triage\", feedback_id=\"{}\", triage_level=\"L4_owner\", summary=...)` 并在 `directive_report(status=\"waiting_decision\", urgent=true, ...)` 中升级主人拍板。\n\
             完成后务必调用 `directive_report(directive_id=..., status=\"done\", summary=...)` 收口。",
            rec.id,
            rec.reporter_name,
            rec.reporter_agent_id,
            rec.severity,
            rec.category,
            proj_line,
            rec.fingerprint,
            rec.hit_count,
            rec.title,
            rec.detail,
            ev_str,
            open_str,
            roster_str,
            rec.id,
            rec.id,
            rec.id,
            rec.id,
        )
    }

    /// Unified feedback intake entry point: runs 0-Token noise/dedup/rate-limit guardrails,
    /// creates a unified `bugfix` task card in the Task Center (replacing the retired feedback
    /// group), auto-links to any active parent task in the reporter's session, and dispatches
    /// a non-blocking triage directive to `intelligence-hub/brain-ops`.
    pub async fn submit_feedback(
        &self,
        input: SubmitFeedbackInput,
    ) -> Result<FeedbackSubmitOutcome, String> {
        let outcome = self.0.feedback.submit_with_guards(input)?;

        // Regular clients / SaaS nodes NEVER create local platform bugfix tickets or wake
        // local back-brain to edit Astmora source code. Instead, if the user opted into the
        // cross-device Feedback Group toggle, post a sanitized structured anomaly message there
        // for the official maintainer Hub to watch and turn into a `/tasks` ticket.
        if !self.evolution_mode().is_maintainer() {
            return match outcome {
                FeedbackSubmitOutcome::Accepted { record } => {
                    let policy = self.autonomy_policy();
                    if !policy.feedback_group_enabled {
                        return Ok(FeedbackSubmitOutcome::SuppressedClientLocal {
                            record,
                            reason: "客户端未开启反馈群异常上报开关（可在智能中枢面板随时开启），已静默记录且不建本地工单".to_owned(),
                        });
                    }
                    let Some(group_id) = policy.effective_feedback_group_id() else {
                        return Ok(FeedbackSubmitOutcome::SuppressedClientLocal {
                            record,
                            reason: "客户端尚未选择反馈群，已静默记录且不建本地工单".to_owned(),
                        });
                    };
                    let Some(groups) = self.attached_groups() else {
                        return Ok(FeedbackSubmitOutcome::SuppressedClientLocal {
                            record,
                            reason: "群聊服务尚未就绪，暂无法发送异常至反馈群".to_owned(),
                        });
                    };

                    let safe_title = sanitize_anomaly_text(&record.title, 120);
                    let safe_detail = sanitize_anomaly_text(&record.detail, 600);
                    let body = format!(
                        "[Astmora异常上报] [{} / {}] {}\n{}",
                        record.severity.to_uppercase(),
                        record.category,
                        safe_title,
                        safe_detail,
                    );
                    let req = astmora_mesh::proto::PostGroupEventRequest {
                        kind: astmora_mesh::proto::EVENT_MESSAGE.to_owned(),
                        task_id: None,
                        body,
                        payload: json!({
                            "sender_type": "agent",
                            "sender_agent_id": HUB_AGENT_ID,
                            "sender_agent_name": "Astmora 异常上报",
                            "astmora_anomaly": {
                                "schema": "v1",
                                "fingerprint": record.fingerprint,
                                "category": record.category,
                                "severity": record.severity,
                                "title": safe_title,
                                "detail": safe_detail,
                                "app_version": env!("CARGO_PKG_VERSION"),
                                "os": std::env::consts::OS,
                                "arch": std::env::consts::ARCH,
                            }
                        }),
                        mentions: Vec::new(),
                        artifact: None,
                    };
                    match groups.post_event(&group_id, &req).await {
                        Ok(ev) => Ok(FeedbackSubmitOutcome::ReportedToFeedbackGroup {
                            record,
                            group_id,
                            seq: Some(ev.seq),
                        }),
                        Err(err) => {
                            tracing::warn!(
                                group_id = %group_id,
                                error = %err,
                                "client failed to report sanitized anomaly to feedback group"
                            );
                            Ok(FeedbackSubmitOutcome::SuppressedClientLocal {
                                record,
                                reason: format!("上报至反馈群失败（{err}），已仅保留本地记录且不建工单"),
                            })
                        }
                    }
                }
                other => Ok(other),
            };
        }

        match outcome {
            FeedbackSubmitOutcome::Accepted { record } => {
                let mut linked_task_id: Option<String> = None;
                if let Some(tc) = self.attached_task_center() {
                    let reporter_session = record
                        .evidence
                        .get("session_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    let parent_link = if !reporter_session.is_empty() {
                        tc.store()
                            .find_active_task_for_session(&record.reporter_agent_id, reporter_session)
                            .ok()
                            .flatten()
                    } else {
                        None
                    };
                    let (parent_task_id, parent_step_id) = match parent_link {
                        Some((pt, ps)) => (Some(pt.id), ps.map(|s| s.id)),
                        None => (None, None),
                    };
                    if let Ok(detail) = tc.create_task(crate::tasks::CreateWorkTaskInput {
                        title: record.title.clone(),
                        goal: Some(record.detail.clone()),
                        kind: Some("bugfix".to_owned()),
                        source: Some("agent_report".to_owned()),
                        priority: Some(record.severity.clone()),
                        risk_level: Some("low".to_owned()),
                        owner_agent_id: Some(HUB_AGENT_ID.to_owned()),
                        origin_agent_id: Some(record.reporter_agent_id.clone()),
                        origin_session_id: Some(reporter_session.to_owned()),
                        work_dir: Some(record.project.clone()),
                        parent_task_id: parent_task_id.clone(),
                        parent_step_id: parent_step_id.clone(),
                        blocks_parent: Some(false),
                        fingerprint: Some(record.fingerprint.clone()),
                        legacy_ref: Some(format!("fb:{}", record.id)),
                        metadata: Some(json!({
                            "feedback_id": record.id,
                            "category": record.category,
                            "severity": record.severity,
                            "reporter_name": record.reporter_name,
                            "evidence": record.evidence,
                        })),
                        steps: vec![crate::tasks::CreateWorkTaskStepInput {
                            title: "中枢分诊与根因排查".to_owned(),
                            detail: Some(record.detail.clone()),
                            executor_kind: Some("delegate_agent".to_owned()),
                            target_agent_id: Some(HUB_AGENT_ID.to_owned()),
                            executor_role: Some("brain_ops".to_owned()),
                            use_worktree: Some(false),
                            ..Default::default()
                        }],
                        actor_kind: Some(if record.reporter_agent_id == "owner" {
                            "user".to_owned()
                        } else {
                            "agent".to_owned()
                        }),
                        actor_id: Some(record.reporter_agent_id.clone()),
                        actor_label: Some(record.reporter_name.clone()),
                        ..Default::default()
                    }) {
                        linked_task_id = Some(detail.task.id.clone());
                        if let Some(ref pid) = parent_task_id {
                            let _ = tc.store().add_retrospective(
                                pid,
                                crate::tasks::AddRetrospectiveInput {
                                    step_id: parent_step_id.clone(),
                                    kind: Some("error".to_owned()),
                                    severity: Some("medium".to_owned()),
                                    title: format!("派生故障单 {}：{}", detail.task.code, record.title),
                                    detail: Some(record.detail.clone()),
                                    evidence: Some(json!({
                                        "feedback_id": record.id,
                                        "child_task_id": detail.task.id,
                                    })),
                                    auto_captured: true,
                                },
                                "agent",
                                &record.reporter_agent_id,
                                &record.reporter_name,
                            );
                        }
                    }
                }
                let is_owner = record.reporter_agent_id == "owner";
                let goal = self.build_feedback_triage_goal(&record);
                let _ = self.dispatch_directive(CreateDirectiveInput {
                    agent_id: Some(HUB_AGENT_ID.to_owned()),
                    target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
                    title: format!("故障分诊：{}", record.title),
                    goal,
                    context: Some(json!({
                        "feedback_id": record.id,
                        "work_task_id": linked_task_id,
                        "fingerprint": record.fingerprint,
                        "category": record.category,
                        "severity": record.severity,
                        "project": record.project,
                        "reporter_agent_id": record.reporter_agent_id,
                    })),
                    priority: Some(severity_priority(&record.severity, is_owner)),
                    source: Some("feedback_group".to_owned()),
                });
                Ok(FeedbackSubmitOutcome::Accepted { record })
            }
            FeedbackSubmitOutcome::Deduplicated { record } => {
                // Self-heal stranded open tickets whose previous brain-ops triage directive failed
                // (e.g. `执行失败：timed_out`): on bounded milestones (2 & 5), retry triage once
                // if no active triage directive is currently queued/running for this feedback_id.
                let triage_previously_failed = record.status == "open"
                    && record.resolution_summary.trim().starts_with("执行失败：");
                let should_retry_triage =
                    triage_previously_failed && matches!(record.hit_count, 2 | 5 | 10 | 20) && {
                        let active = self.0.directives.list_active_directives().unwrap_or_default();
                        !active.iter().any(|d| {
                            d.context
                                .get("feedback_id")
                                .and_then(Value::as_str)
                                .is_some_and(|fid| fid == record.id)
                        })
                    };
                if should_retry_triage {
                    let _ = self.0.feedback.update_triage(
                        &record.id,
                        None,
                        Some("open"),
                        None,
                        None,
                        Some(""),
                    );
                    let is_owner = record.reporter_agent_id == "owner";
                    let goal = self.build_feedback_triage_goal(&record);
                    let _ = self.dispatch_directive(CreateDirectiveInput {
                        agent_id: Some(HUB_AGENT_ID.to_owned()),
                        target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
                        title: format!("故障分诊自愈重试：{}", record.title),
                        goal,
                        context: Some(json!({
                            "feedback_id": record.id,
                            "fingerprint": record.fingerprint,
                            "category": record.category,
                            "severity": record.severity,
                            "project": record.project,
                            "reporter_agent_id": record.reporter_agent_id,
                            "triage_retry": true,
                        })),
                        priority: Some(severity_priority(&record.severity, is_owner)),
                        source: Some("feedback_group".to_owned()),
                    });
                }
                if let Some(tc) = self.attached_task_center() {
                    if let Ok(Some(wt_task)) =
                        tc.store().get_task_by_legacy_ref(&format!("fb:{}", record.id))
                    {
                        let note = if matches!(record.hit_count, 2 | 5 | 10 | 20) {
                            Some(format!(
                                "24h 内同类问题累计复发 {} 次（{}）",
                                record.hit_count,
                                if should_retry_triage {
                                    "已自动重试分诊"
                                } else {
                                    "0-Token 自动聚合去重"
                                }
                            ))
                        } else {
                            None
                        };
                        let _ = tc.store().bump_fingerprint_hit(&wt_task.id, note.as_deref());
                        tc.emit_updated("deduplicated", Some(&wt_task.id));
                    }
                }
                Ok(FeedbackSubmitOutcome::Deduplicated { record })
            }
            other => Ok(other),
        }
    }

    /// Handles a direct message posted by the human owner inside 「问题与优化反馈群」.
    pub async fn handle_owner_feedback_group_message(
        &self,
        group_seq: i64,
        sender_name: &str,
        body: &str,
    ) {
        let trimmed = body.trim();
        if trimmed.is_empty() {
            return;
        }
        let first_line = trimmed.lines().next().unwrap_or(trimmed).trim();
        let title: String = first_line.chars().take(80).collect();
        let _ = self
            .submit_feedback(SubmitFeedbackInput {
                title,
                detail: trimmed.to_owned(),
                category: Some("owner_request".to_owned()),
                severity: Some("p1".to_owned()),
                fingerprint: None,
                project: None,
                evidence: Some(json!({ "group_seq": group_seq, "direct_owner_post": true })),
                reporter_agent_id: "owner".to_owned(),
                reporter_name: if sender_name.trim().is_empty() {
                    "主人".to_owned()
                } else {
                    sender_name.trim().to_owned()
                },
                existing_group_seq: Some(group_seq),
            })
            .await;
    }

    /// Hub triage action: records 4-level classification, posts a structured triage reply to the
    /// feedback group, and (when `assigned_agent_id` + `dispatch_goal` are supplied) dispatches
    /// directly to the responsible specialist's back brain (`brain-ops`) with automatic feedback
    /// closure linkage.
    #[allow(clippy::too_many_arguments)]
    pub async fn triage_feedback(
        &self,
        feedback_id: &str,
        triage_level: &str,
        summary: &str,
        assigned_agent_id: Option<&str>,
        ticket_ref: Option<&str>,
        dispatch_goal: Option<&str>,
        priority: Option<i64>,
    ) -> Result<(FeedbackRecord, Option<HubDirectiveRecord>), String> {
        let clean_assignee = assigned_agent_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let clean_goal = dispatch_goal.map(str::trim).filter(|s| !s.is_empty());
        let target_status = if clean_assignee.is_some() && clean_goal.is_some() {
            "in_progress"
        } else {
            "triaged"
        };
        let rec = self.0.feedback.update_triage(
            feedback_id,
            Some(triage_level),
            Some(target_status),
            ticket_ref,
            clean_assignee,
            None,
        )?;

        let dispatched_dir = if let (Some(assignee), Some(goal)) = (clean_assignee, clean_goal) {
            let dir = self.dispatch_directive(CreateDirectiveInput {
                agent_id: Some(assignee.to_owned()),
                target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
                title: format!("反馈修复 [{}]: {}", rec.id, rec.title),
                goal: goal.to_owned(),
                context: Some(json!({
                    "feedback_id": rec.id,
                    "feedback_group_id": crate::local_groups::BUILTIN_FEEDBACK_GROUP_ID,
                    "ticket_ref": rec.ticket_ref,
                    "triage_level": rec.triage_level,
                    "severity": rec.severity,
                })),
                priority: Some(priority.unwrap_or_else(|| severity_priority(&rec.severity, false))),
                source: Some("hub_direct".to_owned()),
            })?;
            Some(dir)
        } else {
            None
        };

        if let Some(tc) = self.attached_task_center() {
            if let Ok(Some(wt_task)) = tc
                .store()
                .get_task_by_legacy_ref(&format!("fb:{}", rec.id))
            {
                let _ = tc.store().update_task(
                    &wt_task.id,
                    crate::tasks::UpdateWorkTaskInput {
                        owner_agent_id: clean_assignee.map(ToOwned::to_owned),
                        status: Some(if dispatched_dir.is_some() {
                            "running".to_owned()
                        } else {
                            "queued".to_owned()
                        }),
                        summary: Some(summary.trim().to_owned()),
                        ..Default::default()
                    },
                    "agent",
                    HUB_AGENT_ID,
                    "智能中枢 · 后台",
                );
                if let Some(ref d) = dispatched_dir {
                    let assignee = clean_assignee.unwrap_or(HUB_AGENT_ID);
                    if let Ok(steps) = tc.store().plan_steps(
                        &wt_task.id,
                        vec![crate::tasks::CreateWorkTaskStepInput {
                            title: format!("专家修复：{}", rec.title),
                            detail: clean_goal.map(ToOwned::to_owned),
                            executor_kind: Some("delegate_agent".to_owned()),
                            target_agent_id: Some(assignee.to_owned()),
                            executor_role: Some("action".to_owned()),
                            use_worktree: Some(true),
                            ..Default::default()
                        }],
                        false,
                        "agent",
                        HUB_AGENT_ID,
                        "智能中枢 · 后台",
                    ) {
                        if let Some(last_step) = steps.last() {
                            let _ = tc.store().complete_preceding_triage_steps(
                                &wt_task.id,
                                last_step.seq,
                                Some(summary.trim()),
                            );
                            let ready_wt = tc.ready_worktree_ids();
                            let _ = tc.store().update_step(
                                &last_step.id,
                                crate::tasks::UpdateWorkTaskStepInput {
                                    status: Some("running".to_owned()),
                                    bound_session_id: Some(BRAIN_OPS_SESSION_ID.to_owned()),
                                    bound_directive_id: Some(d.id.clone()),
                                    ..Default::default()
                                },
                                &ready_wt,
                                "agent",
                                HUB_AGENT_ID,
                                "智能中枢 · 后台",
                                Some(&format!("已分诊直派 `{assignee}` 执行（指令 `{}`）", d.id)),
                            );
                        }
                    }
                }
                tc.emit_updated("triaged", Some(&wt_task.id));
            }
        }
        Ok((rec, dispatched_dir))
    }

    /// Closes a feedback record (`resolved` or `dismissed`) and syncs closure onto the unified
    /// Task Center card (`legacy_ref = fb:<id>`).
    pub async fn resolve_feedback(
        &self,
        feedback_id: &str,
        status: &str,
        triage_level: Option<&str>,
        resolution_summary: &str,
        artifacts: &[String],
        resolver_label: Option<&str>,
    ) -> Result<FeedbackRecord, String> {
        let rec = self.0.feedback.update_triage(
            feedback_id,
            triage_level,
            Some(status),
            None,
            None,
            Some(resolution_summary),
        )?;
        let who = resolver_label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("智能中枢 · 后台");
        if let Some(tc) = self.attached_task_center() {
            if let Ok(Some(wt_task)) = tc
                .store()
                .get_task_by_legacy_ref(&format!("fb:{}", rec.id))
            {
                let next_st = if rec.status == "dismissed" {
                    "cancelled"
                } else {
                    "done"
                };
                let full_summary = if artifacts.is_empty() {
                    resolution_summary.trim().to_owned()
                } else {
                    format!(
                        "{}\n产物：{}",
                        resolution_summary.trim(),
                        artifacts.join(", ")
                    )
                };
                let ready_wt = tc.ready_worktree_ids();
                let has_pending_worktree_step = next_st == "done"
                    && tc
                        .store()
                        .get_task_detail(&wt_task.id)
                        .ok()
                        .flatten()
                        .is_some_and(|detail| {
                            detail.steps.iter().any(|s| {
                                s.status == "review"
                                    || (s.status == "running" && s.bound_worktree_id.is_some())
                                    || (s.status != "done"
                                        && s.bound_worktree_id
                                            .as_deref()
                                            .is_some_and(|w| ready_wt.contains(w)))
                            })
                        });
                let _ = tc.store().update_task(
                    &wt_task.id,
                    crate::tasks::UpdateWorkTaskInput {
                        status: (!has_pending_worktree_step).then(|| next_st.to_owned()),
                        summary: Some(full_summary),
                        ..Default::default()
                    },
                    "agent",
                    HUB_AGENT_ID,
                    who,
                );
                tc.emit_updated("resolved", Some(&wt_task.id));
            }
        }
        Ok(rec)
    }

    /// Cycle-safe (`Weak`) router-quota probe forwarded into `AutonomyKernel` homeostasis sensing.
    pub fn router_quota_probe(&self) -> crate::autonomy::pump::RouterQuotaProbe {
        let weak: Weak<HubControlInner> = Arc::downgrade(&self.0);
        Arc::new(move || {
            weak.upgrade()
                .map(|inner| HubControlService(inner).is_router_quota_restricted_cached())
                .unwrap_or(false)
        })
    }

    pub fn autonomy_kernel(&self) -> Option<crate::autonomy::AutonomyKernel> {
        self.0.autonomy_kernel.read().ok().and_then(|g| g.clone())
    }

    pub fn notify_directive_bus(&self) {
        self.0.bus_notify.notify_one();
    }

    pub fn brains_status_payload(&self) -> Value {
        self.agent_brains_status_payload(HUB_AGENT_ID)
    }

    pub fn agent_brains_status_payload(&self, agent_id: &str) -> Value {
        let aid = if agent_id.trim().is_empty() {
            HUB_AGENT_ID
        } else {
            agent_id.trim()
        };
        let policy = self.autonomy_policy();
        let brains = self.build_agent_brain_status_views(aid, &policy);
        let running_brains = brains
            .iter()
            .filter(|b| b["running"].as_bool().unwrap_or(false))
            .count();

        let all_forks = self.0.runtime.list_forks(Some(aid));
        let mut finished_kept = 0usize;
        let forks: Vec<Value> = all_forks
            .into_iter()
            .filter(|f| {
                if f.status == ForkRunStatus::Running {
                    true
                } else if finished_kept < 12 {
                    finished_kept += 1;
                    true
                } else {
                    false
                }
            })
            .map(|f| {
                let role = HubForkRole::from_capability(f.capability.as_deref());
                let label = role.map(HubForkRole::short_label).unwrap_or("并行任务");
                json!({
                    "session_id": f.session_id,
                    "parent_session_id": f.parent_session_id,
                    "role": role.map(HubForkRole::as_str),
                    "label": label,
                    "capability": f.capability,
                    "goal": f.goal,
                    "status": f.status,
                    "running": f.status == ForkRunStatus::Running,
                    "summary": f.summary,
                    "error": f.error,
                    "started_at": f.started_at,
                    "finished_at": f.finished_at,
                })
            })
            .collect();
        let running_forks = forks
            .iter()
            .filter(|f| f["running"].as_bool().unwrap_or(false))
            .count();

        let shared_mem = self.0.runtime.shared_memory();
        let mut recent_merges = shared_mem
            .list_merges(aid, MAIN_SESSION_ID, 10)
            .unwrap_or_default();
        let ops_merges = shared_mem
            .list_merges(aid, BRAIN_OPS_SESSION_ID, 10)
            .unwrap_or_default();
        if !ops_merges.is_empty() {
            recent_merges.extend(ops_merges);
            recent_merges.sort_by(|a, b| b.created_at.cmp(&a.created_at));
            recent_merges.truncate(10);
        }
        let shared_scope = format!("{aid}:{MAIN_SESSION_ID}");
        let shared_facts = shared_mem.list_facts(&shared_scope, 20).unwrap_or_default();
        let unconsolidated_merges = shared_mem.count_unconsolidated_merges(aid, MAIN_SESSION_ID)
            + shared_mem.count_unconsolidated_merges(aid, BRAIN_OPS_SESSION_ID);

        let ephemeral_workers = if aid == HUB_AGENT_ID {
            self.list_active_ephemeral_workers()
        } else {
            Vec::new()
        };
        let live_branches = self.list_active_live_branches_for_agent(aid);
        let scope_locks = if aid == HUB_AGENT_ID {
            self.0.scope_locks.list_active()
        } else {
            Vec::new()
        };
        let active_count =
            running_brains + running_forks + ephemeral_workers.len() + live_branches.len();
        let active_directives = self
            .0
            .directives
            .list_active_directives_for_agent(Some(aid))
            .unwrap_or_default();
        let pending_events_count = self.0.directives.count_pending_main_events_for_agent(aid);
        json!({
            "agent_id": aid,
            "brains": brains,
            "forks": forks,
            "ephemeral_workers": ephemeral_workers,
            "live_branches": live_branches,
            "scope_locks": scope_locks,
            "recent_merges": recent_merges,
            "shared_facts": shared_facts,
            "unconsolidated_merges": unconsolidated_merges,
            "active_count": active_count,
            "active_directives": active_directives,
            "pending_events_count": pending_events_count,
        })
    }

    pub fn emit_brains_updated(&self) {
        self.emit_agent_brains_updated(HUB_AGENT_ID);
    }

    pub fn emit_agent_brains_updated(&self, agent_id: &str) {
        self.0
            .bus
            .emit_hub_brains_updated(self.agent_brains_status_payload(agent_id));
    }

    pub fn dispatch_directive(
        &self,
        input: CreateDirectiveInput,
    ) -> Result<HubDirectiveRecord, String> {
        let aid = input
            .agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(HUB_AGENT_ID);
        if self.0.runtime.agents().get(aid).is_err() {
            return Err(format!("target agent `{aid}` not found"));
        }
        let rec = self.0.directives.enqueue_directive(input)?;
        self.notify_directive_bus();
        self.emit_agent_brains_updated(&rec.agent_id);
        Ok(rec)
    }

    /// Dispatches a background autonomous directive only when `(agent_id, target_brain)` is
    /// completely idle (neither active in Runtime nor owning a queued/running directive).
    pub fn dispatch_autonomous_directive_if_idle(
        &self,
        input: CreateDirectiveInput,
    ) -> Result<Option<HubDirectiveRecord>, String> {
        let aid = input
            .agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(HUB_AGENT_ID)
            .to_owned();
        let canonical = HubBrainRole::from_session_id(&input.target_brain)
            .map(HubBrainRole::session_id)
            .ok_or_else(|| format!("invalid target_brain `{}`", input.target_brain))?;
        let has_active_directive = self
            .0
            .directives
            .list_active_directives_for_agent(Some(&aid))
            .unwrap_or_default()
            .into_iter()
            .any(|d| {
                d.target_brain == canonical
                    && matches!(d.status, DirectiveStatus::Queued | DirectiveStatus::Running)
            });
        let key = (aid.clone(), canonical.to_owned());
        let tracked_active = self
            .0
            .active_brain_directives
            .lock()
            .ok()
            .is_some_and(|map| map.contains_key(&key));
        let runtime_active = self.0.runtime.is_session_active(&aid, canonical);
        if has_active_directive || tracked_active || runtime_active {
            return Ok(None);
        }
        self.dispatch_directive(input).map(Some)
    }

    /// Returns a cycle-safe (`Weak`) callback used by subsystems such as `AutonomyKernel` to route
    /// background wakeups onto the unified 0-Token Directive Bus (skips if target brain is busy).
    pub fn directive_dispatcher(
        &self,
    ) -> Arc<dyn Fn(CreateDirectiveInput) -> Result<Option<HubDirectiveRecord>, String> + Send + Sync>
    {
        let weak: Weak<HubControlInner> = Arc::downgrade(&self.0);
        Arc::new(move |input| {
            let Some(inner) = weak.upgrade() else {
                return Err("hub control service dropped".to_owned());
            };
            HubControlService(inner).dispatch_autonomous_directive_if_idle(input)
        })
    }

    /// Returns a cycle-safe (`Weak`) callback that ALWAYS enqueues explicit task/review directives
    /// onto the target brain's directive queue (never silently dropping when the brain is busy),
    /// while coalescing identical already-`queued` `studio_delivery_workflow` directives for the
    /// same `(agent_id, title)` so burst PRD edits never pile up redundant queued passes.
    pub fn queued_directive_dispatcher(
        &self,
    ) -> Arc<dyn Fn(CreateDirectiveInput) -> Result<Option<HubDirectiveRecord>, String> + Send + Sync>
    {
        let weak: Weak<HubControlInner> = Arc::downgrade(&self.0);
        Arc::new(move |input| {
            let Some(inner) = weak.upgrade() else {
                return Err("hub control service dropped".to_owned());
            };
            let svc = HubControlService(inner);
            if input.source.as_deref() == Some("studio_delivery_workflow") {
                let aid = input
                    .agent_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(HUB_AGENT_ID);
                let title = input.title.trim();
                if let Ok(queued) = svc.0.directives.list_directives_for_agent(
                    Some(aid),
                    Some(input.target_brain.as_str()),
                    Some("queued"),
                    50,
                ) {
                    if let Some(existing) = queued
                        .into_iter()
                        .find(|d| d.source == "studio_delivery_workflow" && d.title.trim() == title)
                    {
                        return Ok(Some(existing));
                    }
                }
            }
            svc.dispatch_directive(input).map(Some)
        })
    }

    fn sensor_anomaly_db_cooldown_active(&self, heal_cooldown: Duration) -> bool {
        let Ok(Some(latest)) = self.0.directives.latest_directive_for_source(
            HUB_AGENT_ID,
            BRAIN_OPS_SESSION_ID,
            "sensor_anomaly",
        ) else {
            return false;
        };
        if matches!(
            latest.status,
            DirectiveStatus::Queued | DirectiveStatus::Running
        ) {
            return true;
        }
        let Ok(ts) = chrono::DateTime::parse_from_rfc3339(&latest.created_at)
            .map(|dt| dt.with_timezone(&Utc))
        else {
            return false;
        };
        let elapsed_secs = (Utc::now() - ts).num_seconds().max(0) as u64;
        elapsed_secs < heal_cooldown.as_secs()
    }

    /// Returns `true` when the latest `sensor_anomaly` directive is already `WaitingDecision`
    /// for the exact same canonical anomaly fingerprint — preventing the 15-minute sensor loop
    /// from re-waking `brain-ops`, burning tokens, and spamming the user with identical alerts.
    fn sensor_anomaly_waiting_same_fingerprint(&self, current_fingerprint: &str) -> bool {
        if current_fingerprint.trim().is_empty() {
            return false;
        }
        let Ok(Some(latest)) = self.0.directives.latest_directive_for_source(
            HUB_AGENT_ID,
            BRAIN_OPS_SESSION_ID,
            "sensor_anomaly",
        ) else {
            return false;
        };
        if latest.status != DirectiveStatus::WaitingDecision {
            return false;
        }
        directive_anomaly_fingerprint(&latest).as_deref() == Some(current_fingerprint)
    }

    /// Silently archives a stale `WaitingDecision` `sensor_anomaly` directive once the 0-Token
    /// sensor confirms all tracked anomalies have cleared, so a future recurrence alerts fresh.
    fn resolve_waiting_sensor_anomaly_if_recovered(&self) {
        let Ok(Some(latest)) = self.0.directives.latest_directive_for_source(
            HUB_AGENT_ID,
            BRAIN_OPS_SESSION_ID,
            "sensor_anomaly",
        ) else {
            return;
        };
        if latest.status == DirectiveStatus::WaitingDecision {
            let _ = self.0.directives.mark_directive_reported(
                &latest.id,
                DirectiveStatus::Done,
                "0-Token 传感器确认此前异常已恢复，自动静默归档。",
                Vec::new(),
                None,
            );
        }
    }

    async fn check_brain_ops_execution_readiness(
        &self,
        policy: &HubAutonomyPolicy,
        all_gateways_unreachable: bool,
    ) -> Result<(), String> {
        let agent = self
            .0
            .runtime
            .agents()
            .get(HUB_AGENT_ID)
            .map_err(|e| format!("intelligence-hub agent missing: {e}"))?;
        let sess = self
            .0
            .runtime
            .sessions()
            .get(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
            .await
            .unwrap_or_else(|_| HotSession::new_hub_mind(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID));
        let model_override = if sess.model.is_some() {
            None
        } else {
            policy.model_for_brain(BRAIN_OPS_SESSION_ID)
        };
        let (effective_engine, effective_model_override) = self
            .0
            .runtime
            .resolve_effective_turn_engine(&agent, &sess, model_override)
            .await;
        match effective_engine {
            SessionEngine::Api => {
                let mut candidate = self.0.runtime.candidate_api_model_for_session(
                    &agent,
                    &sess,
                    effective_model_override,
                );
                if candidate.is_empty() {
                    if let Ok(main_sess) = self
                        .0
                        .runtime
                        .sessions()
                        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
                        .await
                    {
                        if let Some(m) = main_sess
                            .model
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            candidate = m.to_owned();
                        }
                    }
                }
                if !self.0.runtime.can_resolve_api_model(&candidate).await {
                    let missing = if candidate.is_empty() {
                        "<default>"
                    } else {
                        candidate.as_str()
                    };
                    return Err(format!(
                        "后台执行脑（brain-ops）缺少可用模型配置（model not found: {missing}）"
                    ));
                }
                if all_gateways_unreachable {
                    return Err(
                        "所有已配置 API LLM 网关均不可达，跳过依赖 API 通道的后台自愈巡检"
                            .to_owned(),
                    );
                }
                Ok(())
            }
            SessionEngine::Acp { ref agent_id } => {
                if !self
                    .0
                    .runtime
                    .is_acp_engine_available_for_session(&agent, &sess, agent_id)
                {
                    return Err(format!(
                        "后台执行脑（brain-ops）ACP 引擎 `acp:{agent_id}` 当前不可用"
                    ));
                }
                Ok(())
            }
        }
    }

    fn dispatch_anomalies_from_sensor(
        &self,
        sensor: &super::sensor::HubSensorReport,
    ) -> Option<HubDirectiveRecord> {
        let anomalies = collect_sensor_anomalies(sensor);
        if anomalies.is_empty() {
            self.resolve_waiting_sensor_anomaly_if_recovered();
            return None;
        }
        let fingerprint = compute_sensor_anomaly_fingerprint(&anomalies);
        if self.sensor_anomaly_waiting_same_fingerprint(&fingerprint) {
            if let Ok(mut guard) = self.0.last_anomaly_dispatch_at.lock() {
                *guard = Some(Instant::now());
            }
            tracing::debug!(
                %fingerprint,
                "skipping duplicate sensor_anomaly dispatch (same fingerprint already waiting_decision)"
            );
            return None;
        }

        let goal = format!(
            "0-Token 系统异常传感器检测到以下真实异常，请在 `brain-ops` 职责内开展核查与自愈：\n{}\n\n\
             执行要求：\n\
             1. 若属于网关不可达或需人工介入的系统级阻塞，请勿盲目重试，直接通过 `directive_report(status=\"waiting_decision\", urgent=true, summary=...)` 上报主脑转交主人；\n\
             2. 其余自愈处理完成后通过 `directive_report(status=\"done\", summary=...)` 收口。",
            anomalies
                .iter()
                .map(|a| format!("- {a}"))
                .collect::<Vec<_>>()
                .join("\n")
        );

        match self.dispatch_autonomous_directive_if_idle(CreateDirectiveInput {
            agent_id: Some(HUB_AGENT_ID.to_owned()),
            target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
            title: "系统异常自动自愈巡检".to_owned(),
            goal,
            context: Some(json!({
                "anomalies": anomalies,
                "anomaly_fingerprint": fingerprint,
                "recent_incident_timeouts": sensor.recent_incident_timeouts,
            })),
            priority: Some(85),
            source: Some("sensor_anomaly".to_owned()),
        }) {
            Ok(Some(rec)) => {
                if let Ok(mut guard) = self.0.last_anomaly_dispatch_at.lock() {
                    *guard = Some(Instant::now());
                }
                tracing::info!(
                    directive_id = %rec.id,
                    "0-Token anomaly sensor dispatched brain-ops self-heal directive"
                );
                Some(rec)
            }
            Ok(None) => None,
            Err(err) => {
                tracing::warn!(%err, "0-Token anomaly sensor failed dispatching brain-ops directive");
                None
            }
        }
    }

    /// Pure 0-Token anomaly scan (async): inspects unreachable gateways and repeated
    /// incident timeouts, verifies persistent cooldown and `brain-ops` execution readiness,
    /// and dispatches a deduplicated `brain-ops` directive when real faults appear.
    pub async fn scan_and_dispatch_anomalies_async(&self) -> Option<HubDirectiveRecord> {
        if self.0.runtime.is_draining() || self.0.runtime.is_shadow_mode() {
            return None;
        }
        let policy = self.autonomy_policy();
        if !policy.enabled {
            return None;
        }
        let heal_cooldown = Duration::from_secs(policy.self_heal_cooldown_secs.max(60));
        if self.sensor_anomaly_db_cooldown_active(heal_cooldown) {
            return None;
        }
        let svc_scan = self.clone();
        let sensor = tokio::task::spawn_blocking(move || svc_scan.sense_system_with_alerts())
            .await
            .ok()?;
        let anomalies = collect_sensor_anomalies(&sensor);
        if anomalies.is_empty() {
            self.resolve_waiting_sensor_anomaly_if_recovered();
            return None;
        }
        let fingerprint = compute_sensor_anomaly_fingerprint(&anomalies);
        if self.sensor_anomaly_waiting_same_fingerprint(&fingerprint) {
            if let Ok(mut guard) = self.0.last_anomaly_dispatch_at.lock() {
                *guard = Some(Instant::now());
            }
            tracing::debug!(
                %fingerprint,
                "skipping duplicate sensor_anomaly self-heal (already waiting_decision)"
            );
            return None;
        }
        if let Err(reason) = self
            .check_brain_ops_execution_readiness(&policy, sensor.all_gateways_unreachable)
            .await
        {
            if let Ok(mut guard) = self.0.last_anomaly_dispatch_at.lock() {
                *guard = Some(Instant::now());
            }
            tracing::warn!(
                %reason,
                "skipping sensor_anomaly self-heal dispatch because brain-ops execution channel is unavailable"
            );
            let _ = self.0.bus.publish_notice(NewNotice {
                level: ServiceNoticeLevel::Warning,
                attention_level: AttentionLevel::L2,
                category: "brain_ops_unavailable".to_owned(),
                title: "已跳过后台自愈巡检（执行脑模型不可用）".to_owned(),
                detail: reason,
                agent_id: HUB_AGENT_ID.to_owned(),
                agent_name: "intelligence-hub".to_owned(),
                session_id: BRAIN_OPS_SESSION_ID.to_owned(),
                deduplicate: true,
            });
            return None;
        }
        self.dispatch_anomalies_from_sensor(&sensor)
    }

    /// Pure 0-Token anomaly scan: inspects unreachable gateways and repeated
    /// incident timeouts, dispatching a deduplicated `brain-ops` directive when real faults appear.
    pub fn scan_and_dispatch_anomalies_now(&self) -> Option<HubDirectiveRecord> {
        if self.0.runtime.is_draining() || self.0.runtime.is_shadow_mode() {
            return None;
        }
        let policy = self.autonomy_policy();
        if !policy.enabled {
            return None;
        }
        let heal_cooldown = Duration::from_secs(policy.self_heal_cooldown_secs.max(60));
        if self.sensor_anomaly_db_cooldown_active(heal_cooldown) {
            return None;
        }
        let sensor = self.sense_system_with_alerts();
        if sensor.all_gateways_unreachable {
            let hub_on_api = self
                .0
                .runtime
                .agents()
                .get(HUB_AGENT_ID)
                .map(|a| a.engine == SessionEngine::Api)
                .unwrap_or(true);
            if hub_on_api {
                return None;
            }
        }
        self.dispatch_anomalies_from_sensor(&sensor)
    }

    fn maybe_scan_and_dispatch_system_anomalies(&self) {
        if self.0.runtime.is_draining() || self.0.runtime.is_shadow_mode() {
            return;
        }
        let policy = self.autonomy_policy();
        if !policy.enabled {
            return;
        }
        let scan_interval = Duration::from_secs(policy.sensor_interval_secs.max(15));
        let heal_cooldown = Duration::from_secs(policy.self_heal_cooldown_secs.max(60));
        {
            let mut last_scan = self
                .0
                .last_anomaly_scan_at
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match *last_scan {
                Some(prev) if prev.elapsed() < scan_interval => return,
                _ => {
                    *last_scan = Some(Instant::now());
                }
            }
        }
        let in_cooldown = self
            .0
            .last_anomaly_dispatch_at
            .lock()
            .ok()
            .and_then(|g| *g)
            .is_some_and(|t| t.elapsed() < heal_cooldown);
        if in_cooldown || self.sensor_anomaly_db_cooldown_active(heal_cooldown) {
            return;
        }
        if self
            .0
            .anomaly_scan_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let svc = self.clone();
        tokio::spawn(async move {
            let _ = svc.scan_and_dispatch_anomalies_async().await;
            svc.0.anomaly_scan_in_flight.store(false, Ordering::SeqCst);
        });
    }

    pub fn cancel_directive(&self, id: &str, reason: &str) -> Result<HubDirectiveRecord, String> {
        let rec = self.0.directives.cancel_directive(id, reason)?;
        let key = (rec.agent_id.clone(), rec.target_brain.clone());
        let brain_match = self
            .0
            .active_brain_directives
            .lock()
            .ok()
            .is_some_and(|map| map.get(&key).is_some_and(|cur| cur.directive_id == rec.id));
        if brain_match {
            if let Ok(mut map) = self.0.active_brain_directives.lock() {
                if map.get(&key).is_some_and(|cur| cur.directive_id == rec.id) {
                    map.remove(&key);
                }
            }
            let _ = self.0.runtime.stop(&rec.agent_id, &rec.target_brain);
        }
        let ephemeral_sid = self.0.active_ephemeral_workers.lock().ok().and_then(|map| {
            map.iter()
                .find(|(_, slot)| slot.directive_id == rec.id)
                .map(|(sid, _)| sid.clone())
        });
        if let Some(worker_sid) = ephemeral_sid {
            if let Ok(mut map) = self.0.active_ephemeral_workers.lock() {
                map.remove(&worker_sid);
            }
            let _ = self.0.runtime.stop(&rec.agent_id, &worker_sid);
        }
        self.notify_directive_bus();
        self.emit_agent_brains_updated(&rec.agent_id);
        Ok(rec)
    }

    pub fn stop_brain(&self, brain_sid: &str, reason: &str) -> Result<Value, String> {
        self.stop_brain_for_agent(HUB_AGENT_ID, brain_sid, reason)
    }

    pub fn stop_brain_for_agent(
        &self,
        agent_id: &str,
        brain_sid: &str,
        reason: &str,
    ) -> Result<Value, String> {
        let aid = if agent_id.trim().is_empty() {
            HUB_AGENT_ID
        } else {
            agent_id.trim()
        };
        let trimmed = brain_sid.trim();
        if trimmed.starts_with("fork-") {
            let stopped = self.0.runtime.stop(aid, trimmed);
            self.0.scope_locks.release_by_work_id(trimmed);
            self.emit_brains_updated();
            return Ok(json!({
                "ok": true,
                "agent_id": aid,
                "brain_id": trimmed,
                "kind": "fork",
                "stopped": stopped,
                "cancelled_directives": Vec::<String>::new(),
            }));
        }
        if trimmed.starts_with("bg-worker-") {
            let cancelled_dir = self
                .0
                .active_ephemeral_workers
                .lock()
                .ok()
                .and_then(|mut map| map.remove(trimmed))
                .and_then(|slot| {
                    self.0
                        .directives
                        .cancel_directive(&slot.directive_id, reason)
                        .ok()
                });
            let stopped = self.0.runtime.stop(aid, trimmed);
            self.emit_brains_updated();
            return Ok(json!({
                "ok": true,
                "agent_id": aid,
                "brain_id": trimmed,
                "kind": "ephemeral_worker",
                "stopped": stopped,
                "cancelled_directives": cancelled_dir.into_iter().map(|d| d.id).collect::<Vec<_>>(),
            }));
        }
        let canonical = HubBrainRole::from_session_id(trimmed)
            .map(HubBrainRole::session_id)
            .ok_or_else(|| format!("invalid back brain session id `{brain_sid}`"))?;
        let cancelled = self
            .0
            .directives
            .cancel_active_for_agent_brain(aid, canonical, reason)?;
        if let Ok(mut map) = self.0.active_brain_directives.lock() {
            map.remove(&(aid.to_owned(), canonical.to_owned()));
        }
        let stopped = self.0.runtime.stop(aid, canonical);
        self.notify_directive_bus();
        self.emit_agent_brains_updated(aid);
        Ok(json!({
            "ok": true,
            "agent_id": aid,
            "brain_id": canonical,
            "stopped": stopped,
            "cancelled_directives": cancelled.iter().map(|d| d.id.clone()).collect::<Vec<_>>(),
        }))
    }

    pub fn report_directive(
        &self,
        caller_session_id: &str,
        directive_id: Option<&str>,
        status: DirectiveStatus,
        summary: &str,
        artifacts: Vec<String>,
        urgent: bool,
    ) -> Result<(Option<HubDirectiveRecord>, MainEventRecord), String> {
        self.report_directive_for_agent(
            HUB_AGENT_ID,
            caller_session_id,
            directive_id,
            status,
            summary,
            artifacts,
            urgent,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn report_directive_for_agent(
        &self,
        caller_agent_id: &str,
        caller_session_id: &str,
        directive_id: Option<&str>,
        status: DirectiveStatus,
        summary: &str,
        artifacts: Vec<String>,
        urgent: bool,
    ) -> Result<(Option<HubDirectiveRecord>, MainEventRecord), String> {
        if summary.trim().is_empty() {
            return Err("summary cannot be empty".to_owned());
        }
        let aid = if caller_agent_id.trim().is_empty() {
            HUB_AGENT_ID
        } else {
            caller_agent_id.trim()
        };
        let resolved_id = directive_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                let sid = caller_session_id.trim();
                let key = (aid.to_owned(), sid.to_owned());
                self.0
                    .active_brain_directives
                    .lock()
                    .ok()
                    .and_then(|map| map.get(&key).map(|s| s.directive_id.clone()))
                    .or_else(|| {
                        self.0
                            .active_ephemeral_workers
                            .lock()
                            .ok()
                            .and_then(|map| map.get(sid).map(|s| s.directive_id.clone()))
                    })
            });

        let (updated_dir, owner_agent_id, source_brain, title, dir_source, late_reconciled) =
            if let Some(ref did) = resolved_id {
                let last_err = if status == DirectiveStatus::Failed {
                    Some(summary)
                } else {
                    None
                };
                let (rec, transition) = self.0.directives.mark_directive_reported_checked(
                    did,
                    status,
                    summary,
                    artifacts.clone(),
                    last_err,
                )?;
                if transition == DirectiveReportTransition::AlreadyTerminal {
                    return Err(format!(
                        "directive `{did}` is already in terminal status `{}`; duplicate/late report rejected",
                        rec.status.as_str()
                    ));
                }
                // Deterministic watermark advancement on `Done`, and exponential backoff on `Failed`
                // so a timed-out patrol does not immediately spin every 15s.
                if rec.source == "autonomy_evolution_patrol" {
                    if let Some(kernel) = self.autonomy_kernel() {
                        if status == DirectiveStatus::Done {
                            kernel.settle_patrol_watermarks(&rec.context);
                        } else if status == DirectiveStatus::Failed {
                            kernel.note_patrol_failure();
                        }
                    }
                }
                let src = rec.source.clone();
                (
                    Some(rec.clone()),
                    rec.agent_id,
                    rec.target_brain,
                    rec.title,
                    src,
                    transition == DirectiveReportTransition::LateDeliveryAfterTimeout,
                )
            } else {
                let brain = HubBrainRole::from_session_id(caller_session_id)
                    .map(HubBrainRole::session_id)
                    .unwrap_or_else(|| caller_session_id.trim());
                (
                    None,
                    aid.to_owned(),
                    brain.to_owned(),
                    format!("{} 主动汇报", hub_mind_short_label(brain)),
                    String::new(),
                    false,
                )
            };

        let effective_summary = if late_reconciled {
            format!("[超时后迟到交付·已对账为 done] {}", summary.trim())
        } else {
            summary.trim().to_owned()
        };

        let kind = match status {
            DirectiveStatus::Failed => MainEventKind::DirectiveFailed,
            DirectiveStatus::WaitingDecision => MainEventKind::DecisionNeeded,
            _ => MainEventKind::DirectiveDone,
        };
        let is_hub_direct_specialist =
            owner_agent_id != HUB_AGENT_ID && dir_source == "hub_direct";
        let severity = if is_hub_direct_specialist {
            if status == DirectiveStatus::WaitingDecision {
                MainEventSeverity::Urgent
            } else {
                MainEventSeverity::Silent
            }
        } else {
            resolve_directive_event_severity(&dir_source, status, urgent)
        };
        let event = self.0.directives.enqueue_main_event(EnqueueMainEventInput {
            agent_id: owner_agent_id.clone(),
            kind,
            source_brain: source_brain.clone(),
            directive_id: resolved_id.clone().unwrap_or_default(),
            title: title.clone(),
            summary: effective_summary.clone(),
            payload: json!({
                "status": status.as_str(),
                "artifacts": artifacts,
                "source": dir_source,
                "late_reconciled": late_reconciled,
            }),
            severity,
        })?;

        // Direct-to-back-brain handoff loop: when Hub dispatched work directly into a specialist's
        // back brain (`source == "hub_direct"`), automatically report the outcome back to Hub's
        // own front-brain inbox so the owner receives a unified briefing while the specialist's
        // front brain stays quiet (Silent note only, unless `urgent` or `waiting_decision`).
        if owner_agent_id != HUB_AGENT_ID && dir_source == "hub_direct" {
            let specialist_name = self
                .0
                .runtime
                .agents()
                .get(&owner_agent_id)
                .map(|a| a.display_name().to_owned())
                .unwrap_or_else(|_| owner_agent_id.clone());
            let hub_severity = if urgent || status == DirectiveStatus::WaitingDecision {
                MainEventSeverity::Urgent
            } else {
                MainEventSeverity::Normal
            };
            let _ = self.0.directives.enqueue_main_event(EnqueueMainEventInput {
                agent_id: HUB_AGENT_ID.to_owned(),
                kind,
                source_brain: format!("{owner_agent_id}:{source_brain}"),
                directive_id: resolved_id.unwrap_or_default(),
                title: format!("[{specialist_name} · 后脑直派] {title}"),
                summary: effective_summary,
                payload: json!({
                    "status": status.as_str(),
                    "artifacts": artifacts,
                    "target_agent_id": owner_agent_id,
                    "source": "hub_direct",
                    "late_reconciled": late_reconciled,
                }),
                severity: hub_severity,
            });
        }

        self.notify_directive_bus();
        self.emit_agent_brains_updated(&owner_agent_id);
        if owner_agent_id != HUB_AGENT_ID && dir_source == "hub_direct" {
            self.emit_brains_updated();
        }

        // Automatic Task Center & feedback closure loop when any directive settles:
        if let Some(ref dir_rec) = updated_dir {
            if let Some(tc) = self.attached_task_center() {
                tc.on_directive_settled(&dir_rec.id, status == DirectiveStatus::Done, summary.trim());
            }
            if let Some(fb_id) = dir_rec
                .context
                .get("feedback_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let svc_fb = self.clone();
                let fb_id_owned = fb_id.to_owned();
                let summary_owned = summary.trim().to_owned();
                let artifacts_owned = artifacts.clone();
                let owner_aid_owned = owner_agent_id.clone();
                let dir_source_owned = dir_source.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        if owner_aid_owned != HUB_AGENT_ID && dir_source_owned == "hub_direct" {
                            let spec_name = svc_fb
                                .0
                                .runtime
                                .agents()
                                .get(&owner_aid_owned)
                                .map(|a| a.display_name().to_owned())
                                .unwrap_or_else(|_| owner_aid_owned.clone());
                            let label = format!("{spec_name} · 后脑");
                            if status == DirectiveStatus::Done {
                                let _ = svc_fb
                                    .resolve_feedback(
                                        &fb_id_owned,
                                        "resolved",
                                        None,
                                        &summary_owned,
                                        &artifacts_owned,
                                        Some(&label),
                                    )
                                    .await;
                            } else if let Some(tc) = svc_fb.attached_task_center() {
                                if let Ok(Some(wt_task)) = tc
                                    .store()
                                    .get_task_by_legacy_ref(&format!("fb:{fb_id_owned}"))
                                {
                                    let _ = tc.store().update_task(
                                        &wt_task.id,
                                        crate::tasks::UpdateWorkTaskInput {
                                            status: Some("blocked".to_owned()),
                                            summary: Some(summary_owned.clone()),
                                            ..Default::default()
                                        },
                                        "agent",
                                        &owner_aid_owned,
                                        &label,
                                    );
                                    tc.emit_updated("specialist_blocked", Some(&wt_task.id));
                                }
                            }
                        } else if owner_aid_owned == HUB_AGENT_ID
                            && dir_source_owned == "feedback_group"
                        {
                            if let Ok(Some(cur)) = svc_fb.0.feedback.get(&fb_id_owned) {
                                if cur.status == "open" {
                                    let fallback_status = if status == DirectiveStatus::Done {
                                        "triaged"
                                    } else {
                                        "open"
                                    };
                                    let _ = svc_fb.0.feedback.update_triage(
                                        &fb_id_owned,
                                        None,
                                        Some(fallback_status),
                                        None,
                                        None,
                                        Some(&summary_owned),
                                    );
                                    if let Some(tc) = svc_fb.attached_task_center() {
                                        if let Ok(Some(wt_task)) = tc
                                            .store()
                                            .get_task_by_legacy_ref(&format!("fb:{fb_id_owned}"))
                                        {
                                            let _ = tc.store().append_event(
                                                &wt_task.id,
                                                None,
                                                "triage_reply",
                                                "agent",
                                                HUB_AGENT_ID,
                                                "智能中枢 · 后台",
                                                &summary_owned,
                                                json!({ "feedback_id": fb_id_owned }),
                                            );
                                            tc.emit_updated("triage_reply", Some(&wt_task.id));
                                        }
                                    }
                                }
                            }
                        }
                    });
                }
            }
        }
        Ok((updated_dir, event))
    }

    pub fn runtime(&self) -> &Runtime {
        &self.0.runtime
    }

    pub fn bus(&self) -> &AttentionBus {
        &self.0.bus
    }

    pub fn tool_provider(&self) -> Arc<dyn ToolProvider> {
        Arc::new(HubControlToolProvider {
            service: self.clone(),
        })
    }

    pub fn record_decision(&self, rec: &HubDecisionRecord) {
        if let Err(err) = self.0.decisions.record(rec) {
            tracing::warn!(%err, kind = rec.kind.as_str(), target_id = %rec.target_id, "failed recording hub decision");
        }
    }

    pub fn clear_approval_reviewing(&self, approval_id: &str) {
        if let Ok(mut set) = self.0.approval_reviewing.lock() {
            set.remove(approval_id);
        }
    }

    /// Reconciles pending approvals against the gatekeeper so an intercepted approval can never
    /// be silently stranded if the event broadcast receiver lags and drops `ApprovalRequired`.
    fn reconcile_unreviewed_approvals(&self) {
        let policy = self.policy();
        if !policy.enabled || !policy.intercept_approvals {
            return;
        }
        for req in self.0.runtime.list_pending_approvals() {
            if !self.should_intercept_approval(
                &req.agent_id,
                req.risk,
                Some(&req.approval_key),
                req.category.as_deref(),
                req.source.as_deref(),
            ) {
                continue;
            }
            let already_escalated = self
                .0
                .approval_escalated_meta
                .lock()
                .ok()
                .is_some_and(|m| m.contains_key(&req.id));
            if !already_escalated {
                self.spawn_approval_review(req.id);
            }
        }
    }

    pub fn spawn_background_hooks(&self) {
        self.0.runtime.register_tool_provider(self.tool_provider());
        self.0.bus.attach_gatekeeper(Arc::new(self.clone()));

        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let svc = self.clone();
        let mut rx = self.0.runtime.subscribe_events();
        handle.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(BroadcastEvent { agent_id, event }) => match event {
                        RuntimeEvent::ApprovalRequired {
                            approval_id,
                            risk,
                            approval_key,
                            category,
                            source,
                            ..
                        } => {
                            if svc.should_intercept_approval(
                                &agent_id,
                                risk,
                                Some(approval_key.as_str()),
                                category.as_deref(),
                                source.as_deref(),
                            ) {
                                svc.spawn_approval_review(approval_id);
                            }
                        }
                        RuntimeEvent::ApprovalResolved { approval_id, .. } => {
                            if let Ok(mut set) = svc.0.approval_reviewing.lock() {
                                set.remove(&approval_id);
                            }
                            if let Ok(mut map) = svc.0.approval_escalated_meta.lock() {
                                map.remove(&approval_id);
                            }
                        }
                        RuntimeEvent::TurnStart {
                            agent_id: turn_aid,
                            session_id,
                            ..
                        } if is_hub_mind_session_id(&session_id) => {
                            svc.emit_agent_brains_updated(&turn_aid);
                        }
                        RuntimeEvent::Done {
                            agent_id: done_aid,
                            session_id,
                            content,
                            ..
                        } => {
                            if session_id == MAIN_SESSION_ID {
                                svc.notify_directive_bus();
                            } else if is_hub_mind_session_id(&session_id) {
                                let key = (done_aid.clone(), session_id.clone());
                                let is_directive = svc
                                    .0
                                    .active_brain_directives
                                    .lock()
                                    .ok()
                                    .is_some_and(|m| m.contains_key(&key));
                                let is_p0_bridged = svc
                                    .0
                                    .p0_owner_bridges
                                    .lock()
                                    .ok()
                                    .is_some_and(|m| {
                                        m.values().any(|e| {
                                            e.agent_id == done_aid
                                                && e.exec_session_id == BRAIN_OPS_SESSION_ID
                                        })
                                    });
                                if !is_directive && !is_p0_bridged && !content.trim().is_empty() {
                                    let _ =
                                        svc.0.directives.enqueue_main_event(EnqueueMainEventInput {
                                            agent_id: done_aid.clone(),
                                            kind: MainEventKind::UserBrainChat,
                                            source_brain: session_id.clone(),
                                            directive_id: String::new(),
                                            title: format!(
                                                "主人在 {} 直接对话",
                                                hub_mind_short_label(&session_id)
                                            ),
                                            summary: content.chars().take(400).collect(),
                                            payload: json!({
                                                "agent_id": done_aid,
                                                "session_id": session_id,
                                            }),
                                            severity: MainEventSeverity::Silent,
                                        });
                                }
                                if done_aid == HUB_AGENT_ID {
                                    svc.emit_brains_updated();
                                }
                            }
                        }
                        RuntimeEvent::Error { session_id, .. }
                            if agent_id == HUB_AGENT_ID && is_hub_mind_session_id(&session_id) =>
                        {
                            svc.emit_brains_updated();
                        }
                        RuntimeEvent::SessionFinished { session_id, .. } => {
                            svc.0.scope_locks.release_by_work_id(&session_id);
                            if agent_id == HUB_AGENT_ID {
                                svc.emit_brains_updated();
                            }
                        }
                        RuntimeEvent::BranchMerged {
                            branch_session_id, ..
                        } => {
                            svc.0.scope_locks.release_by_work_id(&branch_session_id);
                            if agent_id == HUB_AGENT_ID {
                                svc.emit_brains_updated();
                            }
                        }
                        RuntimeEvent::SessionForked { .. } if agent_id == HUB_AGENT_ID => {
                            svc.emit_brains_updated();
                        }
                        _ => {}
                    },
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        svc.reconcile_unreviewed_approvals();
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        let svc_boot = self.clone();
        handle.spawn(async move {
            svc_boot.ensure_fixed_brains_bootstrapped().await;
        });
        // #87 缺陷②：重启后中枢脑尾部未响应的 [Delegation Completed] 回调补跑。
        let svc_recover = self.clone();
        handle.spawn(async move {
            svc_recover.recover_unresponded_mind_callbacks().await;
        });
        // #87 缺陷①：重启排空 fail-safe——重启丢失的在途委派标记 aborted_on_restart 并自动续派。
        let svc_drain_recover = self.clone();
        handle.spawn(async move {
            svc_drain_recover
                .recover_aborted_delegations_on_restart()
                .await;
        });
        self.spawn_directive_bus_loop();
    }

    pub async fn ensure_fixed_brains_bootstrapped(&self) {
        if !self.autonomy_policy().fixed_brain_windows {
            return;
        }
        if self.0.runtime.agents().get(HUB_AGENT_ID).is_err() {
            return;
        }
        for legacy_sid in RETIRED_HUB_MIND_SESSION_IDS {
            let _ = self
                .0
                .runtime
                .sessions()
                .close_and_remove(HUB_AGENT_ID, legacy_sid)
                .await;
        }
        for sid in HUB_MIND_SESSION_IDS {
            if let Err(err) = self
                .0
                .runtime
                .sessions()
                .load_or_create_hub_mind(HUB_AGENT_ID, sid)
                .await
            {
                tracing::warn!(%err, session_id = %sid, "failed bootstrapping hub fixed brain window");
            }
        }
        self.emit_brains_updated();
    }

    fn spawn_directive_bus_loop(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if let Ok(n) = self.0.directives.recover_interrupted_on_startup() {
            if n > 0 {
                tracing::warn!(recovered = n, "marked interrupted hub directives as failed on startup");
            }
        }
        if let Ok(n) = self.0.directives.recover_digesting_events_on_startup() {
            if n > 0 {
                tracing::warn!(recovered = n, "reset stuck digesting main events back to pending on startup");
            }
        }

        let svc = self.clone();
        let notify = self.0.bus_notify.clone();
        handle.spawn(async move {
            loop {
                let wait_secs = svc.directive_bus_tick().await;
                tokio::select! {
                    _ = notify.notified() => {},
                    _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {},
                }
            }
        });
    }

    /// Executes one 0-Token scheduling pass across the fixed back brain (brain-ops) and the Main Event Inbox.
    /// Returns the recommended next poll interval in seconds (1s while coalescing a non-urgent batch, else 2s).
    async fn directive_bus_tick(&self) -> u64 {
        if self.0.runtime.is_draining() || self.0.runtime.is_shadow_mode() {
            return 2;
        }

        // Always reconcile pending approvals & run 0-Token anomaly scan before any early return
        // (even when the Main Event Inbox is empty).
        self.reconcile_unreviewed_approvals();
        self.maybe_scan_and_dispatch_system_anomalies();

        // A. Dynamically dispatch queued directives:
        //    - On `intelligence-hub:brain-ops`, autonomous/patrol/feedback/sensor directives run
        //      in parallel stateless ephemeral `bg-worker-*` sessions so they NEVER occupy or
        //      pollute the Single True Brain (`brain-ops`), while user/recovery directives run on
        //      `brain-ops` with P0 preemption support.
        //    - On non-hub specialists, directives claim onto their dynamic `brain-ops` action bench.
        if let Ok(queued_targets) = self.0.directives.list_agents_with_queued_directives() {
            for (aid, sid) in queued_targets {
                let is_hub_ops = aid == HUB_AGENT_ID && sid == BRAIN_OPS_SESSION_ID;
                if is_hub_ops {
                    loop {
                        let running_ephemeral = self
                            .0
                            .active_ephemeral_workers
                            .lock()
                            .ok()
                            .map(|m| m.len())
                            .unwrap_or(MAX_HUB_EPHEMERAL_WORKERS);
                        if running_ephemeral >= MAX_HUB_EPHEMERAL_WORKERS {
                            break;
                        }
                        match self.0.directives.claim_next_for_agent_brain_matching(
                            &aid,
                            &sid,
                            is_ephemeral_hub_directive_source,
                        ) {
                            Ok(Some(dir)) => {
                                let slug = ephemeral_worker_slug(&dir.source);
                                let worker_sid = format!(
                                    "bg-worker-{slug}-{}",
                                    &Uuid::new_v4().simple().to_string()[..8]
                                );
                                let slot = ActiveDirectiveSlot {
                                    directive_id: dir.id.clone(),
                                    priority: dir.priority,
                                    preempted: Arc::new(AtomicBool::new(false)),
                                    worker_session_id: worker_sid.clone(),
                                    title: dir.title.clone(),
                                    source: dir.source.clone(),
                                    started_at: Utc::now().to_rfc3339(),
                                };
                                if let Ok(mut map) = self.0.active_ephemeral_workers.lock() {
                                    map.insert(worker_sid.clone(), slot);
                                }
                                self.emit_brains_updated();
                                let svc = self.clone();
                                tokio::spawn(async move {
                                    svc.execute_ephemeral_hub_directive(dir, worker_sid).await;
                                });
                            }
                            Ok(None) => break,
                            Err(err) => {
                                tracing::warn!(%err, "claim ephemeral hub directive failed");
                                break;
                            }
                        }
                    }
                }

                let key = (aid.clone(), sid.clone());
                let already_tracked = self
                    .0
                    .active_brain_directives
                    .lock()
                    .ok()
                    .is_some_and(|map| map.contains_key(&key));
                if already_tracked || self.0.runtime.is_session_active(&aid, &sid) {
                    continue;
                }
                let claim_res = if is_hub_ops {
                    self.0.directives.claim_next_for_agent_brain_matching(
                        &aid,
                        &sid,
                        |src| !is_ephemeral_hub_directive_source(src),
                    )
                } else {
                    self.0.directives.claim_next_for_agent_brain(&aid, &sid)
                };
                match claim_res {
                    Ok(Some(dir)) => {
                        let preempted = Arc::new(AtomicBool::new(false));
                        let slot = ActiveDirectiveSlot {
                            directive_id: dir.id.clone(),
                            priority: dir.priority,
                            preempted: preempted.clone(),
                            worker_session_id: sid.clone(),
                            title: dir.title.clone(),
                            source: dir.source.clone(),
                            started_at: Utc::now().to_rfc3339(),
                        };
                        if let Ok(mut map) = self.0.active_brain_directives.lock() {
                            map.insert(key, slot);
                        }
                        self.emit_agent_brains_updated(&aid);
                        let svc = self.clone();
                        tokio::spawn(async move {
                            svc.execute_claimed_directive(dir, preempted).await;
                        });
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::warn!(%err, agent_id = %aid, brain = %sid, "claim_next_for_agent_brain failed");
                    }
                }
            }
        }

        // B. Coalesce and digest Main Event Inbox entries into each agent's own front brain (`main`)
        //    concurrently whenever that agent's front brain is idle.
        let Ok(agents_with_events) = self.0.directives.list_agents_with_pending_main_events()
        else {
            return 2;
        };
        let mut next_wait = 2u64;
        for aid in agents_with_events {
            let already_digesting = self
                .0
                .main_digest_in_flight
                .lock()
                .ok()
                .is_some_and(|set| set.contains(&aid));
            if already_digesting || self.0.runtime.is_session_active(&aid, MAIN_SESSION_ID) {
                continue;
            }
            let backoff_active = self
                .0
                .main_digest_retry
                .lock()
                .ok()
                .is_some_and(|map| {
                    map.get(&aid)
                        .and_then(|(_, until)| *until)
                        .is_some_and(|t| Instant::now() < t)
                });
            if backoff_active {
                continue;
            }
            let Ok((count, has_urgent, oldest_at, newest_at)) =
                self.0.directives.pending_digest_stats_for_agent(&aid)
            else {
                continue;
            };
            if count == 0 {
                continue;
            }
            if !has_urgent {
                let now = Utc::now();
                let newest_age = newest_at
                    .map(|dt| (now - dt).num_seconds())
                    .unwrap_or(0);
                let oldest_age = oldest_at
                    .map(|dt| (now - dt).num_seconds())
                    .unwrap_or(0);
                if newest_age < 3 && oldest_age < 8 {
                    next_wait = 1;
                    continue;
                }
            }

            let acquired = self
                .0
                .main_digest_in_flight
                .lock()
                .ok()
                .is_some_and(|mut set| set.insert(aid.clone()));
            if acquired {
                let svc = self.clone();
                let aid_owned = aid.clone();
                tokio::spawn(async move {
                    svc.run_main_digest_turn_for_agent(&aid_owned).await;
                });
            }
        }
        next_wait
    }

    async fn resolve_ephemeral_worker_model(&self) -> Option<String> {
        let candidate = std::env::var("ASTMORA_BG_WORKER_MODEL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_HUB_BG_WORKER_MODEL.to_owned());
        if self.0.runtime.can_resolve_api_model(&candidate).await {
            Some(candidate)
        } else {
            None
        }
    }

    async fn execute_ephemeral_hub_directive(&self, dir: HubDirectiveRecord, worker_sid: String) {
        let _guard = EphemeralWorkerGuard {
            svc: self.clone(),
            worker_sid: worker_sid.clone(),
            directive_id: dir.id.clone(),
        };
        let policy = self.autonomy_policy();
        let model_override = self.resolve_ephemeral_worker_model().await;
        let ctx_block = if dir.context.as_object().is_none_or(|m| m.is_empty()) {
            String::new()
        } else {
            format!(
                "上下文参数：\n```json\n{}\n```\n",
                serde_json::to_string_pretty(&dir.context).unwrap_or_else(|_| "{}".to_owned())
            )
        };
        let prompt = format!(
            "[无状态后台 Worker · `{}` · 指令 `{}`]\n\
             标题：{}\n\
             来源：{}\n\
             目标：{}\n\
             {}\
             执行要求：你正在隔离的一次性后台 Worker（`{}`）中独立执行巡检/分诊/自愈/进化任务，不占用主大脑（`brain-ops`）。你拥有只读探测工具、`hub_evolve`/`hub_fitness`/`work_task`/`report_feedback` 及统一派发工具 `dispatch_work`（需要改代码或跑写操作时用 `dispatch_work(role=\"action\"|\"forge\"|\"expert\", ...)`）。完成后务必调用 `directive_report(directive_id=\"{}\", status=\"done\"|\"failed\"|\"waiting_decision\", summary=..., artifacts=[...])` 汇报，随后本 Worker 将自动销毁。",
            worker_sid, dir.id, dir.title, dir.source, dir.goal, ctx_block, worker_sid, dir.id
        );
        let timeout_secs = resolve_directive_timeout_secs(
            policy.cycle_timeout_secs,
            true,
            &dir.source,
            false,
        );
        let res = self
            .open_and_run_background_turn_with_model(
                &worker_sid,
                &dir.title,
                "hub_bg_worker",
                model_override,
                prompt,
                Duration::from_secs(timeout_secs),
            )
            .await;

        if let Ok(Some(current)) = self.0.directives.get_directive(&dir.id) {
            if current.status == DirectiveStatus::Running {
                match res {
                    Ok(outcome) => {
                        let summary: String = if outcome.content.trim().is_empty() {
                            format!("已完成后台巡检指令「{}」", dir.title)
                        } else {
                            outcome.content.trim().chars().take(1200).collect()
                        };
                        let _ = self.report_directive_for_agent(
                            HUB_AGENT_ID,
                            &worker_sid,
                            Some(&dir.id),
                            DirectiveStatus::Done,
                            &summary,
                            vec![],
                            false,
                        );
                    }
                    Err(err) => {
                        let summary = format!("执行失败：{err}");
                        let _ = self.report_directive_for_agent(
                            HUB_AGENT_ID,
                            &worker_sid,
                            Some(&dir.id),
                            DirectiveStatus::Failed,
                            &summary,
                            vec![],
                            false,
                        );
                    }
                }
            }
        }
    }

    async fn execute_claimed_directive(
        &self,
        dir: HubDirectiveRecord,
        preempted: Arc<AtomicBool>,
    ) {
        let _guard = DirectiveExecutionGuard {
            svc: self.clone(),
            agent_id: dir.agent_id.clone(),
            brain_sid: dir.target_brain.clone(),
            directive_id: dir.id.clone(),
        };
        let is_hub = dir.agent_id == HUB_AGENT_ID;
        let policy = self.autonomy_policy();
        let sess = match self
            .0
            .runtime
            .sessions()
            .load_or_create_hub_mind(&dir.agent_id, &dir.target_brain)
            .await
        {
            Ok(s) => s,
            Err(err) => {
                let err_msg = format!(
                    "load back brain `{}/{}` failed: {err}",
                    dir.agent_id, dir.target_brain
                );
                let _ = self.0.directives.mark_directive_reported(
                    &dir.id,
                    DirectiveStatus::Failed,
                    &err_msg,
                    vec![],
                    Some(&err_msg),
                );
                let _ = self.0.directives.enqueue_main_event(EnqueueMainEventInput {
                    agent_id: dir.agent_id.clone(),
                    kind: MainEventKind::DirectiveFailed,
                    source_brain: dir.target_brain.clone(),
                    directive_id: dir.id.clone(),
                    title: dir.title.clone(),
                    summary: err_msg.clone(),
                    payload: json!({ "status": "failed" }),
                    severity: MainEventSeverity::Normal,
                });
                if !is_hub && dir.source == "hub_direct" {
                    let _ = self.0.directives.enqueue_main_event(EnqueueMainEventInput {
                        agent_id: HUB_AGENT_ID.to_owned(),
                        kind: MainEventKind::DirectiveFailed,
                        source_brain: format!("{}:{}", dir.agent_id, dir.target_brain),
                        directive_id: dir.id.clone(),
                        title: format!("[{} · 后脑直派] {}", dir.agent_id, dir.title),
                        summary: err_msg,
                        payload: json!({ "status": "failed", "target_agent_id": dir.agent_id }),
                        severity: MainEventSeverity::Normal,
                    });
                }
                return;
            }
        };

        // Universal Single-Brain v6: EVERY agent's `brain-ops` is its continuous Single True Brain
        // compacted cleanly by the host compactor — never hard-truncate entries on turn boundaries.
        let model_override = if !is_hub || sess.model.is_some() {
            None
        } else {
            policy.model_for_brain(&dir.target_brain).map(ToOwned::to_owned)
        };
        let ctx_block = if dir.context.as_object().is_none_or(|m| m.is_empty()) {
            String::new()
        } else {
            format!(
                "上下文参数：\n```json\n{}\n```\n",
                serde_json::to_string_pretty(&dir.context).unwrap_or_else(|_| "{}".to_owned())
            )
        };
        let front_ctx = if dir.source == MAIN_SESSION_ID {
            self.build_front_brain_context_block_for_agent(&dir.agent_id)
                .await
        } else {
            String::new()
        };
        let is_feedback_fix = !is_hub
            && dir.source == "hub_direct"
            && dir
                .context
                .get("feedback_id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
        let prompt = if is_hub {
            format!(
                "[中枢唯一主脑指令 · `{}`]\n\
                 标题：{}\n\
                 目标：{}\n\
                 {}{}\
                 执行要求：你正在「中枢唯一主脑（`brain-ops`）」消费高优先级/跨端指令。只读排查优先并发 `read`/`grep`/`symbols`/只读 `codemode`；凡需要动手改文件、跑命令、开隔离 worktree 或直派专职专家，统一调用 `dispatch_work(role=\"action\"|\"research\"|\"forge\"|\"expert\", ...)`，绝不阻塞主脑；完成后务必调用 `directive_report(directive_id=\"{}\", status=\"done\"|\"failed\"|\"waiting_decision\", summary=..., artifacts=[...])` 汇报。",
                dir.id, dir.title, dir.goal, ctx_block, front_ctx, dir.id
            )
        } else {
            let origin_note = if dir.source == "hub_direct" {
                if is_feedback_fix {
                    FEEDBACK_FIX_ISOLATED_SOURCE_NOTE
                } else {
                    "本任务由智能中枢直接指派到你的后脑行动台，跳过前脑对话窗；完成后调用 `directive_report` 汇报，结果将自动回流中枢汇总。"
                }
            } else {
                "本任务来自你的前脑交办；中间关键结论可写入 `shared_memory` 与前脑共享，完成后务必调用 `directive_report` 汇报给前脑向主人总结。"
            };
            format!(
                "[后脑行动指令 · `{}`]\n\
                 标题：{}\n\
                 目标：{}\n\
                 {}{}\
                 执行要求：你正在动态「后台（`brain-ops`）」行动执行台干活，拥有完整实操工具与 `session_open` 子窗口能力（超过 2~3 分钟的外部耗时作业请后台提交后用 `schedule` 设正整数分钟延时自查，不要单条 `bash` 死等超时）。{origin_note}\n\
                 完成后务必调用 `directive_report(directive_id=\"{}\", status=\"done\"|\"failed\"|\"waiting_decision\", summary=..., artifacts=[...])` 提交实测结论。",
                dir.id, dir.title, dir.goal, ctx_block, front_ctx, dir.id
            )
        };
        let timeout_secs = resolve_directive_timeout_secs(
            policy.cycle_timeout_secs,
            is_hub,
            &dir.source,
            is_feedback_fix,
        );
        let req = TurnRequest {
            agent_id: dir.agent_id.clone(),
            session_id: dir.target_brain.clone(),
            message: prompt,
            images: Vec::new(),
            model_override,
        };
        let res = self
            .run_turn_with_timeout_for_agent(
                &dir.agent_id,
                &dir.target_brain,
                req,
                Duration::from_secs(timeout_secs),
            )
            .await;

        // If preempted by a P0 OwnerLive request, cleanly put the directive back into `queued`
        // without marking it Failed or emitting any error/alert event.
        if preempted.load(Ordering::SeqCst) {
            if let Ok(Some(current)) = self.0.directives.get_directive(&dir.id) {
                if current.status == DirectiveStatus::Running {
                    let _ = self.0.directives.requeue_preempted_directive(&dir.id);
                    tracing::info!(
                        directive_id = %dir.id,
                        "requeued preempted directive after P0 OwnerLive interruption"
                    );
                }
            }
            return;
        }

        // Fallback safety net: if the back brain ended without calling `directive_report`,
        // synthesize the report from turn outcome so no directive disappears silently.
        if let Ok(Some(current)) = self.0.directives.get_directive(&dir.id) {
            if current.status == DirectiveStatus::Running {
                match res {
                    Ok(outcome) => {
                        let summary: String = if outcome.content.trim().is_empty() {
                            format!("已完成指令「{}」", dir.title)
                        } else {
                            outcome.content.trim().chars().take(1200).collect()
                        };
                        let _ = self.report_directive_for_agent(
                            &dir.agent_id,
                            &dir.target_brain,
                            Some(&dir.id),
                            DirectiveStatus::Done,
                            &summary,
                            vec![],
                            false,
                        );
                    }
                    Err(err) => {
                        let summary = format!("执行失败：{err}");
                        let _ = self.report_directive_for_agent(
                            &dir.agent_id,
                            &dir.target_brain,
                            Some(&dir.id),
                            DirectiveStatus::Failed,
                            &summary,
                            vec![],
                            false,
                        );
                    }
                }
            }
        }
    }

    async fn build_front_brain_context_block_for_agent(&self, agent_id: &str) -> String {
        let mut sections: Vec<String> = Vec::new();
        let scope = format!("{agent_id}:{MAIN_SESSION_ID}");
        if let Ok(facts) = self.0.runtime.shared_memory().list_facts(&scope, 10) {
            if !facts.is_empty() {
                let lines: Vec<String> = facts
                    .into_iter()
                    .map(|f| format!("- `{}`: {}", f.fact_key, f.value))
                    .collect();
                sections.push(format!("共享事实：\n{}", lines.join("\n")));
            }
        }
        if let Ok(main_sess) = self.0.runtime.sessions().load_or_create_main(agent_id).await {
            let mut conv: Vec<String> = main_sess
                .entries
                .iter()
                .rev()
                .filter(|e| {
                    (e.role == astmora_core::llm::MessageRole::User
                        && e.tool_call_id.is_none()
                        && !e.content.trim().is_empty())
                        || (e.role == astmora_core::llm::MessageRole::Assistant
                            && !e.content.trim().is_empty())
                })
                .take(4)
                .map(|e| {
                    let who = if e.role == astmora_core::llm::MessageRole::User {
                        "User"
                    } else {
                        "Main"
                    };
                    let snippet: String = e.content.trim().chars().take(260).collect();
                    format!("- {who}: {snippet}")
                })
                .collect();
            conv.reverse();
            if !conv.is_empty() {
                sections.push(format!("主窗口近期对话：\n{}", conv.join("\n")));
            }
        }
        if sections.is_empty() {
            return String::new();
        }
        let body: String = sections.join("\n").chars().take(1200).collect();
        format!("<front_brain_context>\n{body}\n</front_brain_context>\n")
    }

    async fn main_digest_turn_timeout(&self, agent_id: &str) -> Duration {
        let default_engine = self
            .0
            .runtime
            .agents()
            .get(agent_id)
            .map(|a| a.engine)
            .unwrap_or_default();
        let effective = self
            .0
            .runtime
            .sessions()
            .get(agent_id, MAIN_SESSION_ID)
            .await
            .map(|s| s.effective_engine(&default_engine))
            .unwrap_or(default_engine);
        if matches!(effective, SessionEngine::Acp { .. }) {
            Duration::from_secs(MAIN_DIGEST_TIMEOUT_ACP_SECS)
        } else {
            Duration::from_secs(MAIN_DIGEST_TIMEOUT_API_SECS)
        }
    }

    /// Remove unanswered `[事件 · 执行脑回报汇总]` user entries from both SQLite archive and hot
    /// session storage so timed-out / preempted digest retries never spam duplicate system turns.
    ///
    /// - When `min_seq_exclusive == 0`, removes trailing unanswered digest rows at the tail of `main`.
    /// - When `min_seq_exclusive > 0`, removes digest rows appended strictly after `min_seq_exclusive`
    ///   provided no assistant/tool entry was recorded after them.
    async fn rollback_unanswered_main_digest_entries(&self, agent_id: &str, min_seq_exclusive: i64) {
        let Ok(rows) = self
            .0
            .runtime
            .archive()
            .list_session_history(agent_id, Some(MAIN_SESSION_ID), 12, None)
        else {
            return;
        };
        let stale_seqs = select_unanswered_main_digest_seqs(&rows, min_seq_exclusive);
        if stale_seqs.is_empty() {
            return;
        }
        let _ = self.0.runtime.archive().delete_entries_by_seq(
            agent_id,
            MAIN_SESSION_ID,
            &stale_seqs,
        );
        let _ = self
            .0
            .runtime
            .sessions()
            .remove_entries_by_seq(agent_id, MAIN_SESSION_ID, &stale_seqs)
            .await;
        tracing::debug!(
            agent_id = %agent_id,
            removed = stale_seqs.len(),
            "rolled back unanswered main-event digest prompt(s)"
        );
    }

    async fn run_main_digest_turn_for_agent(&self, agent_id: &str) {
        let _guard = DigestFlagGuard {
            svc: self.clone(),
            agent_id: agent_id.to_owned(),
        };
        if self.0.runtime.is_draining()
            || self
                .0
                .runtime
                .is_session_active(agent_id, MAIN_SESSION_ID)
            || (agent_id != HUB_AGENT_ID
                && self
                    .0
                    .runtime
                    .is_session_active(agent_id, BRAIN_OPS_SESSION_ID))
        {
            return;
        }
        let Ok((events, silent_notes)) = self
            .0
            .directives
            .claim_pending_main_events_for_agent(agent_id, 10)
        else {
            return;
        };
        if events.is_empty() {
            return;
        }
        let ids: Vec<String> = events.iter().map(|e| e.id.clone()).collect();
        if self
            .0
            .runtime
            .is_session_active(agent_id, MAIN_SESSION_ID)
        {
            let _ = self.0.directives.requeue_digesting_main_events(&ids);
            return;
        }

        let mut lines = Vec::new();
        for ev in &events {
            let brain_label = if ev.source_brain.contains(':') {
                ev.source_brain.as_str()
            } else {
                hub_mind_short_label(&ev.source_brain)
            };
            let status_tag = ev
                .payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or(ev.kind.as_str());
            let artifacts = ev
                .payload
                .get("artifacts")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let art_part = if artifacts.is_empty() {
                String::new()
            } else {
                format!("\n  产物：{artifacts}")
            };
            let dir_part = if ev.directive_id.is_empty() {
                String::new()
            } else {
                format!(" (`{}`)", ev.directive_id)
            };
            lines.push(format!(
                "- [{} · {}] **{}**{}\n  {}{}",
                brain_label, status_tag, ev.title, dir_part, ev.summary, art_part
            ));
        }

        let silent_block = if silent_notes.is_empty() {
            String::new()
        } else {
            let note_lines: Vec<String> = silent_notes
                .iter()
                .map(|n| format!("- [{}] {}：{}", hub_mind_short_label(&n.source_brain), n.title, n.summary))
                .collect();
            format!(
                "\n\n### 近期静默背景同步（主人直接在后台窗口操作或已知悉，供保持上下文连贯，不必重复打扰）\n{}",
                note_lines.join("\n")
            )
        };

        let is_hub = agent_id == HUB_AGENT_ID;
        let agent_name = self
            .0
            .runtime
            .agents()
            .get(agent_id)
            .map(|a| a.display_name().to_owned())
            .unwrap_or_else(|_| {
                if is_hub {
                    "智能中枢".to_owned()
                } else {
                    agent_id.to_owned()
                }
            });
        let voice_identity = if is_hub {
            "「智能中枢主大脑」的唯一对外口吻".to_owned()
        } else {
            format!("「{agent_name}」前脑的自然对外口吻")
        };

        let prompt = format!(
            "[事件 · 执行脑回报汇总]\n\
             以下 {} 项后台执行脑结果待你向主人消化汇报：\n\
             {}{silent_block}\n\n\
             要求：\n\
             1. 以{voice_identity}，用 3~6 行简洁自然的人话提炼关键结论与下一步（同批多项合并成一条简报；严禁堆砌 `fb_`/`dir_`/`sched_` 内部单号、代码行号、sha256 或“这条回执我已报过”等工程噪音）；\n\
             2. 若包含待拍板（`waiting_decision` / `decision_needed`）事项，清晰列出核心选项方便主人确认（或直接调 `ask_choice`）。",
            events.len(),
            lines.join("\n")
        );

        // Clean up any stale trailing unanswered digest prompts before injecting a fresh batch.
        self.rollback_unanswered_main_digest_entries(agent_id, 0)
            .await;
        let prev_tail_seq = self
            .0
            .runtime
            .archive()
            .list_session_history(agent_id, Some(MAIN_SESSION_ID), 1, None)
            .ok()
            .and_then(|rows| rows.last().map(|r| r.seq))
            .unwrap_or(0);
        let timeout = self.main_digest_turn_timeout(agent_id).await;

        let req = TurnRequest {
            agent_id: agent_id.to_owned(),
            session_id: MAIN_SESSION_ID.to_owned(),
            message: prompt,
            images: Vec::new(),
            model_override: None,
        };
        match self
            .run_turn_with_timeout_for_agent(agent_id, MAIN_SESSION_ID, req, timeout)
            .await
        {
            Ok(_) => {
                let _ = self.0.directives.mark_main_events_digested(&ids);
                if let Ok(mut retry) = self.0.main_digest_retry.lock() {
                    retry.remove(agent_id);
                }
                self.emit_agent_brains_updated(agent_id);
            }
            Err(err) => {
                // Roll back the unanswered `[事件 · 执行脑回报汇总]` user entry written by this
                // failed/timed-out/preempted turn so retries never spam duplicate notices into
                // `chat_history` or pollute the model context window.
                self.rollback_unanswered_main_digest_entries(agent_id, prev_tail_seq)
                    .await;
                if err.to_ascii_lowercase().contains("cancel") {
                    tracing::debug!(agent_id = %agent_id, count = ids.len(), "main event digest preempted by user; requeuing");
                    if let Ok(mut retry) = self.0.main_digest_retry.lock() {
                        let entry = retry.entry(agent_id.to_owned()).or_insert((0, None));
                        entry.1 = Some(Instant::now() + Duration::from_secs(5));
                    }
                    let _ = self.0.directives.requeue_digesting_main_events(&ids);
                } else {
                    tracing::warn!(%err, agent_id = %agent_id, count = ids.len(), "main event digest turn failed");
                    let (streak, backoff_secs) = {
                        let mut retry = self
                            .0
                            .main_digest_retry
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let entry = retry.entry(agent_id.to_owned()).or_insert((0, None));
                        entry.0 += 1;
                        let backoff = (15u64 << entry.0.saturating_sub(1).min(3)).min(120);
                        entry.1 = Some(Instant::now() + Duration::from_secs(backoff));
                        (entry.0, backoff)
                    };
                    if streak >= 3 {
                        let _ = self.0.directives.dismiss_main_events(&ids);
                        if let Ok(mut retry) = self.0.main_digest_retry.lock() {
                            retry.remove(agent_id);
                        }
                        let compact_summary = events
                            .iter()
                            .take(6)
                            .map(|ev| {
                                let label = hub_mind_short_label(&ev.source_brain);
                                let brief: String = ev.summary.chars().take(160).collect();
                                format!("- [{label}] {}：{}", ev.title, brief)
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        let overflow = if events.len() > 6 {
                            format!("\n- …另有 {} 条记录详见后台窗口", events.len() - 6)
                        } else {
                            String::new()
                        };
                        let fallback_body = format!("{compact_summary}{overflow}");
                        let _ = self.0.directives.enqueue_main_event(EnqueueMainEventInput {
                            agent_id: agent_id.to_owned(),
                            kind: MainEventKind::SystemAlert,
                            source_brain: BRAIN_OPS_SESSION_ID.to_owned(),
                            directive_id: String::new(),
                            title: format!("前脑消化降级备忘（{} 项后台回报）", events.len()),
                            summary: fallback_body.clone(),
                            payload: json!({
                                "fallback_from_event_ids": ids,
                                "last_error": err,
                            }),
                            severity: MainEventSeverity::Silent,
                        });
                        let _ = self.0.bus.publish_notice(NewNotice {
                            level: ServiceNoticeLevel::Warning,
                            attention_level: AttentionLevel::L2,
                            category: "main_digest_failed".to_owned(),
                            title: format!("{agent_name}前脑汇总后台回报连续失败（已降级直呈摘要）"),
                            detail: format!(
                                "连续 3 次汇总失败（最后错误：{err}），以下是后台回报关键摘要：\n{fallback_body}"
                            ),
                            agent_id: agent_id.to_owned(),
                            agent_name,
                            session_id: MAIN_SESSION_ID.to_owned(),
                            deduplicate: true,
                        });
                    } else {
                        tracing::debug!(
                            agent_id = %agent_id,
                            streak,
                            backoff_secs,
                            count = ids.len(),
                            "requeuing main event digest with exponential backoff"
                        );
                        let _ = self.0.directives.requeue_digesting_main_events(&ids);
                    }
                }
            }
        }
    }

    /// #87 缺陷②：重启后扫描后台（brain-ops）会话尾部，
    /// 若末尾是未获助手回复的 `[Delegation Completed]` / `[Background Fork Completed]`
    /// 用户回调消息（重启瞬间的委派回执落盘但未唤醒脑），则幂等补跑一次脑回合。
    ///
    /// 幂等防重：补跑前在 run_events 记 `delegation_callback_replayed` 事件，
    /// 同一 session 24h 内已有该事件则跳过（避免重启循环或并发双跑）。
    fn has_replayed_callback_tail_in_24h(&self, session_id: &str, tail_seq: i64) -> bool {
        has_replayed_callback_tail_in_db(self.0.decisions.shared_db(), session_id, tail_seq)
    }

    async fn recover_unresponded_mind_callbacks(&self) {
        // 等待 fixed brains 自举完成（会话可能尚未建好），并避开启动尖峰。
        tokio::time::sleep(Duration::from_secs(5)).await;
        if self.0.runtime.is_draining()
            || self.0.runtime.is_shadow_mode()
            || self.0.runtime.agents().get(HUB_AGENT_ID).is_err()
        {
            return;
        }
        for sid in HUB_MIND_SESSION_IDS {
            let history = self
                .0
                .runtime
                .archive()
                .list_session_history(HUB_AGENT_ID, Some(sid), 6, None);
            let rows = match history {
                Ok(rows) if !rows.is_empty() => rows,
                _ => continue,
            };
            // list_session_history 返回 seq 倒序（最新在前）；取最新一条判断。
            let tail = &rows[0];
            // 尾部是 user 回调 = 助手未回复（若已回复，最后一条必是 assistant）。
            let is_callback_tail =
                is_unresponded_callback_tail(&tail.role, &tail.content, None);
            if !is_callback_tail {
                continue;
            }
            if self.has_replayed_callback_tail_in_24h(sid, tail.seq) {
                tracing::info!(
                    session_id = %sid,
                    tail_seq = tail.seq,
                    "skip replay: delegation callback tail already replayed within 24h"
                );
                continue;
            }
            let replay_event = "delegation_callback_replayed";
            match self
                .0
                .runtime
                .archive()
                .record_event(HUB_AGENT_ID, sid, replay_event, &json!({
                    "tail_seq": tail.seq,
                    "tail_role": tail.role,
                    "preview": tail.content.chars().take(160).collect::<String>(),
                }))
            {
                Ok(_event_id) => {
                    tracing::warn!(
                        session_id = %sid,
                        tail_seq = tail.seq,
                        "unresponded delegation callback detected after restart, enqueuing brain-ops directive"
                    );
                    let prompt = format!(
                        "（系统补跑）检测到上一条委派回调消息尚未得到处理，请立即读取并消化该回调，继续推进中断前的工作：\n{}",
                        tail.content.chars().take(1200).collect::<String>()
                    );
                    if let Err(err) = self.dispatch_directive(CreateDirectiveInput {
                        agent_id: Some(HUB_AGENT_ID.to_owned()),
                        target_brain: sid.to_owned(),
                        title: "重启回调补跑".to_owned(),
                        goal: prompt,
                        context: Some(json!({ "tail_seq": tail.seq })),
                        priority: Some(90),
                        source: Some("restart_callback_replay".to_owned()),
                    }) {
                        tracing::warn!(%err, session_id = %sid, "enqueue callback replay directive failed");
                    }
                }
                Err(err) => {
                    // 幂等保护：record_event 失败仅记录，不重复补跑。
                    tracing::debug!(%err, session_id = %sid, "skip replay: run_events write failed");
                }
            }
        }
    }

    /// #87 缺陷①：重启排空 fail-safe。Dev 换版/重启会硬杀在途 delegation / brain turn
    /// （graceful shutdown 仅 `stop_all` 广播 cancel，不落任何可恢复标记，被取消的在途
    /// 委派就此静默丢失）。本恢复器与缺陷②恢复器同一挂载点（spawn_background_hooks）：
    /// 启动 15s 后扫描 run_events —— `hub_delegated` 记录在途委派，
    /// `fork_callback_delivered` / `collab_reply` 记录完成回调；两者不闭环即在途委派被
    /// 重启吞掉 → 先幂等落 `delegation_aborted_on_restart` 标记（明确可恢复，绝不静默），
    /// 再唤醒后台（brain-ops）一次性续派/重派。排空超时由 deploy-dev 的
    /// idle_wait_secs 上限兜底；超时强制重启后由本恢复器兜住被取消的在途任务。
    async fn recover_aborted_delegations_on_restart(&self) {
        // 晚于缺陷②回调补跑（5s）执行，避开启动尖峰与 fixed brains 自举。
        tokio::time::sleep(Duration::from_secs(15)).await;
        if self.0.runtime.is_draining()
            || self.0.runtime.is_shadow_mode()
            || self.0.runtime.agents().get(HUB_AGENT_ID).is_err()
        {
            return;
        }
        let cutoff = (Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
        let (delegated, delivered, marked) = {
            let db = self.0.decisions.shared_db();
            let conn = db.lock().unwrap_or_else(|e| e.into_inner());
            let mut delegated: Vec<DelegationLedgerEntry> = Vec::new();
            if let Ok(mut stmt) = conn.prepare(
                "SELECT session_id, payload_json, created_at FROM run_events
                 WHERE kind = 'hub_delegated' AND created_at >= ?1
                 ORDER BY id DESC LIMIT 50",
            ) {
                if let Ok(rows) = stmt.query_map(rusqlite::params![cutoff], |row| {
                    Ok((
                        row.get::<_, String>(0).unwrap_or_default(),
                        row.get::<_, String>(1).unwrap_or_default(),
                        row.get::<_, String>(2).unwrap_or_default(),
                    ))
                }) {
                    for (session_id, payload, created_at) in rows.flatten() {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&payload) {
                            delegated.push(DelegationLedgerEntry {
                                task_id: v["task_id"].as_str().unwrap_or_default().to_owned(),
                                target_agent_id: v["target_agent_id"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_owned(),
                                callback_session_id: session_id,
                                task_text: v["task"].as_str().unwrap_or_default().to_owned(),
                                created_at,
                            });
                        }
                    }
                }
            }
            let mut delivered: HashSet<String> = HashSet::new();
            if let Ok(mut stmt) = conn.prepare(
                "SELECT kind, payload_json FROM run_events
                 WHERE kind IN ('fork_callback_delivered', 'collab_reply') AND created_at >= ?1",
            ) {
                if let Ok(rows) = stmt.query_map(rusqlite::params![cutoff], |row| {
                    Ok((
                        row.get::<_, String>(0).unwrap_or_default(),
                        row.get::<_, String>(1).unwrap_or_default(),
                    ))
                }) {
                    for (kind, payload) in rows.flatten() {
                        let Ok(v) = serde_json::from_str::<serde_json::Value>(&payload) else {
                            continue;
                        };
                        if kind == "collab_reply" {
                            if let Some(tid) = v["task_id"].as_str() {
                                delivered.insert(tid.to_owned());
                            }
                        } else if let Some(ids) = v["fork_session_ids"].as_array() {
                            for id in ids {
                                if let Some(tid) = id.as_str() {
                                    delivered.insert(tid.to_owned());
                                }
                            }
                        }
                    }
                }
            }
            let mut marked: HashSet<String> = HashSet::new();
            if let Ok(mut stmt) = conn
                .prepare("SELECT payload_json FROM run_events WHERE kind = 'delegation_aborted_on_restart'")
            {
                if let Ok(rows) =
                    stmt.query_map([], |row| Ok(row.get::<_, String>(0).unwrap_or_default()))
                {
                    for payload in rows.flatten() {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&payload) {
                            if let Some(tid) = v["task_id"].as_str() {
                                marked.insert(tid.to_owned());
                            }
                        }
                    }
                }
            }
            (delegated, delivered, marked)
        };

        let lost = classify_lost_delegations(&delegated, &delivered, &marked);
        if lost.is_empty() {
            // 无在途任务被重启吞掉 → 正常重启，零副作用（无标记、无唤醒）。
            tracing::info!(
                "restart drain fail-safe: no in-flight delegations lost to restart"
            );
            return;
        }
        tracing::warn!(
            count = lost.len(),
            "in-flight delegations lost to restart; marking aborted_on_restart and re-dispatching"
        );
        let mut briefing = String::from(
            "（系统续派 · 重启排空 fail-safe）以下在途委派被服务重启中断，已标记 aborted_on_restart，请立即重新派发或亲自接管并推进：\n",
        );
        let mut redispatch_count = 0usize;
        for entry in &lost {
            // 幂等留痕：先落 delegation_aborted_on_restart 标记，写失败则跳过（宁漏不重）。
            match self
                .0
                .runtime
                .archive()
                .record_event(
                    HUB_AGENT_ID,
                    &entry.callback_session_id,
                    DELEGATION_ABORTED_ON_RESTART,
                    &json!({
                        "task_id": entry.task_id,
                        "target_agent_id": entry.target_agent_id,
                        "callback_session_id": entry.callback_session_id,
                        "reason": "interrupted by server restart",
                        "delegated_at": entry.created_at,
                    }),
                )
            {
                Ok(_event_id) => {
                    redispatch_count += 1;
                    briefing.push_str(&format!(
                        "- `{}` → `{}`（源自 {} · 委派于 {}）：{}\n",
                        entry.task_id,
                        entry.target_agent_id,
                        entry.callback_session_id,
                        entry.created_at,
                        entry.task_text.chars().take(400).collect::<String>()
                    ));
                }
                Err(err) => {
                    tracing::debug!(
                        %err,
                        task_id = %entry.task_id,
                        "skip re-dispatch: aborted_on_restart marker write failed"
                    );
                }
            }
        }
        if redispatch_count == 0 {
            return;
        }
        if let Err(err) = self.dispatch_directive(CreateDirectiveInput {
            agent_id: Some(HUB_AGENT_ID.to_owned()),
            target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
            title: "重启丢失委派恢复".to_owned(),
            goal: briefing,
            context: Some(json!({ "redispatch_count": redispatch_count })),
            priority: Some(90),
            source: Some("restart_delegation_recovery".to_owned()),
        }) {
            tracing::warn!(%err, "enqueue restart delegation recovery directive failed");
        }
    }

    async fn run_turn_with_timeout_for_agent(
        &self,
        agent_id: &str,
        sid: &str,
        req: TurnRequest,
        timeout: Duration,
    ) -> Result<TurnOutcome, String> {
        let rt_cancel = self.0.runtime.clone();
        let aid_owned = agent_id.to_owned();
        let sid_owned = sid.to_owned();
        let mut turn_fut = std::pin::pin!(self.0.runtime.run_turn(req, None));
        let sleep = tokio::time::sleep(timeout);
        tokio::pin!(sleep);
        tokio::select! {
            res = &mut turn_fut => match res {
                Ok(outcome) => Ok(outcome),
                Err(err) => Err(err.to_string()),
            },
            () = &mut sleep => {
                rt_cancel.stop(&aid_owned, &sid_owned);
                let _ = tokio::time::timeout(Duration::from_secs(2), turn_fut).await;
                Err("timed_out".to_owned())
            }
        }
    }


    pub(super) async fn open_and_run_background_turn_with_model(
        &self,
        sid: &str,
        goal: &str,
        capability: &str,
        model_override: Option<String>,
        prompt: String,
        timeout: Duration,
    ) -> Result<TurnOutcome, String> {
        let now = Utc::now();
        let bg_session = HotSession {
            id: sid.to_owned(),
            agent_id: HUB_AGENT_ID.to_owned(),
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
            parent_session_id: Some(MAIN_SESSION_ID.to_owned()),
            goal: Some(goal.to_owned()),
            cwd: None,
            capability: Some(capability.to_owned()),
            background: true,
            keep_open: false,
            status: SessionStatus::Active,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: Vec::new(),
            created_at: now,
            updated_at: now,
        };
        if let Err(err) = self.0.runtime.sessions().create(&bg_session).await {
            return Err(format!("create gatekeeper session failed: {err}"));
        }

        let req = TurnRequest {
            agent_id: HUB_AGENT_ID.to_owned(),
            session_id: sid.to_owned(),
            message: prompt,
            images: Vec::new(),
            model_override,
        };
        let res = self
            .run_turn_with_timeout_for_agent(HUB_AGENT_ID, sid, req, timeout)
            .await;

        let _ = self.0.runtime.close_session(HUB_AGENT_ID, sid).await;
        let _ = self
            .0
            .runtime
            .sessions()
            .close_and_remove(HUB_AGENT_ID, sid)
            .await;

        res
    }

    pub fn escalate_pending_approval(
        &self,
        req: &ApprovalRequest,
        summary: &str,
        recommendation: Option<&str>,
        timed_out: bool,
    ) {
        self.clear_approval_reviewing(&req.id);
        let sum = summary.trim().to_owned();
        let rec = recommendation
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if let Ok(mut map) = self.0.approval_escalated_meta.lock() {
            if map.len() > 256 {
                map.clear();
            }
            map.insert(req.id.clone(), (Some(sum.clone()), rec.clone()));
        }

        let agent_name = self
            .0
            .runtime
            .agents()
            .get(&req.agent_id)
            .map(|a| a.display_name().to_owned())
            .unwrap_or_else(|_| req.agent_id.clone());
        let notice_title = req
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("智能中枢转交审批：{}", req.tool_name));
        let detail = if sum.is_empty() {
            req.summary.clone()
        } else {
            format!("{sum}\n\n原请求：{}", req.summary)
        };
        self.0.bus.publish_approval_notice(
            &req.id,
            &notice_title,
            &detail,
            &req.agent_id,
            &agent_name,
            &req.session_id,
        );

        let frame = json!({
            "type": "approval_required",
            "session_id": req.session_id,
            "approval_id": req.id,
            "tool_name": req.tool_name,
            "risk": req.risk,
            "reason": req.reason,
            "summary": req.summary,
            "approval_key": req.approval_key,
            "source": req.source,
            "category": req.category,
            "title": req.title,
            "flow": req.flow,
            "stage_index": req.stage_index,
            "stage_total": req.stage_total,
            "stage_label": req.stage_label,
            "details": req.details,
            "allowed_decisions": req.allowed_decisions,
            "downgrade_label": req.downgrade_label,
            "gatekeeper_state": GatekeeperState::EscalatedToUser,
            "hub_summary": sum,
            "hub_recommendation": rec,
        });
        self.0
            .bus
            .emit_approval_escalated(req.agent_id.clone(), frame);

        let record = HubDecisionRecord::new(
            HubDecisionKind::Approval,
            &req.id,
            &req.agent_id,
            format!("{} ({})", req.tool_name, req.risk),
            if timed_out {
                HubDecisionStatus::TimedOut
            } else {
                HubDecisionStatus::Escalated
            },
            json!({
                "action": "escalate",
                "summary": sum,
                "recommendation": rec,
            }),
            sum,
            false,
        );
        self.record_decision(&record);
        let _ = self.0.directives.enqueue_main_event(EnqueueMainEventInput {
            agent_id: HUB_AGENT_ID.to_owned(),
            kind: MainEventKind::DecisionNeeded,
            source_brain: BRAIN_OPS_SESSION_ID.to_owned(),
            directive_id: String::new(),
            title: format!("待确认审批：{}", req.tool_name),
            summary: if record.summary.is_empty() {
                req.summary.clone()
            } else {
                record.summary.clone()
            },
            payload: json!({ "target_type": "approval", "target_id": req.id }),
            severity: MainEventSeverity::Silent,
        });
    }

    fn spawn_approval_review(&self, approval_id: String) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let key = format!("approval:{approval_id}");
        {
            let mut keys = self
                .0
                .in_flight_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !keys.insert(key.clone()) {
                return;
            }
        }
        if let Ok(mut set) = self.0.approval_reviewing.lock() {
            set.insert(approval_id.clone());
        }

        let svc = self.clone();
        handle.spawn(async move {
            let pending = svc
                .0
                .runtime
                .list_pending_approvals()
                .into_iter()
                .find(|a| a.id == approval_id);

            let Some(req) = pending else {
                svc.clear_approval_reviewing(&approval_id);
                if let Ok(mut keys) = svc.0.in_flight_keys.lock() {
                    keys.remove(&key);
                }
                return;
            };

            if !svc.should_intercept_approval(
                &req.agent_id,
                req.risk,
                Some(&req.approval_key),
                req.category.as_deref(),
                req.source.as_deref(),
            ) {
                svc.escalate_pending_approval(&req, "命中安全红线，转交用户审批。", None, false);
                if let Ok(mut keys) = svc.0.in_flight_keys.lock() {
                    keys.remove(&key);
                }
                return;
            }

            let prompt = format!(
                "[中枢守护 · 审批预审]\n\
                 业务智能体 `{}`（会话 `{}`）请求工具审批：\n\
                 - approval_id: `{}`\n\
                 - tool_name: `{}`\n\
                 - risk: `{}`\n\
                 - title: {}\n\
                 - summary: {}\n\
                 - reason: {}\n\
                 - approval_key: `{}`\n\n\
                 执行约束：\n\
                 1. 你是平衡守门人：仅可针对当前低/中风险且目的明确的请求调用 `hub_decide_approval`（允许 `allow_once` / `allow_session` / `deny`）。\n\
                 2. 严禁授予永久规则（`allow_project`）；任何涉资金、账号凭证、删除核心数据或不确定意图的请求，必须调用 `hub_escalate_to_user(target_type=\"approval\", target_id=\"{}\", summary=..., recommendation=...)` 转交用户。",
                req.agent_id,
                req.session_id,
                req.id,
                req.tool_name,
                req.risk,
                req.title.as_deref().unwrap_or("(无标题)"),
                req.summary,
                req.reason,
                req.approval_key,
                req.id,
            );

            let approval_timeout = svc.policy().approval_timeout_secs.max(15);
            let auto_policy = svc.autonomy_policy();
            let focus_title = format!("中枢守护：预审审批 {}", req.tool_name);
            // Always run gatekeeper approval review in an isolated, read-only ephemeral window
            // so concurrent reviews never preempt or trim `brain-ops` directives.
            let sid = format!(
                "bg-gatekeeper-approval-{}",
                &Uuid::new_v4().simple().to_string()[..8]
            );
            let outcome = svc
                .open_and_run_background_turn_with_model(
                    &sid,
                    &focus_title,
                    "hub_gatekeeper",
                    auto_policy.ops_model.clone(),
                    prompt,
                    Duration::from_secs(approval_timeout),
                )
                .await;

            svc.clear_approval_reviewing(&approval_id);
            if let Ok(mut keys) = svc.0.in_flight_keys.lock() {
                keys.remove(&key);
            }

            if let Some(still_pending) = svc
                .0
                .runtime
                .list_pending_approvals()
                .into_iter()
                .find(|a| a.id == approval_id)
            {
                let timed_out = matches!(outcome, Err(ref e) if e == "timed_out");
                let msg = if timed_out {
                    format!("中枢守护预审超时（{approval_timeout}s），已安全退回用户直接审批。")
                } else {
                    "中枢守护已完成预审并建议由用户拍板。".to_owned()
                };
                svc.escalate_pending_approval(&still_pending, &msg, None, timed_out);
            }
        });
    }
}

pub fn is_upstream_llm_outage(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "401",
        "403",
        "429",
        "502",
        "503",
        "504",
        "2056",
        "token plan",
        "用量上限",
        "配额",
        "insufficient_quota",
        "quota",
        "billing",
        "balance",
        "rate limit",
        "rate_limit",
        "timeout",
        "timed out",
        "no llm",
        "connection refused",
        "connection reset",
        "broken pipe",
        "no route to host",
        "gateway",
        "unavailable",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

/// Deterministic pre-filter for incidents that cannot be solved by spinning an LLM
/// triage turn (upstream outages/quota exhaustion, restart/cancellation sweeps, or
/// session compaction rounds handled by host circuit breakers).
pub fn is_non_triageable_incident(category: &str, title: &str, detail: &str) -> Option<&'static str> {
    if is_upstream_llm_outage(title) || is_upstream_llm_outage(detail) {
        return Some("upstream_llm_outage_or_quota");
    }
    let combined = format!("{title}\n{detail}").to_ascii_lowercase();
    if is_deterministic_model_config_error(&combined) {
        return Some("model_config_missing");
    }
    if [
        "request cancelled",
        "cancelled mid-stream",
        "aborted_on_restart",
        "draining",
    ]
    .iter()
    .any(|kw| combined.contains(kw))
    {
        return Some("cancelled_or_restart");
    }
    if combined.contains("exceeded max rounds")
        && (category.eq_ignore_ascii_case("session_compact") || combined.contains("compact"))
    {
        return Some("compact_max_rounds_handled_by_breaker");
    }
    None
}

impl BusGatekeeperBridge for HubControlService {
    fn try_intercept_choice(&self, card: &ChoiceCard, timeout_secs: u64) -> bool {
        let policy = self.policy();
        if !policy.enabled || !policy.intercept_choices || card.agent_id == HUB_AGENT_ID {
            return false;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return false;
        };
        let key = format!("choice:{}", card.id);
        {
            let mut keys = self
                .0
                .in_flight_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !keys.insert(key.clone()) {
                return false;
            }
        }

        let svc = self.clone();
        let card = card.clone();
        let wait_secs = timeout_secs
            .clamp(15, 300)
            .min(policy.choice_timeout_secs.max(15));
        handle.spawn(async move {
            let opts = card
                .options
                .iter()
                .map(|o| format!("- `{}`: {} {}", o.id, o.label, o.desc.as_deref().unwrap_or("")))
                .collect::<Vec<_>>()
                .join("\n");
            let prompt = format!(
                "[中枢守护 · 选项代决]\n\
                 业务智能体 `{}`（{}，会话 `{}`）发起交互选择：\n\
                 - choice_id: `{}`\n\
                 - title: {}\n\
                 - prompt: {}\n\
                 - mode: {:?} (allow_custom: {})\n\
                 可选项：\n{opts}\n\n\
                 执行规则：\n\
                 - 若为纯技术方案或可安全确定的子步骤偏好，调用 `hub_decide_choice(choice_id=\"{}\", selected_ids=[...], rationale=...)`。\n\
                 - 若涉及业务目标取舍、高风险操作、预算/主观偏好，必须调用 `hub_escalate_to_user(target_type=\"choice\", target_id=\"{}\", summary=..., recommendation=...)` 转交用户。",
                card.agent_id,
                card.agent_name.as_deref().unwrap_or(""),
                card.session_id,
                card.id,
                card.title,
                card.prompt.as_deref().unwrap_or("(无补充说明)"),
                card.mode,
                card.allow_custom,
                card.id,
                card.id,
            );

            let auto_policy = svc.autonomy_policy();
            let focus_title = format!("中枢守护：处理选项 {}", card.title);
            // Always run choice gatekeeper in an isolated ephemeral window (never racing brain-ops).
            let sid = format!(
                "bg-gatekeeper-choice-{}",
                &Uuid::new_v4().simple().to_string()[..8]
            );
            let outcome = svc
                .open_and_run_background_turn_with_model(
                    &sid,
                    &focus_title,
                    "hub_gatekeeper",
                    auto_policy.ops_model.clone(),
                    prompt,
                    Duration::from_secs(wait_secs),
                )
                .await;

            if let Ok(mut keys) = svc.0.in_flight_keys.lock() {
                keys.remove(&key);
            }

            if let Some(latest) = svc.0.bus.get_choice(&card.id) {
                if latest.status == ChoiceStatus::Pending
                    && latest.gatekeeper_state != GatekeeperState::EscalatedToUser
                {
                    let timed_out = matches!(outcome, Err(ref e) if e == "timed_out");
                    let reason = if timed_out {
                        format!("中枢守护处理超时（{wait_secs}s），自动转交用户选择。")
                    } else {
                        "中枢守护评估后转交用户直接决策。".to_owned()
                    };
                    let rec = card
                        .options
                        .iter()
                        .find(|o| o.recommended == Some(true))
                        .map(|o| format!("原推荐选项：{}", o.label));
                    let _ = svc.0.bus.escalate_choice_to_user(
                        &card.id,
                        Some(reason.clone()),
                        rec.clone(),
                    );
                    let record = HubDecisionRecord::new(
                        HubDecisionKind::Choice,
                        &card.id,
                        &card.agent_id,
                        card.title.clone(),
                        if timed_out {
                            HubDecisionStatus::TimedOut
                        } else {
                            HubDecisionStatus::Escalated
                        },
                        json!({ "action": "escalate", "recommendation": rec }),
                        &reason,
                        false,
                    );
                    svc.record_decision(&record);
                    let _ = svc.0.directives.enqueue_main_event(EnqueueMainEventInput {
                        agent_id: HUB_AGENT_ID.to_owned(),
                        kind: MainEventKind::DecisionNeeded,
                        source_brain: BRAIN_OPS_SESSION_ID.to_owned(),
                        directive_id: String::new(),
                        title: format!("待确认选项：{}", card.title),
                        summary: reason,
                        payload: json!({ "target_type": "choice", "target_id": card.id }),
                        severity: MainEventSeverity::Silent,
                    });
                }
            }
        });
        true
    }

    fn should_intercept_approval(
        &self,
        agent_id: &str,
        risk: RiskLevel,
        approval_key: Option<&str>,
        category: Option<&str>,
        source: Option<&str>,
    ) -> bool {
        let policy = self.policy();
        if !policy.enabled || !policy.intercept_approvals {
            return false;
        }
        approval_red_line_reason(&policy, agent_id, risk, approval_key, category, source).is_none()
    }

    fn approval_gatekeeper_meta(
        &self,
        approval_id: &str,
    ) -> Option<(String, Option<String>, Option<String>)> {
        if self
            .0
            .approval_reviewing
            .lock()
            .ok()
            .is_some_and(|set| set.contains(approval_id))
        {
            return Some(("hub_reviewing".to_owned(), None, None));
        }
        if let Ok(map) = self.0.approval_escalated_meta.lock() {
            if let Some((sum, rec)) = map.get(approval_id) {
                return Some(("escalated_to_user".to_owned(), sum.clone(), rec.clone()));
            }
        }
        None
    }

    fn on_system_incident(
        &self,
        agent_id: &str,
        session_id: &str,
        category: &str,
        title: &str,
        detail: &str,
    ) -> bool {
        let policy = self.policy();
        if !policy.enabled
            || !policy.intercept_incidents
            || agent_id == HUB_AGENT_ID
            || is_hub_mind_session_id(session_id)
            || session_id.starts_with("bg-gatekeeper-")
        {
            return false;
        }
        if is_non_triageable_incident(category, title, detail).is_some() {
            return false;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return false;
        };

        let dedupe_key = incident_dedupe_key(agent_id, category, title);
        {
            let mut keys = self
                .0
                .in_flight_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !keys.insert(dedupe_key.clone()) {
                return false;
            }
        }
        let now = Instant::now();
        {
            let mut map = self
                .0
                .incident_cooldowns
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = map.get(&dedupe_key) {
                if now.duration_since(*prev) < Duration::from_secs(INCIDENT_COOLDOWN_SECS) {
                    if let Ok(mut keys) = self.0.in_flight_keys.lock() {
                        keys.remove(&dedupe_key);
                    }
                    return false;
                }
            }
            map.insert(dedupe_key.clone(), now);
        }

        let svc = self.clone();
        let agent_id = agent_id.to_owned();
        let session_id = session_id.to_owned();
        let category = category.to_owned();
        let title = title.to_owned();
        let detail = detail.to_owned();
        handle.spawn(async move {
            let _in_flight_guard = InFlightKeyGuard {
                inner: svc.0.clone(),
                key: dedupe_key.clone(),
            };
            let prompt = format!(
                "[中枢守护 · 后台异常分诊]\n\
                 类别：`{category}`\n\
                 智能体：`{agent_id}`（会话 `{session_id}`）\n\
                 标题：{title}\n\
                 详情：{detail}\n\n\
                 请先使用后台（brain-ops）诊断工具：\n\
                 - 可调 `read` / `glob` / `grep` / 只读 `bash` / `hub_patrol_sessions` / `hub_queue` 检查现状并尝试自愈/提单；\n\
                 - 若只需记录结论而不打扰主人，直接完成本轮；\n\
                 - 若确需主人介入或拍板，请调用 `directive_report(status=\"waiting_decision\", urgent=true, summary=...)` 提交结构化警报。"
            );
            let incident_timeout = svc.policy().incident_timeout_secs.max(30);
            let auto_policy = svc.autonomy_policy();
            if let Err(reason) = svc
                .check_brain_ops_execution_readiness(&auto_policy, false)
                .await
            {
                let record = HubDecisionRecord::new(
                    HubDecisionKind::Incident,
                    if session_id.is_empty() {
                        category.clone()
                    } else {
                        session_id
                    },
                    &agent_id,
                    &title,
                    HubDecisionStatus::Escalated,
                    json!({ "category": category, "skipped_reason": reason }),
                    format!("跳过后台分诊：{reason}"),
                    false,
                );
                svc.record_decision(&record);
                return;
            }
            let effective_ops_model =
                svc.resolve_effective_brain_model(&auto_policy, BRAIN_OPS_SESSION_ID);
            if !effective_ops_model.is_empty() && svc.is_model_quota_exhausted(&effective_ops_model)
            {
                let record = HubDecisionRecord::new(
                    HubDecisionKind::Incident,
                    if session_id.is_empty() {
                        category.clone()
                    } else {
                        session_id
                    },
                    &agent_id,
                    &title,
                    HubDecisionStatus::Escalated,
                    json!({ "category": category, "skipped_model": effective_ops_model }),
                    "后台（brain-ops）模型配额耗尽，跳过 LLM 分诊避免超时空转".to_owned(),
                    false,
                );
                svc.record_decision(&record);
                return;
            }
            let focus_title = format!("中枢守护：分诊 {title}");
            // Always run background incident triage in an isolated ephemeral window so concurrent
            // incidents never preempt `brain-ops` directives or truncate its hot history.
            let sid = format!(
                "bg-gatekeeper-incident-{}",
                &Uuid::new_v4().simple().to_string()[..8]
            );
            let outcome = svc
                .open_and_run_background_turn_with_model(
                    &sid,
                    &focus_title,
                    "hub_gatekeeper",
                    auto_policy.ops_model.clone(),
                    prompt,
                    Duration::from_secs(incident_timeout),
                )
                .await;
            if let Ok(mut map) = svc.0.incident_cooldowns.lock() {
                map.insert(dedupe_key, Instant::now());
            }
            let (status, summary) = match outcome {
                Ok(out) => {
                    let snippet: String = out.content.chars().take(180).collect();
                    (
                        HubDecisionStatus::AutoResolved,
                        if snippet.is_empty() {
                            format!("已完成后台分诊：{title}")
                        } else {
                            snippet
                        },
                    )
                }
                Err(err) => (
                    if err == "timed_out" {
                        HubDecisionStatus::TimedOut
                    } else {
                        HubDecisionStatus::Escalated
                    },
                    format!("后台分诊未闭环 ({err})：{title}"),
                ),
            };
            let record = HubDecisionRecord::new(
                HubDecisionKind::Incident,
                if session_id.is_empty() {
                    category.clone()
                } else {
                    session_id
                },
                &agent_id,
                &title,
                status,
                json!({ "category": category }),
                summary,
                false,
            );
            svc.record_decision(&record);
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{
        incident_dedupe_key, is_non_triageable_incident, is_unresponded_callback_tail,
        is_upstream_llm_outage,
    };

    #[test]
    fn incident_dedupe_key_normalizes_issue_numbers_and_failure_counts() {
        assert_eq!(
            incident_dedupe_key(
                "proj-astmora",
                "issue_stall",
                "任务 #61（[自愈] session_compact）连续失败 3 次"
            ),
            "incident:issue:61"
        );
        assert_eq!(
            incident_dedupe_key(
                "unassigned",
                "autonomy_error",
                "任务 #61（[自愈] session_compact）连续失败 4 次"
            ),
            "incident:issue:61"
        );
        assert_eq!(
            incident_dedupe_key("proj-astmora", "issue_stall", "任务 #1（数据丢失）"),
            "incident:issue:1"
        );
        assert_eq!(
            incident_dedupe_key("coder", "runtime_err", "数据库连接超时 连续失败 2 次"),
            incident_dedupe_key("coder", "runtime_err", "数据库连接超时 连续失败 5 次"),
        );
    }

    #[test]
    fn upstream_outage_and_non_triageable_incident_classifiers_filter_noise() {
        assert!(is_upstream_llm_outage(
            "HTTP 500: 已达到 Token Plan 用量上限 (2056)"
        ));
        assert!(is_upstream_llm_outage("No route to host (os error 113)"));
        assert_eq!(
            is_non_triageable_incident(
                "llm_error",
                "进化周期失败",
                "已达到 Token Plan 用量上限 (2056)"
            ),
            Some("upstream_llm_outage_or_quota")
        );
        assert_eq!(
            is_non_triageable_incident(
                "runtime_error",
                "后台委托失败",
                "storage error: request cancelled"
            ),
            Some("cancelled_or_restart")
        );
        assert_eq!(
            is_non_triageable_incident(
                "evolution_drop",
                "后台任务重启中断",
                "step aborted_on_restart during deploy-dev"
            ),
            Some("cancelled_or_restart")
        );
        assert_eq!(
            is_non_triageable_incident(
                "session_compact",
                "整理失败",
                "compact session exceeded max rounds (12) without applying patch"
            ),
            Some("compact_max_rounds_handled_by_breaker")
        );
        assert_eq!(
            is_non_triageable_incident(
                "issue_stall",
                "任务 #88 连续失败 2 次",
                "SQLite constraint failed on custom column"
            ),
            None
        );
    }

    #[test]
    fn unresponded_callback_tail_detection_covers_restart_lost_delegation() {
        // 重启丢失场景：尾部是 [Delegation Completed] 用户回调且无助手回复。
        assert!(is_unresponded_callback_tail(
            "user",
            "[Delegation Completed] 以下 1 个后台专家委派任务已完成交付：del_d4c192a6ee ...",
            None
        ));
        // 后台 fork 回调同样命中。
        assert!(is_unresponded_callback_tail(
            "user",
            "[Background Fork Completed] 子会话 fork-abc 已完成",
            Some("assistant")
        ));
        // 助手已回复：尾部是 assistant，不是待补跑回调。
        assert!(!is_unresponded_callback_tail(
            "assistant",
            "[Delegation Completed] 已处理，结论：……",
            None
        ));
        // 尾部是普通用户消息（非回调格式）。
        assert!(!is_unresponded_callback_tail(
            "user",
            "继续推进 #86 修债",
            None
        ));
        // 空内容防御。
        assert!(!is_unresponded_callback_tail("user", "", None));
    }

    #[test]
    fn inflight_delegation_hit_restart_is_marked_aborted_and_recoverable() {
        use std::collections::HashSet;
        use super::{classify_lost_delegations, DelegationLedgerEntry};
        let ledger = |task_id: &str, target: &str, sid: &str| DelegationLedgerEntry {
            task_id: task_id.to_owned(),
            target_agent_id: target.to_owned(),
            callback_session_id: sid.to_owned(),
            task_text: "【Astmora #87 缺陷①】重启排空 fail-safe".to_owned(),
            created_at: "2026-12-08T22:01:42Z".to_owned(),
        };
        // 在途任务遇重启：委派 del_d4c192a6ee（22:01 换版强杀事故现场）无任何完成回调
        // → 判丢失，恢复器标记 aborted_on_restart 并可识别续派；已闭环 del_ok 不误伤。
        let delegated = vec![
            ledger("del_d4c192a6ee", "product-experience-officer", "brain-dispatch"),
            ledger("del_ok", "proj-astmora", "brain-ops"),
        ];
        let delivered: HashSet<String> = ["del_ok".to_owned()].into_iter().collect();
        let lost = classify_lost_delegations(&delegated, &delivered, &HashSet::new());
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].task_id, "del_d4c192a6ee");
        assert_eq!(lost[0].callback_session_id, "brain-dispatch");
        // 幂等防重：已标记 aborted_on_restart 的委派不再重复续派（重启循环防护）。
        let marked: HashSet<String> = ["del_d4c192a6ee".to_owned()].into_iter().collect();
        assert!(classify_lost_delegations(&delegated, &delivered, &marked).is_empty());
        // 空 task_id 防御（payload 解析残缺不进恢复队列）。
        let bad = vec![ledger("", "proj-astmora", "brain-ops")];
        assert!(classify_lost_delegations(&bad, &HashSet::new(), &HashSet::new()).is_empty());
    }

    #[test]
    fn no_inflight_delegations_restart_is_side_effect_free() {
        use std::collections::HashSet;
        use super::{classify_lost_delegations, DelegationLedgerEntry};
        // 无在途任务 → 正常重启零副作用（恢复器零标记、零唤醒）。
        assert!(classify_lost_delegations(&[], &HashSet::new(), &HashSet::new()).is_empty());
        // 全部已回调闭环 → 同样零副作用。
        let delegated = vec![DelegationLedgerEntry {
            task_id: "del_x".to_owned(),
            target_agent_id: "proj-astmora".to_owned(),
            callback_session_id: "brain-ops".to_owned(),
            task_text: "t".to_owned(),
            created_at: "t".to_owned(),
        }];
        let delivered: HashSet<String> = ["del_x".to_owned()].into_iter().collect();
        assert!(classify_lost_delegations(&delegated, &delivered, &HashSet::new()).is_empty());
    }

    #[test]
    fn callback_replay_dedupe_detects_recent_tail_seq_in_run_events() {
        use astmora_core::domain::{open_shared_in_memory, ArchiveStore, BRAIN_OPS_SESSION_ID, HUB_AGENT_ID};
        use serde_json::json;

        let db = open_shared_in_memory().unwrap();
        let archive = ArchiveStore::from_shared(db.clone()).unwrap();

        assert!(!super::has_replayed_callback_tail_in_db(
            &db,
            BRAIN_OPS_SESSION_ID,
            42
        ));
        archive
            .record_event(
                HUB_AGENT_ID,
                BRAIN_OPS_SESSION_ID,
                "delegation_callback_replayed",
                &json!({ "tail_seq": 42 }),
            )
            .unwrap();
        assert!(super::has_replayed_callback_tail_in_db(
            &db,
            BRAIN_OPS_SESSION_ID,
            42
        ));
        assert!(!super::has_replayed_callback_tail_in_db(
            &db,
            BRAIN_OPS_SESSION_ID,
            43
        ));
    }

    #[test]
    fn select_unanswered_main_digest_seqs_rolls_back_only_orphaned_digests() {
        use astmora_core::domain::HistoryRow;
        use chrono::Utc;

        let mk = |seq: i64, role: &str, content: &str| HistoryRow {
            seq,
            agent_id: "intelligence-hub".to_owned(),
            session_id: "main".to_owned(),
            session_kind: "main".to_owned(),
            role: role.to_owned(),
            content: content.to_owned(),
            thinking: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            created_at: Utc::now(),
            origin: None,
        };

        // Case 1: timeout after digest injected -> roll back seq 101, keep seq 100
        let rows_timeout = vec![
            mk(100, "assistant", "之前的回复"),
            mk(101, "user", "[事件 · 执行脑回报汇总]\n回报内容"),
        ];
        assert_eq!(super::select_unanswered_main_digest_seqs(&rows_timeout, 100), vec![101]);

        // Case 2: user preempted right after digest injected -> roll back seq 101, keep real user seq 102
        let rows_preempt = vec![
            mk(100, "assistant", "之前的回复"),
            mk(101, "user", "[事件 · 执行脑回报汇总]\n回报内容"),
            mk(102, "user", "老板插话"),
        ];
        assert_eq!(super::select_unanswered_main_digest_seqs(&rows_preempt, 100), vec![101]);

        // Case 3: assistant already replied -> do NOT roll back
        let rows_replied = vec![
            mk(100, "assistant", "之前的回复"),
            mk(101, "user", "[事件 · 执行脑回报汇总]\n回报内容"),
            mk(102, "assistant", "老板~ 汇报如下"),
        ];
        assert!(super::select_unanswered_main_digest_seqs(&rows_replied, 100).is_empty());

        // Case 4: pre-turn tail cleanup (min_seq_exclusive == 0) removes trailing stale duplicates only
        let rows_stale = vec![
            mk(99, "user", "[事件 · 执行脑回报汇总]\n旧的已回复"),
            mk(100, "assistant", "已回复"),
            mk(101, "user", "[事件 · 执行脑回报汇总]\n超时残留1"),
            mk(102, "user", "[事件 · 执行脑回报汇总]\n超时残留2"),
        ];
        assert_eq!(super::select_unanswered_main_digest_seqs(&rows_stale, 0), vec![102, 101]);
    }

    #[test]
    fn feedback_fix_origin_note_routes_source_edits_to_writable_action_worktree() {
        let note = super::FEEDBACK_FIX_ISOLATED_SOURCE_NOTE;
        assert!(
            note.contains("session_open(role=\"action\", worktree=true)"),
            "反馈修复派单必须指向可写的 action worktree"
        );
        assert!(note.contains("禁止工作区写盘"));
        assert!(
            !note.contains("session_open(role=\"forge\", worktree=true)"),
            "不得再指示用只读 forge + worktree 改源码"
        );
    }

    #[test]
    fn resolve_directive_timeout_secs_grants_adequate_budgets() {
        // Default policy cycle_timeout_secs = 300s
        assert_eq!(super::resolve_directive_timeout_secs(300, true, "main", false), 300);
        assert_eq!(
            super::resolve_directive_timeout_secs(300, true, "feedback_group", false),
            480
        );
        assert_eq!(
            super::resolve_directive_timeout_secs(300, false, "main", false),
            600
        );
        assert_eq!(
            super::resolve_directive_timeout_secs(300, false, "hub_direct", true),
            1200
        );
        // High custom policy still clamps within safe upper bounds
        assert_eq!(
            super::resolve_directive_timeout_secs(2400, false, "hub_direct", true),
            1800
        );
        assert_eq!(
            super::resolve_directive_timeout_secs(1200, true, "feedback_group", false),
            900
        );
    }

    #[test]
    fn sensor_anomaly_failures_stay_silent_and_model_config_errors_skip_incident_triage() {
        use super::{
            is_deterministic_model_config_error, resolve_directive_event_severity, DirectiveStatus,
            MainEventSeverity,
        };

        // `sensor_anomaly` failures stay Silent so unconfigured models/broken infra never spam
        // the owner's main chat window, while explicit `waiting_decision` / `urgent` still alert.
        assert_eq!(
            resolve_directive_event_severity("sensor_anomaly", DirectiveStatus::Failed, false),
            MainEventSeverity::Silent
        );
        assert_eq!(
            resolve_directive_event_severity(
                "sensor_anomaly",
                DirectiveStatus::WaitingDecision,
                false
            ),
            MainEventSeverity::Urgent
        );
        assert_eq!(
            resolve_directive_event_severity("sensor_anomaly", DirectiveStatus::Failed, true),
            MainEventSeverity::Urgent
        );
        // Non-sensor failures retain their existing Normal alerting semantics.
        assert_eq!(
            resolve_directive_event_severity("autonomy_ops_heal", DirectiveStatus::Failed, false),
            MainEventSeverity::Normal
        );
        assert_eq!(
            resolve_directive_event_severity("main", DirectiveStatus::Failed, false),
            MainEventSeverity::Normal
        );

        assert!(is_deterministic_model_config_error("model not found: <default>"));
        assert_eq!(
            is_non_triageable_incident(
                "directive_failed",
                "后台指令失败",
                "执行失败：model not found: <default>"
            ),
            Some("model_config_missing")
        );
    }

    #[tokio::test]
    async fn scan_and_dispatch_anomalies_async_skips_when_brain_ops_model_unconfigured() {
        use crate::bus::AttentionBus;
        use crate::config::ConfigStore;
        use crate::devices::DeviceHub;
        use crate::hub_control::store::{
            HubAutonomyPolicy, HubDecisionKind, HubDecisionRecord, HubDecisionStatus,
        };
        use crate::hub_control::HubControlService;
        use crate::plugins::PluginRegistry;
        use crate::wecom::WeComBridge;
        use astmora_core::capability::CapabilityRegistry;
        use astmora_core::domain::{
            open_shared_in_memory, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore,
        };
        use astmora_core::llm::{
            AcpRuntime, CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError,
        };
        use astmora_core::memory::MemoryStore;
        use astmora_core::runtime::{CompactPolicy, Runtime};
        use std::sync::Arc;
        use tempfile::tempdir;

        struct MissingModelLlm;
        #[async_trait::async_trait]
        impl LlmClient for MissingModelLlm {
            async fn complete(
                &self,
                _req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                Err(LlmError::ModelNotFound("<default>".into()))
            }

            fn configured_default_model(&self) -> Option<String> {
                Some(String::new())
            }

            async fn can_resolve_model(&self, _model: &str) -> bool {
                false
            }
        }

        let dir = tempdir().unwrap();
        let db = open_shared_in_memory().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::from_shared(db.clone()).unwrap();
        let memory = MemoryStore::from_shared(paths.clone(), db.clone()).unwrap();
        let tasks = HubTaskStore::from_shared(paths.clone(), db.clone()).unwrap();
        let runtime = Runtime::with_custom_client(
            Arc::new(MissingModelLlm),
            AcpRuntime::default(),
            "",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            CapabilityRegistry::discover(dir.path()),
            CompactPolicy::default(),
            dir.path(),
        );
        let bus = AttentionBus::from_shared(db.clone()).unwrap();
        let config = ConfigStore::from_shared(db.clone()).unwrap();
        let wecom = WeComBridge::new(runtime.clone(), config.clone(), runtime.credentials().clone());
        let plugins = PluginRegistry::new(
            runtime.credentials().clone(),
            config.clone(),
            runtime.clone(),
            wecom,
        );
        let svc = HubControlService::new(
            db,
            runtime,
            bus.clone(),
            config,
            plugins,
            dir.path().to_path_buf(),
            DeviceHub::in_memory().unwrap(),
        )
        .unwrap();
        svc.update_autonomy_policy(HubAutonomyPolicy::autonomous_default())
            .unwrap();

        // Seed 3 fresh incident timeouts so the 0-token anomaly sensor wants to dispatch self-heal.
        for idx in 0..3 {
            let rec = HubDecisionRecord::new(
                HubDecisionKind::Incident,
                format!("inc-{idx}"),
                "intelligence-hub",
                format!("timeout {idx}"),
                HubDecisionStatus::TimedOut,
                serde_json::json!({}),
                "timed out",
                false,
            );
            svc.record_decision(&rec);
        }

        // Preflight detects missing `brain-ops` model -> skips dispatching doomed directive!
        let dispatched = svc.scan_and_dispatch_anomalies_async().await;
        assert!(
            dispatched.is_none(),
            "must NOT dispatch sensor_anomaly self-heal when brain-ops has no resolvable model"
        );
        assert!(
            svc.directives().list_active_directives().unwrap().is_empty(),
            "no doomed self-heal directive should be queued"
        );
        let notices = bus.list_notices(20).unwrap();
        assert!(
            notices
                .items
                .iter()
                .any(|n| n.category == "brain_ops_unavailable"),
            "expected deduplicated brain_ops_unavailable notice, got {notices:?}"
        );
    }

    #[test]
    fn sensor_anomaly_suppresses_repeated_waiting_decision_with_same_fingerprint() {
        use super::{
            compute_sensor_anomaly_fingerprint, DirectiveStatus, HubControlService,
        };
        use crate::bus::AttentionBus;
        use crate::config::ConfigStore;
        use crate::devices::DeviceHub;
        use crate::hub_control::sensor::HubSensorReport;
        use crate::plugins::PluginRegistry;
        use crate::wecom::WeComBridge;
        use astmora_core::capability::CapabilityRegistry;
        use astmora_core::domain::{
            open_shared_in_memory, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore,
        };
        use astmora_core::llm::{
            AcpRuntime, CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError,
        };
        use astmora_core::memory::MemoryStore;
        use astmora_core::runtime::{CompactPolicy, Runtime};
        use std::sync::Arc;
        use tempfile::tempdir;

        // 1. Canonical fingerprint normalizes transient probe error phrasing for the same gateway.
        let fp1 = compute_sensor_anomaly_fingerprint(&[
            "LLM 网关不可达（TCP 探测失败）：http://127.0.0.1:15721: connection timed out".into(),
        ]);
        let fp2 = compute_sensor_anomaly_fingerprint(&[
            "LLM 网关不可达（TCP 探测失败）：http://127.0.0.1:15721: connection refused".into(),
        ]);
        let fp_other = compute_sensor_anomaly_fingerprint(&[
            "LLM 网关不可达（TCP 探测失败）：http://127.0.0.1:15721: timeout；http://127.0.0.1:18080: refused".into(),
        ]);
        assert_eq!(fp1, fp2);
        assert_eq!(fp1, "gateway_unreachable:http://127.0.0.1:15721");
        assert_ne!(fp1, fp_other);

        struct DummyLlm;
        #[async_trait::async_trait]
        impl LlmClient for DummyLlm {
            async fn complete(
                &self,
                _req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                Err(LlmError::ModelNotFound("unused".into()))
            }
        }

        let dir = tempdir().unwrap();
        let db = open_shared_in_memory().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::from_shared(db.clone()).unwrap();
        let memory = MemoryStore::from_shared(paths.clone(), db.clone()).unwrap();
        let tasks = HubTaskStore::from_shared(paths.clone(), db.clone()).unwrap();
        let runtime = Runtime::with_custom_client(
            Arc::new(DummyLlm),
            AcpRuntime::default(),
            "",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            CapabilityRegistry::discover(dir.path()),
            CompactPolicy::default(),
            dir.path(),
        );
        let bus = AttentionBus::from_shared(db.clone()).unwrap();
        let config = ConfigStore::from_shared(db.clone()).unwrap();
        let wecom = WeComBridge::new(runtime.clone(), config.clone(), runtime.credentials().clone());
        let plugins = PluginRegistry::new(
            runtime.credentials().clone(),
            config.clone(),
            runtime.clone(),
            wecom,
        );
        let svc = HubControlService::new(
            db,
            runtime,
            bus,
            config,
            plugins,
            dir.path().to_path_buf(),
            DeviceHub::in_memory().unwrap(),
        )
        .unwrap();

        let report_same_1 = HubSensorReport {
            health_alerts: vec![
                "LLM 网关不可达（TCP 探测失败）：http://127.0.0.1:15721: connection timed out"
                    .into(),
            ],
            ..Default::default()
        };
        let first = svc
            .dispatch_anomalies_from_sensor(&report_same_1)
            .expect("initial anomaly should dispatch");
        svc.directives()
            .mark_directive_reported(
                &first.id,
                DirectiveStatus::WaitingDecision,
                "gateway 15721 unreachable",
                Vec::new(),
                None,
            )
            .unwrap();

        // 2. Same gateway failing (even with different error detail) must be suppressed.
        let report_same_2 = HubSensorReport {
            health_alerts: vec![
                "LLM 网关不可达（TCP 探测失败）：http://127.0.0.1:15721: connection refused".into(),
            ],
            ..Default::default()
        };
        assert!(
            svc.dispatch_anomalies_from_sensor(&report_same_2).is_none(),
            "same-fingerprint WaitingDecision anomaly must NOT re-dispatch"
        );

        // 3. Once anomaly clears, stale WaitingDecision is silently archived -> future recurrence dispatches fresh.
        let report_clear = HubSensorReport::default();
        assert!(svc.dispatch_anomalies_from_sensor(&report_clear).is_none());
        let archived = svc.directives().get_directive(&first.id).unwrap().unwrap();
        assert_eq!(archived.status, DirectiveStatus::Done);

        let second = svc
            .dispatch_anomalies_from_sensor(&report_same_1)
            .expect("recurrence after recovery must dispatch fresh");
        assert_ne!(second.id, first.id);
    }

    #[test]
    fn incident_timeout_fingerprint_normalizes_volatile_counts() {
        use super::{collect_sensor_anomalies, compute_sensor_anomaly_fingerprint};
        use crate::hub_control::HubSensorReport;

        let a4 = collect_sensor_anomalies(&HubSensorReport {
            recent_incident_timeouts: 4,
            ..Default::default()
        });
        let a11 = collect_sensor_anomalies(&HubSensorReport {
            recent_incident_timeouts: 11,
            ..Default::default()
        });
        assert_eq!(
            compute_sensor_anomaly_fingerprint(&a4),
            "incident_timeouts"
        );
        assert_eq!(
            compute_sensor_anomaly_fingerprint(&a4),
            compute_sensor_anomaly_fingerprint(&a11)
        );
    }
}

fn collect_sensor_anomalies(sensor: &super::sensor::HubSensorReport) -> Vec<String> {
    let mut anomalies: Vec<String> = Vec::new();
    for alert in &sensor.health_alerts {
        if alert.contains("LLM 网关不可达") {
            anomalies.push(alert.clone());
        }
    }
    if sensor.recent_incident_timeouts >= 3 {
        anomalies.push(format!(
            "近 24h 后台异常分诊超时 {} 次",
            sensor.recent_incident_timeouts
        ));
    }
    anomalies
}

fn compute_sensor_anomaly_fingerprint(anomalies: &[String]) -> String {
    let mut keys: Vec<String> = Vec::new();
    for raw in anomalies {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.contains("LLM 网关不可达") {
            let detail = trimmed
                .split_once('：')
                .or_else(|| trimmed.split_once(':'))
                .map(|(_, rest)| rest.trim())
                .unwrap_or(trimmed);
            let mut added = false;
            for part in detail.split('；') {
                let entry = part.trim();
                if entry.is_empty() {
                    continue;
                }
                let url = entry
                    .split_once(": ")
                    .map(|(u, _)| u.trim())
                    .unwrap_or(entry);
                if !url.is_empty() {
                    keys.push(format!(
                        "gateway_unreachable:{}",
                        url.trim_end_matches('/').to_ascii_lowercase()
                    ));
                    added = true;
                }
            }
            if !added {
                keys.push("gateway_unreachable".to_owned());
            }
        } else if trimmed.contains("后台异常分诊超时") {
            keys.push("incident_timeouts".to_owned());
        } else {
            keys.push(trimmed.to_owned());
        }
    }
    keys.sort();
    keys.dedup();
    keys.join("\n")
}

fn directive_anomaly_fingerprint(rec: &HubDirectiveRecord) -> Option<String> {
    if let Some(fp) = rec
        .context
        .get("anomaly_fingerprint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(fp.to_owned());
    }
    let items: Vec<String> = rec
        .context
        .get("anomalies")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    if items.is_empty() {
        return None;
    }
    Some(compute_sensor_anomaly_fingerprint(&items))
}

/// Feedback-fix origin note: isolated source edits must use a writable `action` worktree.
/// `forge` denies workspace writes by design and must not be instructed to edit source.
const FEEDBACK_FIX_ISOLATED_SOURCE_NOTE: &str = "本任务由智能中枢从「问题与优化反馈群」分诊后直派到你的后脑行动台。请高效率收敛：前 8~10 轮并行批量读完关键代码即进入修改，需要隔离改源码时**必须通过托管 worktree `session_open(role=\"action\", worktree=true)`**（`role=\"forge\"` 仅用于能力包/专家锻造，按设计禁止工作区写盘，不可用于改源码；托管 worktree 自动共享 `CARGO_TARGET_DIR`、结束自动在隔离 `astmora/*` 分支落本地 commit 并进入 `/api/worktrees` 审查/合入/清理闭环），**严禁**用 `bash` 在 `/tmp` 手搓野 `git worktree add`、拷贝主仓脏文件到 `/tmp` 或在 `/tmp` 另建独立 `target/` 编译目录；只跑聚焦 crate/模块单测验证（避免全仓库反复重编），**严禁未经主人确认直接重启生产服务或执行 `git push`**；完成后通过 `directive_report` 提交精确改文件列表、托管 `worktree_id`/分支与 commit SHA、实测命令与结果摘要，系统将自动回群结案并通知主人验收合入上线。";

/// Computes the execution timeout budget for a claimed back-brain directive:
/// - Hub general ops/patrol: `policy_timeout_secs` clamped to `[60, 900]`
/// - Hub `feedback_group` triage: floor `480s` (survives LLM failover rounds without aborting triage)
/// - Specialist `hub_direct` feedback-fix code jobs: floor `1200s`, ceiling `1800s` (multi-file Rust/Android edits + focused tests)
/// - Other specialist directives: floor `600s`, ceiling `1200s`
fn resolve_directive_timeout_secs(
    policy_timeout_secs: u64,
    is_hub: bool,
    source: &str,
    is_feedback_fix: bool,
) -> u64 {
    if is_hub {
        if source.trim() == "feedback_group" {
            policy_timeout_secs.max(480).clamp(180, 900)
        } else {
            policy_timeout_secs.clamp(60, 900)
        }
    } else if is_feedback_fix {
        policy_timeout_secs.max(1200).clamp(600, 1800)
    } else {
        policy_timeout_secs.max(600).clamp(180, 1200)
    }
}
