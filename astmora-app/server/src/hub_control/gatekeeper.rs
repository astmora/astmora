use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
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
    severity_priority, FeedbackRecord, FeedbackStore, FeedbackSubmitOutcome, SubmitFeedbackInput,
};
use super::store::{
    approval_red_line_reason, HubAutonomyPolicy, HubDecisionKind, HubDecisionRecord,
    HubDecisionStatus, HubDecisionStore, HubGatekeeperPolicy,
};
use super::tools::HubControlToolProvider;

const INCIDENT_COOLDOWN_SECS: u64 = 600;
const MAIN_EVENT_DIGEST_PREFIX: &str = "[事件 · 执行脑回报汇总]";
const MAIN_DIGEST_TIMEOUT_API_SECS: u64 = 180;
const MAIN_DIGEST_TIMEOUT_ACP_SECS: u64 = 240;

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
        "autonomy_evolution_patrol" | "specialist_local_reflect"
    ) {
        // Background self-evolution & local reflection stay completely non-intrusive even on
        // transient timeout/failure (backoff handles retry without alerting front-brain).
        MainEventSeverity::Silent
    } else if status == DirectiveStatus::Failed {
        MainEventSeverity::Normal
    } else if is_silent_background_source(directive_source) {
        MainEventSeverity::Silent
    } else {
        MainEventSeverity::Normal
    }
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

struct EphemeralAttentionGuard {
    runtime: Runtime,
    session_id: String,
}

impl Drop for EphemeralAttentionGuard {
    fn drop(&mut self) {
        let _ = self
            .runtime
            .clear_window_attention(HUB_AGENT_ID, &self.session_id, None);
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
    policy: RwLock<HubGatekeeperPolicy>,
    pub(super) autonomy_policy: RwLock<HubAutonomyPolicy>,
    bus_notify: Arc<Notify>,
    active_brain_directives: Mutex<HashMap<(String, String), String>>,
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
            if map.get(&key).is_some_and(|v| v == &self.directive_id) {
                map.remove(&key);
            }
        }
        self.svc.emit_agent_brains_updated(&self.agent_id);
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
        if agent.is_hub
            && session.kind == astmora_core::domain::SessionKind::Background
            && (session
                .capability
                .as_deref()
                .is_some_and(|c| c.trim() == "hub_gatekeeper")
                || session.id.starts_with("bg-gatekeeper-"))
        {
            Some(astmora_core::runtime::SessionPlaneOverride::Gatekeeper)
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
        let feedback = FeedbackStore::from_shared(db)?;
        let initial_policy = HubDecisionStore::load_policy(&config);
        let initial_autonomy_policy = HubDecisionStore::load_autonomy_policy(&config);
        runtime.register_hook(Arc::new(HubControlRuntimeHook));
        Ok(Self(Arc::new(HubControlInner {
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
            policy: RwLock::new(initial_policy),
            autonomy_policy: RwLock::new(initial_autonomy_policy),
            bus_notify: Arc::new(Notify::new()),
            active_brain_directives: Mutex::new(HashMap::new()),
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
        })))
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
        kernel.attach_directive_dispatcher(self.directive_dispatcher());
        kernel.attach_router_quota_probe(self.router_quota_probe());
        kernel.attach_feedback_escalator(self.feedback_escalator());
        kernel.attach_proposal_notifier(self.proposal_notifier());
        if let Ok(mut guard) = self.0.autonomy_kernel.write() {
            *guard = Some(kernel);
        }
    }

    /// Cycle-safe (`Weak`) callback used by `AutonomyKernel` to deliver newly filed back-brain
    /// construction/improvement proposals into Hub's `MainEventInbox` so front-brain `main`
    /// can present them naturally for owner approval.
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
        })
    }

    /// Cycle-safe (`Weak`) callback used by `AutonomyKernel` to escalate exhausted suspended jobs
    /// into the built-in feedback triage group through the 0-Token deduplication gateway.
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

    async fn post_to_feedback_group(&self, body: &str, payload: Value, suppress_toast: bool) -> Option<i64> {
        let groups = self.attached_groups()?;
        match groups
            .post_feedback_group_event(body, payload, suppress_toast)
            .await
        {
            Ok(ev) => Some(ev.seq),
            Err(err) => {
                tracing::warn!(%err, "failed posting to builtin feedback triage group");
                None
            }
        }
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
            "【问题与优化反馈群 · 新反馈受理】\n\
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
    /// mirrors accepted items into 「问题与优化反馈群」 (`lgrp_feedback_triage`), and dispatches
    /// a non-blocking triage directive to `intelligence-hub/brain-ops`.
    pub async fn submit_feedback(
        &self,
        input: SubmitFeedbackInput,
    ) -> Result<FeedbackSubmitOutcome, String> {
        let outcome = self.0.feedback.submit_with_guards(input)?;
        match outcome {
            FeedbackSubmitOutcome::Accepted { mut record } => {
                if record.group_seq == 0 {
                    let sev_badge = record.severity.to_ascii_uppercase();
                    let proj_tag = if record.project.is_empty() {
                        String::new()
                    } else {
                        format!(" · 项目 `{}`", record.project)
                    };
                    let body = format!(
                        "**[{sev_badge} · {}]** {} (`{}`){proj_tag}\n\n{}\n\n> 上报来源：{} (`{}`) · 指纹 `{}`",
                        record.category,
                        record.title,
                        record.id,
                        record.detail,
                        record.reporter_name,
                        record.reporter_agent_id,
                        record.fingerprint,
                    );
                    if let Some(seq) = self
                        .post_to_feedback_group(
                            &body,
                            json!({
                                "sender_type": "agent",
                                "sender_agent_id": record.reporter_agent_id,
                                "sender_agent_name": record.reporter_name,
                                "feedback_id": record.id,
                                "feedback_event": "reported",
                                "severity": record.severity,
                                "category": record.category,
                                "fingerprint": record.fingerprint,
                            }),
                            false,
                        )
                        .await
                    {
                        let _ = self.0.feedback.attach_group_seq(&record.id, seq);
                        record.group_seq = seq;
                    }
                }
                let is_owner = record.reporter_agent_id == "owner";
                let goal = self.build_feedback_triage_goal(&record);
                let _ = self.dispatch_directive(CreateDirectiveInput {
                    agent_id: Some(HUB_AGENT_ID.to_owned()),
                    target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
                    title: format!("反馈分诊：{}", record.title),
                    goal,
                    context: Some(json!({
                        "feedback_id": record.id,
                        "feedback_group_id": crate::local_groups::BUILTIN_FEEDBACK_GROUP_ID,
                        "group_seq": record.group_seq,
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
                    triage_previously_failed && matches!(record.hit_count, 2 | 5) && {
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
                        title: format!("反馈分诊自愈重试：{}", record.title),
                        goal,
                        context: Some(json!({
                            "feedback_id": record.id,
                            "feedback_group_id": crate::local_groups::BUILTIN_FEEDBACK_GROUP_ID,
                            "group_seq": record.group_seq,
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
                // Only drop a quiet aggregated note into the group at key milestones (2/5/10);
                // NEVER re-wake the hub LLM on normal duplicate hits.
                if matches!(record.hit_count, 2 | 5 | 10) {
                    let retry_suffix = if should_retry_triage {
                        "上次分诊超时失败，已自动重新派发中枢后台分诊。"
                    } else {
                        "已自动聚合去重。"
                    };
                    let note = format!(
                        "🔁 同类反馈 `{}`（{}）在 24h 内已累计复发 **{} 次**（当前状态：`{}`），{retry_suffix}",
                        record.id, record.title, record.hit_count, record.status
                    );
                    let _ = self
                        .post_to_feedback_group(
                            &note,
                            json!({
                                "sender_type": "system",
                                "sender_agent_name": "0-Token 去重守卫",
                                "feedback_id": record.id,
                                "feedback_event": "deduplicated",
                                "hit_count": record.hit_count,
                                "triage_retried": should_retry_triage,
                            }),
                            true,
                        )
                        .await;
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

        let assignee_note = if let Some(aid) = clean_assignee {
            let aname = self
                .0
                .runtime
                .agents()
                .get(aid)
                .map(|a| a.display_name().to_owned())
                .unwrap_or_else(|_| aid.to_owned());
            if let Some(ref d) = dispatched_dir {
                format!("\n- **直派后脑**：`{aname}` (`{aid}/brain-ops`，指令 `{}`)", d.id)
            } else {
                format!("\n- **责任专家**：`{aname}` (`{aid}`)")
            }
        } else {
            String::new()
        };
        let ticket_note = if rec.ticket_ref.is_empty() {
            String::new()
        } else {
            format!("\n- **关联工单**：`{}`", rec.ticket_ref)
        };
        let reply_body = format!(
            "🧭 **中枢后台已分诊** `{}`（级别：`{}` · 状态：`{}`）\n{}{}{}",
            rec.id,
            rec.triage_level,
            rec.status,
            summary.trim(),
            ticket_note,
            assignee_note
        );
        let _ = self
            .post_to_feedback_group(
                &reply_body,
                json!({
                    "sender_type": "agent",
                    "sender_agent_id": HUB_AGENT_ID,
                    "sender_agent_name": "智能中枢 · 后台",
                    "feedback_id": rec.id,
                    "feedback_event": "triaged",
                    "triage_level": rec.triage_level,
                    "assigned_agent_id": rec.assigned_agent_id,
                    "directive_id": dispatched_dir.as_ref().map(|d| d.id.as_str()),
                }),
                false,
            )
            .await;
        Ok((rec, dispatched_dir))
    }

    /// Closes a feedback record (`resolved` or `dismissed`) and broadcasts the closure summary
    /// back into 「问题与优化反馈群」.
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
        let icon = if rec.status == "dismissed" { "⚪" } else { "✅" };
        let art_line = if artifacts.is_empty() {
            String::new()
        } else {
            format!("\n- **产物/变更**：{}", artifacts.join(", "))
        };
        let who = resolver_label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("智能中枢 · 后台");
        let body = format!(
            "{icon} **反馈已结案** `{}`（{}）\n- **处理结论**：{}{art_line}",
            rec.id,
            rec.title,
            resolution_summary.trim()
        );
        let _ = self
            .post_to_feedback_group(
                &body,
                json!({
                    "sender_type": "agent",
                    "sender_agent_id": HUB_AGENT_ID,
                    "sender_agent_name": who,
                    "feedback_id": rec.id,
                    "feedback_event": "resolved",
                    "status": rec.status,
                    "artifacts": artifacts,
                }),
                false,
            )
            .await;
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

        let active_count = running_brains + running_forks;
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
    /// background wakeups onto the unified 0-Token Directive Bus.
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
        let sensor = self.sense_system_with_alerts();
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
        if anomalies.is_empty() {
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
        if in_cooldown {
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
            let svc_scan = svc.clone();
            let _ = tokio::task::spawn_blocking(move || svc_scan.scan_and_dispatch_anomalies_now())
                .await;
            svc.0.anomaly_scan_in_flight.store(false, Ordering::SeqCst);
        });
    }

    pub fn cancel_directive(&self, id: &str, reason: &str) -> Result<HubDirectiveRecord, String> {
        let rec = self.0.directives.cancel_directive(id, reason)?;
        let key = (rec.agent_id.clone(), rec.target_brain.clone());
        let should_stop = self
            .0
            .active_brain_directives
            .lock()
            .ok()
            .is_some_and(|map| map.get(&key).is_some_and(|cur| cur == &rec.id));
        if should_stop {
            if let Ok(mut map) = self.0.active_brain_directives.lock() {
                if map.get(&key).is_some_and(|cur| cur == &rec.id) {
                    map.remove(&key);
                }
            }
            let _ = self.0.runtime.stop(&rec.agent_id, &rec.target_brain);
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
                let key = (aid.to_owned(), caller_session_id.trim().to_owned());
                self.0
                    .active_brain_directives
                    .lock()
                    .ok()
                    .and_then(|map| map.get(&key).cloned())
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

        // Automatic feedback-group closure loop:
        // 1. Specialist finished a direct-to-back-brain fix linked to `feedback_id` -> auto-resolve
        //    (or post failure progress) in the feedback triage group!
        // 2. Hub finished a `feedback_group` triage directive without explicitly calling
        //    `report_feedback(action="triage"|"resolve")` -> mirror summary into the group so no
        //    feedback ever disappears without a visible reply.
        if let Some(ref dir_rec) = updated_dir {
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
                            } else {
                                let note = format!(
                                    "⚠️ **责任专家后脑回报异常/待拍板** `{}`（{} · 状态：`{}`）\n{}",
                                    fb_id_owned,
                                    label,
                                    status.as_str(),
                                    summary_owned
                                );
                                let _ = svc_fb
                                    .post_to_feedback_group(
                                        &note,
                                        json!({
                                            "sender_type": "agent",
                                            "sender_agent_id": owner_aid_owned,
                                            "sender_agent_name": label,
                                            "feedback_id": fb_id_owned,
                                            "feedback_event": "specialist_blocked",
                                            "status": status.as_str(),
                                        }),
                                        false,
                                    )
                                    .await;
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
                                    let note = format!(
                                        "🧭 **中枢后台分诊回复** `{}`\n{}",
                                        fb_id_owned, summary_owned
                                    );
                                    let _ = svc_fb
                                        .post_to_feedback_group(
                                            &note,
                                            json!({
                                                "sender_type": "agent",
                                                "sender_agent_id": HUB_AGENT_ID,
                                                "sender_agent_name": "智能中枢 · 后台",
                                                "feedback_id": fb_id_owned,
                                                "feedback_event": "triage_fallback_reply",
                                            }),
                                            false,
                                        )
                                        .await;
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
                                if !is_directive && !content.trim().is_empty() {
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
                        RuntimeEvent::SessionForked { .. }
                        | RuntimeEvent::SessionFinished { .. }
                        | RuntimeEvent::BranchMerged { .. }
                            if agent_id == HUB_AGENT_ID =>
                        {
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

        // A. Dynamically dispatch queued directives to ANY agent's idle back brain (`brain-ops`).
        //    Non-hub specialists lazily instantiate their `brain-ops` session only upon first dispatch.
        if let Ok(queued_targets) = self.0.directives.list_agents_with_queued_directives() {
            for (aid, sid) in queued_targets {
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
                match self.0.directives.claim_next_for_agent_brain(&aid, &sid) {
                    Ok(Some(dir)) => {
                        if let Ok(mut map) = self.0.active_brain_directives.lock() {
                            map.insert(key, dir.id.clone());
                        }
                        self.emit_agent_brains_updated(&aid);
                        let svc = self.clone();
                        tokio::spawn(async move {
                            svc.execute_claimed_directive(dir).await;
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

    async fn execute_claimed_directive(&self, dir: HubDirectiveRecord) {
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

        let max_hot = policy.brain_max_hot_entries;
        if max_hot > 0 && sess.entries.len() > max_hot {
            let _ = self
                .0
                .runtime
                .sessions()
                .trim_entries_on_user_boundary(&dir.agent_id, &dir.target_brain, max_hot)
                .await;
        }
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
                "[主脑调度指令 · `{}`]\n\
                 标题：{}\n\
                 目标：{}\n\
                 {}{}\
                 执行要求：你正在「后台（`brain-ops`）」消费队列。对多步、并行或耗时操作，请优先并发开记忆共享 Context Fork（`session_open(role=\"research\"|\"action\"|\"forge\", background=true)`）或用 `hub_orchestrate` / `hub_queue` 直派专职专家，不要在后台窗亲自写源码或长时间阻塞队列；中间发现与结论通过 `shared_memory` 与主窗口互通，完成后务必调用 `directive_report(directive_id=\"{}\", status=\"done\"|\"failed\"|\"waiting_decision\", summary=..., artifacts=[...])` 汇报。",
                dir.id, dir.title, dir.goal, ctx_block, front_ctx, dir.id
            )
        } else {
            let origin_note = if dir.source == "hub_direct" {
                if is_feedback_fix {
                    "本任务由智能中枢从「问题与优化反馈群」分诊后直派到你的后脑行动台。请高效率收敛：前 8~10 轮并行批量读完关键代码即进入修改，需要隔离改源码时**必须通过托管 worktree `session_open(role=\"forge\", worktree=true)`**（自动共享 `CARGO_TARGET_DIR`、结束自动在隔离 `astmora/*` 分支落本地 commit 并进入 `/api/worktrees` 审查/合入/清理闭环），**严禁**用 `bash` 在 `/tmp` 手搓野 `git worktree add`、拷贝主仓脏文件到 `/tmp` 或在 `/tmp` 另建独立 `target/` 编译目录；只跑聚焦 crate/模块单测验证（避免全仓库反复重编），**严禁未经主人确认直接重启生产服务或执行 `git push`**；完成后通过 `directive_report` 提交精确改文件列表、托管 `worktree_id`/分支与 commit SHA、实测命令与结果摘要，系统将自动回群结案并通知主人验收合入上线。"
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

        let max_hot_after = policy.brain_max_hot_entries;
        if max_hot_after > 0 {
            if let Ok(after) = self
                .0
                .runtime
                .sessions()
                .get(&dir.agent_id, &dir.target_brain)
                .await
            {
                if after.entries.len() > max_hot_after {
                    let _ = self
                        .0
                        .runtime
                        .sessions()
                        .trim_entries_on_user_boundary(
                            &dir.agent_id,
                            &dir.target_brain,
                            max_hot_after,
                        )
                        .await;
                }
            }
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
        let _ =
            self.0
                .runtime
                .set_window_focus(HUB_AGENT_ID, sid, goal, Some(goal), None, None, None);
        let _att_guard = EphemeralAttentionGuard {
            runtime: self.0.runtime.clone(),
            session_id: sid.to_owned(),
        };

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
            .clear_window_attention(HUB_AGENT_ID, sid, None);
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
}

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
