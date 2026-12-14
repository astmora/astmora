use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};

use astmora_core::domain::{
    hub_mind_role_goal, hub_mind_short_label, HubBrainRole, HUB_AGENT_ID, HUB_MIND_SESSION_IDS,
};
use astmora_core::llm::transport::probe_gateway_reachable_sync;

use crate::{
    bus::notices::{AttentionLevel, NewNotice, ServiceNoticeLevel},
    http::runtime_overview::query_llm_health,
};

use super::{
    directives::DirectiveStatus,
    gatekeeper::HubControlService,
    mind,
    router_quota::{
        collect_router_status_origins, evaluate_router_quota_throttling, extract_router_origin,
        probe_router_quota_sync, RouterQuotaSeverity, RouterQuotaSnapshot,
        RouterQuotaThrottlingDecision, ROUTER_QUOTA_CACHE_TTL, ROUTER_QUOTA_PROBE_TIMEOUT,
    },
    store::{HubAutonomyPolicy, HubDecisionStatus},
};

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
    pub quota_exhausted_models: Vec<String>,
    pub open_triad_circuits: Vec<OpenTriadCircuitView>,
    pub recent_incident_timeouts: usize,
    pub recent_friction_count: usize,
    pub health_alerts: Vec<String>,
    pub latest_incident_timeout_at: Option<String>,
    pub latest_friction_at: Option<String>,
    pub dirty_repo_debts: Vec<DirtyRepoDebt>,
    pub feature_freeze_active: bool,
    pub feature_freeze_reasons: Vec<String>,
    pub actionable_self_heal_alerts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub router_quota: Option<RouterQuotaSnapshot>,
    pub router_quota_throttling: RouterQuotaThrottlingDecision,
}

/// 判定会话是否属于系统内省（脑窗/后台/压缩/进化/三方治理）会话，统一委托给内核 SSOT。
pub fn is_system_introspection_session(session_id: &str) -> bool {
    astmora_core::domain::is_hub_introspection_session_id(session_id)
}

/// 直接扫描 `<workspace_root>/projects/*` 下含 `.git` 的真实 git 仓库，用于脏树告警与诊断。
pub fn scan_workspace_project_repos(workspace_root: &Path) -> Vec<(String, PathBuf)> {
    let projects_dir = workspace_root.join("projects");
    let Ok(entries) = std::fs::read_dir(&projects_dir) else {
        return Vec::new();
    };
    let mut repos: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter(|e| e.path().join(".git").exists())
        .filter_map(|e| {
            e.file_name()
                .to_str()
                .map(|name| (name.to_ascii_lowercase(), e.path()))
        })
        .collect();
    repos.sort_by(|a, b| a.0.cmp(&b.0));
    repos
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

/// Probe every routable LLM gateway URL and return per-gateway failure descriptions.
pub fn detect_unreachable_gateways(urls: Vec<String>) -> Vec<String> {
    let mut unreachable_gateways: Vec<String> = Vec::new();
    for url in urls {
        if let Err(probe_err) = probe_gateway_reachable_sync(&url) {
            unreachable_gateways.push(format!("{url}: {probe_err}"));
        }
    }
    unreachable_gateways
}

/// Freshness gate for incident-timeout driven re-dispatch (fb_23651d943837).
///
/// `TimedOut` is a terminal state with no resolution/dedup path, so the 24h counting window
/// alone stays truthy forever and re-triggers the same-fingerprint self-heal directive as soon
/// as the in-memory cooldown expires (or the process restarts and forgets it entirely).
/// Only keep the counted `recent_incident_timeouts` when the LATEST timeout is still fresh
/// (within `INCIDENT_TIMEOUT_FRESHNESS` of `now`); once incidents stop occurring the counter
/// decays to zero and both the sensor health alert and the gatekeeper re-dispatch go quiet
/// together. `latest_incident_timeout_*` display fields stay untouched so "when did the last
/// one happen" remains answerable. Pure DB-derived state recomputed each scan, hence immune
/// to process-restart cooldown amnesia.
pub fn incident_timeout_counter_after_freshness_gate(
    recent_incident_timeouts: usize,
    latest_incident_timeout_dt: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> usize {
    match latest_incident_timeout_dt {
        Some(latest) => (now.signed_duration_since(latest) <= INCIDENT_TIMEOUT_FRESHNESS)
            .then_some(recent_incident_timeouts)
            .unwrap_or(0),
        None => 0,
    }
}

/// Max age of the latest incident timeout for its 24h window count to still count.
const INCIDENT_TIMEOUT_FRESHNESS: chrono::Duration = chrono::Duration::hours(1);

impl HubControlService {
    /// Pure read-only 0-Token scan across LLM health, Triad circuits, Router quota, dirty git
    /// debt, recent timeouts, and friction events (emits zero bus notices).
    pub fn sense_system(&self) -> HubSensorReport {
        self.sense_system_inner(false)
    }

    /// Background 0-Token anomaly scan that also publishes L2 bus notices for unreachable gateways
    /// or quota-exhausted models.
    pub(super) fn sense_system_with_alerts(&self) -> HubSensorReport {
        self.sense_system_inner(true)
    }

    /// Cached non-blocking hint of whether the upstream Router quota is currently throttled.
    pub fn is_router_quota_restricted_cached(&self) -> bool {
        self.0
            .router_quota_cache
            .lock()
            .ok()
            .and_then(|guard| {
                guard.as_ref().and_then(|(ts, snap)| {
                    (ts.elapsed() < ROUTER_QUOTA_CACHE_TTL).then(|| {
                        let decision = evaluate_router_quota_throttling(snap.as_ref());
                        decision.severity == RouterQuotaSeverity::Restricted
                            || decision.defer_strategic_explore
                    })
                })
            })
            .unwrap_or(false)
    }

    fn sense_system_inner(&self, emit_notices: bool) -> HubSensorReport {
        let llm_health = {
            let db = self.0.decisions.shared_db();
            let conn = db.lock().unwrap_or_else(|e| e.into_inner());
            query_llm_health(&conn)
        };
        let crate::autonomy::sensor::LlmHealthSummary {
            llm_all_degraded,
            llm_healthy_models,
            quota_exhausted_models,
        } = crate::autonomy::sensor::summarize_llm_health(&llm_health);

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

        let dirty_repo_debts = {
            let cached = self.0.dirty_repo_cache.lock().ok().and_then(|guard| {
                guard.as_ref().and_then(|(ts, debts)| {
                    (ts.elapsed() < Duration::from_secs(60)).then(|| debts.clone())
                })
            });
            if let Some(debts) = cached {
                debts
            } else {
                let probed =
                    probe_git_dirty_repos(&scan_workspace_project_repos(self.workspace_root()));
                if let Ok(mut guard) = self.0.dirty_repo_cache.lock() {
                    *guard = Some((Instant::now(), probed.clone()));
                }
                probed
            }
        };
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
        // Freshness gate (fb_23651d943837): stale latest timeout (>1h without new incidents)
        // zeroes the 24h counter so terminal TimedOut records cannot keep re-triggering
        // self-heal re-dispatch on every cooldown expiry or process restart.
        recent_incident_timeouts = incident_timeout_counter_after_freshness_gate(
            recent_incident_timeouts,
            latest_incident_timeout_dt,
            now,
        );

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
            if is_system_introspection_session(&f.session_id) {
                continue;
            }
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
        let routable_gateways = self.0.runtime.llm_client().routable_gateway_urls();
        let unreachable_gateways = detect_unreachable_gateways(routable_gateways);
        if !unreachable_gateways.is_empty() {
            let detail = unreachable_gateways.join("；");
            if emit_notices {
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
            }
            health_alerts.push(format!("LLM 网关不可达（TCP 探测失败）：{}", detail));
        }

        let unreachable_origins: HashSet<String> = unreachable_gateways
            .iter()
            .filter_map(|entry| entry.split_once(": ").map(|(url, _)| url))
            .filter_map(extract_router_origin)
            .collect();
        let router_quota = self.probe_router_quota_cached(&unreachable_origins);
        let router_quota_throttling = evaluate_router_quota_throttling(router_quota.as_ref());
        health_alerts.extend(router_quota_throttling.health_alerts.iter().cloned());

        if !quota_exhausted_models.is_empty() {
            let detail = format!(
                "近 1h 该模型全部调用均为计费/配额类错误，网关本身正常；请切换备用模型或升级套餐：{}",
                quota_exhausted_models.join("、")
            );
            if emit_notices {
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
            recent_incident_timeouts,
            recent_friction_count,
            health_alerts,
            latest_incident_timeout_at,
            latest_friction_at,
            dirty_repo_debts,
            feature_freeze_active,
            feature_freeze_reasons,
            actionable_self_heal_alerts,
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

    pub(super) fn probe_router_quota_cached(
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

    pub(super) fn resolve_effective_brain_model(
        &self,
        policy: &HubAutonomyPolicy,
        sid: &str,
    ) -> String {
        if let Ok(Some(session_model)) = self
            .0
            .runtime
            .sessions()
            .list(HUB_AGENT_ID)
            .map(|list| list.into_iter().find(|s| s.id == sid).and_then(|s| s.model))
        {
            return session_model;
        }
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
        llm_health["models"].as_array().is_some_and(|models| {
            models.iter().any(|m| {
                m["quota_exhausted_1h"].as_bool().unwrap_or(false)
                    && m["model_id"]
                        .as_str()
                        .is_some_and(|id| id.eq_ignore_ascii_case(target))
            })
        })
    }

    pub(super) fn build_brain_status_views(&self, policy: &HubAutonomyPolicy) -> Vec<Value> {
        self.build_agent_brain_status_views(HUB_AGENT_ID, policy)
    }

    pub(super) fn build_agent_brain_status_views(
        &self,
        agent_id: &str,
        policy: &HubAutonomyPolicy,
    ) -> Vec<Value> {
        let aid = if agent_id.trim().is_empty() {
            HUB_AGENT_ID
        } else {
            agent_id.trim()
        };
        let is_hub = aid == HUB_AGENT_ID;
        let sessions = self.0.runtime.sessions().list(aid).unwrap_or_default();
        let active_directives = self
            .0
            .directives
            .list_active_directives_for_agent(Some(aid))
            .unwrap_or_default();
        HUB_MIND_SESSION_IDS
            .iter()
            .map(|sid| {
                let summary = sessions.iter().find(|s| s.id == *sid);
                let running = self.0.runtime.is_session_active(aid, sid);
                let queued_count = self.0.directives.count_queued_for_agent_brain(aid, sid);
                let active_dir = active_directives
                    .iter()
                    .find(|d| d.target_brain == *sid && d.status == DirectiveStatus::Running)
                    .or_else(|| active_directives.iter().find(|d| d.target_brain == *sid))
                    .map(|d| {
                        json!({
                            "id": d.id,
                            "agent_id": d.agent_id,
                            "title": d.title,
                            "status": d.status,
                            "started_at": d.started_at,
                        })
                    });
                let role = HubBrainRole::from_session_id(sid);
                let default_goal = if is_hub {
                    hub_mind_role_goal(sid)
                } else {
                    "后台 · 行动执行台与并发分支"
                };
                json!({
                    "agent_id": aid,
                    "session_id": sid,
                    "role": role,
                    "label": hub_mind_short_label(sid),
                    "goal": summary
                        .and_then(|s| s.goal.as_deref())
                        .unwrap_or(default_goal),
                    "exists": summary.is_some(),
                    "running": running,
                    "queued_count": queued_count,
                    "active_directive": active_dir,
                    "engine": summary.map(|s| json!(&s.engine)).unwrap_or(json!({ "type": "api" })),
                    "policy_model": if is_hub { policy.model_for_brain(sid) } else { None },
                    "session_model": summary.and_then(|s| s.model.as_deref()),
                    "entry_count": summary.map(|s| s.entry_count).unwrap_or(0),
                })
            })
            .collect()
    }

    pub fn autonomy_status_snapshot(&self) -> Value {
        let policy = self.autonomy_policy();
        let sensor = self.sense_system();
        let mind_files = mind::list_mind_files(self.workspace_root()).unwrap_or_default();
        let brains = self.build_brain_status_views(&policy);
        let active_directives = self.0.directives.list_active_directives().unwrap_or_default();
        let pending_events_count = self.0.directives.count_pending_main_events();
        json!({
            "policy": policy,
            "brains": brains,
            "active_directives": active_directives,
            "pending_events_count": pending_events_count,
            "sensor": sensor,
            "mind_files": mind_files,
        })
    }

    pub(super) fn compact_autonomy_status_snapshot(&self, sensor: &HubSensorReport) -> Value {
        let policy = self.autonomy_policy();
        let brains = self.build_brain_status_views(&policy);
        let mut sensor_val = serde_json::to_value(sensor).unwrap_or(Value::Null);
        if let Some(obj) = sensor_val.as_object_mut() {
            obj.remove("llm_health");
            obj.remove("open_triad_circuits");
        }
        json!({
            "policy": policy,
            "brains": brains,
            "pending_events_count": self.0.directives.count_pending_main_events(),
            "sensor": sensor_val,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        detect_unreachable_gateways, incident_timeout_counter_after_freshness_gate,
        is_system_introspection_session, probe_git_dirty_repos, scan_workspace_project_repos,
    };
    use chrono::{Duration, Utc};
    use std::process::Command;
    use std::time::Instant;
    use tempfile::tempdir;

    #[test]
    fn dead_gateway_surfaces_as_failure_and_recovery_clears_alerts() {
        let started = Instant::now();
        let unreachable =
            detect_unreachable_gateways(vec!["http://203.0.113.7:8317/v1".to_owned()]);
        assert_eq!(unreachable.len(), 1, "dead gateway must surface");
        assert!(unreachable[0].contains("203.0.113.7"));
        assert!(started.elapsed().as_secs() < 5);

        let live = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = live.local_addr().unwrap().port();
        let empty = detect_unreachable_gateways(vec![format!("http://127.0.0.1:{port}/v1")]);
        assert!(empty.is_empty(), "live gateway must produce no alerts: {empty:?}");
    }

    #[test]
    fn incident_timeout_counter_kept_when_latest_timeout_is_fresh() {
        // fb_23651d943837: latest timeout 59min ago (within 1h) → 24h count retained.
        let now = Utc::now();
        assert_eq!(
            incident_timeout_counter_after_freshness_gate(6, Some(now - Duration::minutes(59)), now),
            6,
            "fresh latest timeout must keep the recent_incident_timeouts count"
        );
    }

    #[test]
    fn incident_timeout_counter_zeroed_when_latest_timeout_is_stale() {
        // Latest timeout 61min ago → stale → count zeroed despite 24h window still containing
        // the records (terminal TimedOut rows must not keep re-arming re-dispatch forever).
        let now = Utc::now();
        assert_eq!(
            incident_timeout_counter_after_freshness_gate(6, Some(now - Duration::minutes(61)), now),
            0,
            "stale latest timeout (>1h) must zero the count"
        );
    }

    #[test]
    fn incident_timeout_counter_exactly_on_freshness_boundary_is_kept() {
        // Exactly 1h: signed_duration == 1h, `<=` boundary is inclusive → retained.
        let now = Utc::now();
        assert_eq!(
            incident_timeout_counter_after_freshness_gate(3, Some(now - Duration::hours(1)), now),
            3,
            "boundary case (exactly 1h) must retain the count (inclusive <=)"
        );
    }

    #[test]
    fn incident_timeout_counter_zero_without_any_timeout() {
        // Zero-timeout baseline: no latest timeout → gate yields 0 regardless of input.
        let now = Utc::now();
        assert_eq!(
            incident_timeout_counter_after_freshness_gate(0, None, now),
            0,
            "no timeout at all must yield 0"
        );
    }

    #[test]
    fn system_introspection_sessions_are_excluded_from_recent_friction() {
        for sid in [
            "brain-research",
            "brain-dispatch",
            "brain-action",
            "brain-forge",
            "brain-ops",
            "mind-tactical",
            "mind-ops",
            "mind-strategy",
            "bg-companion-1234abcd",
            "compact-01930687",
            " compact-064e4f3c ",
        ] {
            assert!(
                is_system_introspection_session(sid),
                "session `{sid}` should be recognized as system introspection"
            );
        }
        for sid in [
            "main",
            "chat-122b1ae9",
            "fork-347ca9b6",
            "job-job_6f1fd17ddd37-a3",
            "MIND-OPS",
        ] {
            assert!(
                !is_system_introspection_session(sid),
                "business session `{sid}` must not be misclassified"
            );
        }
    }

    #[test]
    fn scan_and_probe_git_dirty_repos_counts_uncommitted_files() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path();
        let repo = ws.join("projects").join("demo");
        std::fs::create_dir_all(&repo).unwrap();
        let init = Command::new("git").args(["init", "-q"]).current_dir(&repo).status().unwrap();
        assert!(init.success());
        std::fs::write(repo.join("dirty.txt"), "hello").unwrap();

        let repos = scan_workspace_project_repos(ws);
        assert_eq!(repos.len(), 1);
        let debts = probe_git_dirty_repos(&repos);
        assert_eq!(debts.len(), 1);
        assert_eq!(debts[0].repo, "demo");
        assert_eq!(debts[0].dirty_files, 1);
    }
}
