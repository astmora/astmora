//! Self-update HTTP endpoints against `astmora-releases` (`GET /api/system/updates/check`,
//! `POST /api/system/updates/apply`, `POST /api/system/updates/rollback`).

use axum::{extract::State, http::StatusCode, Json};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::updater::{apply_update, check_for_update, rollback_local_slot, SelfUpdateConfig};

use super::{ApiError, AppState};

pub async fn check_system_updates(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let cfg = SelfUpdateConfig::resolve(&state.config);
    let report = check_for_update(&cfg)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({
        "ok": true,
        "update": report,
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct ApplyUpdateBody {
    #[serde(default)]
    pub restart: bool,
    #[serde(default)]
    pub force: bool,
}

pub async fn apply_system_update(
    State(state): State<AppState>,
    body: Option<Json<ApplyUpdateBody>>,
) -> Result<Json<Value>, ApiError> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = SelfUpdateConfig::resolve(&state.config);
    let db_path = state.runtime.agents().paths().db_path().to_path_buf();
    let report = apply_update(&cfg, &db_path, req.restart, req.force)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": report.ok,
        "apply": report,
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct RollbackUpdateBody {
    #[serde(default)]
    pub restart: bool,
}

pub async fn rollback_system_update(
    State(state): State<AppState>,
    body: Option<Json<RollbackUpdateBody>>,
) -> Result<Json<Value>, ApiError> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = SelfUpdateConfig::resolve(&state.config);
    let report = rollback_local_slot(&cfg, req.restart)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": report.ok,
        "rollback": report,
    })))
}
