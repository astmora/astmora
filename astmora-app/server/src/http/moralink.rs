//! HTTP endpoints for the MoraLink Core External Plugin (`/api/moralink/*`).

use std::time::Duration;

use axum::{
    extract::{Extension, Path, Query},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::moralink::{
    is_cli_missing_error, parse_moralink_asset_id, MoraLinkBridge, MORALINK_CLI_MISSING_MSG,
};

use super::ApiError;

fn map_moralink_err(err: String) -> ApiError {
    if is_cli_missing_error(&err) {
        ApiError::new(StatusCode::NOT_IMPLEMENTED, MORALINK_CLI_MISSING_MSG)
    } else {
        ApiError::new(StatusCode::BAD_GATEWAY, err)
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct RefreshQuery {
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateMoraLinkConfigBody {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub server_url: Option<String>,
    #[serde(default)]
    pub access_key: Option<String>,
    #[serde(default)]
    pub releases_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct InvokeMoraLinkActionBody {
    pub action: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub ai: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

pub async fn get_status(Extension(moralink): Extension<MoraLinkBridge>) -> Json<Value> {
    let st = moralink.status().await;
    Json(serde_json::to_value(st).unwrap_or_else(|_| json!({ "enabled": false })))
}

pub async fn update_config(
    Extension(moralink): Extension<MoraLinkBridge>,
    Json(body): Json<UpdateMoraLinkConfigBody>,
) -> Result<Json<Value>, ApiError> {
    if !moralink.is_cli_available() && body.enabled != Some(false) {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            MORALINK_CLI_MISSING_MSG,
        ));
    }
    if let Some(server_url) = body
        .server_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        moralink
            .save_credential(
                server_url,
                body.access_key.as_deref(),
                body.releases_url.as_deref(),
            )
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    }
    if let Some(enabled) = body.enabled {
        moralink
            .set_enabled(enabled)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    }
    let st = moralink.status().await;
    Ok(Json(json!({
        "ok": true,
        "status": st,
    })))
}

pub async fn list_assets(
    Extension(moralink): Extension<MoraLinkBridge>,
    Query(query): Query<RefreshQuery>,
) -> Result<Json<Value>, ApiError> {
    if !moralink.is_cli_available() {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            MORALINK_CLI_MISSING_MSG,
        ));
    }
    if !moralink.is_enabled() {
        return Ok(Json(json!({
            "enabled": false,
            "assets": [],
        })));
    }
    let assets = moralink
        .list_assets(query.refresh)
        .await
        .map_err(map_moralink_err)?;
    Ok(Json(json!({
        "enabled": true,
        "assets": assets,
    })))
}

pub async fn invoke_asset(
    Extension(moralink): Extension<MoraLinkBridge>,
    Path(raw_id): Path<String>,
    Json(body): Json<InvokeMoraLinkActionBody>,
) -> Result<Json<Value>, ApiError> {
    let asset_id = parse_moralink_asset_id(&raw_id).unwrap_or(&raw_id);
    let timeout = Duration::from_millis(body.timeout_ms.unwrap_or(25_000).clamp(1_000, 120_000));
    let params = if body.params.is_null() {
        json!({})
    } else {
        body.params
    };
    match moralink
        .invoke_action(asset_id, &body.action, params, body.ai, timeout)
        .await
    {
        Ok(result) => Ok(Json(json!({
            "ok": true,
            "asset_id": asset_id,
            "action": body.action,
            "result": result,
        }))),
        Err(err) => Err(map_moralink_err(err)),
    }
}
