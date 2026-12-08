use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::bus::{ChoiceCard, ChoiceError, ChoiceListResponse, ServiceNoticeList};

use super::{ApiError, AppState};

impl From<ChoiceError> for ApiError {
    fn from(err: ChoiceError) -> Self {
        let status = match &err {
            ChoiceError::NotFound(_) => StatusCode::NOT_FOUND,
            ChoiceError::AlreadyResolved(_) => StatusCode::CONFLICT,
            ChoiceError::InvalidInput(_) => StatusCode::BAD_REQUEST,
        };
        Self::new(status, err.to_string())
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct ListChoicesQuery {
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub pending: Option<bool>,
    #[serde(default)]
    pub include_hub_reviewing: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AnswerChoiceBody {
    #[serde(default)]
    pub selected_ids: Vec<String>,
    #[serde(default)]
    pub custom_text: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ListNoticesQuery {
    #[serde(default = "default_notice_limit")]
    pub limit: usize,
}

fn default_notice_limit() -> usize {
    100
}

#[derive(Debug, Default, Deserialize)]
pub struct MarkNoticesReadBody {
    #[serde(default)]
    pub ids: Vec<String>,
    #[serde(default)]
    pub all: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ClearNoticesBody {
    #[serde(default)]
    pub only_read: bool,
}

pub async fn list_choices(
    State(state): State<AppState>,
    Query(query): Query<ListChoicesQuery>,
) -> Json<ChoiceListResponse> {
    Json(state.bus.list_choices_with_options(
        query.agent.as_deref(),
        query.session.as_deref(),
        query.pending.unwrap_or(false),
        query.include_hub_reviewing.unwrap_or(false),
    ))
}

pub async fn answer_choice(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<AnswerChoiceBody>,
) -> Result<Json<ChoiceCard>, ApiError> {
    let card = state
        .bus
        .answer_choice(&id, body.selected_ids, body.custom_text)?;
    Ok(Json(card))
}

pub async fn cancel_choice(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ChoiceCard>, ApiError> {
    let card = state.bus.cancel_choice(&id)?;
    Ok(Json(card))
}

pub async fn list_service_notices(
    State(state): State<AppState>,
    Query(query): Query<ListNoticesQuery>,
) -> Result<Json<ServiceNoticeList>, ApiError> {
    let list = state.bus.list_notices(query.limit)?;
    Ok(Json(list))
}

pub async fn mark_service_notices_read(
    State(state): State<AppState>,
    Json(body): Json<MarkNoticesReadBody>,
) -> Result<Json<Value>, ApiError> {
    let all = body.all.unwrap_or(body.ids.is_empty());
    let (updated, unread_count) = state.bus.mark_notices_read(&body.ids, all)?;
    Ok(Json(json!({
        "updated": updated,
        "unread_count": unread_count,
    })))
}

pub async fn delete_service_notice(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (deleted, unread_count) = state.bus.delete_notice(&id)?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("service notice not found: {id}"),
        ));
    }
    Ok(Json(json!({
        "ok": true,
        "unread_count": unread_count,
    })))
}

pub async fn clear_service_notices(
    State(state): State<AppState>,
    Json(body): Json<ClearNoticesBody>,
) -> Result<Json<Value>, ApiError> {
    let (removed, unread_count) = state.bus.clear_notices(body.only_read)?;
    Ok(Json(json!({
        "removed": removed,
        "unread_count": unread_count,
    })))
}
