//! Unified Plugin Control Plane & Marketplace HTTP API (`/api/plugins*`, APP/1.0).

use axum::{
    extract::{Extension, Path},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    moralink::is_cli_missing_error,
    plugins::{
        AddMarketSourceRequest, InstallMarketItemRequest, PluginRegistry,
        UpdatePluginConfigRequest, UpsertSkillPluginRequest, PLUGIN_PROTOCOL_SCHEMA_VERSION,
    },
};

use super::ApiError;

#[derive(Debug, Deserialize)]
pub struct RegisterExternalPluginBody {
    pub url: String,
}

pub async fn list_plugins(Extension(registry): Extension<PluginRegistry>) -> Json<Value> {
    let (summary, plugins) = registry.list_all().await;
    Json(json!({
        "ok": true,
        "schema_version": PLUGIN_PROTOCOL_SCHEMA_VERSION,
        "summary": summary,
        "plugins": plugins,
    }))
}

pub async fn get_plugin(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let record = registry
        .get_record(&id, true)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({
        "ok": true,
        "plugin": record,
    })))
}

pub async fn get_plugin_status(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let record = registry
        .get_record(&id, false)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({
        "ok": true,
        "plugin": record,
    })))
}

pub async fn update_plugin_config(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    Json(body): Json<UpdatePluginConfigRequest>,
) -> Result<Json<Value>, ApiError> {
    let record = registry.update_config(&id, body).await.map_err(|e| {
        let code = if is_cli_missing_error(&e) {
            StatusCode::NOT_IMPLEMENTED
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError::new(code, e)
    })?;
    Ok(Json(json!({
        "ok": true,
        "plugin": record,
    })))
}

pub async fn upsert_skill_plugin(
    Extension(registry): Extension<PluginRegistry>,
    Json(body): Json<UpsertSkillPluginRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let record = registry
        .upsert_skill_plugin(body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "ok": true,
            "plugin": record,
        })),
    ))
}

pub async fn remove_plugin(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    registry
        .remove_plugin(&id)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "removed_id": id,
    })))
}

pub async fn register_external_plugin(
    Extension(registry): Extension<PluginRegistry>,
    Json(body): Json<RegisterExternalPluginBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let record = registry
        .register_external(&body.url)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "ok": true,
            "plugin": record,
        })),
    ))
}

pub async fn refresh_external_plugin(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let record = registry
        .refresh_external(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "plugin": record,
    })))
}

pub async fn remove_external_plugin(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    registry
        .remove_external(&id)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "removed_id": id,
    })))
}

pub async fn list_market(Extension(registry): Extension<PluginRegistry>) -> Json<Value> {
    let market = registry.list_market().await;
    Json(json!({
        "ok": true,
        "sources": market.sources,
        "plugins": market.plugins,
        "sops": market.sops,
        "blueprints": market.blueprints,
    }))
}

pub async fn sync_market(Extension(registry): Extension<PluginRegistry>) -> Json<Value> {
    let market = registry.sync_market().await;
    Json(json!({
        "ok": true,
        "sources": market.sources,
        "plugins": market.plugins,
        "sops": market.sops,
        "blueprints": market.blueprints,
    }))
}

pub async fn add_market_source(
    Extension(registry): Extension<PluginRegistry>,
    Json(body): Json<AddMarketSourceRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let sources = registry
        .add_market_source(body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "ok": true,
            "sources": sources,
        })),
    ))
}

pub async fn remove_market_source(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let sources = registry
        .remove_market_source(&id)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "sources": sources,
    })))
}

pub async fn install_market_plugin(
    Extension(registry): Extension<PluginRegistry>,
    Json(body): Json<InstallMarketItemRequest>,
) -> Result<Json<Value>, ApiError> {
    let plugin = registry
        .install_market_plugin(body.source_id.as_deref(), &body.id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "plugin": plugin,
    })))
}

pub async fn install_market_sop(
    Extension(registry): Extension<PluginRegistry>,
    Json(body): Json<InstallMarketItemRequest>,
) -> Result<Json<Value>, ApiError> {
    let (pack, installed_plugins) = registry
        .install_market_sop(body.source_id.as_deref(), &body.id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "pack": pack,
        "installed_plugins": installed_plugins,
    })))
}

pub async fn install_market_blueprint(
    Extension(registry): Extension<PluginRegistry>,
    Json(body): Json<InstallMarketItemRequest>,
) -> Result<Json<Value>, ApiError> {
    let (blueprint, installed_sops, installed_plugins) = registry
        .install_market_blueprint(body.source_id.as_deref(), &body.id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "blueprint": blueprint,
        "installed_sops": installed_sops,
        "installed_plugins": installed_plugins,
    })))
}
