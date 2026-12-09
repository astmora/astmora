use std::{
    collections::HashSet,
    path::PathBuf,
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;

use astmora_core::domain::{
    format_local_time, hub_mind_role_goal, hub_mind_short_label, HUB_AGENT_ID,
    HUB_MIND_SESSION_IDS, MAIN_SESSION_ID, MIND_OPS_SESSION_ID, MIND_STRATEGY_SESSION_ID,
    MIND_TACTICAL_SESSION_ID,
};
use astmora_core::llm::{transport::probe_gateway_reachable_sync, LlmStore, ModelGroupConfig};

use crate::{
    bus::notices::{AttentionLevel, NewNotice, ServiceNoticeLevel},
    http::{issues::resolve_project_reviewer_agent, runtime_overview::query_llm_health},
    issues::autonomy::LaneIssueView,
    projects::GlobalTaskFilter,
};

use super::{
    gatekeeper::HubControlService,
    mind,
    router_quota::{
        collect_router_status_origins, evaluate_router_quota_throttling, extract_router_origin,
        is_low_priority_autonomy_mode, probe_router_quota_async, probe_router_quota_sync,
        select_low_priority_model, RouterQuotaSnapshot, RouterQuotaThrottlingDecision,
        ROUTER_QUOTA_CACHE_TTL, ROUTER_QUOTA_PROBE_TIMEOUT,
    },
    store::{
        HubAutonomyPersistedState, HubAutonomyPolicy, HubDecisionKind, HubDecisionRecord,
        HubDecisionStatus, HubDecisionStore,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HubAutonomyMode {
    SelfHeal,
    TacticalPlan,
    SelfReflect,
    StrategicExplore,
}

#[cfg(test)]
mod gateway_probe_tests {
    use super::detect_unreachable_gateways;
    use std::time::Instant;

    #[test]
    fn dead_gateway_surfaces_as_failure_and_recovery_clears_alerts() {
        // Guaranteed-unroutable TEST-NET-3 host reproduces the 2026-12-08
        // incident (192.168.31.216 offline, `No route to host`).
        let started = Instant::now();
        let unreachable =
            detect_unreachable_gateways(vec!["http://203.0.113.7:8317/v1".to_owned()]);
        assert_eq!(unreachable.len(), 1, "dead gateway must surface");
        assert!(
            unreachable[0].contains("203.0.113.7"),
            "failure entry names the gateway: {}",
            unreachable[0]
        );
        // Sensor probe budget: 2s per dead gateway — the whole point of the
        // fix is failing in seconds instead of 240s Triad step timeouts.
        assert!(
            started.elapsed().as_secs() < 5,
            "probe round must stay in seconds, took {:?}",
            started.elapsed()
        );

        // Recovery: a live local listener produces no alerts.
        let live = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = live.local_addr().unwrap().port();
        let empty = detect_unreachable_gateways(vec![format!("http://127.0.0.1:{port}/v1")]);
        assert!(
            empty.is_empty(),
            "live gateway must produce no alerts: {empty:?}"
        );
    }
}

impl HubAutonomyMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SelfHeal => "self_heal",
            Self::TacticalPlan => "tactical_plan",
            Self::SelfReflect => "self_reflect",
            Self::StrategicExplore => "strategic_explore",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::SelfHeal => "系统自愈与故障清零",
            Self::TacticalPlan => "短期计划与全局推进",
            Self::SelfReflect => "深度自省与迭代进化",
            Self::StrategicExplore => "长期规划与未来探索",
        }
    }

    pub fn brain_session_id(self) -> &'static str {
        match self {
            Self::TacticalPlan => MIND_TACTICAL_SESSION_ID,
            Self::SelfHeal => MIND_OPS_SESSION_ID,
            Self::SelfReflect | Self::StrategicExplore => MIND_STRATEGY_SESSION_ID,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "self_heal" | "heal" => Some(Self::SelfHeal),
            "tactical_plan" | "tactical" | "plan" => Some(Self::TacticalPlan),
            "self_reflect" | "reflect" | "reflection" => Some(Self::SelfReflect),
            "strategic_explore" | "explore" | "vision" => Some(Self::StrategicExplore),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct AutonomyCycleBudget {
    pub hard_timeout_secs: u64,
    pub soft_wrap_up_secs: u64,
    pub target_max_tool_calls: usize,
    pub max_focus_items: usize,
}

/// Computes mode-aware wall-clock and step budgets for autonomous brain cycles.
///
/// `self_heal` runs on `mind-ops` (`SessionKind::Background`), whose runtime tool-round
/// ceiling (`FORK_MAX_TOOL_ROUNDS = 128`) is far larger than what fits inside a 300s
/// wall-clock window. Giving `self_heal` a tighter hard cap (<= 240s), an explicit ~60%
/// soft wrap-up deadline, and a compact tool/focus budget prevents runaway probes from
/// hitting a hard timeout and evaporating unsaved findings.
pub fn compute_autonomy_cycle_budget(
    mode: HubAutonomyMode,
    policy_cycle_timeout_secs: u64,
) -> AutonomyCycleBudget {
    match mode {
        HubAutonomyMode::SelfHeal => {
            let hard_timeout_secs = policy_cycle_timeout_secs.clamp(30, 240);
            let soft_wrap_up_secs = (hard_timeout_secs * 60 / 100).max(20).min(hard_timeout_secs);
            AutonomyCycleBudget {
                hard_timeout_secs,
                soft_wrap_up_secs,
                target_max_tool_calls: 8,
                max_focus_items: 2,
            }
        }
        HubAutonomyMode::TacticalPlan => {
            let hard_timeout_secs = policy_cycle_timeout_secs.clamp(30, 300);
            let soft_wrap_up_secs = (hard_timeout_secs * 70 / 100).max(20).min(hard_timeout_secs);
            AutonomyCycleBudget {
                hard_timeout_secs,
                soft_wrap_up_secs,
                target_max_tool_calls: 12,
                max_focus_items: 3,
            }
        }
        HubAutonomyMode::SelfReflect => {
            let hard_timeout_secs = policy_cycle_timeout_secs.clamp(30, 300);
            let soft_wrap_up_secs = (hard_timeout_secs * 70 / 100).max(20).min(hard_timeout_secs);
            AutonomyCycleBudget {
                hard_timeout_secs,
                soft_wrap_up_secs,
                target_max_tool_calls: 10,
                max_focus_items: 3,
            }
        }
        HubAutonomyMode::StrategicExplore => {
            let hard_timeout_secs = policy_cycle_timeout_secs.clamp(30, 300);
            let soft_wrap_up_secs = (hard_timeout_secs * 70 / 100).max(20).min(hard_timeout_secs);
            AutonomyCycleBudget {
                hard_timeout_secs,
                soft_wrap_up_secs,
                target_max_tool_calls: 12,
                max_focus_items: 2,
            }
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ActiveAutonomyRun {
    pub mode: String,
    pub session_id: String,
    pub trigger_reason: String,
    pub started_at: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct OpenTriadCircuitView {
    pub agent_id: String,
    pub agent_name: String,
    pub reason: String,
    pub consecutive_failures: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DirtyRepoDebt {
    pub repo: String,
    pub dirty_files: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct HubSensorReport {
    pub llm_health: Value,
    pub llm_all_degraded: bool,
    pub llm_healthy_models: Vec<String>,
    /// Task #62: models whose trailing-1h errors are all quota/billing-class
    /// (MiniMax 2056 Token Plan cap, insufficient_quota...). Kept separate from
    /// `degraded` so account-level exhaustion never reads as a gateway outage.
    pub quota_exhausted_models: Vec<String>,
    pub open_triad_circuits: Vec<OpenTriadCircuitView>,
    pub stalled_tasks: Vec<LaneIssueView>,
    pub active_pipeline_count: usize,
    pub queued_issues_count: usize,
    pub backlog_tasks_count: usize,
    pub projects_missing_reviewer: Vec<Value>,
    pub recent_incident_timeouts: usize,
    pub recent_friction_count: usize,
    pub health_alerts: Vec<String>,
    pub latest_incident_timeout_at: Option<String>,
    pub latest_friction_at: Option<String>,
    pub dirty_repo_debts: Vec<DirtyRepoDebt>,
    pub open_urgent_bugs_count: usize,
    pub feature_freeze_active: bool,
    pub feature_freeze_reasons: Vec<String>,
    pub actionable_self_heal_alerts: Vec<String>,
    /// #87 缺陷③：review（待复测）态、无活跃复测会话/委派、且超过
    /// `UNATTENDED_REVIEWING_THRESHOLD_SECS`（10 分钟）未被照看的任务。
    /// 断链时聚合进 `actionable_self_heal_alerts`，驱动自愈脑/统筹脑续派复测。
    pub unattended_reviewing_tasks: Vec<LaneIssueView>,
    /// #97：Router `/api/status` 额度汇总快照（未对接或不可达时为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub router_quota: Option<RouterQuotaSnapshot>,
    /// #97：基于 Router 额度摘要的节流决策（normal / warn / restricted）。
    pub router_quota_throttling: RouterQuotaThrottlingDecision,
}

struct ActiveRunDropGuard {
    svc: HubControlService,
}

impl Drop for ActiveRunDropGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.svc.0.active_autonomy_run.lock() {
            *guard = None;
        }
    }
}

fn elapsed_at_least(last_iso: Option<&str>, interval_secs: u64, now: DateTime<Utc>) -> bool {
    let Some(raw) = last_iso.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let Ok(parsed) = DateTime::parse_from_rfc3339(raw) else {
        return true;
    };
    (now - parsed.with_timezone(&Utc)).num_seconds() >= interval_secs as i64
}

pub fn compute_error_backoff_secs(consecutive_errors: u32) -> u64 {
    (60u64 << consecutive_errors.saturating_sub(1).min(5)).min(1_800)
}

fn contains_http_status_code(lower: &str, code: &str) -> bool {
    let has_http_context = lower.contains("http")
        || lower.contains("upstream")
        || lower.contains("status")
        || lower.contains("gateway")
        || lower.contains("server")
        || lower.contains("provider")
        || lower.contains("error")
        || lower.contains("rate");
    for (idx, _) in lower.match_indices(code) {
        let prev_is_digit = idx > 0
            && lower
                .as_bytes()
                .get(idx - 1)
                .is_some_and(|b| b.is_ascii_digit());
        let next_is_digit = lower
            .as_bytes()
            .get(idx + code.len())
            .is_some_and(|b| b.is_ascii_digit());
        if prev_is_digit || next_is_digit {
            continue;
        }
        let prefix = &lower[..idx];
        let direct_prefix = prefix.ends_with("http ")
            || prefix.ends_with("http/")
            || prefix.ends_with("status ")
            || prefix.ends_with("status=")
            || prefix.ends_with("status: ")
            || prefix.ends_with("code ")
            || prefix.ends_with("code=")
            || prefix.ends_with("code: ")
            || prefix.ends_with("error ")
            || prefix.ends_with("upstream ");
        if direct_prefix || has_http_context {
            return true;
        }
    }
    false
}

/// Pure classifier identifying transient upstream / infrastructure LLM cycle errors
/// (HTTP 500/502/503/504/429, provider quota/plan caps such as MiniMax 2056, timeouts,
/// and network/gateway reachability failures). These must NOT consume `cycles_today`
/// effective daily budget while still incrementing error/backoff counters.
pub fn is_transient_upstream_cycle_error(err_msg: &str) -> bool {
    let trimmed = err_msg.trim();
    if trimmed.is_empty() {
        return false;
    }
    if astmora_core::llm::is_quota_billing_text(trimmed)
        || astmora_core::llm::is_router_error_text(trimmed)
        || astmora_core::llm::is_network_connect_text(trimmed)
    {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if ["500", "502", "503", "504", "429"]
        .iter()
        .any(|code| contains_http_status_code(&lower, code))
    {
        return true;
    }
    [
        "2056",
        "token plan",
        "用量上限",
        "insufficient_quota",
        "quota_exhausted",
        "rate limit",
        "rate_limit",
        "too many requests",
        "internal server error",
        "bad gateway",
        "service unavailable",
        "gateway timeout",
        "server_error",
        "timed_out",
        "timed out",
        "timeout",
        "deadline elapsed",
        "connection refused",
        "connection reset",
        "connection closed",
        "broken pipe",
        "unexpected eof",
        "network unreachable",
        "host unreachable",
        "no route to host",
        "dns error",
        "failed to lookup address",
        "tls handshake",
        "gateway unreachable",
        "stream stalled",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

/// Applies the outcome of a single autonomous cycle to persisted daily budget and
/// error-backoff state. Returns `true` when the failure was classified as a transient
/// upstream/infrastructure error (which preserves `cycles_today` effective budget).
pub fn apply_autonomy_cycle_outcome(
    state: &mut HubAutonomyPersistedState,
    mode: HubAutonomyMode,
    outcome: Result<(), &str>,
    status_str: &str,
    summary: &str,
    finished_at: DateTime<Utc>,
) -> bool {
    let finished_iso = finished_at.to_rfc3339();
    let finished_day = finished_at.format("%Y-%m-%d").to_string();
    if state.budget_day != finished_day {
        state.budget_day = finished_day;
        state.cycles_today = 0;
        state.error_cycles_today = 0;
    }
    let transient_upstream_error = match outcome {
        Ok(()) => {
            state.cycles_today += 1;
            state.consecutive_error_cycles = 0;
            state.backoff_until = None;
            match mode {
                HubAutonomyMode::SelfHeal => state.last_self_heal_at = Some(finished_iso.clone()),
                HubAutonomyMode::TacticalPlan => {
                    state.last_tactical_at = Some(finished_iso.clone())
                }
                HubAutonomyMode::SelfReflect => state.last_reflect_at = Some(finished_iso.clone()),
                HubAutonomyMode::StrategicExplore => {
                    state.last_explore_at = Some(finished_iso.clone())
                }
            }
            false
        }
        Err(err_msg) => {
            let is_transient = is_transient_upstream_cycle_error(err_msg);
            if !is_transient {
                state.cycles_today += 1;
            }
            state.error_cycles_today = state.error_cycles_today.saturating_add(1);
            state.consecutive_error_cycles = state.consecutive_error_cycles.saturating_add(1);
            let backoff_secs = compute_error_backoff_secs(state.consecutive_error_cycles);
            state.backoff_until =
                Some((finished_at + chrono::Duration::seconds(backoff_secs as i64)).to_rfc3339());
            is_transient
        }
    };
    state.last_cycle_mode = Some(mode.as_str().to_owned());
    state.last_cycle_status = Some(status_str.to_owned());
    state.last_cycle_summary = Some(summary.to_owned());
    state.last_cycle_at = Some(finished_iso);
    transient_upstream_error
}

fn is_timestamp_newer_than(candidate: Option<&str>, reference: Option<&str>) -> bool {
    let Some(cand_dt) = candidate
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
    else {
        return false;
    };
    let Some(ref_dt) = reference
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
    else {
        return true;
    };
    cand_dt > ref_dt
}

pub fn probe_git_dirty_repos(dirs: &[(String, PathBuf)]) -> Vec<DirtyRepoDebt> {
    let mut debts = Vec::new();
    for (repo, dir) in dirs {
        if !dir.join(".git").exists() {
            continue;
        }
        let Ok(out) = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["status", "--porcelain"])
            .output()
        else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let dirty_files = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();
        if dirty_files > 0 {
            debts.push(DirtyRepoDebt {
                repo: repo.clone(),
                dirty_files,
            });
        }
    }
    debts.sort_by(|a, b| {
        b.dirty_files
            .cmp(&a.dirty_files)
            .then_with(|| a.repo.cmp(&b.repo))
    });
    debts
}

pub fn select_due_mode(
    policy: &HubAutonomyPolicy,
    state: &HubAutonomyPersistedState,
    sensor: &HubSensorReport,
    now: DateTime<Utc>,
) -> Option<HubAutonomyMode> {
    if state
        .backoff_until
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .is_some_and(|dt| now < dt.with_timezone(&Utc))
    {
        return None;
    }
    let min_spacing_secs = policy.self_heal_cooldown_secs.min(180);
    if !elapsed_at_least(state.last_cycle_at.as_deref(), min_spacing_secs, now) {
        return None;
    }
    let has_actionable_self_heal = !sensor.actionable_self_heal_alerts.is_empty()
        || (sensor.recent_incident_timeouts >= 2
            && is_timestamp_newer_than(
                sensor.latest_incident_timeout_at.as_deref(),
                state.last_self_heal_at.as_deref(),
            ))
        || (sensor.recent_friction_count >= 3
            && is_timestamp_newer_than(
                sensor.latest_friction_at.as_deref(),
                state.last_self_heal_at.as_deref(),
            ));
    if has_actionable_self_heal
        && elapsed_at_least(
            state.last_self_heal_at.as_deref(),
            policy.self_heal_cooldown_secs,
            now,
        )
    {
        return Some(HubAutonomyMode::SelfHeal);
    }
    if elapsed_at_least(
        state.last_tactical_at.as_deref(),
        policy.tactical_interval_secs,
        now,
    ) {
        return Some(HubAutonomyMode::TacticalPlan);
    }
    if elapsed_at_least(
        state.last_reflect_at.as_deref(),
        policy.reflect_interval_secs,
        now,
    ) {
        return Some(HubAutonomyMode::SelfReflect);
    }
    if !sensor.feature_freeze_active
        && !sensor.router_quota_throttling.defer_strategic_explore
        && elapsed_at_least(
            state.last_explore_at.as_deref(),
            policy.explore_interval_secs,
            now,
        )
    {
        return Some(HubAutonomyMode::StrategicExplore);
    }
    None
}

fn canonical_project_slug(workspace_dir: &str, name: &str, id: &str) -> String {
    let trimmed = workspace_dir.trim().trim_end_matches(['/', '\\']);
    let tail = trimmed.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if !tail.is_empty() {
        return tail.to_ascii_lowercase();
    }
    let clean_name = name.trim();
    if !clean_name.is_empty() {
        return clean_name.to_ascii_lowercase().replace(' ', "-");
    }
    id.trim_start_matches("proj_").to_ascii_lowercase()
}

impl HubControlService {
    /// 0-Token deterministic scan across LLM health, Triad circuits, autonomy lanes, projects,
    /// recent timeouts, and friction events.
    pub fn sense_system(&self) -> HubSensorReport {
        let llm_health = {
            let db = self.0.decisions.shared_db();
            let conn = db.lock().unwrap_or_else(|e| e.into_inner());
            query_llm_health(&conn)
        };
        let models = llm_health["models"].as_array().cloned().unwrap_or_default();
        let active_models: Vec<&Value> = models
            .iter()
            .filter(|m| m["total_1h"].as_i64().unwrap_or(0) > 0)
            .collect();
        let llm_all_degraded = !active_models.is_empty()
            && active_models
                .iter()
                .all(|m| m["degraded"].as_bool().unwrap_or(false));
        let llm_healthy_models: Vec<String> = models
            .iter()
            .filter(|m| !m["degraded"].as_bool().unwrap_or(false))
            .filter_map(|m| m["model_id"].as_str().map(ToOwned::to_owned))
            .collect();
        // Task #62: quota/billing-exhausted models (MiniMax 2056 Token Plan cap,
        // etc.) are surfaced separately — `degraded` deliberately stays false so
        // autonomy/llm_all_degraded never misdiagnoses a gateway outage.
        let quota_exhausted_models: Vec<String> = models
            .iter()
            .filter(|m| m["quota_exhausted_1h"].as_bool().unwrap_or(false))
            .filter_map(|m| m["model_id"].as_str().map(ToOwned::to_owned))
            .collect();

        let mut open_triad_circuits = Vec::new();
        for agent in self.0.runtime.agents().list().unwrap_or_default() {
            let guard = self.0.triad.guard_status(&agent.id);
            if guard.circuit_open {
                open_triad_circuits.push(OpenTriadCircuitView {
                    agent_id: agent.id.clone(),
                    agent_name: agent.display_name().to_owned(),
                    reason: guard.circuit_reason,
                    consecutive_failures: guard.consecutive_failures,
                });
            }
        }

        let autonomy_snap = self.0.autonomy.snapshot();
        let stalled_tasks: Vec<LaneIssueView> = autonomy_snap
            .active_lanes
            .iter()
            .chain(autonomy_snap.queued_issues.iter())
            .filter(|v| v.consecutive_failures > 0)
            .cloned()
            .collect();
        let active_pipeline_count = autonomy_snap.active_pipeline_count;
        let queued_issues_count = autonomy_snap.queued_issues.len();
        // #87 缺陷③：透传 issue 传感器快照中的待复测断链列表（超过阈值且无
        // 活跃复测会话/委派的 review 态任务），供自愈决策与看板可见。
        let unattended_reviewing_tasks = autonomy_snap.unattended_reviewing_tasks.clone();

        let backlog_tasks_count = self
            .0
            .projects
            .store
            .list_backlog_tasks_for_plan_deduction()
            .map(|v| v.len())
            .unwrap_or(0);

        let proj_autonomy = self
            .0
            .projects
            .store
            .list_project_autonomy_map()
            .unwrap_or_default();
        let mut projects_missing_reviewer = Vec::new();
        let mut seen_repo_dirs: HashSet<PathBuf> = HashSet::new();
        let mut repo_dirs: Vec<(String, PathBuf)> = Vec::new();
        for proj in self
            .0
            .projects
            .store
            .list_active_projects()
            .unwrap_or_default()
        {
            if proj.is_template || proj.is_todo || proj.workspace_dir.trim().is_empty() {
                continue;
            }
            let slug = canonical_project_slug(&proj.workspace_dir, &proj.name, &proj.id);
            let ws_trimmed = proj.workspace_dir.trim();
            let ws_path = std::path::Path::new(ws_trimmed);
            let abs_dir = if ws_path.is_absolute() {
                ws_path.to_path_buf()
            } else {
                self.workspace_root().join(ws_path)
            };
            if seen_repo_dirs.insert(abs_dir.clone()) {
                repo_dirs.push((slug.clone(), abs_dir));
            }
            if proj_autonomy.get(&slug).is_some_and(|cfg| !cfg.enabled) {
                continue;
            }
            if resolve_project_reviewer_agent(&self.0.runtime, "", &slug).is_empty() {
                projects_missing_reviewer.push(json!({
                    "project_id": proj.id,
                    "name": proj.name,
                    "slug": slug,
                    "owner_agent_id": proj.owner_agent_id,
                }));
            }
        }

        let dirty_repo_debts = if repo_dirs.is_empty() {
            Vec::new()
        } else {
            let cached = self.0.dirty_repo_cache.lock().ok().and_then(|guard| {
                guard.as_ref().and_then(|(ts, debts)| {
                    (ts.elapsed() < Duration::from_secs(60)).then(|| debts.clone())
                })
            });
            if let Some(debts) = cached {
                debts
            } else {
                let probed = probe_git_dirty_repos(&repo_dirs);
                if let Ok(mut guard) = self.0.dirty_repo_cache.lock() {
                    *guard = Some((Instant::now(), probed.clone()));
                }
                probed
            }
        };

        let open_urgent_bugs_count = self
            .0
            .projects
            .store
            .list_tasks_global(GlobalTaskFilter {
                workflow_status: Some("active".to_owned()),
                limit: Some(100),
                ..Default::default()
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|t| {
                t.priority.eq_ignore_ascii_case("urgent") && t.kind.eq_ignore_ascii_case("bug")
            })
            .count();

        let dirty_limit = self.autonomy_policy().max_dirty_files_before_freeze;
        let mut feature_freeze_reasons = Vec::new();
        if dirty_limit > 0 {
            for debt in &dirty_repo_debts {
                if debt.dirty_files > dirty_limit {
                    feature_freeze_reasons.push(format!(
                        "仓库 `{}` 存在 {} 个未提交脏文件（阈值 {}）",
                        debt.repo, debt.dirty_files, dirty_limit
                    ));
                }
            }
        }
        if open_urgent_bugs_count > 0 {
            feature_freeze_reasons.push(format!(
                "存在 {} 个 active+urgent bug 阻塞项",
                open_urgent_bugs_count
            ));
        }
        let feature_freeze_active = !feature_freeze_reasons.is_empty();

        let now = Utc::now();
        let cutoff_24h = now - chrono::Duration::hours(24);
        let mut recent_incident_timeouts = 0usize;
        let mut latest_incident_timeout_dt: Option<DateTime<Utc>> = None;
        let mut latest_incident_timeout_at: Option<String> = None;
        for r in self
            .0
            .decisions
            .list(100, Some("incident"))
            .unwrap_or_default()
        {
            if r.status != HubDecisionStatus::TimedOut {
                continue;
            }
            let Ok(dt) =
                DateTime::parse_from_rfc3339(&r.created_at).map(|d| d.with_timezone(&Utc))
            else {
                continue;
            };
            if dt >= cutoff_24h {
                recent_incident_timeouts += 1;
                if latest_incident_timeout_dt.is_none_or(|prev| dt > prev) {
                    latest_incident_timeout_dt = Some(dt);
                    latest_incident_timeout_at = Some(r.created_at);
                }
            }
        }

        let cutoff_6h = now - chrono::Duration::hours(6);
        let mut recent_friction_count = 0usize;
        let mut latest_friction_dt: Option<DateTime<Utc>> = None;
        let mut latest_friction_at: Option<String> = None;
        for f in self
            .0
            .runtime
            .archive()
            .list_friction_events(None, None, 30)
            .unwrap_or_default()
        {
            let Ok(dt) =
                DateTime::parse_from_rfc3339(&f.created_at).map(|d| d.with_timezone(&Utc))
            else {
                continue;
            };
            if dt >= cutoff_6h {
                recent_friction_count += 1;
                if latest_friction_dt.is_none_or(|prev| dt > prev) {
                    latest_friction_dt = Some(dt);
                    latest_friction_at = Some(f.created_at);
                }
            }
        }

        let mut health_alerts = Vec::new();
        let mut actionable_self_heal_alerts = Vec::new();
        // Proactive gateway reachability probe: surface LAN gateway outages
        // as L2 alerts BEFORE they cascade into 240s Triad step timeouts and
        // multi-agent circuit breakers (2026-12-08 incident root cause).
        let routable_gateways = self.0.runtime.llm_client().routable_gateway_urls();
        let unreachable_gateways = detect_unreachable_gateways(routable_gateways);
        if !unreachable_gateways.is_empty() {
            // L2 user-facing notification (deduplicated): gateway outage must
            // be visible immediately, not discovered via cascading circuit
            // breakers. Recovery auto-resets via a fresh notice cycle since
            // `unreachable_gateways` becomes empty again.
            let detail = unreachable_gateways.join("；");
            if let Err(err) = self.0.bus.publish_notice(NewNotice {
                level: ServiceNoticeLevel::Warning,
                attention_level: AttentionLevel::L2,
                category: "llm_gateway".to_owned(),
                title: "LLM 网关不可达（TCP 探测失败）".to_owned(),
                detail: detail.clone(),
                agent_id: HUB_AGENT_ID.to_owned(),
                agent_name: "intelligence-hub".to_owned(),
                session_id: String::new(),
                deduplicate: true,
            }) {
                tracing::warn!(%err, "failed publishing LLM gateway unreachable notice");
            }
            health_alerts.push(format!("LLM 网关不可达（TCP 探测失败）：{}", detail));
        }
        // #97: 轻量探测 Router `/api/status` 额度摘要（2s 超时 + 20s 缓存 + 优雅降级），
        // 并将分级预警写入 `health_alerts`（不写入 `actionable_self_heal_alerts` 避免误唤自愈）。
        let unreachable_origins: HashSet<String> = unreachable_gateways
            .iter()
            .filter_map(|entry| entry.split_once(": ").map(|(url, _)| url))
            .filter_map(extract_router_origin)
            .collect();
        let router_quota = self.probe_router_quota_cached(&unreachable_origins);
        let router_quota_throttling = evaluate_router_quota_throttling(router_quota.as_ref());
        health_alerts.extend(router_quota_throttling.health_alerts.iter().cloned());
        // Task #62: quota/billing-exhausted models must produce a health_alert
        // and an L2 notice with actionable guidance even while the gateway is
        // healthy — the 2026-12-08 MiniMax 2056 incident failed silently for
        // hours precisely because this class was invisible to the sensors.
        if !quota_exhausted_models.is_empty() {
            let detail = format!(
                "近 1h 该模型全部调用均为计费/配额类错误（如 MiniMax 2056 Token Plan 上限），网关本身正常；\
                 请切换 Triad 角色模型到备用模型或升级/充值套餐：{}",
                quota_exhausted_models.join("、")
            );
            if let Err(err) = self.0.bus.publish_notice(NewNotice {
                level: ServiceNoticeLevel::Warning,
                attention_level: AttentionLevel::L2,
                category: "llm_quota_billing".to_owned(),
                title: "LLM 模型配额/计费耗尽（建议切换备用模型）".to_owned(),
                detail: detail.clone(),
                agent_id: HUB_AGENT_ID.to_owned(),
                agent_name: "intelligence-hub".to_owned(),
                session_id: String::new(),
                deduplicate: true,
            }) {
                tracing::warn!(%err, "failed publishing LLM quota exhausted notice");
            }
            health_alerts.push(format!(
                "LLM 模型配额/计费耗尽（建议切换备用模型）：{}",
                quota_exhausted_models.join("、")
            ));
        }
        if !open_triad_circuits.is_empty() && !llm_all_degraded {
            let msg = format!(
                "Triad 进化熔断 {} 个专家（LLM 已恢复，可诊断并复位）",
                open_triad_circuits.len()
            );
            actionable_self_heal_alerts.push(msg.clone());
            health_alerts.push(msg);
        }
        if !stalled_tasks.is_empty() {
            let msg = format!(
                "自治队列存在 {} 个连续失败任务",
                stalled_tasks.len()
            );
            actionable_self_heal_alerts.push(msg.clone());
            health_alerts.push(msg);
        }
        // #87 缺陷③：reviewing 断链此前完全不可见（不在 stalled_tasks，因为
        // 它们没有失败记录），下游修债链原地干等。现在超阈值未照看即上报，
        // 供自愈脑续派复测或统筹脑人工接管。
        if !unattended_reviewing_tasks.is_empty() {
            let detail = unattended_reviewing_tasks
                .iter()
                .map(|v| format!("#{} {}", v.id, v.title))
                .collect::<Vec<_>>()
                .join("；");
            let msg = format!(
                "存在 {} 个待复测断链任务（reviewing 超阈值且无活跃复测会话，需续派复测）：{}",
                unattended_reviewing_tasks.len(),
                detail
            );
            actionable_self_heal_alerts.push(msg.clone());
            health_alerts.push(msg);
        }
        if recent_incident_timeouts >= 2 {
            health_alerts.push(format!(
                "近 24h 后台异常分诊超时 {} 次",
                recent_incident_timeouts
            ));
        }
        if recent_friction_count >= 3 {
            health_alerts.push(format!(
                "近 6h 出现 {} 条专家工具摩擦事件",
                recent_friction_count
            ));
        }

        HubSensorReport {
            llm_health,
            llm_all_degraded,
            llm_healthy_models,
            quota_exhausted_models,
            open_triad_circuits,
            stalled_tasks,
            active_pipeline_count,
            queued_issues_count,
            backlog_tasks_count,
            projects_missing_reviewer,
            recent_incident_timeouts,
            recent_friction_count,
            health_alerts,
            latest_incident_timeout_at,
            latest_friction_at,
            dirty_repo_debts,
            open_urgent_bugs_count,
            feature_freeze_active,
            feature_freeze_reasons,
            actionable_self_heal_alerts,
            unattended_reviewing_tasks,
            router_quota,
            router_quota_throttling,
        }
    }

    fn read_config_or_env(&self, keys: &[&str]) -> Vec<String> {
        let mut out = Vec::new();
        for key in keys {
            if let Some(val) = self
                .0
                .config
                .get_enabled_value(key)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
            {
                out.push(val);
            } else if let Ok(val) = std::env::var(key) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_owned());
                }
            }
        }
        out
    }

    fn candidate_router_origins(&self, skip_origins: &HashSet<String>) -> Vec<String> {
        let explicit = self.read_config_or_env(&["ASTMORA_ROUTER_URL", "ROUTER_URL"]);
        let mut gateways = self.read_config_or_env(&[
            "ASTMORA_LLM_BASE_URL",
            "ASTMORA_NEXT_LLM_BASE_URL",
            "OPENAI_BASE_URL",
        ]);
        gateways.extend(self.0.runtime.llm_client().routable_gateway_urls());
        collect_router_status_origins(&explicit, &gateways)
            .into_iter()
            .filter(|origin| !skip_origins.contains(origin))
            .collect()
    }

    fn probe_router_quota_cached(
        &self,
        skip_origins: &HashSet<String>,
    ) -> Option<RouterQuotaSnapshot> {
        let cached = self.0.router_quota_cache.lock().ok().and_then(|guard| {
            guard.as_ref().and_then(|(ts, snap)| {
                (ts.elapsed() < ROUTER_QUOTA_CACHE_TTL).then(|| snap.clone())
            })
        });
        if let Some(snap) = cached {
            return snap;
        }
        let origins = self.candidate_router_origins(skip_origins);
        let probed = probe_router_quota_sync(&origins, ROUTER_QUOTA_PROBE_TIMEOUT);
        if let Ok(mut guard) = self.0.router_quota_cache.lock() {
            *guard = Some((Instant::now(), probed.clone()));
        }
        probed
    }

    async fn refresh_router_quota_async_if_stale(&self) {
        let is_fresh = self.0.router_quota_cache.lock().ok().is_some_and(|guard| {
            guard
                .as_ref()
                .is_some_and(|(ts, _)| ts.elapsed() < ROUTER_QUOTA_CACHE_TTL)
        });
        if is_fresh {
            return;
        }
        let origins = self.candidate_router_origins(&HashSet::new());
        let probed = probe_router_quota_async(&origins, ROUTER_QUOTA_PROBE_TIMEOUT).await;
        if let Ok(mut guard) = self.0.router_quota_cache.lock() {
            *guard = Some((Instant::now(), probed));
        }
    }

    fn load_model_groups_best_effort(&self) -> Vec<ModelGroupConfig> {
        LlmStore::from_shared(self.0.decisions.shared_db().clone())
            .and_then(|store| store.list_model_groups())
            .unwrap_or_default()
    }

    fn configured_lightweight_autonomy_model(&self) -> Option<String> {
        self.read_config_or_env(&[
            "ASTMORA_HUB_AUTONOMY_LIGHTWEIGHT_MODEL",
            "ASTMORA_LIGHTWEIGHT_MODEL",
        ])
        .into_iter()
        .next()
    }

    pub(super) fn resolve_effective_brain_model(
        &self,
        policy: &HubAutonomyPolicy,
        sid: &str,
    ) -> String {
        if let Some(m) = policy.model_for_brain(sid) {
            return m.to_owned();
        }
        self.0
            .runtime
            .agents()
            .get(HUB_AGENT_ID)
            .ok()
            .and_then(|a| a.model)
            .unwrap_or_default()
    }

    pub(super) fn is_model_quota_exhausted(&self, model_id: &str) -> bool {
        let target = model_id.trim();
        if target.is_empty() {
            return false;
        }
        let llm_health = {
            let db = self.0.decisions.shared_db();
            let conn = db.lock().unwrap_or_else(|e| e.into_inner());
            query_llm_health(&conn)
        };
        llm_health["models"]
            .as_array()
            .is_some_and(|models| {
                models.iter().any(|m| {
                    m["quota_exhausted_1h"].as_bool().unwrap_or(false)
                        && m["model_id"]
                            .as_str()
                            .is_some_and(|id| id.eq_ignore_ascii_case(target))
                })
            })
    }

    fn build_brain_status_views(&self, policy: &HubAutonomyPolicy) -> Vec<Value> {
        let hub_sessions = self
            .0
            .runtime
            .sessions()
            .list(HUB_AGENT_ID)
            .unwrap_or_default();
        HUB_MIND_SESSION_IDS
            .iter()
            .map(|sid| {
                let summary = hub_sessions.iter().find(|s| s.id == *sid);
                let running = self.0.runtime.is_session_active(HUB_AGENT_ID, sid);
                json!({
                    "session_id": sid,
                    "label": hub_mind_short_label(sid),
                    "goal": summary
                        .and_then(|s| s.goal.as_deref())
                        .unwrap_or_else(|| hub_mind_role_goal(sid)),
                    "exists": summary.is_some(),
                    "running": running,
                    "engine": summary.map(|s| json!(&s.engine)).unwrap_or(json!({ "type": "api" })),
                    "policy_model": policy.model_for_brain(sid),
                    "session_model": summary.and_then(|s| s.model.as_deref()),
                    "entry_count": summary.map(|s| s.entry_count).unwrap_or(0),
                })
            })
            .collect()
    }

    pub fn autonomy_status_snapshot(&self) -> Value {
        let policy = self.autonomy_policy();
        let state = self
            .0
            .autonomy_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let active_run = self
            .0
            .active_autonomy_run
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let sensor = self.sense_system();
        let mind_files = mind::list_mind_files(self.workspace_root()).unwrap_or_default();
        let brains = self.build_brain_status_views(&policy);
        json!({
            "policy": policy,
            "state": state,
            "active_run": active_run,
            "brains": brains,
            "sensor": sensor,
            "mind_files": mind_files,
        })
    }

    /// Compact autonomy status snapshot for `hub_overview`: reuses the already-computed
    /// `sensor` (avoiding a duplicate `sense_system()` / TCP probe pass) and omits
    /// `mind_files`, `sensor.llm_health`, and `sensor.open_triad_circuits` that are
    /// already returned as top-level fields in `hub_overview`.
    pub(super) fn compact_autonomy_status_snapshot(&self, sensor: &HubSensorReport) -> Value {
        let policy = self.autonomy_policy();
        let state = self
            .0
            .autonomy_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let active_run = self
            .0
            .active_autonomy_run
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let brains = self.build_brain_status_views(&policy);
        let mut sensor_val = serde_json::to_value(sensor).unwrap_or(Value::Null);
        if let Some(obj) = sensor_val.as_object_mut() {
            obj.remove("llm_health");
            obj.remove("open_triad_circuits");
        }
        json!({
            "policy": policy,
            "state": state,
            "active_run": active_run,
            "brains": brains,
            "sensor": sensor_val,
        })
    }

    pub async fn run_autonomy_cycle(
        &self,
        requested_mode: Option<HubAutonomyMode>,
        force: bool,
        trigger_reason: &str,
    ) -> Result<Value, String> {
        let policy = self.autonomy_policy();
        if !force && !policy.enabled {
            return Ok(json!({ "ok": true, "skipped": "disabled" }));
        }
        if self.0.runtime.is_draining() || self.0.runtime.is_shadow_mode() {
            return Ok(json!({ "ok": true, "skipped": "draining_or_shadow" }));
        }
        if !force
            && self
                .0
                .runtime
                .is_session_active(HUB_AGENT_ID, MAIN_SESSION_ID)
        {
            return Ok(json!({ "ok": true, "skipped": "main_session_busy" }));
        }

        let Ok(_cycle_guard) = self.0.autonomy_cycle_lock.clone().try_lock_owned() else {
            return Ok(json!({ "ok": true, "skipped": "already_running" }));
        };

        let _ = mind::ensure_mind_bootstrapped(self.workspace_root());
        let reflection_path =
            mind::mind_dir(self.workspace_root()).join(super::tools::REFLECTION_LOG_FILE);
        match super::tools::rotate_reflection_log_if_needed(
            &reflection_path,
            super::tools::REFLECTION_LOG_MAX_BYTES,
            super::tools::REFLECTION_LOG_KEEP_TAIL_BYTES,
        ) {
            Ok(Some(report)) => {
                tracing::info!(
                    before_bytes = report.before_bytes,
                    after_bytes = report.after_bytes,
                    archived_bytes = report.archived_bytes,
                    archive = %report.archive_rel,
                    "pre-cycle rotated oversized REFLECTION_LOG.md"
                );
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(%err, "pre-cycle REFLECTION_LOG.md rotation failed");
            }
        }
        self.refresh_router_quota_async_if_stale().await;
        let sensor = self.sense_system();
        if !force && sensor.llm_all_degraded {
            return Ok(json!({ "ok": true, "skipped": "llm_degraded", "sensor": sensor }));
        }

        let now = Utc::now();
        let today = now.format("%Y-%m-%d").to_string();
        let state_snapshot = {
            let mut guard = self
                .0
                .autonomy_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.budget_day != today {
                guard.budget_day = today.clone();
                guard.cycles_today = 0;
                guard.error_cycles_today = 0;
            }
            if !force
                && guard
                    .backoff_until
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .is_some_and(|dt| now < dt.with_timezone(&Utc))
            {
                return Ok(json!({
                    "ok": true,
                    "skipped": "error_backoff",
                    "backoff_until": guard.backoff_until,
                }));
            }
            if !force && guard.cycles_today >= policy.max_daily_cycles {
                return Ok(json!({
                    "ok": true,
                    "skipped": "daily_budget_exhausted",
                    "cycles_today": guard.cycles_today,
                    "max_daily_cycles": policy.max_daily_cycles,
                }));
            }
            guard.clone()
        };

        let mode = match requested_mode {
            Some(m) => m,
            None if !force => match select_due_mode(&policy, &state_snapshot, &sensor, now) {
                Some(m) => m,
                None => return Ok(json!({ "ok": true, "skipped": "not_due" })),
            },
            None => HubAutonomyMode::TacticalPlan,
        };
        if !force && mode == HubAutonomyMode::StrategicExplore && sensor.feature_freeze_active {
            return Ok(json!({
                "ok": true,
                "skipped": "feature_freeze_debt_brake",
                "reasons": sensor.feature_freeze_reasons,
            }));
        }
        if !force
            && mode == HubAutonomyMode::StrategicExplore
            && sensor.router_quota_throttling.defer_strategic_explore
        {
            return Ok(json!({
                "ok": true,
                "skipped": "router_quota_throttled",
                "mode": mode.as_str(),
                "reason": sensor
                    .router_quota_throttling
                    .throttle_reason
                    .clone()
                    .unwrap_or_else(|| "Router 额度吃紧，已自动暂缓非紧急探索脉冲".to_owned()),
                "router_quota": sensor.router_quota,
                "router_quota_throttling": sensor.router_quota_throttling,
            }));
        }

        let sid = if policy.fixed_brain_windows {
            mode.brain_session_id().to_owned()
        } else {
            format!(
                "bg-hub-mind-{}-{}",
                mode.as_str(),
                &Uuid::new_v4().simple().to_string()[..8]
            )
        };
        let mut brain_model_override = policy.model_for_brain(&sid).map(ToOwned::to_owned);
        let original_effective_model = self.resolve_effective_brain_model(&policy, &sid);
        let mut effective_model = original_effective_model.clone();
        let mut model_downgrade_reason: Option<String> = None;
        if !force
            && is_low_priority_autonomy_mode(mode)
            && sensor.router_quota_throttling.downgrade_low_priority_model
        {
            let degraded_models: Vec<String> = sensor.llm_health["models"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter(|m| m["degraded"].as_bool().unwrap_or(false))
                        .filter_map(|m| m["model_id"].as_str().map(ToOwned::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let model_groups = self.load_model_groups_best_effort();
            let configured_light = self.configured_lightweight_autonomy_model();
            if let Some(selected) = select_low_priority_model(
                &effective_model,
                &sensor.router_quota_throttling,
                sensor.router_quota.as_ref(),
                &model_groups,
                &sensor.llm_healthy_models,
                &degraded_models,
                &sensor.quota_exhausted_models,
                configured_light.as_deref(),
            ) {
                tracing::info!(
                    mode = mode.as_str(),
                    from_model = %effective_model,
                    to_model = %selected.model_id,
                    reason = %selected.reason,
                    "hub autonomy downgraded low-priority pulse model due to Router quota throttling"
                );
                effective_model = selected.model_id.clone();
                brain_model_override = Some(selected.model_id);
                model_downgrade_reason = Some(selected.reason);
            }
        }
        if !force
            && !effective_model.is_empty()
            && sensor
                .quota_exhausted_models
                .iter()
                .any(|m| m.eq_ignore_ascii_case(&effective_model))
        {
            return Ok(json!({
                "ok": true,
                "skipped": "brain_model_quota_exhausted",
                "model": effective_model,
                "mode": mode.as_str(),
            }));
        }
        {
            let mut active = self
                .0
                .active_autonomy_run
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *active = Some(ActiveAutonomyRun {
                mode: mode.as_str().to_owned(),
                session_id: sid.clone(),
                trigger_reason: trigger_reason.to_owned(),
                started_at: now.to_rfc3339(),
            });
        }
        let _active_guard = ActiveRunDropGuard { svc: self.clone() };
        self.0.bus.emit_gatekeeper_updated();

        let budget = compute_autonomy_cycle_budget(mode, policy.cycle_timeout_secs);
        let prompt = build_autonomy_cycle_prompt(
            self.workspace_root(),
            mode,
            trigger_reason,
            now,
            &policy,
            &sensor,
        );
        let goal = format!("智能中枢自主运行：{}", mode.label());
        let timeout = Duration::from_secs(budget.hard_timeout_secs);
        let outcome = if policy.fixed_brain_windows {
            self.run_fixed_brain_turn(
                &sid,
                &goal,
                brain_model_override,
                prompt,
                timeout,
                policy.brain_max_hot_entries,
            )
            .await
        } else {
            self.open_and_run_background_turn_with_model(
                &sid,
                &goal,
                "hub_autonomy",
                brain_model_override,
                prompt,
                timeout,
            )
            .await
        };

        let finished_at = Utc::now();
        let (decision_status, status_str, summary) = match &outcome {
            Ok(out) => {
                let text = out.content.trim();
                let snippet: String = text.chars().take(240).collect();
                let sum = if snippet.is_empty() {
                    format!("完成自主循环（{}）", mode.label())
                } else {
                    snippet
                };
                (HubDecisionStatus::AutoResolved, "auto_resolved", sum)
            }
            Err(err) if err == "timed_out" => (
                HubDecisionStatus::TimedOut,
                "timed_out",
                format!(
                    "自主循环超时（{}s）：{}",
                    budget.hard_timeout_secs,
                    mode.label()
                ),
            ),
            Err(err) => (
                HubDecisionStatus::Escalated,
                "error",
                format!("自主循环执行异常（{}）：{err}", mode.label()),
            ),
        };

        let (next_state, transient_upstream_error) = {
            let mut guard = self
                .0
                .autonomy_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let outcome_ref = match &outcome {
                Ok(_) => Ok(()),
                Err(err) => Err(err.as_str()),
            };
            let is_transient = apply_autonomy_cycle_outcome(
                &mut guard,
                mode,
                outcome_ref,
                status_str,
                &summary,
                finished_at,
            );
            (guard.clone(), is_transient)
        };

        if let Err(err) = HubDecisionStore::save_autonomy_state(&self.0.config, &next_state) {
            tracing::warn!(%err, "failed persisting hub autonomy state");
        }

        let rec = HubDecisionRecord::new(
            HubDecisionKind::Autonomy,
            &sid,
            HUB_AGENT_ID,
            format!("[{}] {}", mode.label(), summary),
            decision_status,
            json!({
                "mode": mode.as_str(),
                "trigger_reason": trigger_reason,
                "force": force,
                "cycle_budget": budget,
                "health_alerts": sensor.health_alerts,
                "transient_upstream_error": transient_upstream_error,
                "router_quota_severity": sensor.router_quota_throttling.severity,
                "model_downgraded": model_downgrade_reason.is_some(),
                "downgraded_from_model": model_downgrade_reason.as_ref().map(|_| &original_effective_model),
                "downgraded_to_model": model_downgrade_reason.as_ref().map(|_| &effective_model),
                "model_downgrade_reason": model_downgrade_reason,
            }),
            summary.clone(),
            false,
        );
        drop(_active_guard);
        self.record_decision(&rec);
        self.0.bus.emit_gatekeeper_updated();

        Ok(json!({
            "ok": outcome.is_ok(),
            "mode": mode.as_str(),
            "session_id": sid,
            "fixed_brain": policy.fixed_brain_windows,
            "status": status_str,
            "transient_upstream_error": transient_upstream_error,
            "model_downgraded": model_downgrade_reason.is_some(),
            "effective_model": effective_model,
            "model_downgrade_reason": model_downgrade_reason,
            "summary": summary,
            "state": next_state,
        }))
    }

    pub fn spawn_autonomy_loop(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let svc = self.clone();
        handle.spawn(async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            loop {
                let policy = svc.autonomy_policy();
                let sleep_secs = policy.sensor_interval_secs.clamp(15, 3_600);
                if policy.enabled && !svc.0.runtime.is_draining() && !svc.0.runtime.is_shadow_mode()
                {
                    match svc.run_autonomy_cycle(None, false, "sensor_loop").await {
                        Ok(res) => {
                            if res.get("skipped").is_none() {
                                tracing::info!(
                                    mode = res["mode"].as_str().unwrap_or(""),
                                    status = res["status"].as_str().unwrap_or(""),
                                    "hub autonomous brain cycle completed"
                                );
                            }
                        }
                        Err(err) => {
                            tracing::warn!(%err, "hub autonomous brain cycle error");
                        }
                    }
                }
                tokio::time::sleep(Duration::from_secs(sleep_secs)).await;
            }
        });
    }
}

/// Probe every routable LLM gateway URL and return per-gateway failure
/// descriptions for unreachable hosts. Used by `sense_system` (L2 alerting)
/// and unit-tested in isolation so the circuit does not need a full
/// `HubControlService` fixture.
pub fn detect_unreachable_gateways(urls: Vec<String>) -> Vec<String> {
    let mut unreachable_gateways: Vec<String> = Vec::new();
    for url in urls {
        if let Err(probe_err) = probe_gateway_reachable_sync(&url) {
            unreachable_gateways.push(format!("{url}: {probe_err}"));
        }
    }
    unreachable_gateways
}

fn build_autonomy_cycle_prompt(
    workspace_root: &std::path::Path,
    mode: HubAutonomyMode,
    trigger_reason: &str,
    now: DateTime<Utc>,
    policy: &HubAutonomyPolicy,
    sensor: &HubSensorReport,
) -> String {
    let budget = compute_autonomy_cycle_budget(mode, policy.cycle_timeout_secs);
    let sensor_json = serde_json::to_string_pretty(sensor).unwrap_or_else(|_| "{}".to_owned());
    let mind_files = mind::list_mind_files(workspace_root)
        .map(|items| {
            items
                .into_iter()
                .filter_map(|v| {
                    let name = v["name"].as_str()?;
                    let size = v["size_bytes"].as_u64().unwrap_or(0);
                    Some(format!("- `{name}` ({size} bytes)"))
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_else(|_| "- `VISION_ROADMAP.md`\n- `EXECUTION_PLAN.md`\n- `EXPLORATION_LAB.md`\n- `REFLECTION_LOG.md`".to_owned());

    let mode_instructions = match mode {
        HubAutonomyMode::SelfHeal => format!(
            "### 本轮模式：系统自愈与故障清零（`self_heal`）\n\
             1. **单轮只聚焦最紧迫的 1~{} 个核心告警**（按优先级：`open_triad_circuits` → `stalled_tasks` → `unattended_reviewing_tasks` → 新增 `recent_incident_timeouts` / `recent_friction_count`），其余低优观察项留待下轮，不展开全盘深挖。\n\
             2. **复用已注入传感器快照，减少探针**：若确需补充全局上下文，最多调用 1 次默认紧凑版 `hub_overview`（不要开 `verbose_triad=true` 或 `verbose_friction=true`）；禁止反复执行同类 sqlite/git/bash 探针或长耗时脚本。\n\
             3. **快速分步处置**：若存在 Triad 熔断且 LLM 已恢复（`llm_all_degraded == false`），当 `allow_auto_circuit_reset={}` 且确认为可恢复原因时调用 `hub_trigger_evolution(action=\"reset_circuit\", target_agent_id=...)`；对卡住任务或待复测断链，通过 `hub_manage_experts` / `hub_manage_tasks` 修正或建 `kind=\"bug\"` 单，并最多调用 1 次 `hub_manage_tasks(action=\"reconcile\")`。\n\
             4. **先落盘、早收口**：拿到核心判据与处置结果后，立即将精简结论（≤15 行）追加到 `hub_strategic_mind(action=\"append\", file=\"REFLECTION_LOG.md\", ...)`（必要时顺手更新 `EXECUTION_PLAN.md`），随后直接输出最终总结结束本轮。",
            budget.max_focus_items,
            policy.allow_auto_circuit_reset
        ),
        HubAutonomyMode::TacticalPlan => {
            "### 本轮模式：短期计划与全局推进（`tactical_plan`）\n\
             1. 调用 `hub_strategic_mind(action=\"read\", file=\"VISION_ROADMAP.md\")` 与 `EXECUTION_PLAN.md`，并按需用 `hub_strategic_mind(action=\"read_project_doc\", ...)` 核对活跃项目的 `ROADMAP.md` / `PLAN.md`。\n\
             2. 调用 `hub_overview` 盘点跨项目在途任务、积压卡片（`backlog`）、缺编体验官项目（`projects_missing_reviewer`）与高频摩擦。\n\
             3. 统筹推进：对缺体验官或负责人的活跃项目可用 `hub_manage_projects(action=\"provision_reviewer\"/\"provision_owner\")` 配齐编排；对高价值缺陷/工程任务通过 `hub_manage_tasks` 创建或流转推进，并调用 `hub_manage_tasks(action=\"reconcile\")`；注意尊重项目工作区状态（勿在未收敛脏改动的项目强行并发冲突任务）。\n\
             4. 用 `hub_strategic_mind(action=\"write\", file=\"EXECUTION_PLAN.md\", ...)` 更新短期作战板。"
                .to_owned()
        }
        HubAutonomyMode::SelfReflect => format!(
            "### 本轮模式：深度自省与迭代进化（`self_reflect`）\n\
             1. 读取 `REFLECTION_LOG.md`（`hub_strategic_mind`）与 `hub_overview` / `hub_trigger_evolution(action=\"overview\")`，复盘近期后台分诊超时、代决质量、专家工具摩擦与 Triad 进化产出。\n\
             2. 总结可长期复用的判断规则或故障教训，调用 `memory_write` 写入热记忆，并将系统性改进计划追加到 `REFLECTION_LOG.md`。\n\
             3. 若发现平台级真实缺陷或内核摩擦痛点，通过 `hub_manage_tasks(action=\"create\", kind=\"bug\", ...)` 提单给对应项目负责人修复。\n\
             4. 当 `allow_self_evolution={}` 时，对近期摩擦较多的高价值专家或 `intelligence-hub` 自身调用 `hub_trigger_evolution(action=\"trigger\", target_agent_id=...)` 发起一次三方进化自优化。",
            policy.allow_self_evolution
        ),
        HubAutonomyMode::StrategicExplore => format!(
            "### 本轮模式：长期规划与未来探索（`strategic_explore`）\n\
             1. 读取 `VISION_ROADMAP.md` 与 `EXPLORATION_LAB.md`，审视当前系统能力版图、插件生态与项目长远瓶颈。\n\
             2. 当 `allow_web_exploration={}` 时，结合 `web_search` / `web_fetch`、`hub_manage_plugins(action=\"list_market\")` 与 `capability_registry(action=\"list\")` 调研前沿工程工具、开源生态或 MCP 能力，思考未来 1~3 个月的高价值演进方向。\n\
             3. 将探索假设、评估结论与后续实验方案写入 `EXPLORATION_LAB.md`，并更新 `VISION_ROADMAP.md` 的长期路线与未来推演；若有成熟可落地的新能力或长期项目单，可孵化/验证插件与技能或提报结构化任务。\n\
             4. 若策略允许 `notify_digest={}` 且确有高价值战略进展，可发一条精炼 L1 摘要 `hub_publish_user_notice(level=\"l1\", ...)`。",
            policy.allow_web_exploration, policy.notify_digest
        ),
    };

    let central_note = if policy.hub_only_orchestration {
        "\n\n### 统管模式已开启（`hub_only_orchestration = true`）\n\
         - 当前已关闭后台自动盲目拉单（事件/定时器/回合完成自动 `reconcile`）、子智能体个人触发器、子智能体独立 `cron` 定时任务以及 Triad 每次对话后自动复盘。\n\
         - 所有推进节奏完全由你（智能中枢）集中统筹：不要给业务专家新建独立 `cron`；需要推进工单时由你挑选具体任务调用 `hub_manage_tasks(action=\"dispatch\", task_id=...)` 或 `hub_manage_tasks(action=\"reconcile\")`；需要路线图评审时按需委派 `product-experience-officer`；需要进化时在反思环节挑选高价值专家调用 `hub_trigger_evolution(action=\"trigger\", target_agent_id=...)`。"
    } else {
        ""
    };

    let freeze_note = if sensor.feature_freeze_active {
        format!(
            "\n\n### [硬闸门 · 债务熔断 FEATURE FREEZE 已激活]\n\
             触发原因：\n- {}\n\
             约束：当前禁止新增非修债/非收敛型新特性探索单；请优先收口脏工作树提交、修复阻塞 Bug 与恢复基线。",
            sensor.feature_freeze_reasons.join("\n- ")
        )
    } else {
        String::new()
    };

    let quota_throttle_note = if sensor.router_quota_throttling.defer_strategic_explore
        || sensor.router_quota_throttling.downgrade_low_priority_model
    {
        format!(
            "\n\n### [Router 额度节流已激活]\n\
             - {}\n\
             - 约束：请保持本轮执行简洁，不发起非紧急探索型长链任务，优先保留高阶额度给主人对话与高优研发。",
            sensor
                .router_quota_throttling
                .throttle_reason
                .as_deref()
                .unwrap_or("Router 额度吃紧，已启用低优后台任务降档节流")
        )
    } else {
        String::new()
    };

    let budget_guard_note = format!(
        "\n\n### 预算上限与早收敛纪律（防超时）\n\
         - 本轮硬超时：`{}s`；软收口线：`{}s`；建议工具调用上限：`≤ {}` 次；单轮聚焦上限：`≤ {}` 个核心事项。\n\
         - **先落盘再深挖**：关键判据到手后优先写入 `REFLECTION_LOG.md` / `memory_write`，避免拖到硬超时导致结论蒸发。\n\
         - **接近预算立即收口**：一旦耗时接近 `{}s` 或工具调用接近 `{}` 次，立刻停止新增只读探针，直接总结已完成动作与遗留项结束本轮。\n\
         - **禁止长耗时重活**：严禁在自主循环中直接执行全仓编译/回归测试（如 `cargo build` / `cargo test` / `pnpm build` / e2e）或反复探针轮询；需要研发修复或重验证时，通过 `hub_manage_tasks` 创建/委派工单。",
        budget.hard_timeout_secs,
        budget.soft_wrap_up_secs,
        budget.target_max_tool_calls,
        budget.max_focus_items,
        budget.soft_wrap_up_secs,
        budget.target_max_tool_calls,
    );

    format!(
        "[智能中枢自主大脑 · {}]\n\
         - 模式：`{}`\n\
         - 触发来源：`{trigger_reason}`\n\
         - 当前时间：UTC {}（本地 {}）\n\n\
         ### 战略活记忆文档（`_ai/hub-mind/`）\n\
         {mind_files}\n\n\
         ### 当前 0-Token 实时传感器快照\n\
         ```json\n{sensor_json}\n```\n\n\
         {mode_instructions}{budget_guard_note}{central_note}{freeze_note}{quota_throttle_note}\n\n\
         ### 铁律与安全红线\n\
         - 绝不执行 `git push`、绝不直接修改 Prod（`promote-prod` 需人类拍板）、绝不越过安全审批红线；\n\
         - 不直接替项目研发专家长期写业务代码，重工程交付一律经 `hub_manage_tasks` 或 `hub_orchestrate` 委派；\n\
         - 保持结果真实可验证，简明扼要输出本轮真实改动与结论。",
        mode.label(),
        mode.as_str(),
        now.to_rfc3339(),
        format_local_time(now),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        apply_autonomy_cycle_outcome, build_autonomy_cycle_prompt, compute_autonomy_cycle_budget,
        compute_error_backoff_secs, is_transient_upstream_cycle_error, probe_git_dirty_repos,
        select_due_mode, HubAutonomyMode, HubSensorReport,
    };
    use crate::hub_control::store::{HubAutonomyPersistedState, HubAutonomyPolicy};
    use chrono::{DateTime, Duration, Utc};
    use std::process::Command;
    use tempfile::tempdir;

    fn fresh_recent_state(now: DateTime<Utc>) -> HubAutonomyPersistedState {
        let recent = (now - Duration::minutes(10)).to_rfc3339();
        HubAutonomyPersistedState {
            budget_day: now.format("%Y-%m-%d").to_string(),
            cycles_today: 1,
            last_self_heal_at: Some((now - Duration::hours(1)).to_rfc3339()),
            last_tactical_at: Some(recent.clone()),
            last_reflect_at: Some(recent.clone()),
            last_explore_at: Some(recent.clone()),
            last_cycle_at: Some(recent),
            ..Default::default()
        }
    }

    #[test]
    fn select_due_mode_ignores_quota_and_gateway_only_health_alerts() {
        let now = Utc::now();
        let policy = HubAutonomyPolicy::autonomous_default();
        let state = fresh_recent_state(now);
        let sensor = HubSensorReport {
            quota_exhausted_models: vec!["MiniMax-M4".to_owned()],
            health_alerts: vec![
                "LLM 网关不可达（TCP 探测失败）：http://127.0.0.1:9999".to_owned(),
                "LLM 模型配额/计费耗尽（建议切换备用模型）：MiniMax-M4".to_owned(),
            ],
            ..Default::default()
        };

        assert_eq!(select_due_mode(&policy, &state, &sensor, now), None);
    }

    #[test]
    fn select_due_mode_requires_newer_incident_or_friction_before_retriggering_self_heal() {
        let now = Utc::now();
        let policy = HubAutonomyPolicy::autonomous_default();
        let state = fresh_recent_state(now);

        let stale_sensor = HubSensorReport {
            recent_incident_timeouts: 10,
            latest_incident_timeout_at: Some((now - Duration::hours(2)).to_rfc3339()),
            recent_friction_count: 8,
            latest_friction_at: Some((now - Duration::hours(2)).to_rfc3339()),
            ..Default::default()
        };
        assert_eq!(select_due_mode(&policy, &state, &stale_sensor, now), None);

        let fresh_sensor = HubSensorReport {
            recent_incident_timeouts: 3,
            latest_incident_timeout_at: Some((now - Duration::minutes(5)).to_rfc3339()),
            ..Default::default()
        };
        assert_eq!(
            select_due_mode(&policy, &state, &fresh_sensor, now),
            Some(HubAutonomyMode::SelfHeal)
        );
    }

    #[test]
    fn select_due_mode_honors_error_backoff_and_debt_freeze() {
        let now = Utc::now();
        let policy = HubAutonomyPolicy::autonomous_default();

        // Active error backoff blocks any wakeups.
        let mut backoff_state = fresh_recent_state(now);
        backoff_state.last_tactical_at = Some((now - Duration::hours(3)).to_rfc3339());
        backoff_state.backoff_until = Some((now + Duration::minutes(5)).to_rfc3339());
        assert_eq!(
            select_due_mode(&policy, &backoff_state, &HubSensorReport::default(), now),
            None
        );

        // Debt freeze blocks StrategicExplore even when due.
        let mut explore_due_state = fresh_recent_state(now);
        explore_due_state.last_explore_at = Some((now - Duration::days(3)).to_rfc3339());
        let frozen_sensor = HubSensorReport {
            feature_freeze_active: true,
            feature_freeze_reasons: vec!["dirty > 50".to_owned()],
            ..Default::default()
        };
        assert_eq!(
            select_due_mode(&policy, &explore_due_state, &frozen_sensor, now),
            None
        );
        assert_eq!(
            select_due_mode(&policy, &explore_due_state, &HubSensorReport::default(), now),
            Some(HubAutonomyMode::StrategicExplore)
        );
    }

    #[test]
    fn select_due_mode_defers_strategic_explore_on_router_quota_throttle_and_unfreezes_on_recovery()
    {
        use crate::hub_control::router_quota::{
            evaluate_router_quota_throttling, parse_router_status_json,
        };
        use serde_json::json;

        let now = Utc::now();
        let policy = HubAutonomyPolicy::autonomous_default();
        let mut explore_due_state = fresh_recent_state(now);
        explore_due_state.last_explore_at = Some((now - Duration::days(3)).to_rfc3339());

        // 1. Warn 态：写入 health_alerts，但不阻塞 StrategicExplore
        let warn_snap = parse_router_status_json(
            "http://127.0.0.1:20168",
            &json!({
                "alerts": [{ "upstream": "minimax-main", "level": "warn" }],
                "depleted_upstreams": [],
                "recommended_tier": "normal"
            }),
        )
        .unwrap();
        let warn_decision = evaluate_router_quota_throttling(Some(&warn_snap));
        let warn_sensor = HubSensorReport {
            health_alerts: warn_decision.health_alerts.clone(),
            router_quota: Some(warn_snap),
            router_quota_throttling: warn_decision,
            ..Default::default()
        };
        assert_eq!(
            select_due_mode(&policy, &explore_due_state, &warn_sensor, now),
            Some(HubAutonomyMode::StrategicExplore)
        );

        // 2. Restricted 态：自动暂缓 StrategicExplore，且不误触发 SelfHeal
        let restricted_snap = parse_router_status_json(
            "http://127.0.0.1:20168",
            &json!({
                "alerts": [{ "upstream": "minimax-main", "level": "exhausted" }],
                "depleted_upstreams": [{ "upstream": "minimax-main" }],
                "recommended_tier": "restricted"
            }),
        )
        .unwrap();
        let restricted_decision = evaluate_router_quota_throttling(Some(&restricted_snap));
        let restricted_sensor = HubSensorReport {
            health_alerts: restricted_decision.health_alerts.clone(),
            router_quota: Some(restricted_snap),
            router_quota_throttling: restricted_decision,
            ..Default::default()
        };
        assert_eq!(
            select_due_mode(&policy, &explore_due_state, &restricted_sensor, now),
            None
        );

        // 同时：当 SelfReflect 到期时仍允许执行（后续在 run_autonomy_cycle 中降档选型）
        let mut reflect_due_state = explore_due_state.clone();
        reflect_due_state.last_reflect_at = Some((now - Duration::hours(8)).to_rfc3339());
        assert_eq!(
            select_due_mode(&policy, &reflect_due_state, &restricted_sensor, now),
            Some(HubAutonomyMode::SelfReflect)
        );

        // 3. 额度恢复 normal 后自动解冻，StrategicExplore 恢复可调度
        let recovered_snap = parse_router_status_json(
            "http://127.0.0.1:20168",
            &json!({
                "alerts": [],
                "depleted_upstreams": [],
                "recommended_tier": "normal"
            }),
        )
        .unwrap();
        let recovered_decision = evaluate_router_quota_throttling(Some(&recovered_snap));
        let recovered_sensor = HubSensorReport {
            health_alerts: recovered_decision.health_alerts.clone(),
            router_quota: Some(recovered_snap),
            router_quota_throttling: recovered_decision,
            ..Default::default()
        };
        assert_eq!(
            select_due_mode(&policy, &explore_due_state, &recovered_sensor, now),
            Some(HubAutonomyMode::StrategicExplore)
        );
    }

    #[test]
    fn error_backoff_scales_exponentially_with_cap() {
        assert_eq!(compute_error_backoff_secs(1), 60);
        assert_eq!(compute_error_backoff_secs(2), 120);
        assert_eq!(compute_error_backoff_secs(3), 240);
        assert_eq!(compute_error_backoff_secs(4), 480);
        assert_eq!(compute_error_backoff_secs(5), 960);
        assert_eq!(compute_error_backoff_secs(6), 1_800);
        assert_eq!(compute_error_backoff_secs(10), 1_800);
    }

    #[test]
    fn probe_git_dirty_repos_counts_uncommitted_files() {
        let dir = tempdir().unwrap();
        let repo_a = dir.path().join("repo-a");
        let repo_b = dir.path().join("repo-b");
        std::fs::create_dir_all(&repo_a).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();

        assert!(Command::new("git")
            .args(["init"])
            .current_dir(&repo_a)
            .output()
            .unwrap()
            .status
            .success());
        assert!(Command::new("git")
            .args(["init"])
            .current_dir(&repo_b)
            .output()
            .unwrap()
            .status
            .success());

        std::fs::write(repo_a.join("a.txt"), "1\n").unwrap();
        std::fs::write(repo_a.join("b.txt"), "2\n").unwrap();

        let debts = probe_git_dirty_repos(&[
            ("repo-a".to_owned(), repo_a),
            ("repo-b".to_owned(), repo_b),
            ("missing".to_owned(), dir.path().join("missing")),
        ]);
        assert_eq!(debts.len(), 1);
        assert_eq!(debts[0].repo, "repo-a");
        assert_eq!(debts[0].dirty_files, 2);
    }

    #[test]
    fn transient_upstream_cycle_error_classifier_covers_infra_and_quota_only() {
        // Positive cases: HTTP 5xx/429, MiniMax 2056 quota, timeout, network failures
        assert!(is_transient_upstream_cycle_error(
            r#"storage error: upstream http 500: {"error":{"message":"已达到 Token Plan 用量上限 (2056)","code":"server_error"}}"#
        ));
        assert!(is_transient_upstream_cycle_error("upstream http 502: Bad Gateway"));
        assert!(is_transient_upstream_cycle_error("HTTP 503 Service Unavailable"));
        assert!(is_transient_upstream_cycle_error("status 504 gateway timeout"));
        assert!(is_transient_upstream_cycle_error("upstream http 429: rate_limit_exceeded"));
        assert!(is_transient_upstream_cycle_error("2056 token plan limit reached"));
        assert!(is_transient_upstream_cycle_error("timed_out"));
        assert!(is_transient_upstream_cycle_error("tcp connect error: connection refused"));
        assert!(is_transient_upstream_cycle_error("network unreachable"));
        assert!(is_transient_upstream_cycle_error("No route to host"));

        // Negative cases: local/business errors must not be misclassified as transient upstream
        assert!(!is_transient_upstream_cycle_error(""));
        assert!(!is_transient_upstream_cycle_error("invalid mode: unknown"));
        assert!(!is_transient_upstream_cycle_error("permission denied writing EXECUTION_PLAN.md"));
        assert!(!is_transient_upstream_cycle_error("json parse failure on task_5001"));
        assert!(!is_transient_upstream_cycle_error("record id 42900 missing"));
    }

    #[test]
    fn upstream_500_and_2056_failures_preserve_daily_budget_while_applying_backoff() {
        let now = Utc::now();
        let mut state = HubAutonomyPersistedState {
            budget_day: now.format("%Y-%m-%d").to_string(),
            cycles_today: 2,
            ..Default::default()
        };

        // Simulate 24 consecutive MiniMax 2056 / HTTP 500 upstream errors
        for i in 1..=24u32 {
            let t = now + Duration::minutes(i as i64);
            let is_transient = apply_autonomy_cycle_outcome(
                &mut state,
                HubAutonomyMode::TacticalPlan,
                Err(r#"upstream http 500: {"error":{"message":"已达到 Token Plan 用量上限 (2056)","code":"server_error"}}"#),
                "error",
                "自主循环执行异常",
                t,
            );
            assert!(is_transient);
            assert_eq!(
                state.cycles_today, 2,
                "transient upstream failure #{i} must not consume cycles_today"
            );
            assert_eq!(state.error_cycles_today, i as usize);
            assert_eq!(state.consecutive_error_cycles, i);
            assert!(state.backoff_until.is_some());
            assert!(
                state.last_tactical_at.is_none(),
                "failed cycle must not advance normal mode timestamp"
            );
        }

        // Backoff blocks immediate re-entry before backoff_until
        let policy = HubAutonomyPolicy::autonomous_default();
        assert_eq!(
            select_due_mode(
                &policy,
                &state,
                &HubSensorReport::default(),
                now + Duration::minutes(25),
            ),
            None
        );

        // Once upstream recovers, effective daily budget is still available and resets backoff
        let recovery_time = now + Duration::hours(2);
        let is_transient = apply_autonomy_cycle_outcome(
            &mut state,
            HubAutonomyMode::TacticalPlan,
            Ok(()),
            "auto_resolved",
            "完成自主循环",
            recovery_time,
        );
        assert!(!is_transient);
        assert_eq!(state.cycles_today, 3);
        assert_eq!(state.error_cycles_today, 24);
        assert_eq!(state.consecutive_error_cycles, 0);
        assert!(state.backoff_until.is_none());
        assert_eq!(state.last_tactical_at.as_deref(), Some(recovery_time.to_rfc3339().as_str()));

        // Non-upstream local failure still counts against daily cycles and triggers backoff
        let local_err_time = recovery_time + Duration::minutes(5);
        let is_transient = apply_autonomy_cycle_outcome(
            &mut state,
            HubAutonomyMode::SelfHeal,
            Err("permission denied writing EXECUTION_PLAN.md"),
            "error",
            "本地配置异常",
            local_err_time,
        );
        assert!(!is_transient);
        assert_eq!(state.cycles_today, 4);
        assert_eq!(state.error_cycles_today, 25);
        assert_eq!(state.consecutive_error_cycles, 1);
        assert!(state.backoff_until.is_some());

        // Day rollover resets both cycles_today and error_cycles_today
        let next_day = local_err_time + Duration::days(1);
        apply_autonomy_cycle_outcome(
            &mut state,
            HubAutonomyMode::TacticalPlan,
            Ok(()),
            "auto_resolved",
            "次日首轮",
            next_day,
        );
        assert_eq!(state.cycles_today, 1);
        assert_eq!(state.error_cycles_today, 0);
    }

    #[test]
    fn self_heal_cycle_budget_and_prompt_enforce_tight_convergence_guardrails() {
        let self_heal_budget = compute_autonomy_cycle_budget(HubAutonomyMode::SelfHeal, 300);
        assert_eq!(self_heal_budget.hard_timeout_secs, 240);
        assert_eq!(self_heal_budget.soft_wrap_up_secs, 144);
        assert!(self_heal_budget.soft_wrap_up_secs < self_heal_budget.hard_timeout_secs);
        assert_eq!(self_heal_budget.target_max_tool_calls, 8);
        assert_eq!(self_heal_budget.max_focus_items, 2);

        // Respects smaller explicit policy timeouts without inflating them
        let tight_budget = compute_autonomy_cycle_budget(HubAutonomyMode::SelfHeal, 120);
        assert_eq!(tight_budget.hard_timeout_secs, 120);
        assert_eq!(tight_budget.soft_wrap_up_secs, 72);

        // Regular autonomy modes keep 300s cap with explicit 70% soft convergence line
        let tactical_budget = compute_autonomy_cycle_budget(HubAutonomyMode::TacticalPlan, 300);
        assert_eq!(tactical_budget.hard_timeout_secs, 300);
        assert_eq!(tactical_budget.soft_wrap_up_secs, 210);
        assert!(tactical_budget.target_max_tool_calls > self_heal_budget.target_max_tool_calls);

        let dir = tempdir().unwrap();
        let policy = HubAutonomyPolicy::autonomous_default();
        let sensor = HubSensorReport::default();
        let now = Utc::now();

        let heal_prompt = build_autonomy_cycle_prompt(
            dir.path(),
            HubAutonomyMode::SelfHeal,
            "sensor_loop",
            now,
            &policy,
            &sensor,
        );
        assert!(heal_prompt.contains("预算上限与早收敛纪律"));
        assert!(heal_prompt.contains("240s"));
        assert!(heal_prompt.contains("144s"));
        assert!(heal_prompt.contains("≤ 8"));
        assert!(heal_prompt.contains("1~2 个核心告警"));
        assert!(heal_prompt.contains("先落盘再深挖"));
        assert!(heal_prompt.contains("cargo build"));
        assert!(heal_prompt.contains("verbose_triad=true"));

        let tactical_prompt = build_autonomy_cycle_prompt(
            dir.path(),
            HubAutonomyMode::TacticalPlan,
            "sensor_loop",
            now,
            &policy,
            &sensor,
        );
        assert!(tactical_prompt.contains("预算上限与早收敛纪律"));
        assert!(tactical_prompt.contains("300s"));
        assert!(tactical_prompt.contains("210s"));
    }
}
