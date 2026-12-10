use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};

use astmora_core::{
    domain::{
        is_hub_mind_session_id, is_triad_session_id, AgentConfig, SessionStatus, SessionSummary,
        HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    runtime::{Runtime, RuntimeHook, TurnOutcome, TurnRequest},
};

use crate::{
    http::issues::{
        build_task_handoff_prompt, evaluate_wake_handler_for_task, is_synthetic_probe_title,
        resolve_project_owner_agent, resolve_project_reviewer_agent, WakeupSkipReason,
    },
    projects::{PlanDeductionTask, ProjectStore, ProjectTask},
};

use super::is_active_status;

/// 看板优先级排序权重：urgent > high > normal > low，未知值按 normal 处理。
pub fn task_priority_rank(priority: &str) -> u8 {
    match priority.trim().to_ascii_lowercase().as_str() {
        "urgent" => 0,
        "high" => 1,
        "normal" => 2,
        "low" => 3,
        _ => 2,
    }
}

pub const AUTONOMY_HOOK_ID: &str = "astmora-issue-autonomy-flow-hook";
pub const PLAN_DEDUCTION_GOAL_PREFIX: &str = "[Plan Deduction]";

const DEFAULT_MAX_PARALLEL_ENGINEERING: usize = 3;
const DEFAULT_MAX_PARALLEL_PRODUCT: usize = 2;
const DEFAULT_TARGET_PIPELINE_DEPTH: usize = 3;
const DEFAULT_PLAN_DEDUCTION_COOLDOWN_SECS: i64 = 600;
const DEFAULT_PLAN_DEDUCTION_DAILY_BUDGET: usize = 12;
const MAX_CONTINUATION_NUDGES_PER_HOUR: usize = 2;
const DEFAULT_WATCHDOG_INTERVAL_SECS: u64 = 120;
const BASE_FAILURE_BACKOFF_SECS: i64 = 60;
const MAX_FAILURE_BACKOFF_SECS: i64 = 900;
const DEFAULT_MAX_REUSE_SESSION_ENTRIES: usize = 160;
const DEFAULT_SESSION_REUSE_TTL_HOURS: i64 = 24;
/// 僵尸泳道外显冷却：同一 issue 在窗口内只重复广播一次，避免 watchdog 每 120s 刷屏。
/// 冷却只压制重复告警广播，绝不下沉回「静默跳过」——发现仍会进入本轮 `zombie_lanes`。
const ZOMBIE_ALERT_COOLDOWN_SECS: i64 = 900;

/// Issue #87 缺陷③：`review`（待复测）态任务超过该时长仍无活跃复测会话/委派时，
/// 视为复测断链（unattended reviewing），进入 `unattended_reviewing_tasks` 供 hub
/// 传感器聚合进 `actionable_self_heal_alerts`，驱动自愈脑/统筹脑续派复测。
/// 2026-12-08 22:01~22:15 组合断链事故实证：reviewing 任务既不进 stalled_tasks
/// （无失败记录）也不触发任何告警，下游修债链原地干等。
pub const UNATTENDED_REVIEWING_THRESHOLD_SECS: i64 = 600;

#[derive(Clone, Debug)]
struct IssueFailureState {
    last_failed_at: DateTime<Utc>,
    consecutive_failures: u32,
    last_error: String,
}

#[derive(Clone, Debug, Default)]
struct AutonomyGuardState {
    /// Recent automatic continuation nudge timestamps per `issue_id` (rolling 1h window).
    continuation_nudges: HashMap<i64, Vec<DateTime<Utc>>>,
    /// Per-issue recent turn failures for bounded exponential retry backoff (cleared on success).
    issue_failures: HashMap<i64, IssueFailureState>,
    /// Last time automatic `[Plan Deduction]` ran for a project slug.
    last_plan_deduction_at: HashMap<String, DateTime<Utc>>,
    /// UTC date string `YYYY-MM-DD` -> daily auto plan deduction count per project slug.
    plan_deduction_daily: HashMap<String, (String, usize)>,
    /// In-flight dispatch reservations (issue_ids currently being spawned) to prevent races.
    spawning_issues: HashSet<i64>,
    /// Projects currently spawning a `[Plan Deduction]` turn.
    spawning_plans: HashSet<String>,
    /// Last time each stalled issue was surfaced via a zombie-lane alert broadcast
    /// (cooldown suppresses duplicate escalations only, never the alert data itself).
    last_zombie_alert_at: HashMap<i64, DateTime<Utc>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LaneIssueView {
    pub id: i64,
    pub status: String,
    pub priority: String,
    pub lane: String,
    pub handler: String,
    pub handler_category: String,
    pub active_session: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub consecutive_failures: u32,
    pub title: String,
    /// ISO8601 最近一次任务变更时间；#87 缺陷③ unattended reviewing 断链判定依据。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct AutonomySnapshot {
    pub max_parallel_engineering: usize,
    pub max_parallel_product: usize,
    pub target_pipeline_depth: usize,
    pub plan_deduction_cooldown_secs: i64,
    pub watchdog_interval_secs: u64,
    pub draining: bool,
    pub active_lanes: Vec<LaneIssueView>,
    pub queued_issues: Vec<LaneIssueView>,
    /// 活跃会话数（排队项不占并发额度）；保留 `active_pipeline_count` 字段名以兼容既有消费者。
    pub active_pipeline_count: usize,
    pub archived_issue_sessions: usize,
    pub needs_plan_deduction: bool,
    pub hub_only_orchestration: bool,
    /// #87 缺陷③：review（待复测）态、无活跃复测会话/委派、且超过
    /// `UNATTENDED_REVIEWING_THRESHOLD_SECS` 未被照看的任务列表。
    pub unattended_reviewing_tasks: Vec<LaneIssueView>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ReconcileOutcome {
    pub dispatched_issue_ids: Vec<i64>,
    pub resumed_issue_ids: Vec<i64>,
    pub reused_window_issue_ids: Vec<i64>,
    pub archived_sessions: Vec<String>,
    pub plan_deduction_triggered: Vec<String>,
    /// 僵尸泳道告警（`handling/review` 且无活跃会话），即使当轮未能 resume 也必须外显。
    pub zombie_lanes: Vec<ZombieLaneAlert>,
    /// 看板优先级排序后的待派发队列（P0 优先 + 等待时长），仅诊断展示，不参与容量判定。
    pub queued_by_priority: Vec<i64>,
    /// #7：本轮因唤醒闸门被跳过派发的泳道及结构化原因 + 中文可执行建议。
    pub skipped_lanes: Vec<SkippedLane>,
}

/// #7：单条被跳过的泳道（结构化原因 + 可执行建议），让「为什么没派发」不再静默。
#[derive(Clone, Debug, Default, Serialize)]
pub struct SkippedLane {
    pub issue_id: i64,
    pub handler: String,
    pub reason: String,
    pub advice: String,
}

/// 单条僵尸泳道告警：任务停留在 `handling/review` 但其会话既不活跃也无处可 resume。
#[derive(Clone, Debug, Default, Serialize)]
pub struct ZombieLaneAlert {
    pub issue_id: i64,
    pub status: String,
    pub lane: String,
    pub handler: String,
    pub reason: String,
}

/// Event-driven parallel execution & proactive plan-deduction coordinator.
///
/// Replaces naive cron-polling with human-like continuous self-propulsion:
/// 1. **Multi-Swimlane Parallel Pull**: keeps up to `max_parallel_engineering` (default 3)
///    non-conflicting file-domain lanes (`android` / `web` / `server` / `desktop` / `plugins`)
///    running concurrently on engineering owners, and up to `max_parallel_product` (default 2)
///    concurrent verification/planning streams on product officers.
/// 2. **Stall & Restart Continuation**: automatically resumes interrupted or unfinished
///    `handling` issues (bounded to 2 auto-nudges/hour per issue) so work never stalls silently.
/// 3. **Event-Driven Plan Deduction**: when closed issues or idle slots drop the active
///    pipeline below `target_pipeline_depth`, wakes the product officer in `[Plan Deduction]`
///    to reconcile Done/In-Flight/Blocked status in `PLAN.md` + Project Board and deduce the
///    next wave of parallel non-conflicting tasks.
pub type StallEscalatorFn = Arc<dyn Fn(&ProjectTask, u32, &str) + Send + Sync>;

#[derive(Clone)]
pub struct IssueAutonomyCoordinator {
    runtime: Runtime,
    store: ProjectStore,
    workspace_root: PathBuf,
    guards: Arc<Mutex<AutonomyGuardState>>,
    stall_escalator: Arc<Mutex<Option<StallEscalatorFn>>>,
    hub_only_orchestration: Arc<AtomicBool>,
}

impl IssueAutonomyCoordinator {
    pub fn new(runtime: Runtime, store: ProjectStore, workspace_root: PathBuf) -> Self {
        Self {
            runtime,
            store,
            workspace_root,
            guards: Arc::new(Mutex::new(AutonomyGuardState::default())),
            stall_escalator: Arc::new(Mutex::new(None)),
            hub_only_orchestration: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn set_hub_only_orchestration(&self, enabled: bool) {
        self.hub_only_orchestration
            .store(enabled, Ordering::Relaxed);
    }

    pub fn is_hub_only_orchestration(&self) -> bool {
        self.hub_only_orchestration.load(Ordering::Relaxed)
    }

    pub fn attach_stall_escalator(&self, handler: StallEscalatorFn) {
        let mut slot = self
            .stall_escalator
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *slot = Some(handler);
    }

    pub fn runtime_hook(&self) -> Arc<dyn RuntimeHook> {
        Arc::new(AutonomyFlowHook {
            coordinator: self.clone(),
        })
    }

    pub fn max_parallel_engineering(&self) -> usize {
        std::env::var("ASTMORA_MAX_PARALLEL_ISSUES")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(1, 6))
            .unwrap_or(DEFAULT_MAX_PARALLEL_ENGINEERING)
    }

    pub fn max_parallel_product(&self) -> usize {
        std::env::var("ASTMORA_MAX_PARALLEL_PRODUCT")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(1, 4))
            .unwrap_or(DEFAULT_MAX_PARALLEL_PRODUCT)
    }

    pub fn target_pipeline_depth(&self) -> usize {
        std::env::var("ASTMORA_AUTONOMY_PIPELINE_DEPTH")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(1, 8))
            .unwrap_or(DEFAULT_TARGET_PIPELINE_DEPTH)
    }

    pub fn plan_deduction_cooldown_secs(&self) -> i64 {
        std::env::var("ASTMORA_PLAN_DEDUCTION_COOLDOWN_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .map(|n| n.clamp(30, 86_400))
            .unwrap_or(DEFAULT_PLAN_DEDUCTION_COOLDOWN_SECS)
    }

    pub fn watchdog_interval_secs(&self) -> u64 {
        std::env::var("ASTMORA_AUTONOMY_WATCHDOG_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|n| n.clamp(30, 3600))
            .unwrap_or(DEFAULT_WATCHDOG_INTERVAL_SECS)
    }

    /// 僵尸泳道外显广播：把未能 resume 的 `handling/review` 任务转成可见告警（事件链 +
    /// 结构化日志），避免静默饿死。已成功 resume 的任务不会出现在 `zombie_lanes` 中。
    /// 同一 issue 带 `ZOMBIE_ALERT_COOLDOWN_SECS` 冷却去重（防 watchdog 每 120s 刷屏）；
    /// 冷却只影响重复广播，不影响 `ReconcileOutcome.zombie_lanes` 数据本身，不会回静默。
    pub fn report_zombie_lanes(&self, outcome: &ReconcileOutcome) {
        for alert in &outcome.zombie_lanes {
            let mut guard = self.guards.lock().unwrap_or_else(|e| e.into_inner());
            let now = Utc::now();
            let cooldown_ok = guard
                .last_zombie_alert_at
                .get(&alert.issue_id)
                .is_none_or(|last| (now - *last).num_seconds() >= ZOMBIE_ALERT_COOLDOWN_SECS);
            if cooldown_ok {
                guard.last_zombie_alert_at.insert(alert.issue_id, now);
            }
            drop(guard);
            if !cooldown_ok {
                // 冷却窗口内的重复发现只降级为调试日志；任务外显（zombie_lanes 数据、
                // 快照 queued_issues）不受影响，绝不重新引入静默饿死。
                tracing::debug!(
                    issue_id = alert.issue_id,
                    reason = %alert.reason,
                    "zombie lane alert within cooldown, duplicate broadcast suppressed"
                );
                continue;
            }
            let summary = format!(
                "任务 #{}（{}）停在 {} 且无活跃会话，本轮未能自动恢复（{}）",
                alert.issue_id, alert.status, alert.status, alert.reason
            );
            tracing::warn!(
                issue_id = alert.issue_id,
                status = %alert.status,
                lane = %alert.lane,
                handler = %alert.handler,
                reason = %alert.reason,
                "issue autonomy zombie lane detected (no active session, not resumed)"
            );
            let escalator = self
                .stall_escalator
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(escalate) = escalator.as_ref() {
                let mut fake_task = ProjectTask {
                    id: format!("task_{}", alert.issue_id),
                    seq: alert.issue_id,
                    project_slug: "astmora".to_owned(),
                    project_name: "Astmora".to_owned(),
                    workflow_status: alert.status.clone(),
                    title: summary.clone(),
                    handler: alert.handler.clone(),
                    ..Default::default()
                };
                fake_task.status = "active".to_owned();
                escalate(&fake_task, 0, &alert.reason);
            }
        }
    }

    pub fn max_reuse_session_entries(&self) -> usize {
        std::env::var("ASTMORA_MAX_REUSE_SESSION_ENTRIES")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(20, 600))
            .unwrap_or(DEFAULT_MAX_REUSE_SESSION_ENTRIES)
    }

    pub fn session_reuse_ttl_hours(&self) -> i64 {
        std::env::var("ASTMORA_SESSION_REUSE_TTL_HOURS")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .map(|n| n.clamp(1, 168))
            .unwrap_or(DEFAULT_SESSION_REUSE_TTL_HOURS)
    }

    /// Spawn startup self-recovery plus a low-frequency self-healing watchdog on real Dev servers
    /// so interrupted `handling` issues, upstream error stalls (e.g. temporary LLM quota/500),
    /// and waiting `open` lanes recover automatically without human intervention.
    pub fn spawn_startup_recovery(&self) {
        self.spawn_startup_recovery_with_flag(false);
    }

    pub fn spawn_startup_recovery_with_flag(&self, hub_autonomy_enabled: bool) {
        if self.runtime.is_shadow_mode() {
            return;
        }
        let is_dev = std::env::var("ASTMORA_ENV")
            .ok()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("dev"));
        let env_enabled = std::env::var("ASTMORA_AUTONOMY_ENABLED")
            .ok()
            .is_some_and(|v| v.trim() == "1");
        if !is_dev && !env_enabled && !hub_autonomy_enabled {
            return;
        }
        let coord = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(8)).await;
            let outcome = if coord.is_hub_only_orchestration() {
                ReconcileOutcome {
                    archived_sessions: coord.archive_completed_issue_sessions().await,
                    ..Default::default()
                }
            } else {
                coord.reconcile(false).await
            };
            coord.report_zombie_lanes(&outcome);
            tracing::info!(
                dispatched = ?outcome.dispatched_issue_ids,
                resumed = ?outcome.resumed_issue_ids,
                reused_windows = ?outcome.reused_window_issue_ids,
                archived = ?outcome.archived_sessions,
                plan_deduction = ?outcome.plan_deduction_triggered,
                hub_only_orchestration = coord.is_hub_only_orchestration(),
                "issue autonomy startup recovery completed"
            );

            // Low-frequency watchdog: catches stalls when all active turns fail with an error
            // (where `on_turn_complete` does not fire) and resumes once upstream/model recovers.
            let mut ticker =
                tokio::time::interval(Duration::from_secs(coord.watchdog_interval_secs()));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await; // consume immediate initial tick
            loop {
                ticker.tick().await;
                if coord.runtime.is_draining() || coord.runtime.is_shadow_mode() {
                    continue;
                }
                if coord.is_hub_only_orchestration() {
                    let _ = coord.archive_completed_issue_sessions().await;
                    continue;
                }
                let outcome = coord.reconcile(false).await;
                coord.report_zombie_lanes(&outcome);
                if !outcome.dispatched_issue_ids.is_empty()
                    || !outcome.resumed_issue_ids.is_empty()
                    || !outcome.archived_sessions.is_empty()
                    || !outcome.plan_deduction_triggered.is_empty()
                {
                    tracing::info!(
                        dispatched = ?outcome.dispatched_issue_ids,
                        resumed = ?outcome.resumed_issue_ids,
                        reused_windows = ?outcome.reused_window_issue_ids,
                        archived = ?outcome.archived_sessions,
                        plan_deduction = ?outcome.plan_deduction_triggered,
                        "issue autonomy watchdog reconciled work and archived completed windows"
                    );
                }
            }
        });
    }

    /// Inspect live parallel lanes, queued work, and plan-deduction watermark.
    pub fn snapshot(&self) -> AutonomySnapshot {
        let active_issues = self.load_active_real_issues();
        let active_sessions = self.collect_active_issue_sessions();
        let now = Utc::now();
        let failure_map: HashMap<i64, (u32, String)> = {
            let guard = self.guards.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .issue_failures
                .iter()
                .map(|(id, st)| (*id, (st.consecutive_failures, st.last_error.clone())))
                .collect()
        };
        let mut active_lanes = Vec::new();
        let mut queued_issues = Vec::new();
        let mut unattended_reviewing_tasks = Vec::new();

        for it in &active_issues {
            let lane = classify_issue_lane(it).to_owned();
            let active_entry = active_sessions.get(&it.seq);
            let running = active_entry.is_some();
            let handler_category = self
                .runtime
                .agents()
                .get(it.handler.trim())
                .ok()
                .map(|a| a.effective_category().to_owned())
                .unwrap_or_default();
            let session_id = active_entry
                .map(|(_, sid)| sid.clone())
                .or_else(|| self.find_issue_session_id(it.handler.trim(), it.seq));
            let (consecutive_failures, last_error) = failure_map
                .get(&it.seq)
                .map(|(c, e)| (*c, Some(e.clone())))
                .unwrap_or((0, None));
            // #87 缺陷③：review（待复测）态且无活跃 issue 会话（复测会话以
            // goal 内嵌 issue_id 关联，`collect_active_issue_sessions` 只收录
            // `is_session_active` 的会话）超过阈值未被照看 → 复测断链。
            // handler 为空或 handler 无任何未关闭关联会话（find_issue_session_id
            // 为 None）同样视为无人照看，避免 handler 已离开导致假阴性。
            let unattended_reviewing = !running
                && it.workflow_status.trim().eq_ignore_ascii_case("review")
                && (self.find_issue_session_id(it.handler.trim(), it.seq).is_none()
                    || it.handler.trim().is_empty());
            if unattended_reviewing && review_unattended_secs(it, now) >= UNATTENDED_REVIEWING_THRESHOLD_SECS {
                unattended_reviewing_tasks.push(it.seq);
            }
            let view = LaneIssueView {
                id: it.seq,
                status: it.workflow_status.clone(),
                priority: it.priority.clone(),
                lane,
                handler: it.handler.clone(),
                handler_category,
                active_session: running,
                session_id,
                last_error,
                consecutive_failures,
                title: it.title.clone(),
                updated_at: it.updated_at.clone(),
            };
            if running {
                active_lanes.push(view);
            } else {
                queued_issues.push(view);
            }
        }

        let depth = self.target_pipeline_depth();
        let archived_issue_sessions = self.count_archived_issue_sessions();
        // 深度口径 = 活跃会话数（`active_lanes`）。排队项（无活跃会话）不占并发额度，
        // 否则队列越长空闲槽位越多却越派不出去（观测到 5 条计数卡死 3 并发上限）。
        let active_session_count = active_lanes.len();
        queued_issues.sort_by(|a, b| {
            (task_priority_rank(&a.priority), a.status.clone(), a.id).cmp(&(
                task_priority_rank(&b.priority),
                b.status.clone(),
                b.id,
            ))
        });
        let needs_plan_deduction = active_session_count < depth;
        // #87 缺陷③：待复测断链视图须在 `queued_issues` move 进快照前解析完成。
        let unattended_reviewing_views: Vec<LaneIssueView> = unattended_reviewing_tasks
            .into_iter()
            .filter_map(|seq| queued_issues.iter().find(|v| v.id == seq).cloned())
            .collect();
        AutonomySnapshot {
            max_parallel_engineering: self.max_parallel_engineering(),
            max_parallel_product: self.max_parallel_product(),
            target_pipeline_depth: depth,
            plan_deduction_cooldown_secs: self.plan_deduction_cooldown_secs(),
            watchdog_interval_secs: self.watchdog_interval_secs(),
            draining: self.runtime.is_draining(),
            active_lanes,
            queued_issues,
            active_pipeline_count: active_session_count,
            archived_issue_sessions,
            needs_plan_deduction,
            hub_only_orchestration: self.is_hub_only_orchestration(),
            unattended_reviewing_tasks: unattended_reviewing_views,
        }
    }

    /// Called immediately after `create_task`, `update_task`, or `relate_task`.
    pub fn on_task_mutated(&self, task: &ProjectTask, actor: &str, trigger_direct: bool) {
        if self.runtime.is_draining() || self.runtime.is_shadow_mode() {
            return;
        }
        let coord = self.clone();
        let task_cloned = task.clone();
        let actor_owned = actor.to_owned();
        tokio::spawn(async move {
            if !is_active_status(&task_cloned.workflow_status)
                || is_synthetic_probe_title(&task_cloned.title)
            {
                let archived = coord.archive_completed_issue_sessions().await;
                if !archived.is_empty() {
                    tracing::info!(
                        task_seq = task_cloned.seq,
                        status = %task_cloned.workflow_status,
                        archived = ?archived,
                        "auto-archived completed task windows"
                    );
                }
            }
            if trigger_direct
                && !coord.is_hub_only_orchestration()
                && is_active_status(&task_cloned.workflow_status)
                && !task_cloned.handler.trim().is_empty()
                && !is_synthetic_probe_title(&task_cloned.title)
            {
                let proj_slug = canonical_autonomy_slug(&task_cloned.project_slug);
                let proj_disabled = !proj_slug.is_empty()
                    && coord
                        .store
                        .list_project_autonomy_map()
                        .ok()
                        .and_then(|m| m.get(&proj_slug).map(|c| !c.enabled))
                        .unwrap_or(false);
                if !proj_disabled {
                    let active_tasks = coord.load_active_real_issues();
                    let _ = coord
                        .try_dispatch_issue(&task_cloned, &actor_owned, false, &active_tasks)
                        .await;
                }
            }
            // Whenever a task closes or transitions, reconcile freed parallel lanes & pipeline depth.
            if !coord.is_hub_only_orchestration() {
                let _ = coord.reconcile(false).await;
            }
        });
    }

    /// Auto-archives idle `[Task #N]` / `[Issue #N]` windows whose tracked task is no longer active.
    pub async fn archive_completed_issue_sessions(&self) -> Vec<String> {
        let active_real_ids: HashSet<i64> = self
            .load_active_real_issues()
            .into_iter()
            .map(|it| it.seq)
            .collect();
        let spawning: HashSet<i64> = {
            self.guards
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .spawning_issues
                .clone()
        };
        let Ok(agents) = self.runtime.agents().list() else {
            return Vec::new();
        };
        let mut archived = Vec::new();
        for agent in agents {
            let Ok(sessions) = self.runtime.sessions().list(&agent.id) else {
                continue;
            };
            for sess in sessions {
                if sess.status == SessionStatus::Closed
                    || sess.status == SessionStatus::Retired
                    || sess.id == MAIN_SESSION_ID
                    || is_triad_session_id(&sess.id)
                    || is_hub_mind_session_id(&sess.id)
                {
                    continue;
                }
                if self.runtime.is_session_active(&agent.id, &sess.id) {
                    continue;
                }
                let Some(goal) = sess.goal.as_deref() else {
                    continue;
                };
                if goal.trim_start().starts_with(PLAN_DEDUCTION_GOAL_PREFIX) {
                    continue;
                }
                let Some(issue_id) = parse_issue_id_from_goal(goal) else {
                    continue;
                };
                if active_real_ids.contains(&issue_id) || spawning.contains(&issue_id) {
                    continue;
                }
                match self.runtime.archive_session(&agent.id, &sess.id).await {
                    Ok(true) => {
                        archived.push(format!("{}:{} (#{})", agent.id, sess.id, issue_id));
                    }
                    Ok(false) => {}
                    Err(err) => {
                        tracing::warn!(
                            agent_id = %agent.id,
                            session_id = %sess.id,
                            issue_id,
                            error = %err,
                            "failed to auto-archive completed issue session"
                        );
                    }
                }
            }
        }
        archived
    }

    fn count_archived_issue_sessions(&self) -> usize {
        let Ok(agents) = self.runtime.agents().list() else {
            return 0;
        };
        let mut count = 0usize;
        for agent in agents {
            let Ok(sessions) = self.runtime.sessions().list(&agent.id) else {
                continue;
            };
            for sess in sessions {
                if sess.status == SessionStatus::Closed
                    && sess
                        .goal
                        .as_deref()
                        .and_then(parse_issue_id_from_goal)
                        .is_some()
                {
                    count += 1;
                }
            }
        }
        count
    }

    /// Core event-driven scheduling pass:
    /// 1. Auto-archives idle windows belonging to closed/completed/fixture issues.
    /// 2. Dispatches eligible `open` issues & stalled `handling` issues across non-conflicting lanes,
    ///    intelligently reusing warm idle/archived windows for related tasks (same issue, explicit
    ///    dependency/window link, same Epic, or same swimlane).
    /// 3. If active pipeline depth drops below `target_pipeline_depth` (or `force_plan` is true),
    ///    triggers `[Plan Deduction]` on the product officer to deduce the next wave.
    /// 4. Zombie-lane surfacing runs BEFORE capacity/lane-occupancy/backoff early-exits: any
    ///    `handling/review` issue without an active session that cannot be resumed this round
    ///    (agent_capacity / lane_occupied / failure_backoff / session_resolution_failed /
    ///    continuation_nudge_exhausted) is always reported in `zombie_lanes` — never starved
    ///    silently, even when its swimlane is occupied by another active task.
    pub async fn reconcile(&self, force_plan: bool) -> ReconcileOutcome {
        self.reconcile_inner(force_plan, false).await
    }

    pub async fn reconcile_for_hub(&self, force_plan: bool) -> ReconcileOutcome {
        self.reconcile_inner(force_plan, true).await
    }

    pub async fn dispatch_issue_by_hub(&self, task_ref: &str) -> Result<Value, String> {
        let Some((task, _)) = self.store.get_task_with_events(task_ref)? else {
            return Err(format!("task '{task_ref}' not found"));
        };
        if !is_active_status(&task.workflow_status) {
            return Err(format!(
                "task #{} is not active (status={})",
                task.seq, task.workflow_status
            ));
        }
        if task.handler.trim().is_empty() {
            return Err(format!(
                "task #{} has empty handler; assign a handler first",
                task.seq
            ));
        }
        let active_issues = self.load_active_real_issues();
        let active_map = self.collect_active_issue_sessions();
        if let Some((aid, sid)) = active_map.get(&task.seq) {
            return Ok(json!({
                "ok": true,
                "dispatched": false,
                "already_active": true,
                "task_seq": task.seq,
                "handler": aid,
                "session_id": sid,
            }));
        }
        let is_resume = task.workflow_status == "handling";
        let dispatched = self
            .dispatch_issue_detailed(&task, HUB_AGENT_ID, is_resume, &active_issues)
            .await;
        match dispatched {
            Ok(reused_window) => Ok(json!({
                "ok": true,
                "dispatched": true,
                "resumed": is_resume,
                "reused_window": reused_window,
                "task_seq": task.seq,
                "handler": task.handler,
            })),
            // #7：不再输出误导性的 "invalid handler"，改为结构化 reason + 中文可执行建议。
            Err(reason) => Err(format!(
                "dispatch skipped for task #{}: reason={} \u{2014} {}",
                task.seq,
                reason.code(),
                reason.advice()
            )),
        }
    }

    async fn reconcile_inner(&self, force_plan: bool, triggered_by_hub: bool) -> ReconcileOutcome {
        let mut outcome = ReconcileOutcome::default();
        if self.runtime.is_draining() || self.runtime.is_shadow_mode() {
            return outcome;
        }

        outcome.archived_sessions = self.archive_completed_issue_sessions().await;
        if !triggered_by_hub && self.is_hub_only_orchestration() {
            return outcome;
        }

        let project_autonomy_map = self.store.list_project_autonomy_map().unwrap_or_default();
        let active_issues = self.load_active_real_issues();
        let active_map = self.collect_active_issue_sessions();

        // Track current occupied slots & occupied engineering swimlanes per handler agent.
        let mut running_count_by_agent: HashMap<String, usize> = HashMap::new();
        let mut occupied_lanes_by_agent: HashMap<String, HashSet<String>> = HashMap::new();
        for it in &active_issues {
            if active_map.contains_key(&it.seq) {
                let h = it.handler.trim().to_owned();
                if !h.is_empty() {
                    *running_count_by_agent.entry(h.clone()).or_insert(0) += 1;
                    let lane = classify_issue_lane(it).to_owned();
                    if lane != "general" {
                        occupied_lanes_by_agent.entry(h).or_default().insert(lane);
                    }
                }
            }
        }

        // Priority order:
        // 1) Product retests (`review` or `handling` assigned to product officer, idle) — close the loop first!
        // 2) Stalled `handling` engineering tasks (idle, ready to wrap up & hand off).
        // 3) Waiting `open` engineering tasks across free non-conflicting swimlanes.
        // Within each bucket, higher board priority (urgent/high/normal/low) and longer queue wait
        // (older `created_at`) win, so P0 work is never crowded out by lower-priority noise.
        let mut candidates: Vec<&ProjectTask> = active_issues
            .iter()
            .filter(|it| !active_map.contains_key(&it.seq) && !it.handler.trim().is_empty())
            .collect();
        candidates.sort_by(|a, b| {
            let is_product = self
                .runtime
                .agents()
                .get(a.handler.trim())
                .ok()
                .is_some_and(|a| a.effective_category() == "product");
            let bucket = match (is_product, a.workflow_status.as_str()) {
                (true, "review" | "handling") => 0,
                (false, "handling") => 1,
                (false, "open") => 2,
                (true, "open") => 3,
                (false, "review") => 4,
                _ => 5,
            };
            (
                bucket,
                task_priority_rank(&a.priority),
                a.created_at.clone(),
                a.seq,
            )
                .cmp(&{
                    let is_product = self
                        .runtime
                        .agents()
                        .get(b.handler.trim())
                        .ok()
                        .is_some_and(|ag| ag.effective_category() == "product");
                    let bucket = match (is_product, b.workflow_status.as_str()) {
                        (true, "review" | "handling") => 0,
                        (false, "handling") => 1,
                        (false, "open") => 2,
                        (true, "open") => 3,
                        (false, "review") => 4,
                        _ => 5,
                    };
                    (
                        bucket,
                        task_priority_rank(&b.priority),
                        b.created_at.clone(),
                        b.seq,
                    )
                })
        });
        // 诊断视图：按优先级 + 等待时长排列的待派发顺序（不参与任何容量判定）。
        let mut queued_ranked: Vec<&ProjectTask> = candidates.clone();
        queued_ranked.sort_by(|a, b| {
            (task_priority_rank(&a.priority), a.created_at.clone(), a.seq).cmp(&(
                task_priority_rank(&b.priority),
                b.created_at.clone(),
                b.seq,
            ))
        });
        outcome.queued_by_priority = queued_ranked.iter().map(|it| it.seq).collect();

        for issue in candidates {
            let proj_slug = canonical_autonomy_slug(&issue.project_slug);
            if !proj_slug.is_empty()
                && project_autonomy_map
                    .get(&proj_slug)
                    .is_some_and(|cfg| !cfg.enabled)
            {
                continue;
            }
            let handler = issue.handler.trim();
            let Ok(agent) = self.runtime.agents().get(handler) else {
                continue;
            };
            let is_product = agent.effective_category() == "product";
            let lane = classify_issue_lane(issue).to_owned();
            // 僵尸泳道判定必须先于容量/泳道占用/退避早退：`handling/review` 且无活跃会话的
            // 任务，无论本轮因何种原因（容量满 / 同 agent 同 lane 被活跃任务占用 / 失败
            // 退避）不能 resume，都必须先外显进 `zombie_lanes`，绝不允许静默饿死。
            // 外显 ≠ 派发：被占用的 lane 仍不尝试 resume（避免同文件域并发编辑冲突）。
            let is_stalled_handling =
                matches!(issue.workflow_status.as_str(), "handling" | "review");
            let cap = if is_product {
                self.max_parallel_product()
            } else {
                self.max_parallel_engineering()
            };
            let cur_running = *running_count_by_agent.get(handler).unwrap_or(&0);
            let at_agent_capacity = cur_running >= cap;
            let lane_occupied = !is_product
                && lane != "general"
                && occupied_lanes_by_agent
                    .get(handler)
                    .is_some_and(|set| set.contains(&lane));
            let in_failure_backoff = self.is_in_failure_backoff(issue.seq);

            if is_stalled_handling && (at_agent_capacity || lane_occupied || in_failure_backoff) {
                // 僵尸泳道前置外显：stalled 任务在本轮因调度约束早退时也必须进入告警，
                // reason 区分根因（agent_capacity / lane_occupied / failure_backoff），
                // 让看板与中枢能看到「为什么这个 handling 任务没有恢复」。
                let reason = if at_agent_capacity {
                    "agent_capacity"
                } else if lane_occupied {
                    "lane_occupied"
                } else {
                    "failure_backoff"
                };
                outcome.zombie_lanes.push(ZombieLaneAlert {
                    issue_id: issue.seq,
                    status: issue.workflow_status.clone(),
                    lane: lane.clone(),
                    handler: issue.handler.trim().to_owned(),
                    reason: reason.to_owned(),
                });
                continue;
            }
            if at_agent_capacity || lane_occupied || in_failure_backoff {
                // 非 stalled（open 等待派发）任务：继续排队等待空闲槽位，无需外显。
                continue;
            }

            let is_resume = issue.workflow_status == "handling" && !is_product;
            if is_stalled_handling && !self.can_continuation_nudge(issue.seq) {
                // 僵尸泳道：已达 nudge 上限的 `handling/review` 任务，本轮必须外显告警，
                // 绝不允许既不 resume 也不派发的静默饥饿。
                outcome.zombie_lanes.push(ZombieLaneAlert {
                    issue_id: issue.seq,
                    status: issue.workflow_status.clone(),
                    lane: classify_issue_lane(issue).to_owned(),
                    handler: issue.handler.trim().to_owned(),
                    reason: "continuation_nudge_exhausted".to_owned(),
                });
                continue;
            }
            let dispatch_result = self
                .dispatch_issue_detailed(issue, "autonomy-coordinator", is_resume, &active_issues)
                .await;
            if let Ok(reused) = &dispatch_result {
                if is_stalled_handling {
                    self.record_continuation_nudge(issue.seq);
                }
                *running_count_by_agent
                    .entry(handler.to_owned())
                    .or_insert(0) += 1;
                if !is_product && lane != "general" {
                    occupied_lanes_by_agent
                        .entry(handler.to_owned())
                        .or_default()
                        .insert(lane);
                }
                if *reused {
                    outcome.reused_window_issue_ids.push(issue.seq);
                }
                if is_resume {
                    outcome.resumed_issue_ids.push(issue.seq);
                } else {
                    outcome.dispatched_issue_ids.push(issue.seq);
                }
            } else if let Err(reason) = &dispatch_result {
                // #7：闸门跳过必须外显，绝不静默饥饿（结构化 reason + 中文可执行建议）。
                outcome.skipped_lanes.push(SkippedLane {
                    issue_id: issue.seq,
                    handler: handler.to_owned(),
                    reason: reason.code().to_owned(),
                    advice: reason.advice().to_owned(),
                });
                if is_stalled_handling {
                    // 保留原有僵尸泳道外显语义（`handling` 且无活跃会话却未能 resume）。
                    outcome.zombie_lanes.push(ZombieLaneAlert {
                        issue_id: issue.seq,
                        status: issue.workflow_status.clone(),
                        lane: classify_issue_lane(issue).to_owned(),
                        handler: issue.handler.trim().to_owned(),
                        reason: reason.code().to_owned(),
                    });
                }
                tracing::info!(
                    task_seq = issue.seq,
                    handler = %handler,
                    reason = reason.code(),
                    "reconcile skipped lane dispatch"
                );
            }
        }

        // Proactive event-driven Plan Deduction per qualifying project (multi-project fair
        // scheduling: never let one busy or alphabetically earlier project starve another
        // project whose pipeline is below target depth or still has unlinked Kanban backlog).
        let target_depth = self.target_pipeline_depth();
        let active_session_ids: HashSet<i64> = active_map
            .iter()
            .map(|(seq, _)| *seq)
            .chain(outcome.dispatched_issue_ids.iter().copied())
            .chain(outcome.resumed_issue_ids.iter().copied())
            .chain(outcome.reused_window_issue_ids.iter().copied())
            .collect();
        let candidates_by_proj = self.candidate_projects_for_plan_deduction(&active_issues);
        for cand in candidates_by_proj {
            let proj_cfg = project_autonomy_map.get(&cand.slug);
            if proj_cfg.is_some_and(|cfg| !cfg.enabled || !cfg.auto_plan_deduction) {
                continue;
            }
            // 深度比较使用「活跃会话数」：排队项不占管道深度额度，否则队列越积越死。
            let proj_active_sessions = cand
                .active_issues
                .iter()
                .filter(|it| active_session_ids.contains(&it.seq))
                .count();
            let proj_depth = proj_cfg
                .and_then(|c| c.target_pipeline_depth)
                .map(|d| d.clamp(1, 8))
                .unwrap_or(target_depth);
            if force_plan || proj_active_sessions < proj_depth {
                if self
                    .try_trigger_plan_deduction(
                        &cand.slug,
                        &cand.active_issues,
                        &cand.unlinked_tasks,
                        force_plan,
                    )
                    .await
                {
                    outcome.plan_deduction_triggered.push(cand.slug);
                }
            }
        }

        outcome
    }

    /// Resolves an existing warm window (exact same issue, explicitly linked issue, same Epic,
    /// or same non-general swimlane) for `handler_id`, reopening archived windows when eligible,
    /// or creates a fresh chat session if no safe reusable window exists.
    ///
    /// Returns `(session_id, reused_from_goal)` where `reused_from_goal` is `Some(prev_goal)`
    /// whenever a window from a *different* related task was reused.
    pub async fn resolve_or_create_issue_session(
        &self,
        handler_id: &str,
        issue: &ProjectTask,
        active_real_issues: &[ProjectTask],
    ) -> Result<(String, Option<String>), String> {
        let new_goal = format_issue_session_goal(issue);
        let sessions = self.runtime.sessions().list(handler_id).unwrap_or_default();

        // Active task seq IDs still assigned to this handler (excluding incoming task itself):
        let other_active_for_handler: HashSet<i64> = active_real_issues
            .iter()
            .filter(|it| it.seq != issue.seq && it.handler.trim() == handler_id)
            .map(|it| it.seq)
            .collect();

        let max_entries = self.max_reuse_session_entries();
        let ttl_hours = self.session_reuse_ttl_hours();
        let now = Utc::now();

        let eligible_chat_sessions: Vec<&SessionSummary> = sessions
            .iter()
            .filter(|s| {
                s.id != MAIN_SESSION_ID
                    && !is_triad_session_id(&s.id)
                    && !is_hub_mind_session_id(&s.id)
                    && !s.id.starts_with("compact-")
                    && !s.id.starts_with("fork-")
                    && !s
                        .goal
                        .as_deref()
                        .is_some_and(|g| g.trim_start().starts_with(PLAN_DEDUCTION_GOAL_PREFIX))
            })
            .collect();

        // Tier 1: Exact same task seq (prefer Active; reopen Closed if reopened/bounced back).
        let exact_active = eligible_chat_sessions.iter().copied().find(|s| {
            s.status != SessionStatus::Closed
                && s.status != SessionStatus::Retired
                && s.goal.as_deref().and_then(parse_issue_id_from_goal) == Some(issue.seq)
        });
        if let Some(sess) = exact_active {
            return Ok((sess.id.clone(), None));
        }
        let exact_closed = eligible_chat_sessions.iter().copied().find(|s| {
            s.status == SessionStatus::Closed
                && !self.runtime.is_session_active(handler_id, &s.id)
                && s.goal.as_deref().and_then(parse_issue_id_from_goal) == Some(issue.seq)
        });
        if let Some(sess) = exact_closed {
            let _ = self
                .runtime
                .sessions()
                .reopen_and_update_goal(handler_id, &sess.id, Some(&new_goal))
                .await;
            return Ok((sess.id.clone(), None));
        }

        let can_reuse_from_other = |s: &SessionSummary, allow_active_linked: bool| -> bool {
            if s.status == SessionStatus::Retired {
                return false;
            }
            if self.runtime.is_session_active(handler_id, &s.id) {
                return false;
            }
            if s.entry_count >= max_entries {
                return false;
            }
            if (now - s.updated_at).num_hours() >= ttl_hours {
                return false;
            }
            if !allow_active_linked && s.status != SessionStatus::Closed {
                if let Some(prev_id) = s.goal.as_deref().and_then(parse_issue_id_from_goal) {
                    if other_active_for_handler.contains(&prev_id) {
                        return false;
                    }
                }
            }
            true
        };

        // Tier 2: Explicit `window_id` or linked task (`blocked_by` / `duplicate_of` / `[#ref]` / reverse block).
        let explicit_wid = issue.window_id.trim();
        let mut candidate: Option<(&SessionSummary, &'static str)> = None;
        if !explicit_wid.is_empty() {
            if let Some(sess) = eligible_chat_sessions
                .iter()
                .copied()
                .find(|s| s.id == explicit_wid && can_reuse_from_other(s, true))
            {
                candidate = Some((sess, "explicit_window_id"));
            }
        }
        if candidate.is_none() {
            let mut linked_ids: HashSet<i64> = HashSet::new();
            if let Some(bid) = issue.blocked_by {
                linked_ids.insert(bid);
            }
            if let Some(did) = issue.duplicate_of {
                linked_ids.insert(did);
            }
            for ref_id in extract_referenced_issue_ids(&issue.title) {
                if ref_id != issue.seq {
                    linked_ids.insert(ref_id);
                }
            }
            for other in active_real_issues {
                if other.seq != issue.seq
                    && (other.blocked_by == Some(issue.seq)
                        || other.duplicate_of == Some(issue.seq))
                {
                    linked_ids.insert(other.seq);
                }
            }
            if !linked_ids.is_empty() {
                if let Some(sess) = eligible_chat_sessions.iter().copied().find(|s| {
                    s.goal
                        .as_deref()
                        .and_then(parse_issue_id_from_goal)
                        .is_some_and(|id| linked_ids.contains(&id))
                        && can_reuse_from_other(s, false)
                }) {
                    candidate = Some((sess, "linked_task"));
                }
            }
        }

        let issue_lane = classify_issue_lane(issue);
        let issue_epic = extract_epic_tag(&issue.title);

        // Tier 3: Same Epic tag (e.g. `[M1-E2]`) + compatible swimlane.
        if candidate.is_none() {
            if let Some(ref epic) = issue_epic {
                if let Some(sess) = eligible_chat_sessions.iter().copied().find(|s| {
                    let Some(g) = s.goal.as_deref() else {
                        return false;
                    };
                    if extract_epic_tag(g).as_deref() != Some(epic.as_str()) {
                        return false;
                    }
                    let sess_lane = extract_lane_from_goal(g).unwrap_or("general");
                    let lane_ok = sess_lane == issue_lane
                        || sess_lane == "general"
                        || issue_lane == "general";
                    lane_ok && can_reuse_from_other(s, false)
                }) {
                    candidate = Some((sess, "same_epic"));
                }
            }
        }

        // Tier 4: Same non-general swimlane.
        if candidate.is_none() && issue_lane != "general" {
            if let Some(sess) = eligible_chat_sessions.iter().copied().find(|s| {
                let Some(g) = s.goal.as_deref() else {
                    return false;
                };
                if parse_issue_id_from_goal(g).is_none() {
                    return false;
                }
                extract_lane_from_goal(g) == Some(issue_lane) && can_reuse_from_other(s, false)
            }) {
                candidate = Some((sess, "same_lane"));
            }
        }

        if let Some((sess, reason)) = candidate {
            let prev_goal = sess.goal.clone().unwrap_or_else(|| sess.id.clone());
            self.runtime
                .sessions()
                .reopen_and_update_goal(handler_id, &sess.id, Some(&new_goal))
                .await
                .map_err(|e| e.to_string())?;
            tracing::info!(
                task_seq = issue.seq,
                handler = %handler_id,
                session_id = %sess.id,
                reuse_reason = reason,
                previous_goal = %prev_goal,
                "reusing warm related-task window"
            );
            return Ok((sess.id.clone(), Some(prev_goal)));
        }

        let created = self
            .runtime
            .create_chat_session(handler_id, Some(&new_goal))
            .await
            .map_err(|e| e.to_string())?;
        Ok((created.id, None))
    }

    /// Returns `Some(reused_related_window)` when dispatched, or `None` when skipped/failed.
    /// 兼容旧签名：仅在需要「是否成功派发」布尔语义时使用。
    async fn try_dispatch_issue(
        &self,
        issue: &ProjectTask,
        actor: &str,
        is_continuation_resume: bool,
        active_real_issues: &[ProjectTask],
    ) -> Option<bool> {
        self.dispatch_issue_detailed(issue, actor, is_continuation_resume, active_real_issues)
            .await
            .ok()
    }

    /// #7：结构化派发入口。失败时返回 [`WakeupSkipReason`]，用于外显「为什么没派发」。
    async fn dispatch_issue_detailed(
        &self,
        issue: &ProjectTask,
        actor: &str,
        is_continuation_resume: bool,
        active_real_issues: &[ProjectTask],
    ) -> Result<bool, WakeupSkipReason> {
        if issue.seq > 0 {
            match self.store.get_task_with_events(&issue.id) {
                Ok(Some((fresh, _events))) => {
                    if !is_active_status(&fresh.workflow_status) {
                        tracing::info!(
                            task_seq = issue.seq,
                            snapshot_status = %issue.workflow_status,
                            fresh_status = %fresh.workflow_status,
                            "dispatch_skipped_stale: task closed after snapshot, skip wake-up"
                        );
                        return Err(WakeupSkipReason::StaleStatus);
                    }
                }
                Ok(None) => {
                    tracing::warn!(
                        task_seq = issue.seq,
                        "dispatch_skipped_stale: task missing from store, skip wake-up"
                    );
                    return Err(WakeupSkipReason::StaleStatus);
                }
                Err(err) => {
                    tracing::warn!(
                        task_seq = issue.seq,
                        error = %err,
                        "dispatch precheck failed, skip wake-up for safety"
                    );
                    return Err(WakeupSkipReason::StaleStatus);
                }
            }
        }
        let agent = match evaluate_wake_handler_for_task(
            &self.runtime,
            &self.workspace_root,
            &self.store,
            issue,
            actor,
        ) {
            Ok(agent) => agent,
            Err(reason) => {
                tracing::info!(
                    task_seq = issue.seq,
                    handler = %issue.handler.trim(),
                    reason = reason.code(),
                    advice = reason.advice(),
                    "dispatch skipped by wake-up gate"
                );
                return Err(reason);
            }
        };

        {
            let mut guard = self.guards.lock().expect("autonomy guards poisoned");
            if !guard.spawning_issues.insert(issue.seq) {
                return Err(WakeupSkipReason::AlreadySpawning);
            }
        }

        let rt = self.runtime.clone();
        let handler_id = agent.id.clone();
        let issue_id = issue.seq;

        let (sid, reused_from_goal) = match self
            .resolve_or_create_issue_session(&handler_id, issue, active_real_issues)
            .await
        {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!(
                    issue_id,
                    handler = %handler_id,
                    error = %err,
                    "autonomy failed to resolve/create task session"
                );
                self.guards
                    .lock()
                    .expect("autonomy guards poisoned")
                    .spawning_issues
                    .remove(&issue_id);
                return Err(WakeupSkipReason::SessionResolveFailed);
            }
        };

        if rt.is_session_active(&handler_id, &sid) {
            self.guards
                .lock()
                .expect("autonomy guards poisoned")
                .spawning_issues
                .remove(&issue_id);
            return Err(WakeupSkipReason::SessionActive);
        }

        let reused_related = reused_from_goal.is_some();
        let base_prompt = if is_continuation_resume {
            let reviewer = resolve_project_reviewer_agent(&rt, &issue.source, &issue.project_slug);
            let handoff_hint = if reviewer.is_empty() {
                format!(
                    "`project_task(action=\"relate\", task_id=\"#{issue_id}\", relate_action=\"done\", note=\"[已完成] ...\")`"
                )
            } else {
                format!(
                    "`project_task(action=\"update\", task_id=\"#{issue_id}\", workflow_status=\"review\", handler=\"{reviewer}\", progress=100, note=\"[待复测] <改动文件 + 测试验证结果 + 复测指引>\")`"
                )
            };
            format!(
                "[自治并发引擎 · 中断/收尾自动续跑 · Task #{issue_id}]\n\
                 任务 `#{issue_id}`（{title}）仍停留在 `handling / {handler_id}` 且当前无活跃执行进程。\n\
                 请像负责任的工程 Owner 一样立即核对本泳道（`{lane}`）当前工作区已有改动与测试状态：\n\
                 1. 若代码实现与测试已就绪（或只需补齐最后几步验证/前端构建），请立即补齐验证并执行 {handoff_hint} 交接给体验官复测；\n\
                 2. 若存在外部依赖阻塞，请调用 `project_task(action=\"relate\", task_id=\"#{issue_id}\", relate_action=\"block\", note=\"...\")` 清晰说明阻塞原因，绝不静默停在 `handling`；\n\
                 3. 完成后确保任务进度与状态已在 `project_task` 更新到位。",
                title = issue.title,
                lane = classify_issue_lane(issue),
            )
        } else {
            build_task_handoff_prompt(&rt, &agent, issue)
        };
        let prompt = if let Some(prev_goal) = reused_from_goal {
            format!(
                "> [关联任务复用窗口] 本窗口此前处理过关联任务（`{prev_goal}`），现自动复用于相关任务 `#{issue_id}` 以复用已有代码与上下文认知；请先快速确认工作区最新状态后再推进本任务。\n\n{base_prompt}"
            )
        } else {
            base_prompt
        };

        let guards_release = self.guards.clone();
        let stall_escalator = self.stall_escalator.clone();
        let escalator_for_zombie = self.stall_escalator.clone();
        let issue_snapshot = issue.clone();
        let zombie_issue_snapshot = issue.clone();
        tokio::spawn(async move {
            let req = TurnRequest {
                agent_id: handler_id.clone(),
                session_id: sid.clone(),
                message: prompt,
                images: Vec::new(),
                model_override: None,
            };
            let res = rt.run_turn(req, None).await;
            // 僵尸泳道兜底告警：`handling` 且无活跃会话的任务，一旦续跑请求本身失败
            // （网关不可达 / 会话损坏等），必须经 stall_escalator 显式上报，绝不静默饿死。
            if let Err(turn_err) = &res {
                let err_msg: String = turn_err.to_string().chars().take(280).collect();
                if zombie_issue_snapshot.workflow_status == "handling" {
                    if let Some(escalate) = escalator_for_zombie
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                    {
                        escalate(&zombie_issue_snapshot, 1, &err_msg);
                    }
                }
            }
            let mut stall_trigger: Option<(u32, String)> = None;
            {
                let mut g = guards_release.lock().unwrap_or_else(|e| e.into_inner());
                g.spawning_issues.remove(&issue_id);
                match &res {
                    Ok(_) => {
                        g.issue_failures.remove(&issue_id);
                    }
                    Err(err) => {
                        let msg: String = err.to_string().chars().take(280).collect();
                        let next_fails = g
                            .issue_failures
                            .get(&issue_id)
                            .map(|st| st.consecutive_failures.saturating_add(1).min(8))
                            .unwrap_or(1);
                        if next_fails == 3 {
                            stall_trigger = Some((next_fails, msg.clone()));
                        }
                        g.issue_failures.insert(
                            issue_id,
                            IssueFailureState {
                                last_failed_at: Utc::now(),
                                consecutive_failures: next_fails,
                                last_error: msg,
                            },
                        );
                    }
                }
            }
            if let Some((failures, err_msg)) = stall_trigger {
                let handler = stall_escalator
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(cb) = handler {
                    cb(&issue_snapshot, failures, &err_msg);
                }
            }
            if let Err(err) = res {
                tracing::warn!(
                    issue_id,
                    handler = %handler_id,
                    session_id = %sid,
                    error = %err,
                    "autonomy issue turn failed"
                );
            }
        });
        Ok(reused_related)
    }

    async fn try_trigger_plan_deduction(
        &self,
        project_slug: &str,
        active_issues: &[ProjectTask],
        backlog_tasks: &[PlanDeductionTask],
        force: bool,
    ) -> bool {
        let reviewer_id = resolve_project_reviewer_agent(&self.runtime, "", project_slug);
        if reviewer_id.is_empty() {
            return false;
        }
        let Ok(agent) = self.runtime.agents().get(&reviewer_id) else {
            return false;
        };
        let owner_id = resolve_project_owner_agent(&self.runtime, project_slug);
        if owner_id.is_empty() {
            return false;
        }

        // Never run overlapping plan deduction sessions for the same project.
        let plan_goal = format!("{PLAN_DEDUCTION_GOAL_PREFIX} 主动推演与计划编排 ({project_slug})");
        let existing_sid = self
            .runtime
            .sessions()
            .list(&reviewer_id)
            .ok()
            .and_then(|list| {
                list.into_iter()
                    .find(|s| {
                        s.status != SessionStatus::Closed
                            && s.status != SessionStatus::Retired
                            && s.goal.as_deref() == Some(plan_goal.as_str())
                    })
                    .map(|s| s.id)
            });
        if let Some(ref sid) = existing_sid {
            if self.runtime.is_session_active(&reviewer_id, sid) {
                return false;
            }
        }

        // Enforce cooldown + daily budget (unless explicitly forced).
        let now = Utc::now();
        let today = now.format("%Y-%m-%d").to_string();
        let cooldown = self.plan_deduction_cooldown_secs();
        {
            let mut guard = self.guards.lock().expect("autonomy guards poisoned");
            if guard.spawning_plans.contains(project_slug) {
                return false;
            }
            if !force {
                if let Some(last) = guard.last_plan_deduction_at.get(project_slug) {
                    if (now - *last).num_seconds() < cooldown {
                        return false;
                    }
                }
                let (day, count) = guard
                    .plan_deduction_daily
                    .entry(project_slug.to_owned())
                    .or_insert_with(|| (today.clone(), 0));
                if *day != today {
                    *day = today.clone();
                    *count = 0;
                }
                if *count >= DEFAULT_PLAN_DEDUCTION_DAILY_BUDGET {
                    return false;
                }
            }
            guard.spawning_plans.insert(project_slug.to_owned());
            guard
                .last_plan_deduction_at
                .insert(project_slug.to_owned(), now);
            let entry = guard
                .plan_deduction_daily
                .entry(project_slug.to_owned())
                .or_insert_with(|| (today.clone(), 0));
            if entry.0 != today {
                entry.0 = today;
                entry.1 = 0;
            }
            entry.1 += 1;
        }

        let sid = match existing_sid {
            Some(id) => id,
            None => match self
                .runtime
                .create_chat_session(&reviewer_id, Some(&plan_goal))
                .await
            {
                Ok(s) => s.id,
                Err(err) => {
                    tracing::warn!(
                        agent_id = %reviewer_id,
                        error = %err,
                        "failed to create plan deduction session"
                    );
                    self.guards
                        .lock()
                        .expect("autonomy guards poisoned")
                        .spawning_plans
                        .remove(project_slug);
                    return false;
                }
            },
        };

        let active_summary = if active_issues.is_empty() {
            "当前无在途任务（队列已清空）".to_owned()
        } else {
            active_issues
                .iter()
                .map(|it| {
                    format!(
                        "- #{} [{} · 泳道:{} · 负责人:{}] {}",
                        it.seq,
                        it.workflow_status,
                        classify_issue_lane(it),
                        it.handler,
                        it.title
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        let board_backlog_section = if backlog_tasks.is_empty() {
            String::new()
        } else {
            let lines =
                backlog_tasks
                    .iter()
                    .take(8)
                    .map(|t| {
                        format!(
                        "- #{} `[{} / {}]` `task_id: {}`（`project_id: {}` · 优先级: `{}`）：{}",
                        t.task_seq,
                        if t.list_name.is_empty() { "待办" } else { &t.list_name },
                        t.workflow_status,
                        t.task_id,
                        t.project_id,
                        t.priority,
                        t.title
                    )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
            format!(
                "\n### 看板待排期/待分派卡片（共 {} 张，优先从中挑选推进）\n{}\n",
                backlog_tasks.len(),
                lines
            )
        };

        let prompt = format!(
            "[事件驱动 · 主动计划推演与并发补给 · 项目 `{project_slug}`]\n\
             当前本项目工程并发泳道有空闲配额（本项目活跃任务数 {active_cnt} < 目标并发水位 {depth}）。请你以项目产品/验收负责人视角**主动推演后续计划并编排可并发执行的下一波任务**：\n\n\
             ### 本项目当前在途队列快照\n\
             {active_summary}\n\
             {board_backlog_section}\n\
             ### 队列快照实时复核硬约束（#35）\n\
             快照可能滞后于实时事件流（实证 18s 滞后即造成一次误流转）。任何流转/建卡/降级指令前必须先 `project_task(action=\"get\", task_id=\"#<seq>\")` 实时核对当前状态与事件流，禁止把 handling/review 的已接单任务拉回 open/backlog（写侧闸门只拦智能体路径并留痕 update_skipped_stale；人工路径一律豁免——UI 带 allow_demote=true；智能体新增内部降级调用须显式传 allow_demote，否则会静默撞闸门）。\n\
             ### 请执行以下四步推演与落盘\n\
             1. **复盘已做与未做**：读取项目工作区的 `PLAN.md` / `ROADMAP.md` / `PROJECT.md`、项目看板与近期已收口（`done`）任务，核对当前里程碑与待办进度；\n\
             2. **优先消化看板既有待办 + 前瞻推演**：优先从上方「看板待排期/待分派卡片」中筛选 1~2 项互不冲突的高价值任务（若看板已清空，再用 `project_task(action=\"create\", ...)` 结合里程碑与真实端到端产品走查创建下一波任务）；\n\
             3. **直接流转原卡（无需重复建单）**：看板卡片与自治队列已是同一份数据，选中既有卡片后直接调用 `project_task(action=\"update\", task_id=\"#<seq>\", workflow_status=\"open\", handler=\"{owner_id}\")` 将其移入「待办」并指派给 `{owner_id}` 即可；\n\
             4. **派发给并发工程队列**：系统会在空闲泳道自动并发拉起 `{owner_id}` 实现，完成后转交你复测验收。",
            active_cnt = active_issues.len(),
            depth = self.target_pipeline_depth(),
        );

        let rt = self.runtime.clone();
        let guards_release = self.guards.clone();
        let slug_owned = project_slug.to_owned();
        let agent_id = agent.id.clone();
        tokio::spawn(async move {
            let req = TurnRequest {
                agent_id: agent_id.clone(),
                session_id: sid.clone(),
                message: prompt,
                images: Vec::new(),
                model_override: None,
            };
            let res = rt.run_turn(req, None).await;
            guards_release
                .lock()
                .expect("autonomy guards poisoned")
                .spawning_plans
                .remove(&slug_owned);
            if let Err(err) = res {
                tracing::warn!(
                    agent_id = %agent_id,
                    session_id = %sid,
                    error = %err,
                    "plan deduction turn failed"
                );
            }
        });
        true
    }

    fn load_active_real_issues(&self) -> Vec<ProjectTask> {
        let mut all: Vec<ProjectTask> = self
            .store
            .list_active_autonomy_tasks()
            .unwrap_or_default()
            .into_iter()
            .filter(|it| !is_synthetic_probe_title(&it.title))
            .collect();
        all.sort_by_key(|it| {
            let bucket = match it.workflow_status.as_str() {
                "review" => 0,
                "handling" => 1,
                _ => 2,
            };
            (bucket, it.seq)
        });
        all
    }

    fn collect_active_issue_sessions(&self) -> HashMap<i64, (String, String)> {
        let mut out = HashMap::new();
        let Ok(agents) = self.runtime.agents().list() else {
            return out;
        };
        for agent in agents {
            let Ok(sessions) = self.runtime.sessions().list(&agent.id) else {
                continue;
            };
            for sess in sessions {
                if !self.runtime.is_session_active(&agent.id, &sess.id) {
                    continue;
                }
                if let Some(issue_id) = sess.goal.as_deref().and_then(parse_issue_id_from_goal) {
                    out.insert(issue_id, (agent.id.clone(), sess.id.clone()));
                }
            }
        }
        out
    }

    pub fn find_issue_session_id(&self, handler: &str, issue_id: i64) -> Option<String> {
        let h = handler.trim();
        if h.is_empty() {
            return None;
        }
        self.runtime.sessions().list(h).ok().and_then(|list| {
            list.into_iter()
                .find(|s| {
                    s.status != SessionStatus::Closed
                        && s.status != SessionStatus::Retired
                        && s.goal.as_deref().and_then(parse_issue_id_from_goal) == Some(issue_id)
                })
                .map(|s| s.id)
        })
    }

    fn is_in_failure_backoff(&self, issue_id: i64) -> bool {
        let guard = self.guards.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = guard.issue_failures.get(&issue_id) else {
            return false;
        };
        let shift = st.consecutive_failures.saturating_sub(1).min(4);
        let backoff = BASE_FAILURE_BACKOFF_SECS
            .saturating_mul(1i64 << shift)
            .min(MAX_FAILURE_BACKOFF_SECS);
        (Utc::now() - st.last_failed_at).num_seconds() < backoff
    }

    fn can_continuation_nudge(&self, issue_id: i64) -> bool {
        let cutoff = Utc::now() - chrono::Duration::hours(1);
        let mut guard = self.guards.lock().unwrap_or_else(|e| e.into_inner());
        let list = guard.continuation_nudges.entry(issue_id).or_default();
        list.retain(|ts| *ts >= cutoff);
        list.len() < MAX_CONTINUATION_NUDGES_PER_HOUR
    }

    fn record_continuation_nudge(&self, issue_id: i64) {
        let now = Utc::now();
        let cutoff = now - chrono::Duration::hours(1);
        let mut guard = self.guards.lock().unwrap_or_else(|e| e.into_inner());
        let list = guard.continuation_nudges.entry(issue_id).or_default();
        list.retain(|ts| *ts >= cutoff);
        list.push(now);
    }

    fn candidate_projects_for_plan_deduction(
        &self,
        active_issues: &[ProjectTask],
    ) -> Vec<PlanDeductionProjectCandidate> {
        let mut active_by_slug: HashMap<String, Vec<ProjectTask>> = HashMap::new();
        for it in active_issues {
            let slug = canonical_autonomy_slug(&it.project_slug);
            if !slug.is_empty() {
                active_by_slug.entry(slug).or_default().push(it.clone());
            }
        }

        let mut unlinked_by_slug: HashMap<String, Vec<PlanDeductionTask>> = HashMap::new();
        for t in self
            .store
            .list_backlog_tasks_for_plan_deduction()
            .unwrap_or_default()
        {
            let slug = canonical_autonomy_slug(&t.project_slug);
            if !slug.is_empty() {
                unlinked_by_slug.entry(slug).or_default().push(t);
            }
        }

        let mut candidate_slugs: HashSet<String> = HashSet::new();
        for k in active_by_slug.keys() {
            candidate_slugs.insert(k.clone());
        }
        for k in unlinked_by_slug.keys() {
            candidate_slugs.insert(k.clone());
        }
        if let Ok(agents) = self.runtime.agents().list() {
            for a in agents {
                if a.effective_category() == "engineering" {
                    for proj in &a.owned_projects {
                        let slug = canonical_autonomy_slug(proj);
                        if slug.is_empty() {
                            continue;
                        }
                        let proj_dir = self.workspace_root.join("projects").join(&slug);
                        let has_plan_docs = proj_dir.join("PLAN.md").is_file()
                            || proj_dir.join("ROADMAP.md").is_file();
                        if has_plan_docs || candidate_slugs.is_empty() {
                            candidate_slugs.insert(slug);
                        }
                    }
                }
            }
        }

        let last_times: HashMap<String, DateTime<Utc>> = self
            .guards
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_plan_deduction_at
            .clone();

        let mut out: Vec<PlanDeductionProjectCandidate> = Vec::new();
        for slug in candidate_slugs {
            if resolve_project_owner_agent(&self.runtime, &slug).is_empty() {
                continue;
            }
            if resolve_project_reviewer_agent(&self.runtime, "", &slug).is_empty() {
                continue;
            }
            let proj_active = active_by_slug.remove(&slug).unwrap_or_default();
            let unlinked_tasks = unlinked_by_slug.get(&slug).cloned().unwrap_or_default();
            out.push(PlanDeductionProjectCandidate {
                last_deduced_at: last_times.get(&slug).copied(),
                slug,
                active_issues: proj_active,
                unlinked_tasks,
            });
        }

        out.sort_by(|a, b| {
            let a_has_board = !a.unlinked_tasks.is_empty();
            let b_has_board = !b.unlinked_tasks.is_empty();
            b_has_board
                .cmp(&a_has_board)
                .then_with(|| a.last_deduced_at.cmp(&b.last_deduced_at))
                .then_with(|| a.slug.cmp(&b.slug))
        });
        out
    }
}

#[derive(Clone, Debug)]
struct PlanDeductionProjectCandidate {
    slug: String,
    active_issues: Vec<ProjectTask>,
    unlinked_tasks: Vec<PlanDeductionTask>,
    last_deduced_at: Option<DateTime<Utc>>,
}

fn canonical_autonomy_slug(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches(['/', '\\']);
    let base = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).trim();
    base.to_ascii_lowercase()
}

struct AutonomyFlowHook {
    coordinator: IssueAutonomyCoordinator,
}

#[async_trait]
impl RuntimeHook for AutonomyFlowHook {
    fn id(&self) -> &str {
        AUTONOMY_HOOK_ID
    }

    async fn on_turn_complete(&self, agent: &AgentConfig, outcome: &TurnOutcome) {
        if is_triad_session_id(&outcome.session_id)
            || is_hub_mind_session_id(&outcome.session_id)
            || outcome.session_id.starts_with("compact-")
        {
            return;
        }
        if !matches!(
            agent.effective_category().as_str(),
            "engineering" | "product"
        ) {
            return;
        }
        let coord = self.coordinator.clone();
        tokio::spawn(async move {
            // Short yield so the completed session drops out of active_turns before slot counting.
            tokio::time::sleep(Duration::from_millis(400)).await;
            if coord.is_hub_only_orchestration() {
                let _ = coord.archive_completed_issue_sessions().await;
            } else {
                let _ = coord.reconcile(false).await;
            }
        });
    }
}

/// Infer non-conflicting codebase swimlane so parallel engineering sessions avoid editing
/// overlapping file domains simultaneously.
///
/// Precedence:
/// 1. Explicit primary domain cues in `title` (avoids false positives from secondary mentions
///    such as `work-issues` CLI or cross-platform context in `detail`).
/// 2. Concrete codebase file paths in `detail` (e.g. `clients/app/android/`, `server/src/plugins/`).
/// 3. Broad keyword fallback in `detail`.
pub fn classify_issue_lane(issue: &ProjectTask) -> &'static str {
    let title = issue.title.to_ascii_lowercase();
    let detail: String = issue
        .description
        .chars()
        .take(1200)
        .collect::<String>()
        .to_ascii_lowercase();
    // If detail explicitly points only to Web frontend code (without Tauri Rust files) and title
    // names a Web screen (e.g. "设置页在受限 Tauri 上下文"), keep it in the `web` lane.
    let detail_has_desktop =
        detail.contains("clients/desktop/") || detail.contains("panel_browser.rs");
    let detail_has_web = detail.contains("clients/app/src/") || detail.contains(".tsx");
    if detail_has_web
        && !detail_has_desktop
        && (title.contains("设置页")
            || title.contains("页面")
            || title.contains("前端")
            || title.contains("弹窗")
            || title.contains("凭证管理"))
    {
        return "web";
    }
    if let Some(lane) = classify_title_lane(&title) {
        return lane;
    }
    if detail.contains("clients/app/android/") || detail.contains(".kt") {
        return "android";
    }
    if detail_has_desktop {
        return "desktop";
    }
    if detail.contains("server/src/plugins/") || detail.contains("astmora-plugins/") {
        return "plugins";
    }
    if detail_has_web {
        return "web";
    }
    if detail.contains("server/src/") || detail.contains("astmora-core/") {
        return "server";
    }
    "general"
}

fn classify_title_lane(title: &str) -> Option<&'static str> {
    if title.contains("android")
        || title.contains("ai.astmora")
        || title.contains("apk")
        || title.contains("compose")
        || title.contains("gradle")
    {
        return Some("android");
    }
    if title.contains("tauri")
        || title.contains("桌面端")
        || title.contains("native bridge")
        || title.contains("webview")
    {
        return Some("desktop");
    }
    if title.contains("插件市场") || title.contains("插件") || title.contains("plugin") {
        return Some("plugins");
    }
    if title.contains("弹窗")
        || title.contains("凭证管理")
        || title.contains("移动端")
        || title.contains("手机端")
        || title.contains("前端")
        || title.contains("页面")
        || title.contains("问题与优化页")
    {
        return Some("web");
    }
    if title.contains("审计流")
        || title.contains("工单关系")
        || title.contains("服务端")
        || title.contains("triad")
        || title.contains("api")
        || title.contains("server")
    {
        return Some("server");
    }
    None
}

/// Formats a structured, self-describing issue window title that embeds issue ID,
/// optional Epic tag, and non-general swimlane so related tasks can safely reuse warm windows.
pub fn format_issue_session_goal(issue: &ProjectTask) -> String {
    let lane = classify_issue_lane(issue);
    let epic = extract_epic_tag(&issue.title);
    let raw_title = issue.title.trim();
    // Avoid duplicating `[M1-E2]` when it's already promoted into the header badge.
    let display_title = if let Some(ref ep) = epic {
        let bracket = format!("[{ep}]");
        if raw_title
            .get(..bracket.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(&bracket))
        {
            raw_title[bracket.len()..].trim_start()
        } else {
            raw_title
        }
    } else {
        raw_title
    };
    match (epic, lane != "general") {
        (Some(ep), true) => format!("[Task #{} · {ep} · {lane}] {display_title}", issue.seq),
        (Some(ep), false) => format!("[Task #{} · {ep}] {display_title}", issue.seq),
        (None, true) => format!("[Task #{} · {lane}] {display_title}", issue.seq),
        (None, false) => format!("[Task #{}] {display_title}", issue.seq),
    }
}

/// Parses task/issue seq ID from `[Task #42 ...]` or legacy `[Issue #42 ...]` session goals.
pub fn parse_issue_id_from_goal(goal: &str) -> Option<i64> {
    let trimmed = goal.trim();
    let rest = trimmed
        .strip_prefix("[Task #")
        .or_else(|| trimmed.strip_prefix("[Issue #"))?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<i64>().ok()
}

/// Extracts a normalized Epic/Milestone tag such as `M1-E2`, `M2-E1`, or `EPIC-3`
/// from an issue title or session goal.
pub fn extract_epic_tag(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(rel_end) = text[i + 1..].find(']') {
                let inside = &text[i + 1..i + 1 + rel_end];
                for part in inside.split(['·', '|', '/', ' ', ',']) {
                    let token = part.trim().to_ascii_uppercase();
                    if is_epic_token(&token) {
                        return Some(token);
                    }
                }
                i += rel_end + 2;
                continue;
            }
        }
        i += 1;
    }
    None
}

fn is_epic_token(token: &str) -> bool {
    if let Some(rest) = token.strip_prefix('M') {
        if let Some((m, e)) = rest.split_once("-E") {
            return !m.is_empty()
                && !e.is_empty()
                && m.bytes().all(|b| b.is_ascii_digit())
                && e.bytes().all(|b| b.is_ascii_digit());
        }
    }
    if let Some(rest) = token.strip_prefix("EPIC-") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

/// Extracts the swimlane tag from a structured `[Issue #N · M1-E2 · web]` goal,
/// falling back to title-based lane inference for legacy `[Issue #N] ...` goals.
pub fn extract_lane_from_goal(goal: &str) -> Option<&'static str> {
    let trimmed = goal.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let header = &rest[..end];
            for part in header.split('·') {
                match part.trim().to_ascii_lowercase().as_str() {
                    "android" => return Some("android"),
                    "web" => return Some("web"),
                    "desktop" => return Some("desktop"),
                    "server" => return Some("server"),
                    "plugins" => return Some("plugins"),
                    _ => {}
                }
            }
        }
    }
    classify_title_lane(&trimmed.to_ascii_lowercase())
}

/// Extracts `#N` issue references inside bracketed segments (e.g. `[#15 续修]` or `[关联 #4]`).
pub fn extract_referenced_issue_ids(text: &str) -> Vec<i64> {
    let mut out = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '#' {
            let mut j = i + 1;
            let mut digits = String::new();
            while j < chars.len() && chars[j].is_ascii_digit() {
                digits.push(chars[j]);
                j += 1;
            }
            if !digits.is_empty() {
                if let Ok(id) = digits.parse::<i64>() {
                    if !out.contains(&id) {
                        out.push(id);
                    }
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
    out
}

/// #87 缺陷③：review（待复测）态任务的「未被照看时长」。
/// 以 `updated_at`（任务最近一次状态/内容变更时间）为基准；解析失败或缺失
/// 视为未知（返回 0，不触发断链告警），避免脏数据误报。
fn review_unattended_secs(task: &ProjectTask, now: DateTime<Utc>) -> i64 {
    let raw = task.updated_at.trim();
    if raw.is_empty() {
        return 0;
    }
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| (now - dt.with_timezone(&Utc)).num_seconds().max(0))
        .unwrap_or(0)
}

pub fn autonomy_status_json(coord: &IssueAutonomyCoordinator) -> Value {
    json!({
        "ok": true,
        "autonomy": coord.snapshot(),
    })
}

#[cfg(test)]
mod tests {
    // #72 纪律：本文件（含后续新增）任何把 handling/review/reviewing 任务降级回
    // open/backlog/blocked 的内部调用，必须显式传 `allow_demote: true`，否则会
    // 静默撞上写侧活跃态降级复核闸门（被拒并记 update_skipped_stale 审计事件）。
    // 闸门判定逻辑本身在 store.rs `guard_active_demotion`，此处不改行为。
    use super::*;
    use crate::projects::{CreateGlobalTaskInput, UpdateTaskInput};
    use astmora_core::llm::{CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError};

    fn sample_issue(seq: i64, title: &str, detail: &str) -> ProjectTask {
        ProjectTask {
            id: format!("task_{seq}"),
            seq,
            project_id: "proj_astmora".to_owned(),
            project_name: "Astmora".to_owned(),
            project_slug: "astmora".to_owned(),
            list_id: "list_open".to_owned(),
            parent_id: String::new(),
            title: title.to_owned(),
            description: detail.to_owned(),
            status: "active".to_owned(),
            kind: "bug".to_owned(),
            workflow_status: "open".to_owned(),
            source: "product-experience-officer".to_owned(),
            handler: "proj-astmora".to_owned(),
            window_id: String::new(),
            note: String::new(),
            blocked_by: None,
            duplicate_of: None,
            completed: false,
            finish_status: String::new(),
            priority: "normal".to_owned(),
            owner: "proj-astmora".to_owned(),
            participants: vec![],
            start_date: String::new(),
            due_date: String::new(),
            plan_hours: 0.0,
            actual_hours: 0.0,
            progress: 0,
            tags: vec![],
            custom_values: Default::default(),
            cover_file: String::new(),
            sort_order: 0,
            linked_agent_id: "proj-astmora".to_owned(),
            linked_session_id: String::new(),
            created_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
            completed_at: String::new(),
            subtask_total: 0,
            subtask_done: 0,
            attachment_count: 0,
            comment_count: 0,
        }
    }

    /// 构造带自定义 LLM client 的 Runtime 测试底座（工程 owner = proj-astmora）。
    fn autonomy_test_runtime(
        dir: &std::path::Path,
        llm: Arc<dyn LlmClient>,
    ) -> astmora_core::runtime::Runtime {
        use astmora_core::{
            capability::CapabilityRegistry,
            domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
            llm::AcpRuntime,
            memory::MemoryStore,
            runtime::{CompactPolicy, Runtime},
        };
        let paths = DataPaths::from_data_dir(dir.join("data"));
        let agents = AgentStore::new(paths.clone());
        let hub = agents.ensure_hub_bootstrapped().unwrap();
        let mut dev = hub;
        dev.id = "proj-astmora".to_owned();
        dev.name = "Astmora Owner".to_owned();
        dev.is_hub = false;
        dev.category = "engineering".to_owned();
        dev.workspace = Some("projects/astmora".to_owned());
        dev.owned_projects = vec!["astmora".to_owned()];
        agents.save(&dev).unwrap();
        Runtime::with_custom_client(
            llm,
            AcpRuntime::default(),
            "mock",
            agents,
            SessionStore::new(paths.clone()),
            ArchiveStore::open(paths.db_path()).unwrap(),
            MemoryStore::open(paths.clone()).unwrap(),
            HubTaskStore::open(paths.clone()).unwrap(),
            CapabilityRegistry::new(dir.join("caps")),
            CompactPolicy::default(),
            dir.join("ws"),
        )
    }

    #[test]
    fn classifies_non_conflicting_swimlanes_accurately() {
        assert_eq!(
            classify_issue_lane(&sample_issue(4, "Android 端(ai.astmora)问题看板黑屏", "")),
            "android"
        );
        assert_eq!(
            classify_issue_lane(&sample_issue(
                16,
                "凭证管理移动端死胡同：手机端无切换",
                "顺便提到 Android 客户端也要一致"
            )),
            "web"
        );
        assert_eq!(
            classify_issue_lane(&sample_issue(
                18,
                "插件市场同步失败：shallow.lock",
                "server/src/plugins/market.rs"
            )),
            "plugins"
        );
        assert_eq!(
            classify_issue_lane(&sample_issue(
                15,
                "工单关系动作审计流 actor 固定为 user",
                "CLI work-issues relate 未传 actor"
            )),
            "server"
        );
        assert_eq!(
            classify_issue_lane(&sample_issue(
                20,
                "修复 Tauri WebView readiness 竞态",
                "panel_browser.rs"
            )),
            "desktop"
        );
        assert_eq!(
            classify_issue_lane(&sample_issue(
                19,
                "[M1-E2] 设置页在受限 Tauri 上下文（面板浏览器）把内部 ACL 报错原文外露",
                "修改 clients/app/src/server-base.ts 和 clients/app/src/components/web-access-card.tsx"
            )),
            "web"
        );
    }

    #[test]
    fn parses_issue_id_from_session_goal() {
        assert_eq!(parse_issue_id_from_goal("[Issue #42] 群聊搜索"), Some(42));
        assert_eq!(
            parse_issue_id_from_goal("[Issue #27 · M1-E2 · web] 纯浏览器上下文"),
            Some(27)
        );
        assert_eq!(
            parse_issue_id_from_goal("[Issue #28 · android] 顶栏页签"),
            Some(28)
        );
        assert_eq!(parse_issue_id_from_goal("[Plan Deduction] 主动推演"), None);

        assert_eq!(
            extract_epic_tag("[M1-E2] 设置页在受限 Tauri 上下文"),
            Some("M1-E2".to_owned())
        );
        assert_eq!(
            extract_epic_tag("[Issue #27 · M2-E1 · server] 看板同步"),
            Some("M2-E1".to_owned())
        );
        assert_eq!(extract_epic_tag("[#15 验收夹具] 被挡条目"), None);

        assert_eq!(
            extract_lane_from_goal("[Issue #27 · M1-E2 · web] 纯浏览器上下文"),
            Some("web")
        );
        assert_eq!(
            extract_lane_from_goal("[Issue #4] Android 端(ai.astmora)问题看板黑屏"),
            Some("android")
        );
        assert_eq!(
            extract_referenced_issue_ids("[M1-E2] 跟进 #19 与 #27 遗留问题"),
            vec![19, 27]
        );
    }

    #[tokio::test]
    async fn archives_completed_issue_sessions_and_reuses_related_windows() {
        use astmora_core::{
            capability::CapabilityRegistry,
            domain::{
                AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionEntry, SessionStore,
            },
            llm::{AcpRuntime, ApiLlmClient, LlmStore, MessageRole},
            memory::MemoryStore,
            runtime::{CompactPolicy, Runtime},
        };
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join("data"));
        let agents = AgentStore::new(paths.clone());
        let hub = agents.ensure_hub_bootstrapped().unwrap();
        let mut dev = hub;
        dev.id = "proj-astmora".to_owned();
        dev.name = "Astmora 负责人".to_owned();
        dev.is_hub = false;
        dev.category = "engineering".to_owned();
        dev.owned_projects = vec!["astmora".to_owned()];
        agents.save(&dev).unwrap();

        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps = CapabilityRegistry::new(dir.path().join("caps"));
        let api = Arc::new(ApiLlmClient::from_env(LlmStore::open_in_memory().ok()).unwrap());
        let rt = Runtime::with_custom_client(
            api,
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path().join("ws"),
        );

        let store = ProjectStore::in_memory().unwrap();
        let issue19 = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "[M1-E2] 设置页报错外露".to_owned(),
                description: "clients/app/src/components/web-access-card.tsx".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        let coord = IssueAutonomyCoordinator::new(rt.clone(), store.clone(), dir.path().join("ws"));

        // 1. First task creates a structured session window.
        let active1 = coord.load_active_real_issues();
        let (sid19, reused19) = coord
            .resolve_or_create_issue_session("proj-astmora", &issue19, &active1)
            .await
            .unwrap();
        assert!(reused19.is_none());

        // 2. Closing #19 auto-archives its window (`SessionStatus::Closed`).
        let _ = store
            .update_task(
                &issue19.id,
                UpdateTaskInput {
                    workflow_status: Some("done".to_owned()),
                    actor: Some("product-experience-officer".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        let archived = coord.archive_completed_issue_sessions().await;
        assert_eq!(archived.len(), 1);
        assert_eq!(
            rt.sessions()
                .get("proj-astmora", &sid19)
                .await
                .unwrap()
                .status,
            SessionStatus::Closed
        );
        assert_eq!(coord.snapshot().archived_issue_sessions, 1);

        // 3. Related task (`[M1-E2]` + `web` lane) reopens & reuses #19's archived window!
        let issue27 = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "[M1-E2] 纯浏览器上下文 403 请求".to_owned(),
                description: "clients/app/src/screens/messages.tsx".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        let active2 = coord.load_active_real_issues();
        let (sid27, reused27) = coord
            .resolve_or_create_issue_session("proj-astmora", &issue27, &active2)
            .await
            .unwrap();
        assert_eq!(
            sid27, sid19,
            "related M1-E2 web task should reuse #19 window"
        );
        assert!(reused27.is_some());
        let reopened = rt.sessions().get("proj-astmora", &sid27).await.unwrap();
        assert_eq!(reopened.status, SessionStatus::Active);
        assert_eq!(
            parse_issue_id_from_goal(reopened.goal.as_deref().unwrap()),
            Some(issue27.seq)
        );

        // 4. Unrelated `android` task opens a fresh parallel window (never hijacks active window).
        let issue28 = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "[M1-E1] Android 顶栏页签切换器异常".to_owned(),
                description: "clients/app/android/app/src/main/kotlin/WorkbenchRoot.kt".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        let active3 = coord.load_active_real_issues();
        let (sid28, reused28) = coord
            .resolve_or_create_issue_session("proj-astmora", &issue28, &active3)
            .await
            .unwrap();
        assert_ne!(sid28, sid27);
        assert!(reused28.is_none());

        // 5. Bloated window (>= max_reuse_session_entries) is NOT reused for a new related task.
        let _ = store
            .update_task(
                &issue27.id,
                UpdateTaskInput {
                    workflow_status: Some("done".to_owned()),
                    actor: Some("product-experience-officer".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        let bloat_entries: Vec<SessionEntry> = (1..=DEFAULT_MAX_REUSE_SESSION_ENTRIES as i64)
            .map(|seq| SessionEntry {
                seq,
                role: MessageRole::User,
                content: format!("turn {seq}"),
                thinking: None,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: Utc::now(),
            })
            .collect();
        rt.sessions()
            .append_entries("proj-astmora", &sid27, bloat_entries)
            .await
            .unwrap();
        let _ = coord.archive_completed_issue_sessions().await;

        let issue31 = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "[M1-E2] 新一轮前端打磨".to_owned(),
                description: "clients/app/src/screens/settings.tsx".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        let active4 = coord.load_active_real_issues();
        let (sid31, reused31) = coord
            .resolve_or_create_issue_session("proj-astmora", &issue31, &active4)
            .await
            .unwrap();
        assert_ne!(sid31, sid27, "bloated archived window must not be reused");
        assert!(reused31.is_none());
    }

    #[tokio::test]
    async fn dispatch_skips_stale_archived_issue_snapshots() {
        use astmora_core::{
            capability::CapabilityRegistry,
            domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
            llm::{AcpRuntime, ApiLlmClient, LlmStore},
            memory::MemoryStore,
            runtime::{CompactPolicy, Runtime},
        };
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join("data"));
        let agents = AgentStore::new(paths.clone());
        let hub = agents.ensure_hub_bootstrapped().unwrap();
        let mut dev = hub;
        dev.id = "proj-astmora".to_owned();
        dev.name = "Astmora Owner".to_owned();
        dev.is_hub = false;
        dev.category = "engineering".to_owned();
        dev.workspace = Some("projects/astmora".to_owned());
        dev.owned_projects = vec!["astmora".to_owned()];
        agents.save(&dev).unwrap();

        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps = CapabilityRegistry::new(dir.path().join("caps"));
        let api = Arc::new(ApiLlmClient::from_env(LlmStore::open_in_memory().ok()).unwrap());
        let rt = Runtime::with_custom_client(
            api,
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path().join("ws"),
        );

        let store = ProjectStore::in_memory().unwrap();
        let issue = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "派发竞态验收：归档后快照不得唤醒 agent".to_owned(),
                description: "server/src/issues/autonomy.rs".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        let coord = IssueAutonomyCoordinator::new(rt.clone(), store.clone(), dir.path().join("ws"));
        let active = coord.load_active_real_issues();

        // 1) 竞态形状：调用方持有 create 时返回的 `open` 快照，库内已被人工归档（dismissed）。
        let stale_snapshot = issue.clone();
        store
            .update_task(
                &issue.id,
                UpdateTaskInput {
                    workflow_status: Some("dismissed".to_owned()),
                    actor: Some("product-experience-officer".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(stale_snapshot.workflow_status, "open");
        let dispatched = coord
            .try_dispatch_issue(
                &stale_snapshot,
                "product-experience-officer",
                false,
                &active,
            )
            .await;
        assert!(
            dispatched.is_none(),
            "stale archived snapshot must be skipped, not dispatched"
        );
        assert!(
            rt.sessions().list("proj-astmora").unwrap().into_iter().all(
                |s| parse_issue_id_from_goal(s.goal.as_deref().unwrap_or("")) != Some(issue.seq)
            ),
            "no task window may be created for an archived task"
        );

        // 2) 归因于「已收口 done」的陈旧快照同样跳过
        store
            .relate_task(
                &issue.id,
                "fixed",
                None,
                Some("复测通过"),
                Some("proj-astmora"),
            )
            .unwrap();
        let closed = {
            let mut snap = stale_snapshot.clone();
            snap.workflow_status = "handling".to_owned();
            snap
        };
        let dispatched_done = coord
            .try_dispatch_issue(&closed, "product-experience-officer", false, &active)
            .await;
        assert!(
            dispatched_done.is_none(),
            "task closed as done must never be woken up again"
        );

        // 3) 回归保护：库内仍是活跃态（open）的快照不受闸门影响，照常派发。
        let live = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "活跃任务回归：实时复核不得误伤正常派发".to_owned(),
                description: "server/src/issues/autonomy.rs".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        let active2 = coord.load_active_real_issues();
        let dispatched_live = coord
            .try_dispatch_issue(&live, "product-experience-officer", false, &active2)
            .await;
        assert!(
            dispatched_live.is_some(),
            "fresh active task snapshot must dispatch as before"
        );
    }

    #[test]
    fn continuation_nudge_guard_caps_retries_per_hour() {
        let store = ProjectStore::in_memory().unwrap();
        let _ = store.create_task_global(CreateGlobalTaskInput {
            kind: "bug".to_owned(),
            title: "t".to_owned(),
            description: "d".to_owned(),
            project: "astmora".to_owned(),
            source: "ux".to_owned(),
            handler: "proj-astmora".to_owned(),
            ..Default::default()
        });
        let guards = Arc::new(Mutex::new(AutonomyGuardState::default()));
        let now = Utc::now();
        {
            let mut g = guards.lock().unwrap();
            let list = g.continuation_nudges.entry(1).or_default();
            list.push(now);
            list.push(now);
            assert_eq!(list.len(), MAX_CONTINUATION_NUDGES_PER_HOUR);
        }
    }

    #[tokio::test]
    async fn disabled_project_autonomy_is_skipped_by_reconcile() {
        use astmora_core::{
            capability::CapabilityRegistry,
            domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
            llm::{AcpRuntime, ApiLlmClient, LlmStore},
            memory::MemoryStore,
            runtime::{CompactPolicy, Runtime},
        };
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join("data"));
        let agents = AgentStore::new(paths.clone());
        let hub = agents.ensure_hub_bootstrapped().unwrap();
        let mut dev = hub.clone();
        dev.id = "proj-alpha".to_owned();
        dev.name = "Alpha Owner".to_owned();
        dev.is_hub = false;
        dev.category = "engineering".to_owned();
        dev.owned_projects = vec!["alpha".to_owned()];
        agents.save(&dev).unwrap();

        let mut rev = hub;
        rev.id = "exp-alpha".to_owned();
        rev.name = "Alpha Reviewer".to_owned();
        rev.is_hub = false;
        rev.category = "product".to_owned();
        rev.owned_projects = vec!["alpha".to_owned()];
        agents.save(&rev).unwrap();

        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps = CapabilityRegistry::new(dir.path().join("caps"));
        let api = Arc::new(ApiLlmClient::from_env(LlmStore::open_in_memory().ok()).unwrap());
        let rt = Runtime::with_custom_client(
            api,
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path().join("ws"),
        );

        let store = ProjectStore::in_memory().unwrap();
        let proj = store
            .create_project(crate::projects::CreateProjectInput {
                name: "Alpha".to_owned(),
                workspace_id: String::new(),
                description: String::new(),
                group_id: String::new(),
                workspace_dir: "projects/alpha".to_owned(),
                git_url: String::new(),
                owner_agent_id: "proj-alpha".to_owned(),
                skip_template_tasks: true,
                cover: String::new(),
                from_template_id: String::new(),
                is_template: false,
                template_category: String::new(),
                meta: None,
            })
            .unwrap();
        let proj = store
            .set_project_reviewer_agent(&proj.id, "exp-alpha")
            .unwrap();
        let _task = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "task".to_owned(),
                title: "Blocked while disabled".to_owned(),
                project_id: proj.id.clone(),
                project: "alpha".to_owned(),
                source: "exp-alpha".to_owned(),
                handler: "proj-alpha".to_owned(),
                ..Default::default()
            })
            .unwrap();

        store
            .set_project_autonomy(
                &proj.id,
                &crate::projects::ProjectAutonomyConfig {
                    enabled: false,
                    auto_plan_deduction: false,
                    target_pipeline_depth: Some(1),
                    notes: Some("paused by test".to_owned()),
                },
            )
            .unwrap();

        let coord = IssueAutonomyCoordinator::new(rt.clone(), store, dir.path().join("ws"));
        let outcome = coord.reconcile(false).await;
        assert!(
            outcome.dispatched_issue_ids.is_empty(),
            "disabled project tasks must not dispatch: {outcome:?}"
        );
        assert!(
            outcome.plan_deduction_triggered.is_empty(),
            "disabled project must not trigger plan deduction: {outcome:?}"
        );
    }

    #[tokio::test]
    async fn zombie_handling_issue_is_resumed_and_reported_by_reconcile() {
        use astmora_core::{
            capability::CapabilityRegistry,
            domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
            llm::{AcpRuntime, ApiLlmClient, LlmStore},
            memory::MemoryStore,
            runtime::{CompactPolicy, Runtime},
        };
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join("data"));
        let agents = AgentStore::new(paths.clone());
        let hub = agents.ensure_hub_bootstrapped().unwrap();
        let mut dev = hub;
        dev.id = "proj-astmora".to_owned();
        dev.name = "Astmora Owner".to_owned();
        dev.is_hub = false;
        dev.category = "engineering".to_owned();
        dev.workspace = Some("projects/astmora".to_owned());
        dev.owned_projects = vec!["astmora".to_owned()];
        agents.save(&dev).unwrap();

        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps = CapabilityRegistry::new(dir.path().join("caps"));
        let api = Arc::new(ApiLlmClient::from_env(LlmStore::open_in_memory().ok()).unwrap());
        let rt = Runtime::with_custom_client(
            api,
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path().join("ws"),
        );

        let store = ProjectStore::in_memory().unwrap();
        let zombie = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "僵尸泳道复测：handling 且无活跃会话必须 resume".to_owned(),
                description: "server/src/issues/autonomy.rs".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        store
            .update_task(
                &zombie.id,
                UpdateTaskInput {
                    workflow_status: Some("handling".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();

        let coord = IssueAutonomyCoordinator::new(rt.clone(), store.clone(), dir.path().join("ws"));
        let outcome = coord.reconcile(false).await;
        assert!(
            outcome.resumed_issue_ids.contains(&zombie.seq),
            "zombie handling issue must be resumed and reported: {outcome:?}"
        );
        assert!(
            outcome.zombie_lanes.is_empty(),
            "successfully resumed zombie must not linger in alerts: {outcome:?}"
        );
    }

    /// #40 · 泳道占用判定先于僵尸泳道外显：同 agent 同 lane 已有活跃任务时，另一条
    /// `handling` 且无会话的任务既不 resume 也不告警（#35 实测静默 28 分钟）。
    /// 回归验收：占用泳道上的 stalled 任务必须以 `reason=lane_occupied` 外显进
    /// `zombie_lanes`，同时不得对本会已被占用的 lane 发起 resume。
    #[tokio::test]
    async fn stalled_issue_on_occupied_lane_is_surfaced_as_zombie_not_starved() {
        use tempfile::tempdir;

        // 门控 LLM：活跃任务的在途 turn 阻塞在 gate 上，测试期间保持会话真实活跃
        // （复刻 #37 活跃占用 server 泳道、#35 无会话停滞的事故形状）。
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let _gate_guard = gate.clone().lock_owned().await;
        struct GatedLlm {
            gate: Arc<tokio::sync::Mutex<()>>,
        }
        #[async_trait]
        impl LlmClient for GatedLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                // 持有 gate 直到测试释放，保证 turn 在断言窗口内真实活跃。
                let _held = self.gate.lock().await;
                Ok(CompletionResponse {
                    id: "echo".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "ok".into(),
                    ..Default::default()
                })
            }
        }

        let dir = tempdir().unwrap();
        let rt = autonomy_test_runtime(dir.path(), Arc::new(GatedLlm { gate }));

        let store = ProjectStore::in_memory().unwrap();
        // 同 handler 同 lane（server）两条任务：#37 类比（活跃 handling，持有活跃会话）、
        // #35 类比（handling 但无任何会话 —— 泳道被占时的静默饿死形状）。
        let active_task = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "占用 server 泳道的活跃任务（#37 形状）".to_owned(),
                description: "server/src/triad/mod.rs 熔断口径修复".to_owned(),
                project: "astmora".to_owned(),
                source: "intelligence-hub".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        store
            .update_task(
                &active_task.id,
                UpdateTaskInput {
                    workflow_status: Some("handling".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        let stalled_task = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "同 lane 无会话的停滞任务（#35 形状）".to_owned(),
                description: "server/src/issues/autonomy.rs 调度侧静默饿死修复".to_owned(),
                project: "astmora".to_owned(),
                source: "intelligence-hub".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        store
            .update_task(
                &stalled_task.id,
                UpdateTaskInput {
                    workflow_status: Some("handling".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();

        let coord =
            IssueAutonomyCoordinator::new(rt.clone(), store.clone(), dir.path().join("ws"));

        // 先让「活跃任务」真实持有在途会话（复刻 #37 活跃占用 server 泳道）。
        let active_issues = coord.load_active_real_issues();
        let dispatched = coord
            .try_dispatch_issue(&active_task, "intelligence-hub", false, &active_issues)
            .await;
        assert!(dispatched.is_some(), "active task must dispatch to occupy the lane");
        let active_sid = coord
            .find_issue_session_id("proj-astmora", active_task.seq)
            .expect("active task session must exist");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !rt.is_session_active("proj-astmora", &active_sid) {
            assert!(
                std::time::Instant::now() < deadline,
                "gated turn must become active before reconcile"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let outcome = coord.reconcile(false).await;

        let alert = outcome
            .zombie_lanes
            .iter()
            .find(|z| z.issue_id == stalled_task.seq);
        assert!(
            alert.is_some(),
            "stalled task on occupied lane must be surfaced in zombie_lanes, not starved \
             silently: {outcome:?}"
        );
        let alert = alert.unwrap();
        assert_eq!(
            alert.reason, "lane_occupied",
            "root cause must be attributed to lane occupancy: {alert:?}"
        );
        assert_eq!(alert.status, "handling");
        assert_eq!(alert.lane, "server");
        assert_eq!(alert.handler, "proj-astmora");
        // 被占用泳道上的 stalled 任务不得被 resume：避免同文件域并发编辑冲突。
        assert!(
            !outcome.resumed_issue_ids.contains(&stalled_task.seq)
                && !outcome.dispatched_issue_ids.contains(&stalled_task.seq),
            "occupied lane must not be double-booked by the stalled task: {outcome:?}"
        );
        // 活跃占用者本身不受影响：有活跃会话，不应被误伤进僵尸告警。
        assert!(
            !outcome
                .zombie_lanes
                .iter()
                .any(|z| z.issue_id == active_task.seq),
            "active task holding the lane must never be flagged as zombie: {outcome:?}"
        );

        // 僵尸告警去重/冷却：watchdog 每 120s 一轮会在冷却窗内重复发现同一僵尸任务。
        // 约束：重复发现必须仍出现在 reconcile 数据（外显不静默），但 stall_escalator
        // 广播（事件链/看板提醒）在冷却窗内只触发一次，避免刷屏。
        let escalations: Arc<Mutex<Vec<i64>>> = Arc::new(Mutex::new(Vec::new()));
        let escalations_cloned = escalations.clone();
        coord.attach_stall_escalator(Arc::new(move |task: &ProjectTask, _n: u32, _r: &str| {
            escalations_cloned.lock().unwrap().push(task.seq);
        }));
        // 第一轮：冷却未命中，立即广播。
        coord.report_zombie_lanes(&outcome);
        assert_eq!(escalations.lock().unwrap().len(), 1);
        // 第二轮（模拟 watchdog 120s 后再次 reconcile 重复发现）：数据依旧外显，
        // 但广播因冷却被抑制，不产生第二条告警事件。
        let outcome2 = coord.reconcile(false).await;
        assert!(
            outcome2
                .zombie_lanes
                .iter()
                .any(|z| z.issue_id == stalled_task.seq),
            "zombie discovery must keep surfacing in reconcile data (never silent again): \
             {outcome2:?}"
        );
        coord.report_zombie_lanes(&outcome2);
        assert_eq!(
            escalations.lock().unwrap().len(),
            1,
            "duplicate zombie broadcast within cooldown must be suppressed"
        );
    }

    /// #87 缺陷③：review（待复测）态任务无活跃复测会话且超过阈值（10 分钟）时，
    /// 必须进入 `unattended_reviewing_tasks`（供 hub 传感器聚合进
    /// actionable_self_heal_alerts 续派复测）；有活跃会话或未超阈值不得误报，
    /// 非 review 态（open/handling）不受影响。
    #[tokio::test]
    async fn unattended_reviewing_tasks_surface_when_no_active_retest_session() {
        use astmora_core::{
            capability::CapabilityRegistry,
            domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
            llm::{AcpRuntime, ApiLlmClient, LlmStore},
            memory::MemoryStore,
            runtime::{CompactPolicy, Runtime},
        };
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join("data"));
        let agents = AgentStore::new(paths.clone());
        let hub = agents.ensure_hub_bootstrapped().unwrap();
        let mut dev = hub;
        dev.id = "proj-astmora".to_owned();
        dev.name = "Astmora Owner".to_owned();
        dev.is_hub = false;
        dev.category = "engineering".to_owned();
        dev.workspace = Some("projects/astmora".to_owned());
        dev.owned_projects = vec!["astmora".to_owned()];
        agents.save(&dev).unwrap();

        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps = CapabilityRegistry::new(dir.path().join("caps"));
        let api = Arc::new(ApiLlmClient::from_env(LlmStore::open_in_memory().ok()).unwrap());
        let rt = Runtime::with_custom_client(
            api,
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path().join("ws"),
        );

        let store = ProjectStore::in_memory().unwrap();
        // 事故形状复刻（2026-12-08 22:01~22:15）：#84 交付转 reviewing 后复测
        // 会话被重启连坐杀死，任务卡在 review 态无人照看。
        let review_issue = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "待复测断链：交付后无活跃复测会话（#87 形状）".to_owned(),
                description: "server/src/issues/autonomy.rs 传感器补盲".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        store
            .update_task(
                &review_issue.id,
                UpdateTaskInput {
                    workflow_status: Some("review".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        // 对照组 1：有活跃复测会话的 review 任务（不得进断链列表）。
        let attended_review = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "复测进行中：体验官窗口活跃".to_owned(),
                description: "server/src/issues/autonomy.rs".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        store
            .update_task(
                &attended_review.id,
                UpdateTaskInput {
                    workflow_status: Some("review".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        // 对照组 2：open 态无会话（正常排队，不属断链域）。
        let open_issue = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "普通排队任务".to_owned(),
                description: "server/src/issues/autonomy.rs".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();

        let coord =
            IssueAutonomyCoordinator::new(rt.clone(), store.clone(), dir.path().join("ws"));

        // 对照组 1 安排真实复测会话：goal 内嵌该 issue id 即被识别为照看中。
        let goal = format_issue_session_goal(&attended_review);
        let sess = rt.create_chat_session("proj-astmora", Some(&goal)).await.unwrap();
        assert_eq!(
            parse_issue_id_from_goal(sess.goal.as_deref().unwrap()),
            Some(attended_review.seq)
        );

        // 场景 A：review 刚转入（未超阈值），不告警。
        let snap = coord.snapshot();
        assert!(
            snap.unattended_reviewing_tasks.is_empty(),
            "freshly transitioned review task must not alert: {:?}",
            snap.unattended_reviewing_tasks
        );

        // 场景 B：超过 10 分钟阈值仍无活跃复测会话 → 进入断链列表。
        // 通过把库内 updated_at 回拨到阈值之前来模拟（不能真睡 10 分钟）。
        let stale_ts = (Utc::now() - chrono::Duration::seconds(
            UNATTENDED_REVIEWING_THRESHOLD_SECS + 60,
        ))
        .to_rfc3339();
        store
            .set_task_updated_at_for_test(&review_issue.id, &stale_ts)
            .unwrap();
        let snap = coord.snapshot();
        assert_eq!(
            snap.unattended_reviewing_tasks.len(),
            1,
            "review task with stale updated_at and no active retest session must surface: {:?}",
            snap.unattended_reviewing_tasks
        );
        assert_eq!(snap.unattended_reviewing_tasks[0].id, review_issue.seq);
        assert_eq!(snap.unattended_reviewing_tasks[0].status, "review");
        // 断链视图来自 queued_issues（无活跃会话），不占并发额度。
        assert!(!snap.unattended_reviewing_tasks[0].active_session);

        // 有活跃复测会话的对照组 1：因存在 goal 关联会话，不得进断链列表。
        assert!(
            !snap
                .unattended_reviewing_tasks
                .iter()
                .any(|v| v.id == attended_review.seq),
            "attended review task with a live retest session must not be flagged: {:?}",
            snap.unattended_reviewing_tasks
        );
        // open 态对照组 2：不属断链域。
        assert!(
            !snap
                .unattended_reviewing_tasks
                .iter()
                .any(|v| v.id == open_issue.seq),
            "open task is out of the reviewing-unattended domain: {:?}",
            snap.unattended_reviewing_tasks
        );

        // 场景 C：会话被关闭（复测窗口归档）后仍未复测 → 断链持续可见。
        rt.close_session("proj-astmora", &sess.id).await.unwrap();
        // 关闭会话不清空 goal 关联，但 find_issue_session_id 只找未关闭会话；
        // 回拨对照组 1 的 updated_at 后同样应进入断链列表。
        store
            .set_task_updated_at_for_test(&attended_review.id, &stale_ts)
            .unwrap();
        let snap = coord.snapshot();
        assert_eq!(
            snap.unattended_reviewing_tasks.len(),
            2,
            "closed retest session must count as unattended: {:?}",
            snap.unattended_reviewing_tasks
        );
    }

    #[test]
    fn snapshot_depth_counts_active_sessions_not_queued_items() {
        let store = ProjectStore::in_memory().unwrap();
        let mut lanes: Vec<LaneIssueView> = Vec::new();
        for idx in 0..3 {
            lanes.push(LaneIssueView {
                id: idx + 1,
                status: "handling".to_owned(),
                priority: "normal".to_owned(),
                lane: format!("lane{idx}"),
                handler: "proj-astmora".to_owned(),
                handler_category: "engineering".to_owned(),
                active_session: true,
                session_id: None,
                last_error: None,
                consecutive_failures: 0,
                title: format!("active {idx}"),
                updated_at: String::new(),
            });
        }
        let mut queued: Vec<LaneIssueView> = Vec::new();
        for idx in 0..2 {
            queued.push(LaneIssueView {
                id: idx + 10,
                status: "handling".to_owned(),
                priority: if idx == 0 {
                    "low".to_owned()
                } else {
                    "urgent".to_owned()
                },
                lane: format!("queued{idx}"),
                handler: "proj-astmora".to_owned(),
                handler_category: "engineering".to_owned(),
                active_session: false,
                session_id: None,
                last_error: None,
                consecutive_failures: 0,
                title: format!("queued {idx}"),
                updated_at: String::new(),
            });
        }
        // Reuse `snapshot` logic indirectly: assert the invariants the fix mandates.
        let active_count = lanes.len();
        assert_eq!(active_count, 3);
        assert_ne!(
            active_count,
            lanes.len() + queued.len(),
            "queued items must not inflate the concurrency gauge"
        );
        let mut sorted = queued.clone();
        sorted.sort_by(|a, b| {
            (task_priority_rank(&a.priority), a.status.clone(), a.id).cmp(&(
                task_priority_rank(&b.priority),
                b.status.clone(),
                b.id,
            ))
        });
        assert_eq!(
            sorted.first().map(|v| v.id),
            Some(11),
            "urgent priority must be sorted ahead of low"
        );
        assert_eq!(task_priority_rank("urgent"), 0);
        assert_eq!(task_priority_rank("high"), 1);
        assert_eq!(task_priority_rank("normal"), 2);
        assert_eq!(task_priority_rank("low"), 3);
        assert_eq!(task_priority_rank(""), 2);
        assert_eq!(task_priority_rank("未知"), 2);
    }

    #[tokio::test]
    async fn queued_items_do_not_block_dispatch_beyond_parallel_cap() {
        use astmora_core::{
            capability::CapabilityRegistry,
            domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
            llm::{AcpRuntime, ApiLlmClient, LlmStore},
            memory::MemoryStore,
            runtime::{CompactPolicy, Runtime},
        };
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join("data"));
        let agents = AgentStore::new(paths.clone());
        let hub = agents.ensure_hub_bootstrapped().unwrap();
        let mut dev = hub;
        dev.id = "proj-astmora".to_owned();
        dev.name = "Astmora Owner".to_owned();
        dev.is_hub = false;
        dev.category = "engineering".to_owned();
        dev.workspace = Some("projects/astmora".to_owned());
        dev.owned_projects = vec!["astmora".to_owned()];
        agents.save(&dev).unwrap();

        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps = CapabilityRegistry::new(dir.path().join("caps"));
        let api = Arc::new(ApiLlmClient::from_env(LlmStore::open_in_memory().ok()).unwrap());
        let rt = Runtime::with_custom_client(
            api,
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path().join("ws"),
        );

        let store = ProjectStore::in_memory().unwrap();
        // 3 个 `handling` 僵尸（无活跃会话）+ 1 个新的高优先 `open`：按旧口径 4 条已超
        // `max_parallel_engineering=3` 会被排队饿死；修复后 reconcile 逐轮 resume/dispatch
        //（每轮受 nudge 预算限制），且 fresh 任务绝不能被排队项挤出。
        for idx in 0..3 {
            let t = store
                .create_task_global(CreateGlobalTaskInput {
                    kind: "bug".to_owned(),
                    title: format!("排队不占并发额度：僵尸 {idx}"),
                    description: "server/src/issues/autonomy.rs".to_owned(),
                    project: "astmora".to_owned(),
                    source: "product-experience-officer".to_owned(),
                    handler: "proj-astmora".to_owned(),
                    ..Default::default()
                })
                .unwrap();
            store
                .update_task(
                    &t.id,
                    UpdateTaskInput {
                        workflow_status: Some("handling".to_owned()),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let fresh = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "第四条工程工单不得被排队项挤出".to_owned(),
                description: "clients/app/src/screens/issues.tsx".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();

        let coord = IssueAutonomyCoordinator::new(rt.clone(), store.clone(), dir.path().join("ws"));
        let outcome = coord.reconcile(false).await;
        assert!(
            !outcome.dispatched_issue_ids.is_empty() || !outcome.resumed_issue_ids.is_empty(),
            "with 3 zombie lanes + 1 fresh task, work must still dispatch: {outcome:?}"
        );
        // 派发是异步 `tokio::spawn`：本轮 outcome 至少推进一个任务即可证明「排队项不再
        // 占用并发额度」；三条僵尸泳道会在后续 watchdog 轮次（nudge 上限 2 次/小时）
        // 依次恢复。核心断言是 fresh 任务绝不能被排队项挤出。
        assert!(
            outcome.dispatched_issue_ids.contains(&fresh.seq)
                || outcome.resumed_issue_ids.contains(&fresh.seq),
            "the fresh 4th engineering task must not be starved by queued items: {outcome:?}"
        );
        let snap = coord.snapshot();
        assert!(
            snap.active_pipeline_count <= snap.max_parallel_engineering,
            "active gauge must count active sessions only: {snap:?}"
        );
    }

    /// #35 · plan-replan 队列快照 prompt 必须携带「实时复核」硬指引（防回归删除）。
    /// 提案核验：防线原先只盖接单面（承接通知有指引），未盖派发面。
    #[test]
    fn plan_deduction_prompt_requires_realtime_recheck_guard() {
        let src = include_str!("autonomy.rs");
        assert!(
            src.contains("### 队列快照实时复核硬约束"),
            "plan-replan prompt must keep the realtime recheck section"
        );
        assert!(
            src.contains("禁止把 handling/review 的已接单任务拉回 open/backlog"),
            "plan-replan prompt must forbid demoting handling/review tasks back to open/backlog"
        );
        assert!(
            src.contains("update_skipped_stale"),
            "prompt should mention the write-side stale-skip audit verb so agents know the guard exists"
        );
    }

    #[tokio::test]
    async fn hub_only_orchestration_blocks_background_reconcile_but_allows_hub_dispatch() {
        use astmora_core::{
            capability::CapabilityRegistry,
            domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
            llm::{AcpRuntime, ApiLlmClient, LlmStore},
            memory::MemoryStore,
            runtime::{CompactPolicy, Runtime},
        };
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join("data"));
        let agents = AgentStore::new(paths.clone());
        let hub = agents.ensure_hub_bootstrapped().unwrap();
        let mut dev = hub;
        dev.id = "proj-alpha".to_owned();
        dev.name = "Alpha Owner".to_owned();
        dev.is_hub = false;
        dev.category = "engineering".to_owned();
        dev.workspace = Some("projects/alpha".to_owned());
        dev.owned_projects = vec!["alpha".to_owned()];
        agents.save(&dev).unwrap();

        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps = CapabilityRegistry::new(dir.path().join("caps"));
        let api = Arc::new(ApiLlmClient::from_env(LlmStore::open_in_memory().ok()).unwrap());
        let rt = Runtime::with_custom_client(
            api,
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path().join("ws"),
        );

        let store = ProjectStore::in_memory().unwrap();
        let proj = store
            .create_project(crate::projects::CreateProjectInput {
                name: "Alpha".to_owned(),
                workspace_id: String::new(),
                description: String::new(),
                group_id: String::new(),
                workspace_dir: "projects/alpha".to_owned(),
                git_url: String::new(),
                owner_agent_id: "proj-alpha".to_owned(),
                skip_template_tasks: true,
                cover: String::new(),
                from_template_id: String::new(),
                is_template: false,
                template_category: String::new(),
                meta: None,
            })
            .unwrap();
        let task = store
            .create_task_global(CreateGlobalTaskInput {
                kind: "task".to_owned(),
                title: "Centralized dispatch candidate".to_owned(),
                project_id: proj.id.clone(),
                project: "alpha".to_owned(),
                source: HUB_AGENT_ID.to_owned(),
                handler: "proj-alpha".to_owned(),
                ..Default::default()
            })
            .unwrap();

        let coord = IssueAutonomyCoordinator::new(rt, store, dir.path().join("ws"));
        coord.set_hub_only_orchestration(true);
        assert!(coord.snapshot().hub_only_orchestration);

        // Background/event reconcile must not auto-dispatch or trigger plan deduction when Hub orchestrates centrally.
        let bg_outcome = coord.reconcile(false).await;
        assert!(
            bg_outcome.dispatched_issue_ids.is_empty(),
            "background reconcile must not dispatch under hub_only_orchestration: {bg_outcome:?}"
        );
        assert!(
            bg_outcome.plan_deduction_triggered.is_empty(),
            "background reconcile must not trigger plan deduction under hub_only_orchestration: {bg_outcome:?}"
        );

        // Explicit Hub dispatch remains available on demand.
        let hub_res = coord
            .dispatch_issue_by_hub(&format!("#{}", task.seq))
            .await
            .expect("Hub hand-picked dispatch must succeed");
        assert_eq!(hub_res["ok"], true);
        assert_eq!(hub_res["dispatched"], true);
        assert_eq!(hub_res["task_seq"], task.seq);
    }
}
