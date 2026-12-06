use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::issues::{NewWorkIssue, ReviseWorkIssue};

use super::{ApiError, AppState};

#[derive(Debug, Default, Deserialize)]
pub struct ListIssuesQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default = "default_issue_limit")]
    pub limit: usize,
}

fn default_issue_limit() -> usize {
    100
}

#[derive(Debug, Default, Deserialize)]
pub struct CreateIssueBody {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub window_id: String,
    #[serde(default)]
    pub handler: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchIssueBody {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub handler: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub actor: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct RelateIssueBody {
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub related_id: Option<i64>,
    #[serde(default)]
    pub note: Option<String>,
}

pub async fn list_issues(
    State(state): State<AppState>,
    Query(query): Query<ListIssuesQuery>,
) -> Result<Json<Value>, ApiError> {
    let items = state
        .issues
        .list(query.status.as_deref(), query.kind.as_deref(), query.limit)?;
    Ok(Json(json!({ "items": items })))
}

pub async fn create_issue(
    State(state): State<AppState>,
    Json(body): Json<CreateIssueBody>,
) -> Result<Json<Value>, ApiError> {
    let created = state.issues.create(NewWorkIssue {
        kind: body.kind,
        title: body.title,
        detail: body.detail,
        project: body.project,
        source: body.source,
        window_id: body.window_id,
        handler: body.handler,
    })?;
    Ok(Json(serde_json::to_value(created).unwrap_or_else(|_| json!({}))))
}

pub async fn get_issue(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    match state.issues.get(id)? {
        Some((item, events)) => Ok(Json(json!({
            "item": item,
            "events": events,
        }))),
        None => Err(ApiError::new(StatusCode::NOT_FOUND, "issue_not_found")),
    }
}

pub async fn patch_issue(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<PatchIssueBody>,
) -> Result<Json<Value>, ApiError> {
    match state.issues.revise(
        id,
        ReviseWorkIssue {
            title: body.title,
            detail: body.detail,
            kind: body.kind,
            status: body.status,
            project: body.project,
            handler: body.handler,
            note: body.note,
            actor: body.actor,
        },
    )? {
        Some(item) => Ok(Json(serde_json::to_value(item).unwrap_or_else(|_| json!({})))),
        None => Err(ApiError::new(StatusCode::NOT_FOUND, "issue_not_found")),
    }
}

pub async fn relate_issue(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<RelateIssueBody>,
) -> Result<Json<Value>, ApiError> {
    match state
        .issues
        .relate(id, &body.action, body.related_id, body.note.as_deref())?
    {
        Some(item) => Ok(Json(serde_json::to_value(item).unwrap_or_else(|_| json!({})))),
        None => Err(ApiError::new(StatusCode::NOT_FOUND, "issue_not_found")),
    }
}
