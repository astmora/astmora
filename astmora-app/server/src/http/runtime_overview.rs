use std::collections::{BTreeMap, HashMap};

use axum::{
    extract::{Query, State},
    http::StatusCode,
    Extension, Json,
};
use chrono::Utc;
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};

use astmora_core::domain::{SessionStatus, MAIN_SESSION_ID};

use crate::{
    browser::BrowserManager,
    triad::TriadService,
};

use super::{ApiError, AppState};

fn canonical_project_slug(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .strip_prefix("projects/")
        .unwrap_or(raw.trim())
        .trim()
        .trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return String::new();
    }
    let last_seg = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).trim();
    let mut slug = String::new();
    for ch in last_seg.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if (ch == '-' || ch == '_' || ch.is_whitespace())
            && !slug.ends_with('-')
            && !slug.is_empty()
        {
            slug.push('-');
        }
    }
    let clean = slug.trim_matches('-').to_owned();
    if !clean.is_empty() && clean.chars().any(|c| c.is_ascii_alphanumeric()) {
        clean
    } else {
        last_seg.to_lowercase()
    }
}

#[derive(Clone, Debug, Default)]
struct SessionLatestTrace {
    tool_name: String,
    status: String,
    created_at: String,
}

fn query_latest_session_traces(conn: &Connection) -> HashMap<(String, String), SessionLatestTrace> {
    let mut map = HashMap::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT agent_id, session_id, name, status, created_at
         FROM trace_spans
         WHERE kind IN ('tool', 'llm')
         ORDER BY id DESC
         LIMIT 400",
    ) else {
        return map;
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
        ))
    }) else {
        return map;
    };
    for row in rows.flatten() {
        let key = (row.0, row.1);
        map.entry(key).or_insert(SessionLatestTrace {
            tool_name: row.2,
            status: row.3,
            created_at: row.4,
        });
    }
    map
}

pub(crate) fn query_llm_health(conn: &Connection) -> Value {
    #[derive(Default)]
    struct ModelAgg {
        total_1h: i64,
        ok_1h: i64,
        error_1h: i64,
        latency_sum_1h: i64,
        latency_cnt_1h: i64,
        total_24h: i64,
        ok_24h: i64,
        error_24h: i64,
        last_error: Option<String>,
        last_error_at: Option<String>,
        last_ok_at: Option<String>,
    }

    let mut by_model: BTreeMap<String, ModelAgg> = BTreeMap::new();

    if let Ok(mut stmt) = conn.prepare(
        "SELECT model_id, status,
                COUNT(*) AS cnt,
                SUM(CASE WHEN latency_ms IS NOT NULL THEN latency_ms ELSE 0 END) AS lat_sum,
                SUM(CASE WHEN latency_ms IS NOT NULL THEN 1 ELSE 0 END) AS lat_cnt,
                MAX(created_at) AS last_at,
                MAX(CASE WHEN status = 'error' THEN error_message ELSE NULL END) AS sample_err
         FROM llm_call_logs
         WHERE created_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-24 hours')
         GROUP BY model_id, status",
    ) {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0).unwrap_or_default(),
                row.get::<_, String>(1).unwrap_or_default(),
                row.get::<_, i64>(2).unwrap_or(0),
                row.get::<_, String>(5).unwrap_or_default(),
                row.get::<_, Option<String>>(6).unwrap_or(None),
            ))
        }) {
            for (model_id, status, cnt, last_at, sample_err) in rows.flatten() {
                if model_id.trim().is_empty() {
                    continue;
                }
                let agg = by_model.entry(model_id).or_default();
                agg.total_24h += cnt;
                if status == "ok" {
                    agg.ok_24h += cnt;
                    if agg.last_ok_at.as_deref().unwrap_or("") < last_at.as_str() {
                        agg.last_ok_at = Some(last_at);
                    }
                } else if status == "error" {
                    agg.error_24h += cnt;
                    if agg.last_error_at.as_deref().unwrap_or("") < last_at.as_str() {
                        agg.last_error_at = Some(last_at);
                        if let Some(err) = sample_err {
                            let clipped: String = err.chars().take(240).collect();
                            agg.last_error = Some(clipped);
                        }
                    }
                }
            }
        }
    }

    if let Ok(mut stmt) = conn.prepare(
        "SELECT model_id, status,
                COUNT(*) AS cnt,
                SUM(CASE WHEN latency_ms IS NOT NULL THEN latency_ms ELSE 0 END) AS lat_sum,
                SUM(CASE WHEN latency_ms IS NOT NULL THEN 1 ELSE 0 END) AS lat_cnt
         FROM llm_call_logs
         WHERE created_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-1 hours')
         GROUP BY model_id, status",
    ) {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0).unwrap_or_default(),
                row.get::<_, String>(1).unwrap_or_default(),
                row.get::<_, i64>(2).unwrap_or(0),
                row.get::<_, i64>(3).unwrap_or(0),
                row.get::<_, i64>(4).unwrap_or(0),
            ))
        }) {
            for (model_id, status, cnt, lat_sum, lat_cnt) in rows.flatten() {
                if model_id.trim().is_empty() {
                    continue;
                }
                let agg = by_model.entry(model_id).or_default();
                agg.total_1h += cnt;
                if status == "ok" {
                    agg.ok_1h += cnt;
                    agg.latency_sum_1h += lat_sum;
                    agg.latency_cnt_1h += lat_cnt;
                } else if status == "error" {
                    agg.error_1h += cnt;
                }
            }
        }
    }

    // Grab the exact most recent error message per model in the last 24h so error detail stays accurate.
    if let Ok(mut stmt) = conn.prepare(
        "SELECT model_id, error_message, created_at
         FROM llm_call_logs
         WHERE status = 'error' AND created_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-24 hours')
         ORDER BY id DESC
         LIMIT 60",
    ) {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0).unwrap_or_default(),
                row.get::<_, Option<String>>(1).unwrap_or(None),
                row.get::<_, String>(2).unwrap_or_default(),
            ))
        }) {
            let mut seen = HashMap::<String, bool>::new();
            for (model_id, err, ts) in rows.flatten() {
                if seen.insert(model_id.clone(), true).is_none() {
                    if let Some(agg) = by_model.get_mut(&model_id) {
                        agg.last_error = err.map(|s| s.chars().take(240).collect());
                        agg.last_error_at = Some(ts);
                    }
                }
            }
        }
    }

    let mut models: Vec<Value> = by_model
        .into_iter()
        .map(|(model_id, agg)| {
            let avg_latency_ms_1h = if agg.latency_cnt_1h > 0 {
                Some(agg.latency_sum_1h / agg.latency_cnt_1h)
            } else {
                None
            };
            // Task #62 (③ 计费类错误不得并入网关健康统计): quota/billing
            // exhaustion (MiniMax 2056 Token Plan cap, insufficient_quota...)
            // is an account-level condition — the gateway and pipeline are
            // healthy. A model whose only 1h errors are quota-class must NOT
            // be flagged `degraded` (which feeds llm_all_degraded and would
            // falsely pause autonomy / misdiagnose a gateway outage). Surface
            // it separately as `quota_exhausted_1h` instead.
            let last_error_is_quota = agg
                .last_error
                .as_deref()
                .is_some_and(astmora_core::llm::is_quota_billing_text);
            let quota_exhausted_1h =
                last_error_is_quota && agg.error_1h > 0 && agg.ok_1h == 0;
            // 24h full-failure guard (hub_overview 2026-12-11 false-recovery gap):
            // a model with zero OK calls in the last 24h, at least 5 errors, and
            // no success after its most recent error (last_ok_at absent or older
            // than last_error_at) must NOT be judged healthy merely because the
            // rolling 1h window has gone quiet. It stays degraded until a fresh
            // successful probe flips ok_24h > 0. Quota/billing exhaustion is an
            // account-level condition (Task #62) and is excluded so gateway
            // health stays clean.
            let full_24h_failure = !last_error_is_quota
                && agg.error_24h >= 5
                && match agg.last_ok_at.as_deref() {
                    None => true,
                    Some(ok_at) => match agg.last_error_at.as_deref() {
                        Some(err_at) => ok_at < err_at,
                        None => true,
                    },
                };
            let degraded = !quota_exhausted_1h
                && ((agg.error_1h > 0 && agg.ok_1h == 0) || full_24h_failure);
            json!({
                "model_id": model_id,
                "total_1h": agg.total_1h,
                "ok_1h": agg.ok_1h,
                "error_1h": agg.error_1h,
                "total_24h": agg.total_24h,
                "ok_24h": agg.ok_24h,
                "error_24h": agg.error_24h,
                "avg_latency_ms_1h": avg_latency_ms_1h,
                "degraded": degraded,
                "quota_exhausted_1h": quota_exhausted_1h,
                "full_24h_failure": full_24h_failure,
                "last_error": agg.last_error,
                "last_error_at": agg.last_error_at,
                "last_ok_at": agg.last_ok_at,
            })
        })
        .collect();
    models.sort_by(|a, b| {
        let a_deg = a["degraded"].as_bool().unwrap_or(false);
        let b_deg = b["degraded"].as_bool().unwrap_or(false);
        b_deg
            .cmp(&a_deg)
            .then_with(|| {
                b["total_1h"]
                    .as_i64()
                    .unwrap_or(0)
                    .cmp(&a["total_1h"].as_i64().unwrap_or(0))
            })
            .then_with(|| {
                b["total_24h"]
                    .as_i64()
                    .unwrap_or(0)
                    .cmp(&a["total_24h"].as_i64().unwrap_or(0))
            })
    });

    json!({
        "models": models,
    })
}

fn query_triad_overview(conn: &Connection) -> Value {
    let mut promoted = 0i64;
    let mut dropped = 0i64;
    let mut noop = 0i64;
    let mut running = 0i64;
    let mut aborted = 0i64;
    // Task #9: per-class failure attribution so pure reviewer timeouts are never
    // conflated with gateway/network outages in triage.
    // Task #62: quota/billing (MiniMax 2056) is its own class — never conflated
    // with gateway health nor silent under "other".
    let mut failure_timeout = 0i64;
    let mut failure_network = 0i64;
    let mut failure_protocol = 0i64;
    let mut failure_storage = 0i64;
    let mut failure_precondition_unmet = 0i64;
    let mut failure_quota_billing = 0i64;
    let mut failure_other = 0i64;

    if let Ok(mut stmt) = conn.prepare(
        "SELECT status, COUNT(*)
         FROM triad_runs
         WHERE created_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-24 hours')
         GROUP BY status",
    ) {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0).unwrap_or_default(),
                row.get::<_, i64>(1).unwrap_or(0),
            ))
        }) {
            for (status, cnt) in rows.flatten() {
                match status.as_str() {
                    "promoted" => promoted += cnt,
                    "dropped" => dropped += cnt,
                    "noop" => noop += cnt,
                    "running" | "in_progress" => running += cnt,
                    "aborted_on_restart" | "aborted" => aborted += cnt,
                    _ => {}
                }
            }
        }
    }

    // Classify dropped-run outcome reasons from the last 24h via the canonical
    // classifier (marker-based; works for both legacy and newly-marked rows).
    if let Ok(mut stmt) = conn.prepare(
        "SELECT outcome_reason FROM triad_runs
         WHERE status = 'dropped'
           AND created_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-24 hours')",
    ) {
        if let Ok(rows) = stmt.query_map([], |row| Ok(row.get::<_, String>(0).unwrap_or_default()))
        {
            for reason in rows.flatten() {
                match crate::triad::classify_triad_failure(&reason) {
                    crate::triad::TriadFailureKind::Timeout => failure_timeout += 1,
                    crate::triad::TriadFailureKind::Network => failure_network += 1,
                    crate::triad::TriadFailureKind::Protocol => failure_protocol += 1,
                    crate::triad::TriadFailureKind::Storage => failure_storage += 1,
                    crate::triad::TriadFailureKind::PreconditionUnmet => {
                        failure_precondition_unmet += 1
                    }
                    crate::triad::TriadFailureKind::QuotaBilling => failure_quota_billing += 1,
                    crate::triad::TriadFailureKind::Recoverable
                    | crate::triad::TriadFailureKind::Other => failure_other += 1,
                }
            }
        }
    }

    let mut recent_runs = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT id, agent_id, source_session_id, phase, status, proposal_kind,
                proposal_title, outcome_reason, promoted_target_kind, promoted_target_id,
                created_at, updated_at
         FROM triad_runs
         ORDER BY updated_at DESC
         LIMIT 15",
    ) {
        if let Ok(rows) = stmt.query_map([], |row| {
            let reason: String = row.get::<_, Option<String>>(7)?.unwrap_or_default();
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "agent_id": row.get::<_, String>(1)?,
                "source_session_id": row.get::<_, String>(2)?,
                "phase": row.get::<_, String>(3)?,
                "status": row.get::<_, String>(4)?,
                "proposal_kind": row.get::<_, String>(5).unwrap_or_default(),
                "proposal_title": row.get::<_, String>(6).unwrap_or_default(),
                "outcome_reason": reason.chars().take(200).collect::<String>(),
                "promoted_target_kind": row.get::<_, Option<String>>(8).unwrap_or(None),
                "promoted_target_id": row.get::<_, Option<String>>(9).unwrap_or(None),
                "created_at": row.get::<_, String>(10)?,
                "updated_at": row.get::<_, String>(11)?,
            }))
        }) {
            recent_runs.extend(rows.flatten());
        }
    }

    json!({
        "last_24h": {
            "promoted": promoted,
            "dropped": dropped,
            "noop": noop,
            "running": running,
            "aborted": aborted,
            "dropped_failure_kinds": {
                "timeout": failure_timeout,
                "network": failure_network,
                "protocol": failure_protocol,
                "storage": failure_storage,
                "precondition_unmet": failure_precondition_unmet,
                "quota_billing": failure_quota_billing,
                "other": failure_other,
            },
        },
        "recent_runs": recent_runs,
    })
}

fn query_background_tasks(conn: &Connection) -> (Value, Value) {
    let mut compact_total = 0i64;
    let mut compact_failed = 0i64;
    let mut compact_recent = Vec::new();

    if let Ok(mut stmt) = conn.prepare(
        "SELECT id, status, target_agent_id, target_session_id, error, created_at, updated_at
         FROM hub_tasks
         WHERE kind = 'session_compact' AND created_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-24 hours')
         ORDER BY created_at DESC
         LIMIT 10",
    ) {
        if let Ok(rows) = stmt.query_map([], |row| {
            let status: String = row.get(1)?;
            Ok((
                status.clone(),
                json!({
                    "id": row.get::<_, String>(0)?,
                    "status": status,
                    "agent_id": row.get::<_, String>(2).unwrap_or_default(),
                    "session_id": row.get::<_, String>(3).unwrap_or_default(),
                    "error": row.get::<_, Option<String>>(4).unwrap_or(None),
                    "created_at": row.get::<_, String>(5)?,
                    "updated_at": row.get::<_, String>(6)?,
                }),
            ))
        }) {
            for (status, val) in rows.flatten() {
                compact_total += 1;
                if status == "failed" {
                    compact_failed += 1;
                }
                if compact_recent.len() < 6 {
                    compact_recent.push(val);
                }
            }
        }
    }

    let mut schedules = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT id, agent_id, kind, status, cron, next_fire_at, last_fired_at,
                fire_count, last_error, content
         FROM schedules
         WHERE status IN ('active', 'pending')
         ORDER BY next_fire_at ASC
         LIMIT 20",
    ) {
        if let Ok(rows) = stmt.query_map([], |row| {
            let content: String = row.get::<_, String>(9).unwrap_or_default();
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "agent_id": row.get::<_, String>(1)?,
                "kind": row.get::<_, String>(2)?,
                "status": row.get::<_, String>(3)?,
                "cron": row.get::<_, Option<String>>(4).unwrap_or(None),
                "next_fire_at": row.get::<_, Option<String>>(5).unwrap_or(None),
                "last_fired_at": row.get::<_, Option<String>>(6).unwrap_or(None),
                "fire_count": row.get::<_, i64>(7).unwrap_or(0),
                "last_error": row.get::<_, Option<String>>(8).unwrap_or(None),
                "content": content.chars().take(140).collect::<String>(),
            }))
        }) {
            schedules.extend(rows.flatten());
        }
    }

    (
        json!({
            "total_24h": compact_total,
            "failed_24h": compact_failed,
            "recent": compact_recent,
        }),
        json!(schedules),
    )
}

/// `GET /api/runtime/overview`
///
/// Unified real-time operations snapshot combining runtime health, autonomy swimlanes,
/// active agent sessions, per-issue execution telemetry, LLM model health, Triad
/// self-evolution status, background tasks, and chronological activity feed.
pub async fn get_runtime_overview(
    State(state): State<AppState>,
    Extension(triad): Extension<TriadService>,
    Extension(browser): Extension<BrowserManager>,
) -> Json<Value> {
    let runtime_status = state.runtime.runtime_status();
    let default_model = state.llm.api().default_model().to_owned();

    let (latest_traces, llm_health, triad_db, compacts, schedules) = {
        let conn = state.shared_db.lock().unwrap_or_else(|e| e.into_inner());
        let latest_traces = query_latest_session_traces(&conn);
        let llm_health = query_llm_health(&conn);
        let triad_db = query_triad_overview(&conn);
        let (compacts, schedules) = query_background_tasks(&conn);
        (latest_traces, llm_health, triad_db, compacts, schedules)
    };

    let agent_list = state.runtime.agents().list().unwrap_or_default();
    let mut agent_primary_project: HashMap<String, String> = HashMap::new();
    let mut agents_json = Vec::with_capacity(agent_list.len());
    let mut live_runs: Vec<Value> = Vec::new();

    for agent in &agent_list {
        let owned_slugs: Vec<String> = agent
            .owned_projects
            .iter()
            .map(|p| canonical_project_slug(p))
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(first) = owned_slugs.first() {
            agent_primary_project.insert(agent.id.clone(), first.clone());
        }
    }

    for agent in &agent_list {
        let model = agent
            .model
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or(&default_model)
            .to_owned();
        let category = agent.effective_category().to_owned();
        let primary_proj = agent_primary_project
            .get(&agent.id)
            .cloned()
            .unwrap_or_default();

        let sessions = state.runtime.sessions().list(&agent.id).unwrap_or_default();
        let mut active_sessions = Vec::new();
        for sess in sessions {
            if sess.status == SessionStatus::Closed || sess.status == SessionStatus::Retired {
                continue;
            }
            let is_active = state.runtime.is_session_active(&agent.id, &sess.id);
            let updated_iso = sess.updated_at.to_rfc3339();
            if is_active {
                let tr = latest_traces.get(&(agent.id.clone(), sess.id.clone()));
                active_sessions.push(json!({
                    "id": sess.id,
                    "goal": sess.goal,
                    "updated_at": updated_iso,
                    "last_tool": tr.map(|t| t.tool_name.as_str()),
                    "last_tool_status": tr.map(|t| t.status.as_str()),
                    "last_trace_at": tr.map(|t| t.created_at.as_str()),
                }));

                if !sess.id.starts_with("compact-") {
                    let goal_str = sess.goal.as_deref().unwrap_or("").trim();
                    let run_kind = if sess.id.starts_with("group-") {
                        "group"
                    } else {
                        "session"
                    };
                    let run_project_slug = if primary_proj.is_empty() {
                        "system".to_owned()
                    } else {
                        primary_proj.clone()
                    };
                    let run_project_name = if run_project_slug == "system" {
                        "系统 / 通用".to_owned()
                    } else {
                        run_project_slug.clone()
                    };
                    let title = if !goal_str.is_empty() {
                        goal_str.to_owned()
                    } else if sess.id == MAIN_SESSION_ID {
                        format!("{} · 主会话实时执行", agent.name)
                    } else {
                        format!("{} · 实时会话 ({})", agent.name, sess.id)
                    };
                    live_runs.push(json!({
                        "id": format!("session:{}:{}", agent.id, sess.id),
                        "kind": run_kind,
                        "project_slug": run_project_slug,
                        "project_name": run_project_name,
                        "agent_id": agent.id,
                        "agent_name": agent.name,
                        "agent_category": category,
                        "model": model,
                        "session_id": sess.id,
                        "title": title,
                        "goal": sess.goal,
                        "last_tool": tr.map(|t| t.tool_name.as_str()),
                        "last_tool_status": tr.map(|t| t.status.as_str()),
                        "last_trace_at": tr.map(|t| t.created_at.as_str()),
                        "updated_at": updated_iso,
                        "triad_phase": Value::Null,
                    }));
                }
            }
        }

        let baton = triad.baton_state(&agent.id);
        if baton.active {
            let triad_slug = if primary_proj.is_empty() {
                "system".to_owned()
            } else {
                primary_proj.clone()
            };
            let triad_proj_name = if triad_slug == "system" {
                "系统 / 通用".to_owned()
            } else {
                triad_slug.clone()
            };
            let phase_label = baton.active_phase.as_deref().unwrap_or("running");
            live_runs.push(json!({
                "id": format!("triad:{}", agent.id),
                "kind": "triad",
                "project_slug": triad_slug,
                "project_name": triad_proj_name,
                "agent_id": agent.id,
                "agent_name": agent.name,
                "agent_category": category,
                "model": model,
                "session_id": Value::Null,
                "title": format!("{} · Triad 自我进化 ({})", agent.name, phase_label),
                "goal": Value::Null,
                "last_tool": baton.active_role,
                "last_tool_status": "ok",
                "last_trace_at": Value::Null,
                "updated_at": Utc::now().to_rfc3339(),
                "triad_phase": baton.active_phase,
            }));
        }

        agents_json.push(json!({
            "id": agent.id,
            "name": agent.name,
            "nickname": agent.nickname,
            "category": category,
            "model": model,
            "owned_projects": agent.owned_projects,
            "running": !active_sessions.is_empty(),
            "active_sessions": active_sessions,
            "triad_active": baton.active,
            "triad_phase": baton.active_phase,
            "triad_role": baton.active_role,
        }));
    }

    live_runs.sort_by(|a, b| {
        b["updated_at"]
            .as_str()
            .unwrap_or("")
            .cmp(a["updated_at"].as_str().unwrap_or(""))
    });

    let notices_list = state.bus.list_notices(12).ok();
    let notices_json = match notices_list {
        Some(list) => json!({
            "unread_count": list.unread_count,
            "items": list.items,
        }),
        None => json!({ "unread_count": 0, "items": [] }),
    };

    let mut activity_feed: Vec<Value> = Vec::new();
    if let Some(runs) = triad_db["recent_runs"].as_array() {
        for run in runs.iter().take(10) {
            let status = run["status"].as_str().unwrap_or("");
            let tone = match status {
                "promoted" => "ok",
                "dropped" | "aborted_on_restart" => "warn",
                _ => "info",
            };
            let actor_id = run["agent_id"].as_str().unwrap_or("");
            let triad_proj_slug = agent_primary_project.get(actor_id).cloned();
            activity_feed.push(json!({
                "id": format!("triad-{}", run["id"].as_str().unwrap_or("")),
                "kind": "triad_run",
                "project_slug": triad_proj_slug,
                "actor": run["agent_id"],
                "verb": status,
                "title": run["proposal_title"],
                "note": run["outcome_reason"],
                "proposal_kind": run["proposal_kind"],
                "ts": run["updated_at"],
                "tone": tone,
            }));
        }
    }
    activity_feed.sort_by(|a, b| {
        b["ts"]
            .as_str()
            .unwrap_or("")
            .cmp(a["ts"].as_str().unwrap_or(""))
    });
    activity_feed.truncate(30);

    let browser_profiles = browser.list_profiles();

    Json(json!({
        "ok": true,
        "generated_at": Utc::now().to_rfc3339(),
        "default_model": default_model,
        "runtime": runtime_status,
        "autonomy": Value::Null,
        "projects": [],
        "live_runs": live_runs,
        "agents": agents_json,
        "issue_runtime": {},
        "llm_health": llm_health,
        "triad": triad_db,
        "background": {
            "compacts": compacts,
            "schedules": schedules,
            "notices": notices_json,
            "browser_profiles": browser_profiles,
        },
        "activity_feed": activity_feed,
    }))
}

#[derive(Debug, Deserialize)]
pub struct SessionTracesQuery {
    pub agent_id: String,
    pub session_id: String,
    #[serde(default = "default_trace_limit")]
    pub limit: usize,
}

fn default_trace_limit() -> usize {
    40
}

/// `GET /api/runtime/session-traces?agent_id=...&session_id=...`
///
/// Inspects recent `trace_spans` for any ad-hoc live session (non-issue chat, plan deduction,
/// group run) so the Kanban Live Run Inspector can show real-time tool/LLM waterfalls.
pub async fn get_session_traces(
    State(state): State<AppState>,
    Query(query): Query<SessionTracesQuery>,
) -> Result<Json<Value>, ApiError> {
    let agent_id = query.agent_id.trim();
    let session_id = query.session_id.trim();
    if agent_id.is_empty() || session_id.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "agent_id and session_id are required",
        ));
    }
    let limit = query.limit.clamp(1, 100) as i64;
    let default_model = state.llm.api().default_model().to_owned();
    let agent = state.runtime.agents().get(agent_id).ok();
    let agent_name = agent
        .as_ref()
        .map(|a| a.name.clone())
        .unwrap_or_else(|| agent_id.to_owned());
    let model = agent
        .as_ref()
        .and_then(|a| a.model.as_deref())
        .filter(|m| !m.trim().is_empty())
        .unwrap_or(&default_model)
        .to_owned();
    let active = state.runtime.is_session_active(agent_id, session_id);
    let session_goal = state
        .runtime
        .sessions()
        .list(agent_id)
        .ok()
        .and_then(|list| list.into_iter().find(|s| s.id == session_id))
        .and_then(|s| s.goal);

    let mut traces = Vec::new();
    {
        let conn = state.shared_db.lock().unwrap_or_else(|e| e.into_inner());
        let stmt_res = conn.prepare(
            "SELECT span_id, agent_id, session_id, round, kind, name, status,
                    duration_ms, error_code, created_at
             FROM trace_spans
             WHERE agent_id = ?1 AND session_id = ?2
             ORDER BY id DESC
             LIMIT ?3",
        );
        if let Ok(mut stmt) = stmt_res {
            if let Ok(rows) = stmt.query_map(params![agent_id, session_id, limit], |row| {
                Ok(json!({
                    "span_id": row.get::<_, String>(0)?,
                    "agent_id": row.get::<_, String>(1)?,
                    "session_id": row.get::<_, String>(2)?,
                    "round": row.get::<_, i64>(3).unwrap_or(0),
                    "kind": row.get::<_, String>(4)?,
                    "name": row.get::<_, String>(5)?,
                    "status": row.get::<_, String>(6)?,
                    "duration_ms": row.get::<_, Option<i64>>(7).unwrap_or(None),
                    "error_code": row.get::<_, Option<String>>(8).unwrap_or(None),
                    "created_at": row.get::<_, String>(9)?,
                }))
            }) {
                traces.extend(rows.flatten());
            }
        }
    }

    Ok(Json(json!({
        "ok": true,
        "agent_id": agent_id,
        "agent_name": agent_name,
        "model": model,
        "session_id": session_id,
        "goal": session_goal,
        "active": active,
        "traces": traces,
    })))
}

#[cfg(test)]
mod llm_health_quota_tests {
    use super::query_llm_health;
    use rusqlite::Connection;

    fn seed_call_log(conn: &Connection, model: &str, status: &str, err: Option<&str>) {
        conn.execute(
            "INSERT INTO llm_call_logs (model_id, provider_id, latency_ms, status, error_message, created_at)
             VALUES (?1, 'p', 10, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%SZ','now'))",
            rusqlite::params![model, status, err],
        )
        .unwrap();
    }

    fn find_model<'a>(v: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
        v["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["model_id"].as_str() == Some(id))
            .unwrap()
    }

    #[test]
    fn quota_exhausted_model_is_not_degraded_and_is_flagged_separately() {
        // Task #62 (③ 计费类错误不得并入网关健康统计): a model whose trailing
        // 1h calls are all 2056 Token Plan errors must NOT be `degraded`
        // (which would poison llm_all_degraded / pause autonomy / fake a
        // gateway outage) and MUST be surfaced as `quota_exhausted_1h`.
        let conn = Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE llm_call_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                agent_id TEXT, window_id TEXT,
                model_id TEXT NOT NULL, provider_id TEXT NOT NULL,
                prompt_tokens INTEGER, completion_tokens INTEGER, cached_tokens INTEGER,
                latency_ms INTEGER NOT NULL, status TEXT NOT NULL,
                error_message TEXT, request_body TEXT, response_body TEXT,
                created_at TEXT NOT NULL)",
            [],
        )
        .unwrap();

        let mm4_body = "HTTP 500: {\"error\":{\"message\":\"已达到 Token Plan 用量上限：请升级 Token Plan 套餐或购买积分补充用量。 (2056)\",\"code\":\"server_error\"}}";
        // MiniMax-M4: 1h = 3 errors, 0 ok → quota-exhausted, NOT degraded.
        for _ in 0..3 {
            seed_call_log(&conn, "MiniMax-M4", "error", Some(mm4_body));
        }
        // glm-5.3: healthy traffic — must stay non-degraded.
        seed_call_log(&conn, "glm-5.3", "ok", None);
        // Genuinely degraded control: non-quota 500 errors only.
        for _ in 0..2 {
            seed_call_log(&conn, "Broken-Model", "error", Some("HTTP 500: Internal Server Error"));
        }

        let health = query_llm_health(&conn);

        let mm4 = find_model(&health, "MiniMax-M4");
        assert_eq!(mm4["error_1h"].as_i64(), Some(3));
        assert_eq!(
            mm4["degraded"].as_bool(),
            Some(false),
            "quota-exhausted model must NOT be flagged degraded"
        );
        assert_eq!(mm4["quota_exhausted_1h"].as_bool(), Some(true));

        let glm = find_model(&health, "glm-5.3");
        assert_eq!(glm["degraded"].as_bool(), Some(false));
        assert_eq!(glm["quota_exhausted_1h"].as_bool(), Some(false));

        let broken = find_model(&health, "Broken-Model");
        assert_eq!(
            broken["degraded"].as_bool(),
            Some(true),
            "non-quota error-only model must still be degraded"
        );
        assert_eq!(broken["quota_exhausted_1h"].as_bool(), Some(false));
    }

    #[test]
    fn full_24h_failure_model_stays_degraded_after_quiet_1h_window() {
        // 24h full-failure guard (hub_overview 2026-12-11 false-recovery gap):
        // `qwen4-35b-heretic`-shaped model — 15 calls in 24h, ALL errors,
        // last_ok_at older than last_error_at, and the rolling 1h window is
        // quiet (0 calls) — must stay `degraded` + `full_24h_failure` so
        // llm_healthy_models keeps excluding it. Recovery requires a fresh
        // successful call (ok_24h > 0).
        let conn = Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE llm_call_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                agent_id TEXT, window_id TEXT,
                model_id TEXT NOT NULL, provider_id TEXT NOT NULL,
                prompt_tokens INTEGER, completion_tokens INTEGER, cached_tokens INTEGER,
                latency_ms INTEGER NOT NULL, status TEXT NOT NULL,
                error_message TEXT, request_body TEXT, response_body TEXT,
                created_at TEXT NOT NULL)",
            [],
        )
        .unwrap();

        // Seed 15 errors spread over the 24h window (oldest first so MAX()
        // semantics match production), and one success 20h ago (BEFORE the
        // last error) so last_ok_at < last_error_at.
        for hours_ago in [20, 19, 18, 17, 16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2] {
            let offset = format!("-{hours_ago} hours");
            conn.execute(
                "INSERT INTO llm_call_logs (model_id, provider_id, latency_ms, status, error_message, created_at)
                 VALUES ('qwen4-35b-heretic', 'p', 10, 'error', 'HTTP 502: Bad Gateway', strftime('%Y-%m-%dT%H:%M:%SZ','now', ?1))",
                rusqlite::params![offset],
            )
            .unwrap();
        }
        // A success 22h ago (older than every error above): ok_24h = 1 but
        // last_ok_at < last_error_at → still full_24h_failure.
        conn.execute(
            "INSERT INTO llm_call_logs (model_id, provider_id, latency_ms, status, error_message, created_at)
             VALUES ('qwen4-35b-heretic', 'p', 10, 'ok', NULL, strftime('%Y-%m-%dT%H:%M:%SZ','now','-22 hours'))",
            [],
        )
        .unwrap();

        let health = query_llm_health(&conn);
        let model = find_model(&health, "qwen4-35b-heretic");

        assert_eq!(model["error_24h"].as_i64(), Some(19));
        assert_eq!(model["ok_24h"].as_i64(), Some(1));
        assert_eq!(model["total_1h"].as_i64(), Some(0), "1h window is quiet");
        assert_eq!(model["error_1h"].as_i64(), Some(0));
        assert_eq!(
            model["full_24h_failure"].as_bool(),
            Some(true),
            "ok_24h>0 but last_ok_at predates last_error_at → still full failure"
        );
        assert_eq!(
            model["degraded"].as_bool(),
            Some(true),
            "model must NOT be judged healthy merely because the 1h window went quiet"
        );

        // Recovery path: a fresh successful call AFTER the last error flips the
        // guard off (last_ok_at > last_error_at && ok_24h > 0).
        conn.execute(
            "INSERT INTO llm_call_logs (model_id, provider_id, latency_ms, status, error_message, created_at)
             VALUES ('qwen4-35b-heretic', 'p', 10, 'ok', NULL, strftime('%Y-%m-%dT%H:%M:%SZ','now'))",
            [],
        )
        .unwrap();
        let health2 = query_llm_health(&conn);
        let model2 = find_model(&health2, "qwen4-35b-heretic");
        assert_eq!(model2["full_24h_failure"].as_bool(), Some(false));
        assert_eq!(
            model2["degraded"].as_bool(),
            Some(false),
            "fresh successful probe restores the model"
        );

        // Healthy-model non-regression: steady ok traffic stays non-degraded
        // and never trips the 24h guard.
        seed_call_log(&conn, "glm-5.3", "ok", None);
        let health3 = query_llm_health(&conn);
        let glm = find_model(&health3, "glm-5.3");
        assert_eq!(glm["degraded"].as_bool(), Some(false));
        assert_eq!(glm["full_24h_failure"].as_bool(), Some(false));
    }

    #[test]
    fn full_24h_failure_threshold_requires_five_errors_and_excludes_quota() {
        // Boundary protection: fewer than 5 errors in the window must NOT trip
        // the guard (transient blips stay governed by the 1h window only), and
        // quota-class failures are excluded (account-level, Task #62).
        let conn = Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE llm_call_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                agent_id TEXT, window_id TEXT,
                model_id TEXT NOT NULL, provider_id TEXT NOT NULL,
                prompt_tokens INTEGER, completion_tokens INTEGER, cached_tokens INTEGER,
                latency_ms INTEGER NOT NULL, status TEXT NOT NULL,
                error_message TEXT, request_body TEXT, response_body TEXT,
                created_at TEXT NOT NULL)",
            [],
        )
        .unwrap();

        // Blip: only 4 errors (threshold is >= 5), all 24h, quiet 1h.
        for hours_ago in [6, 5, 4, 3] {
            let offset = format!("-{hours_ago} hours");
            conn.execute(
                "INSERT INTO llm_call_logs (model_id, provider_id, latency_ms, status, error_message, created_at)
                 VALUES ('blip-model', 'p', 10, 'error', 'HTTP 502: Bad Gateway', strftime('%Y-%m-%dT%H:%M:%SZ','now', ?1))",
                rusqlite::params![offset],
            )
            .unwrap();
        }
        // Quota wall: 10 quota-class errors, quiet 1h → quota_exhausted_1h path,
        // NOT gateway degraded, and full_24h_failure must stay false.
        for _ in 0..10 {
            seed_call_log(
                &conn,
                "quota-wall",
                "error",
                Some("HTTP 500: {\"error\":{\"message\":\"已达到 Token Plan 用量上限 (2056)\"}}"),
            );
        }

        let health = query_llm_health(&conn);

        let blip = find_model(&health, "blip-model");
        assert_eq!(blip["error_24h"].as_i64(), Some(4));
        assert_eq!(
            blip["full_24h_failure"].as_bool(),
            Some(false),
            "4 errors is below the >=5 threshold; the quiet 1h window alone must not trip the guard"
        );
        assert_eq!(blip["degraded"].as_bool(), Some(false));

        let quota = find_model(&health, "quota-wall");
        assert_eq!(
            quota["full_24h_failure"].as_bool(),
            Some(false),
            "quota-class failures are account-level and excluded from the 24h gateway guard"
        );
        assert_eq!(quota["degraded"].as_bool(), Some(false));
        assert_eq!(quota["quota_exhausted_1h"].as_bool(), Some(true));
    }
}
