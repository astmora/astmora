use axum::{
    extract::{Extension, Path, Query},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use astmora_core::domain::BRAIN_OPS_SESSION_ID;

use crate::http::ApiError;

use super::{
    directives::CreateDirectiveInput,
    feedback::SubmitFeedbackInput,
    gatekeeper::HubControlService,
    store::{HubAutonomyPolicy, HubDecisionStatus, HubGatekeeperPolicy},
};

#[derive(Debug, Default, Deserialize)]
pub struct UpdateGatekeeperBody {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub intercept_choices: Option<bool>,
    #[serde(default)]
    pub choice_timeout_secs: Option<u64>,
    #[serde(default)]
    pub intercept_approvals: Option<bool>,
    #[serde(default)]
    pub max_auto_approve_risk: Option<crate::runtime::RiskLevel>,
    #[serde(default)]
    pub intercept_incidents: Option<bool>,
    #[serde(default)]
    pub notify_on_auto_decision: Option<bool>,
    #[serde(default)]
    pub approval_timeout_secs: Option<u64>,
    #[serde(default)]
    pub incident_timeout_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateHubAutonomyBody {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub sensor_interval_secs: Option<u64>,
    #[serde(default)]
    pub self_heal_cooldown_secs: Option<u64>,
    #[serde(default)]
    pub cycle_timeout_secs: Option<u64>,
    #[serde(default)]
    pub allow_self_evolution: Option<bool>,
    #[serde(default)]
    pub fixed_brain_windows: Option<bool>,
    #[serde(default)]
    pub auto_promote_long_term: Option<bool>,
    #[serde(default)]
    pub proactive_patrol_enabled: Option<bool>,
    #[serde(default)]
    pub proactive_patrol_idle_mins: Option<u64>,
    #[serde(default)]
    pub proactive_patrol_daily_cap: Option<u32>,
    #[serde(default)]
    pub feedback_group_enabled: Option<bool>,
    #[serde(default)]
    pub feedback_group_id: Option<String>,
    #[serde(default)]
    pub feedback_group_poll_mins: Option<u64>,
    #[serde(default)]
    pub research_model: Option<String>,
    #[serde(default)]
    pub dispatch_model: Option<String>,
    #[serde(default)]
    pub tactical_model: Option<String>,
    #[serde(default)]
    pub action_model: Option<String>,
    #[serde(default)]
    pub forge_model: Option<String>,
    #[serde(default)]
    pub ops_model: Option<String>,
    #[serde(default)]
    pub brain_max_hot_entries: Option<usize>,
    #[serde(default)]
    pub max_dirty_files_before_freeze: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PulseHubAutonomyBody {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub wait: Option<bool>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AgentBrainsQuery {
    #[serde(default)]
    pub agent_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListDirectivesQuery {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub brain: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
pub struct StopOrCancelBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListInboxQuery {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub include_silent: Option<bool>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListDecisionsQuery {
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListFeedbackQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn get_gatekeeper(Extension(hub): Extension<HubControlService>) -> Json<Value> {
    let policy = hub.policy();
    let pending_choices_count = hub
        .bus()
        .list_choices_with_options(None, None, true, true)
        .items
        .len();
    let pending_approvals_count = hub.runtime().list_pending_approvals().len();
    let recent_auto_count = hub
        .decisions()
        .list(200, None)
        .map(|items| {
            items
                .into_iter()
                .filter(|r| r.status == HubDecisionStatus::AutoResolved)
                .count()
        })
        .unwrap_or(0);

    Json(json!({
        "policy": policy,
        "pending_choices_count": pending_choices_count,
        "pending_approvals_count": pending_approvals_count,
        "recent_auto_count": recent_auto_count,
    }))
}

pub async fn update_gatekeeper(
    Extension(hub): Extension<HubControlService>,
    Json(body): Json<UpdateGatekeeperBody>,
) -> Result<Json<Value>, ApiError> {
    let mut next: HubGatekeeperPolicy = hub.policy();
    if let Some(v) = body.enabled {
        next.enabled = v;
    }
    if let Some(v) = body.intercept_choices {
        next.intercept_choices = v;
    }
    if let Some(v) = body.choice_timeout_secs {
        next.choice_timeout_secs = v;
    }
    if let Some(v) = body.intercept_approvals {
        next.intercept_approvals = v;
    }
    if let Some(v) = body.max_auto_approve_risk {
        next.max_auto_approve_risk = v;
    }
    if let Some(v) = body.intercept_incidents {
        next.intercept_incidents = v;
    }
    if let Some(v) = body.notify_on_auto_decision {
        next.notify_on_auto_decision = v;
    }
    if let Some(v) = body.approval_timeout_secs {
        next.approval_timeout_secs = v;
    }
    if let Some(v) = body.incident_timeout_secs {
        next.incident_timeout_secs = v;
    }
    let saved = hub
        .update_policy(next)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "policy": saved })))
}

pub async fn get_hub_autonomy(Extension(hub): Extension<HubControlService>) -> Json<Value> {
    let snapshot = tokio::task::spawn_blocking(move || hub.autonomy_status_snapshot())
        .await
        .unwrap_or_else(|_| json!({}));
    Json(snapshot)
}

pub async fn update_hub_autonomy(
    Extension(hub): Extension<HubControlService>,
    Json(body): Json<UpdateHubAutonomyBody>,
) -> Result<Json<Value>, ApiError> {
    let mut next: HubAutonomyPolicy = hub.autonomy_policy();
    if let Some(v) = body.enabled {
        next.enabled = v;
    }
    if let Some(v) = body.sensor_interval_secs {
        next.sensor_interval_secs = v;
    }
    if let Some(v) = body.self_heal_cooldown_secs {
        next.self_heal_cooldown_secs = v;
    }
    if let Some(v) = body.cycle_timeout_secs {
        next.cycle_timeout_secs = v;
    }
    if let Some(v) = body.allow_self_evolution {
        next.allow_self_evolution = v;
    }
    if let Some(v) = body.fixed_brain_windows {
        next.fixed_brain_windows = v;
    }
    if let Some(v) = body.auto_promote_long_term {
        next.auto_promote_long_term = v;
    }
    if let Some(v) = body.proactive_patrol_enabled {
        next.proactive_patrol_enabled = v;
    }
    if let Some(v) = body.proactive_patrol_idle_mins {
        next.proactive_patrol_idle_mins = v;
    }
    if let Some(v) = body.proactive_patrol_daily_cap {
        next.proactive_patrol_daily_cap = v;
    }
    if let Some(v) = body.feedback_group_enabled {
        next.feedback_group_enabled = v;
    }
    if let Some(v) = body.feedback_group_id {
        next.feedback_group_id = v.trim().to_owned();
    }
    if let Some(v) = body.feedback_group_poll_mins {
        next.feedback_group_poll_mins = v;
    }
    if let Some(v) = body.research_model {
        let trimmed = v.trim();
        next.research_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(v) = body.dispatch_model.or(body.tactical_model) {
        let trimmed = v.trim();
        next.dispatch_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(v) = body.action_model {
        let trimmed = v.trim();
        next.action_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(v) = body.forge_model {
        let trimmed = v.trim();
        next.forge_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(v) = body.ops_model {
        let trimmed = v.trim();
        next.ops_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(v) = body.brain_max_hot_entries {
        next.brain_max_hot_entries = v;
    }
    if let Some(v) = body.max_dirty_files_before_freeze {
        next.max_dirty_files_before_freeze = v;
    }
    let saved = hub
        .update_autonomy_policy(next)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "policy": saved })))
}

pub async fn pulse_hub_autonomy(
    Extension(hub): Extension<HubControlService>,
    body: Option<Json<PulseHubAutonomyBody>>,
) -> Result<Json<Value>, ApiError> {
    let body = body.map(|b| b.0).unwrap_or_default();
    let raw_mode = body
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ops")
        .to_ascii_lowercase();
    let wait = body.wait.unwrap_or(false);
    let reason = body
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("http_pulse")
        .to_owned();

    if raw_mode == "evolve" {
        let Some(kernel) = hub.autonomy_kernel() else {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "autonomy kernel is not attached",
            ));
        };
        if wait {
            let run = kernel
                .run_evolution_cycle(&reason)
                .await
                .map_err(|e| ApiError::new(StatusCode::CONFLICT, e))?;
            return Ok(Json(json!({ "ok": true, "run": run })));
        }
        tokio::spawn(async move {
            if let Err(err) = kernel.run_evolution_cycle(&reason).await {
                tracing::warn!(%err, "background /api/hub/autonomy/pulse evolve failed");
            }
        });
        return Ok(Json(json!({
            "ok": true,
            "accepted": true,
            "mode": "evolve",
        })));
    }

    let (target_brain, title, goal) = match raw_mode.as_str() {
        "ops" | "self_heal" | "heal" | "reflect" | "self_reflect" => (
            BRAIN_OPS_SESSION_ID,
            format!("运维巡检与自愈脉冲 ({raw_mode})"),
            format!("执行一次运维巡检、异常检查与自我反思建议（触发原因：{reason}），完成后通过 `directive_report` 汇报。"),
        ),
        "dispatch" | "tactical" | "tactical_plan" | "plan" => (
            BRAIN_OPS_SESSION_ID,
            format!("队列巡检与推进脉冲 ({raw_mode})"),
            format!("盘点项目与任务队列推进情况（触发原因：{reason}），完成后通过 `directive_report` 汇报。"),
        ),
        "research" | "explore" | "strategic_explore" | "vision" => (
            BRAIN_OPS_SESSION_ID,
            format!("战略探索与进化巡检脉冲 ({raw_mode})"),
            format!("围绕近期工作与技术路线开展只读诊断与战略建议（触发原因：{reason}），完成后通过 `directive_report` 汇报。"),
        ),
        other => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("invalid hub autonomy mode `{other}` (expected ops|dispatch|research|evolve)"),
            ));
        }
    };
    let rec = hub
        .dispatch_directive(CreateDirectiveInput {
            agent_id: None,
            target_brain: target_brain.to_owned(),
            title,
            goal,
            context: Some(json!({ "pulse_mode": raw_mode, "reason": reason })),
            priority: Some(60),
            source: Some("http_pulse".to_owned()),
        })
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({
        "ok": true,
        "accepted": true,
        "mode": raw_mode,
        "directive": rec,
    })))
}

pub async fn get_hub_brains(
    Extension(hub): Extension<HubControlService>,
    Query(query): Query<AgentBrainsQuery>,
) -> Json<Value> {
    let aid = query
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(astmora_core::domain::HUB_AGENT_ID);
    Json(hub.agent_brains_status_payload(aid))
}

pub async fn list_directives(
    Extension(hub): Extension<HubControlService>,
    Query(query): Query<ListDirectivesQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let aid = query
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(astmora_core::domain::HUB_AGENT_ID);
    let items = hub
        .directives()
        .list_directives_for_agent(Some(aid), query.brain.as_deref(), query.status.as_deref(), limit)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    let total = items.len();
    Ok(Json(json!({
        "items": items,
        "total": total,
    })))
}

pub async fn create_directive(
    Extension(hub): Extension<HubControlService>,
    Json(body): Json<CreateDirectiveInput>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let rec = hub
        .dispatch_directive(body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "ok": true,
            "directive": rec,
        })),
    ))
}

pub async fn cancel_directive(
    Extension(hub): Extension<HubControlService>,
    Path(id): Path<String>,
    body: Option<Json<StopOrCancelBody>>,
) -> Result<Json<Value>, ApiError> {
    let reason = body
        .and_then(|b| b.0.reason)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "cancelled via HTTP API".to_owned());
    let rec = hub
        .cancel_directive(&id, &reason)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "directive": rec,
    })))
}

pub async fn stop_hub_brain(
    Extension(hub): Extension<HubControlService>,
    Path(brain_id): Path<String>,
    body: Option<Json<StopOrCancelBody>>,
) -> Result<Json<Value>, ApiError> {
    let payload = body.map(|b| b.0).unwrap_or_default();
    let aid = payload
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(astmora_core::domain::HUB_AGENT_ID);
    let reason = payload
        .reason
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "stopped via HTTP API".to_owned());
    let res = hub
        .stop_brain_for_agent(aid, &brain_id, &reason)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(res))
}

pub async fn list_main_inbox(
    Extension(hub): Extension<HubControlService>,
    Query(query): Query<ListInboxQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let include_silent = query.include_silent.unwrap_or(false);
    let aid = query
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(astmora_core::domain::HUB_AGENT_ID);
    let items = hub
        .directives()
        .list_main_events_for_agent(Some(aid), query.status.as_deref(), include_silent, limit)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    let total = items.len();
    Ok(Json(json!({
        "items": items,
        "total": total,
    })))
}

pub async fn list_decisions(
    Extension(hub): Extension<HubControlService>,
    Query(query): Query<ListDecisionsQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let items = hub
        .decisions()
        .list(limit, query.kind.as_deref())
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let total = items.len();
    Ok(Json(json!({
        "items": items,
        "total": total,
    })))
}

pub async fn list_feedback(
    Extension(hub): Extension<HubControlService>,
    Query(query): Query<ListFeedbackQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let items = hub
        .feedback()
        .list(query.status.as_deref(), limit)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    let total = items.len();
    Ok(Json(json!({
        "group_id": crate::local_groups::BUILTIN_FEEDBACK_GROUP_ID,
        "items": items,
        "total": total,
    })))
}

pub async fn submit_feedback(
    Extension(hub): Extension<HubControlService>,
    Json(body): Json<SubmitFeedbackInput>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let outcome = hub
        .submit_feedback(body)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "ok": true,
            "group_id": crate::local_groups::BUILTIN_FEEDBACK_GROUP_ID,
            "result": outcome,
        })),
    ))
}

#[derive(Debug, Default, Deserialize)]
pub struct PollFeedbackGroupBody {
    #[serde(default)]
    pub force: Option<bool>,
}

pub async fn poll_feedback_group(
    Extension(hub): Extension<HubControlService>,
    body: Option<Json<PollFeedbackGroupBody>>,
) -> Result<Json<Value>, ApiError> {
    let force = body.and_then(|b| b.0.force).unwrap_or(true);
    let res = hub
        .poll_feedback_group_once(force)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(res))
}
