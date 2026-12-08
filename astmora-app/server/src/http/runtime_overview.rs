use std::collections::{BTreeMap, HashMap};

use axum::{
    extract::{Path, Query, State},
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
    issues::autonomy::{
        classify_issue_lane, parse_issue_id_from_goal, IssueAutonomyCoordinator,
        PLAN_DEDUCTION_GOAL_PREFIX,
    },
    projects::{GlobalTaskFilter, ProjectTask},
    triad::TriadService,
};

use super::{ApiError, AppState};

#[derive(Clone, Debug, Default)]
struct DbProjectRow {
    id: String,
    slug: String,
    name: String,
    workspace_dir: String,
    owner_agent_id: String,
    reviewer_agent_id: String,
    starred: bool,
    open_task_count: i64,
    total_task_count: i64,
}

#[derive(Clone, Debug, Default)]
struct ProjectAggregate {
    slug: String,
    project_id: Option<String>,
    name: String,
    workspace_dir: String,
    owner_agent_id: String,
    reviewer_agent_id: String,
    starred: bool,
    open_task_count: i64,
    total_task_count: i64,
    open_issue_count: usize,
    backlog_issue_count: usize,
    done_issue_count: usize,
    total_issue_count: usize,
    active_issue_count: usize,
    active_live_run_count: usize,
}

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

fn parse_plan_deduction_project_slug(goal: &str) -> Option<String> {
    let trimmed = goal.trim();
    if !trimmed.starts_with(PLAN_DEDUCTION_GOAL_PREFIX) {
        return None;
    }
    let open = trimmed.rfind('(')?;
    let close = trimmed[open + 1..].find(')')?;
    let inside = trimmed[open + 1..open + 1 + close].trim();
    let slug = canonical_project_slug(inside);
    if slug.is_empty() {
        None
    } else {
        Some(slug)
    }
}

fn query_projects_directory(conn: &Connection) -> Vec<DbProjectRow> {
    let mut out = Vec::new();
    let stmt_res = conn.prepare(
        "SELECT p.id, COALESCE(p.slug, ''), p.name, p.workspace_dir,
                COALESCE(p.owner_agent_id, ''), COALESCE(p.reviewer_agent_id, ''),
                p.starred,
                (SELECT COUNT(*) FROM project_tasks t WHERE t.project_id = p.id AND t.status <> 'deleted' AND t.completed = 0) AS open_tasks,
                (SELECT COUNT(*) FROM project_tasks t WHERE t.project_id = p.id AND t.status <> 'deleted') AS total_tasks
         FROM projects p
         WHERE p.is_template = 0 AND p.is_todo = 0 AND p.status <> 'deleted'
         ORDER BY p.starred DESC, p.updated_at DESC",
    );
    let Ok(mut stmt) = stmt_res else {
        return out;
    };
    let Ok(rows) = stmt.query_map([], |row| {
        let id: String = row.get(0)?;
        let raw_slug: String = row.get(1).unwrap_or_default();
        let name: String = row.get(2).unwrap_or_default();
        let workspace_dir: String = row.get(3).unwrap_or_default();
        let slug = if !raw_slug.trim().is_empty() {
            canonical_project_slug(&raw_slug)
        } else if !workspace_dir.trim().is_empty() {
            canonical_project_slug(&workspace_dir)
        } else {
            let from_name = canonical_project_slug(&name);
            if from_name.is_empty() {
                id.clone()
            } else {
                from_name
            }
        };
        Ok(DbProjectRow {
            id,
            slug,
            name,
            workspace_dir,
            owner_agent_id: row.get(4).unwrap_or_default(),
            reviewer_agent_id: row.get(5).unwrap_or_default(),
            starred: row.get::<_, i64>(6).unwrap_or(0) != 0,
            open_task_count: row.get(7).unwrap_or(0),
            total_task_count: row.get(8).unwrap_or(0),
        })
    }) else {
        return out;
    };
    out.extend(rows.flatten());
    out
}

#[derive(Clone, Debug, Default)]
struct SessionLatestTrace {
    tool_name: String,
    status: String,
    created_at: String,
}

#[derive(Clone, Debug, Default)]
struct IssueEventStats {
    event_count: usize,
    reject_count: usize,
    last_event_at: String,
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

fn query_issue_event_stats(conn: &Connection) -> HashMap<i64, IssueEventStats> {
    let mut map: HashMap<i64, IssueEventStats> = HashMap::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT task_seq, note, created_at
         FROM project_task_events
         ORDER BY id ASC",
    ) else {
        return map;
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1).unwrap_or_default(),
            row.get::<_, String>(2).unwrap_or_default(),
        ))
    }) else {
        return map;
    };
    for (issue_id, note, created_at) in rows.flatten() {
        let entry = map.entry(issue_id).or_default();
        entry.event_count += 1;
        if note.contains("复测打回") || note.contains("打回") {
            entry.reject_count += 1;
        }
        entry.last_event_at = created_at;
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
            let degraded = !quota_exhausted_1h && agg.error_1h > 0 && agg.ok_1h == 0;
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

fn query_recent_issue_feed(conn: &Connection) -> Vec<Value> {
    let mut feed = Vec::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT e.id, e.task_seq, e.task_id, e.actor, e.verb, e.from_status, e.to_status,
                e.note, e.related_seq, e.created_at, t.title, COALESCE(p.slug, p.name, '')
         FROM project_task_events e
         LEFT JOIN project_tasks t ON t.id = e.task_id
         LEFT JOIN projects p ON p.id = t.project_id
         ORDER BY e.id DESC
         LIMIT 24",
    ) else {
        return feed;
    };
    let Ok(rows) = stmt.query_map([], |row| {
        let task_seq: i64 = row.get(1)?;
        let task_id: String = row.get(2)?;
        let verb: String = row.get(4)?;
        let note: String = row.get::<_, String>(7).unwrap_or_default();
        let raw_proj: String = row.get::<_, Option<String>>(11)?.unwrap_or_default();
        let project_slug = canonical_project_slug(&raw_proj);
        let tone = if note.contains("打回") || verb == "blocked" {
            "warn"
        } else if verb == "done" || note.contains("复测通过") {
            "ok"
        } else {
            "info"
        };
        Ok(json!({
            "id": format!("task-ev-{}", row.get::<_, i64>(0)?),
            "kind": "issue_event",
            "issue_id": task_seq,
            "seq": task_seq,
            "task_id": task_id,
            "project_slug": if project_slug.is_empty() { Value::Null } else { json!(project_slug) },
            "actor": row.get::<_, String>(3)?,
            "verb": verb,
            "from_status": row.get::<_, String>(5).unwrap_or_default(),
            "to_status": row.get::<_, String>(6).unwrap_or_default(),
            "note": note.chars().take(200).collect::<String>(),
            "related_id": row.get::<_, Option<i64>>(8).unwrap_or(None),
            "ts": row.get::<_, String>(9)?,
            "title": row.get::<_, Option<String>>(10)?.unwrap_or_default(),
            "tone": tone,
        }))
    }) else {
        return feed;
    };
    feed.extend(rows.flatten());
    feed
}

/// `GET /api/runtime/overview`
///
/// Unified real-time operations snapshot combining runtime health, autonomy swimlanes,
/// active agent sessions, per-issue execution telemetry, LLM model health, Triad
/// self-evolution status, background tasks, and chronological activity feed.
pub async fn get_runtime_overview(
    State(state): State<AppState>,
    Extension(autonomy): Extension<IssueAutonomyCoordinator>,
    Extension(triad): Extension<TriadService>,
    Extension(browser): Extension<BrowserManager>,
) -> Json<Value> {
    let runtime_status = state.runtime.runtime_status();
    let autonomy_snap = autonomy.snapshot();
    let default_model = state.llm.api().default_model().to_owned();
    let all_issues: Vec<ProjectTask> = state
        .projects
        .list_tasks_global(GlobalTaskFilter {
            limit: Some(200),
            ..Default::default()
        })
        .unwrap_or_default();

    let (
        db_projects,
        latest_traces,
        event_stats,
        llm_health,
        triad_db,
        compacts,
        schedules,
        issue_feed,
    ) = {
        let db = state.projects.shared_db();
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let db_projects = query_projects_directory(&conn);
        let latest_traces = query_latest_session_traces(&conn);
        let event_stats = query_issue_event_stats(&conn);
        let llm_health = query_llm_health(&conn);
        let triad_db = query_triad_overview(&conn);
        let (compacts, schedules) = query_background_tasks(&conn);
        let issue_feed = query_recent_issue_feed(&conn);
        (
            db_projects,
            latest_traces,
            event_stats,
            llm_health,
            triad_db,
            compacts,
            schedules,
            issue_feed,
        )
    };

    // Build unified project registry from unified astmora.db `projects` table + agent ownership + issues.
    let mut projects_map: BTreeMap<String, ProjectAggregate> = BTreeMap::new();
    for p in db_projects {
        if p.slug.is_empty() {
            continue;
        }
        projects_map
            .entry(p.slug.clone())
            .and_modify(|agg| {
                if agg.project_id.is_none() {
                    agg.project_id = Some(p.id.clone());
                }
                if agg.name.is_empty() {
                    agg.name = p.name.clone();
                }
                if agg.workspace_dir.is_empty() {
                    agg.workspace_dir = p.workspace_dir.clone();
                }
                if agg.owner_agent_id.is_empty() && !p.owner_agent_id.is_empty() {
                    agg.owner_agent_id = p.owner_agent_id.clone();
                }
                if agg.reviewer_agent_id.is_empty() && !p.reviewer_agent_id.is_empty() {
                    agg.reviewer_agent_id = p.reviewer_agent_id.clone();
                }
                agg.starred = agg.starred || p.starred;
                agg.open_task_count += p.open_task_count;
                agg.total_task_count += p.total_task_count;
            })
            .or_insert_with(|| ProjectAggregate {
                slug: p.slug,
                project_id: Some(p.id),
                name: p.name,
                workspace_dir: p.workspace_dir,
                owner_agent_id: p.owner_agent_id,
                reviewer_agent_id: p.reviewer_agent_id,
                starred: p.starred,
                open_task_count: p.open_task_count,
                total_task_count: p.total_task_count,
                ..ProjectAggregate::default()
            });
    }

    // Index all agents + active sessions + bound issue sessions + non-issue live runs across all projects.
    let agent_list = state.runtime.agents().list().unwrap_or_default();
    let mut agent_meta: HashMap<String, (String, String, String)> = HashMap::new();
    let mut agent_primary_project: HashMap<String, String> = HashMap::new();
    let mut active_issue_map: HashMap<i64, (String, String, String)> = HashMap::new();
    let mut latest_issue_session: HashMap<i64, (String, String, String)> = HashMap::new();
    let mut agents_json = Vec::with_capacity(agent_list.len());
    let mut live_runs: Vec<Value> = Vec::new();

    for agent in &agent_list {
        let category = agent.effective_category().to_owned();
        let owned_slugs: Vec<String> = agent
            .owned_projects
            .iter()
            .map(|p| canonical_project_slug(p))
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(first) = owned_slugs.first() {
            agent_primary_project.insert(agent.id.clone(), first.clone());
        }
        for slug in &owned_slugs {
            let entry = projects_map
                .entry(slug.clone())
                .or_insert_with(|| ProjectAggregate {
                    slug: slug.clone(),
                    name: slug.clone(),
                    ..ProjectAggregate::default()
                });
            if category == "engineering" && entry.owner_agent_id.is_empty() {
                entry.owner_agent_id = agent.id.clone();
            } else if category == "product" && entry.reviewer_agent_id.is_empty() {
                entry.reviewer_agent_id = agent.id.clone();
            }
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
        agent_meta.insert(
            agent.id.clone(),
            (agent.name.clone(), category.clone(), model.clone()),
        );

        let sessions = state.runtime.sessions().list(&agent.id).unwrap_or_default();
        let mut active_sessions = Vec::new();
        for sess in sessions {
            if sess.status == SessionStatus::Closed || sess.status == SessionStatus::Retired {
                continue;
            }
            let is_active = state.runtime.is_session_active(&agent.id, &sess.id);
            let updated_iso = sess.updated_at.to_rfc3339();
            let parsed_issue_id = sess.goal.as_deref().and_then(parse_issue_id_from_goal);
            if let Some(issue_id) = parsed_issue_id {
                if is_active {
                    active_issue_map.insert(
                        issue_id,
                        (agent.id.clone(), sess.id.clone(), updated_iso.clone()),
                    );
                }
                latest_issue_session
                    .entry(issue_id)
                    .and_modify(|cur| {
                        if updated_iso > cur.2 {
                            *cur = (agent.id.clone(), sess.id.clone(), updated_iso.clone());
                        }
                    })
                    .or_insert((agent.id.clone(), sess.id.clone(), updated_iso.clone()));
            }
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

                // Project non-issue live executions (chat/main/group/plan deduction) directly onto Kanban!
                if parsed_issue_id.is_none() && !sess.id.starts_with("compact-") {
                    let goal_str = sess.goal.as_deref().unwrap_or("").trim();
                    let plan_slug = parse_plan_deduction_project_slug(goal_str);
                    let run_kind = if goal_str.starts_with(PLAN_DEDUCTION_GOAL_PREFIX) {
                        "plan"
                    } else if sess.id.starts_with("group-") {
                        "group"
                    } else {
                        "session"
                    };
                    let run_project_slug = plan_slug
                        .or_else(|| {
                            if primary_proj.is_empty() {
                                None
                            } else {
                                Some(primary_proj.clone())
                            }
                        })
                        .unwrap_or_else(|| "system".to_owned());
                    let run_project_name = projects_map
                        .get(&run_project_slug)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| {
                            if run_project_slug == "system" {
                                "系统 / 通用".to_owned()
                            } else {
                                run_project_slug.clone()
                            }
                        });
                    if let Some(p) = projects_map.get_mut(&run_project_slug) {
                        p.active_live_run_count += 1;
                    }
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
            let triad_proj_name = projects_map
                .get(&triad_slug)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| {
                    if triad_slug == "system" {
                        "系统 / 通用".to_owned()
                    } else {
                        triad_slug.clone()
                    }
                });
            if let Some(p) = projects_map.get_mut(&triad_slug) {
                p.active_live_run_count += 1;
            }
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

    // Build per-issue runtime metadata map keyed by issue ID string.
    let mut failure_lookup: HashMap<i64, (u32, Option<String>)> = HashMap::new();
    for v in autonomy_snap
        .active_lanes
        .iter()
        .chain(autonomy_snap.queued_issues.iter())
    {
        failure_lookup.insert(v.id, (v.consecutive_failures, v.last_error.clone()));
    }

    let mut issue_runtime = serde_json::Map::new();
    for it in &all_issues {
        let lane = classify_issue_lane(it);
        let active_entry = active_issue_map.get(&it.seq);
        let fallback_entry = latest_issue_session.get(&it.seq);
        let bound = active_entry.or(fallback_entry);
        let handler_key = it.handler.trim();
        let (agent_name, handler_category, model) = agent_meta
            .get(handler_key)
            .cloned()
            .unwrap_or_else(|| (handler_key.to_owned(), String::new(), default_model.clone()));
        let bound_agent = bound.map(|(aid, _, _)| aid.as_str()).unwrap_or(handler_key);
        let bound_sid = bound
            .map(|(_, sid, _)| sid.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let s = it.linked_session_id.trim();
                if s.is_empty() {
                    None
                } else {
                    Some(s)
                }
            });
        let trace_agent = if bound.is_some() {
            bound_agent
        } else if !it.linked_agent_id.trim().is_empty() {
            it.linked_agent_id.trim()
        } else {
            bound_agent
        };
        let tr =
            bound_sid.and_then(|sid| latest_traces.get(&(trace_agent.to_owned(), sid.to_owned())));
        let ev = event_stats.get(&it.seq);
        let (consecutive_failures, last_error) =
            failure_lookup.get(&it.seq).cloned().unwrap_or((0, None));

        let proj_ref = if !it.project_slug.trim().is_empty() {
            it.project_slug.as_str()
        } else {
            it.project_name.as_str()
        };
        let issue_proj_slug = canonical_project_slug(proj_ref);
        if !issue_proj_slug.is_empty() {
            let entry = projects_map
                .entry(issue_proj_slug.clone())
                .or_insert_with(|| ProjectAggregate {
                    slug: issue_proj_slug.clone(),
                    project_id: if it.project_id.trim().is_empty() {
                        None
                    } else {
                        Some(it.project_id.clone())
                    },
                    name: if !it.project_name.trim().is_empty() {
                        it.project_name.trim().to_owned()
                    } else {
                        proj_ref.trim().to_owned()
                    },
                    ..ProjectAggregate::default()
                });
            entry.total_issue_count += 1;
            if it.completed
                || matches!(
                    it.workflow_status.as_str(),
                    "done" | "fixed" | "dismissed" | "closed" | "duplicate"
                )
            {
                entry.done_issue_count += 1;
            } else if it.workflow_status == "backlog" {
                entry.backlog_issue_count += 1;
            } else {
                entry.open_issue_count += 1;
            }
            if active_entry.is_some() {
                entry.active_issue_count += 1;
            }
        }

        issue_runtime.insert(
            it.seq.to_string(),
            json!({
                "task_id": it.id,
                "seq": it.seq,
                "lane": lane,
                "project_slug": if issue_proj_slug.is_empty() { Value::Null } else { json!(issue_proj_slug) },
                "handler_category": handler_category,
                "agent_name": agent_name,
                "model": model,
                "active": active_entry.is_some(),
                "session_id": bound_sid,
                "session_agent_id": bound.map(|(aid, _, _)| aid.as_str()).or_else(|| {
                    let s = it.linked_agent_id.trim();
                    if s.is_empty() { None } else { Some(s) }
                }),
                "last_activity_at": tr
                    .map(|t| t.created_at.as_str())
                    .or_else(|| bound.map(|(_, _, ts)| ts.as_str()))
                    .or_else(|| ev.map(|e| e.last_event_at.as_str()))
                    .unwrap_or(it.updated_at.as_str()),
                "last_tool": tr.map(|t| t.tool_name.as_str()),
                "last_tool_status": tr.map(|t| t.status.as_str()),
                "event_count": ev.map(|e| e.event_count).unwrap_or(0),
                "reject_count": ev.map(|e| e.reject_count).unwrap_or(0),
                "consecutive_failures": consecutive_failures,
                "last_error": last_error,
            }),
        );
    }

    let mut projects_list: Vec<ProjectAggregate> = projects_map.into_values().collect();
    projects_list.sort_by(|a, b| {
        let a_active = a.active_issue_count + a.active_live_run_count;
        let b_active = b.active_issue_count + b.active_live_run_count;
        b_active
            .cmp(&a_active)
            .then_with(|| b.open_issue_count.cmp(&a.open_issue_count))
            .then_with(|| b.starred.cmp(&a.starred))
            .then_with(|| {
                (b.total_task_count as usize + b.total_issue_count)
                    .cmp(&(a.total_task_count as usize + a.total_issue_count))
            })
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    let projects_json: Vec<Value> = projects_list
        .into_iter()
        .map(|p| {
            let active_run_count = p.active_issue_count + p.active_live_run_count;
            json!({
                "slug": p.slug,
                "project_id": p.project_id,
                "name": p.name,
                "workspace_dir": p.workspace_dir,
                "owner_agent_id": if p.owner_agent_id.is_empty() { Value::Null } else { json!(p.owner_agent_id) },
                "reviewer_agent_id": if p.reviewer_agent_id.is_empty() { Value::Null } else { json!(p.reviewer_agent_id) },
                "starred": p.starred,
                "open_issue_count": p.open_issue_count,
                "backlog_issue_count": p.backlog_issue_count,
                "done_issue_count": p.done_issue_count,
                "total_issue_count": p.total_issue_count,
                "active_issue_count": p.active_issue_count,
                "active_live_run_count": p.active_live_run_count,
                "active_run_count": active_run_count,
                "open_task_count": p.open_task_count,
                "total_task_count": p.total_task_count,
            })
        })
        .collect();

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

    // Merge unified chronological activity feed (issue events + recent triad runs).
    let mut activity_feed = issue_feed;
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
        "autonomy": autonomy_snap,
        "projects": projects_json,
        "live_runs": live_runs,
        "agents": agents_json,
        "issue_runtime": issue_runtime,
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

/// `GET /api/runtime/tasks/{task_id}`
///
/// Detailed execution telemetry for a single unified project task (`task_xxx` or `#seq`/`seq`):
/// bound agent sessions (active or idle) and recent trace spans (LLM turns & tool calls).
pub async fn get_task_runtime(
    State(state): State<AppState>,
    Path(task_ref): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let Some((task, events)) = state
        .projects
        .get_task_with_events(&task_ref)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?
    else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("task '{task_ref}' not found"),
        ));
    };

    let id = task.seq;
    let lane = classify_issue_lane(&task);
    let default_model = state.llm.api().default_model().to_owned();
    let reject_count = events
        .iter()
        .filter(|e| e.note.contains("复测打回") || e.note.contains("打回"))
        .count();

    let agents = state.runtime.agents().list().unwrap_or_default();
    let mut handler_category = String::new();
    let mut sessions = Vec::new();
    let mut session_keys: Vec<(String, String)> = Vec::new();

    for agent in agents {
        let model = agent
            .model
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or(&default_model)
            .to_owned();
        if agent.id == task.handler.trim() {
            handler_category = agent.effective_category().to_owned();
        }
        let Ok(list) = state.runtime.sessions().list(&agent.id) else {
            continue;
        };
        for sess in list {
            if sess.status == SessionStatus::Closed || sess.status == SessionStatus::Retired {
                continue;
            }
            let matches_goal = sess.goal.as_deref().and_then(parse_issue_id_from_goal) == Some(id);
            let matches_linked = !task.linked_session_id.trim().is_empty()
                && sess.id == task.linked_session_id.trim()
                && (task.linked_agent_id.trim().is_empty()
                    || agent.id == task.linked_agent_id.trim());
            if matches_goal || matches_linked {
                let active = state.runtime.is_session_active(&agent.id, &sess.id);
                session_keys.push((agent.id.clone(), sess.id.clone()));
                sessions.push(json!({
                    "agent_id": agent.id,
                    "agent_name": agent.name,
                    "category": agent.effective_category(),
                    "model": model,
                    "session_id": sess.id,
                    "goal": sess.goal,
                    "active": active,
                    "updated_at": sess.updated_at.to_rfc3339(),
                }));
            }
        }
    }
    sessions.sort_by(|a, b| {
        b["active"]
            .as_bool()
            .unwrap_or(false)
            .cmp(&a["active"].as_bool().unwrap_or(false))
            .then_with(|| {
                b["updated_at"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(a["updated_at"].as_str().unwrap_or(""))
            })
    });

    let mut traces = Vec::new();
    if !session_keys.is_empty() {
        let db = state.projects.shared_db();
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let stmt_res = conn.prepare(
            "SELECT span_id, agent_id, session_id, round, kind, name, status,
                    duration_ms, error_code, created_at
             FROM trace_spans
             WHERE agent_id = ?1 AND session_id = ?2
             ORDER BY id DESC
             LIMIT 30",
        );
        if let Ok(mut stmt) = stmt_res {
            for (aid, sid) in &session_keys {
                if let Ok(rows) = stmt.query_map(params![aid, sid], |row| {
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
    }
    traces.sort_by(|a, b| {
        b["created_at"]
            .as_str()
            .unwrap_or("")
            .cmp(a["created_at"].as_str().unwrap_or(""))
    });
    traces.truncate(30);

    Ok(Json(json!({
        "ok": true,
        "task_id": task.id,
        "seq": id,
        "issue_id": id,
        "lane": lane,
        "handler_category": handler_category,
        "reject_count": reject_count,
        "sessions": sessions,
        "traces": traces,
    })))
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
        let db = state.projects.shared_db();
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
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
}
