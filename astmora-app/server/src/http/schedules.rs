use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::domain::{parse_run_at, CreateScheduleRequest, ScheduleDelay, ScheduleTarget};

use super::{default_limit, ApiError, AppState};

#[derive(Debug, Deserialize)]
pub(super) struct SchedulesQuery {
    agent_id: Option<String>,
    #[serde(default)]
    include_inactive: bool,
    #[serde(default = "default_limit")]
    limit: usize,
}

#[derive(Debug, Deserialize)]
pub(super) struct CreateScheduleBody {
    agent_id: String,
    content: String,
    #[serde(default)]
    delay: Option<ScheduleDelay>,
    #[serde(default)]
    run_at: Option<String>,
    #[serde(default)]
    cron: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    capability: Option<String>,
    #[serde(default)]
    created_by: Option<String>,
}


pub(super) async fn list_schedules(
    State(state): State<AppState>,
    Query(query): Query<SchedulesQuery>,
) -> Result<Json<Value>, ApiError> {
    let schedules = state.runtime.schedules().list(
        query.agent_id.as_deref(),
        query.include_inactive,
        query.limit,
    )?;
    Ok(Json(json!({ "schedules": schedules })))
}

pub(super) async fn list_agent_schedules(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<SchedulesQuery>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let schedules =
        state
            .runtime
            .schedules()
            .list(Some(&id), query.include_inactive, query.limit)?;
    Ok(Json(json!({ "schedules": schedules })))
}

pub(super) async fn create_schedule(
    State(state): State<AppState>,
    Json(body): Json<CreateScheduleBody>,
) -> Result<Json<Value>, ApiError> {
    let target = match body.target.as_deref() {
        Some(raw) => ScheduleTarget::parse(raw)?,
        None => ScheduleTarget::Main,
    };
    let run_at = match body.run_at.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(parse_run_at(raw)?),
        _ => None,
    };
    let created_by = body
        .created_by
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("user")
        .to_owned();
    let schedule = state.runtime.create_schedule(
        CreateScheduleRequest {
            agent_id: body.agent_id,
            target,
            content: body.content,
            capability: body.capability,
            delay: body.delay,
            run_at,
            cron: body.cron,
            created_by,
        },
        None,
    )?;
    Ok(Json(json!({
        "ok": true,
        "schedule": schedule,
    })))
}

pub(super) async fn cancel_schedule(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let schedule = state.runtime.cancel_schedule(&id, None, None)?;
    Ok(Json(json!({
        "ok": true,
        "schedule": schedule,
    })))
}
