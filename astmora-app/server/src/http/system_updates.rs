//! Self-update HTTP endpoints against `astmora-releases` (`GET /api/system/updates/check`,
//! `GET/POST /api/system/updates/channel`, `POST /api/system/updates/apply`,
//! `POST /api/system/updates/rollback`).

use axum::{extract::State, http::StatusCode, Json};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    config::UpsertConfigItem,
    updater::{
        apply_update, check_for_update, rollback_local_slot, SelfUpdateConfig, DEV_APP_SLUG,
        STABLE_APP_SLUG,
    },
};

use super::{ApiError, AppState};

fn channel_payload(cfg: &SelfUpdateConfig) -> Value {
    let base = cfg.releases_url.trim().trim_end_matches('/');
    json!({
        "channel": cfg.channel,
        "current_channel": cfg.current_channel,
        "app_slug": cfg.app_slug,
        "platform": cfg.platform,
        "releases_url": base,
        "release_page_url": format!("{base}/apps/{}", cfg.app_slug),
        "stable_page_url": format!("{base}/apps/{STABLE_APP_SLUG}"),
        "dev_page_url": format!("{base}/apps/{DEV_APP_SLUG}"),
    })
}

pub async fn get_system_update_channel(
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let cfg = SelfUpdateConfig::resolve(&state.config);
    Ok(Json(json!({
        "ok": true,
        "channel_config": channel_payload(&cfg),
    })))
}

#[derive(Debug, Deserialize)]
pub struct SetUpdateChannelBody {
    pub channel: String,
}

pub async fn set_system_update_channel(
    State(state): State<AppState>,
    Json(req): Json<SetUpdateChannelBody>,
) -> Result<Json<Value>, ApiError> {
    let normalized = match req.channel.trim().to_ascii_lowercase().as_str() {
        "stable" => "stable",
        "dev" => "dev",
        other => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("unsupported update channel '{other}'; expected 'stable' or 'dev'"),
            ));
        }
    };
    state
        .config
        .upsert_item(UpsertConfigItem {
            key: "ASTMORA_RELEASES_CHANNEL".to_owned(),
            value: normalized.to_owned(),
            category: Some("system".to_owned()),
            description: Some("Astmora 自更新通道（stable 正式版 / dev 开发版）".to_owned()),
            is_secret: Some(false),
            inject_env: Some(false),
            enabled: Some(true),
            preserve_secret_if_empty: false,
        })
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let cfg = SelfUpdateConfig::resolve(&state.config);
    Ok(Json(json!({
        "ok": true,
        "channel_config": channel_payload(&cfg),
    })))
}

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
