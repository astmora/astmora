//! Unified Plugin Control Plane & Marketplace HTTP API (`/api/plugins*`, APP/1.0).

use axum::{
    body::Body,
    extract::{Extension, Path, Query},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    moralink::is_cli_missing_error,
    plugins::{
        AddMarketSourceRequest, InstallMarketItemRequest, PluginDataError, PluginDataStore,
        PluginRegistry, UpdatePluginConfigRequest, UpsertSkillPluginRequest,
        PLUGIN_PROTOCOL_SCHEMA_VERSION,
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
        "blueprints": market.blueprints,
    }))
}

pub async fn sync_market(Extension(registry): Extension<PluginRegistry>) -> Json<Value> {
    let market = registry.sync_market().await;
    Json(json!({
        "ok": true,
        "sources": market.sources,
        "plugins": market.plugins,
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
        .install_market_plugin(body.source_id.as_deref(), &body.id, body.version.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "plugin": plugin,
    })))
}

pub async fn uninstall_market_plugin(
    Extension(registry): Extension<PluginRegistry>,
    Json(body): Json<InstallMarketItemRequest>,
) -> Result<Json<Value>, ApiError> {
    registry
        .uninstall_market_plugin(&body.id)
        .await
        .map_err(|e| {
            let code = if e.contains("依赖") {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;
    Ok(Json(json!({
        "ok": true,
        "uninstalled_id": body.id,
    })))
}

pub async fn install_market_blueprint(
    Extension(registry): Extension<PluginRegistry>,
    Json(body): Json<InstallMarketItemRequest>,
) -> Result<Json<Value>, ApiError> {
    let (blueprint, installed_plugins) = registry
        .install_market_blueprint(body.source_id.as_deref(), &body.id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "blueprint": blueprint,
        "installed_plugins": installed_plugins,
    })))
}

const SANDBOX_UI_CSP: &str = "sandbox allow-scripts allow-forms allow-modals allow-downloads; default-src 'self' 'unsafe-inline' data: blob:; connect-src 'none';";

fn map_data_error(err: PluginDataError) -> Response {
    match err {
        PluginDataError::InvalidInput(msg) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": msg }))).into_response()
        }
        PluginDataError::Conflict { current_version } => (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "error": format!("数据版本冲突，当前最新版本为 v{current_version}"),
                "current_version": current_version,
            })),
        )
            .into_response(),
        PluginDataError::Storage(msg) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": msg })),
        )
            .into_response(),
    }
}

pub async fn get_plugin_ui_bundle(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    registry
        .get_record(&id, false)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let bundled = registry.bundle_ui_html(&id).map_err(|e| {
        let code = if e.contains("未提供") || e.contains("未找到") || e.contains("缺少") {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError::new(code, e)
    })?;
    Ok(Json(json!({
        "ok": true,
        "plugin_id": bundled.plugin_id,
        "entry": bundled.entry,
        "html": bundled.html,
        "sha256": bundled.sha256,
        "bridge_scopes": bundled.bridge_scopes,
    })))
}

pub async fn get_plugin_ui_asset(
    Extension(registry): Extension<PluginRegistry>,
    Path((id, asset_path)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    registry
        .get_record(&id, false)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let (bytes, mime) = registry.read_ui_asset(&id, &asset_path).map_err(|e| {
        let code = if e.contains("未找到") || e.contains("未包含") {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError::new(code, e)
    })?;
    let mut resp = Response::new(Body::from(bytes));
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(SANDBOX_UI_CSP),
    );
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

#[derive(Debug, Default, Deserialize)]
pub struct PluginDataListQuery {
    #[serde(default)]
    pub prefix: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PutPluginDataBody {
    pub value: Value,
    #[serde(default)]
    pub expected_version: Option<i64>,
}

pub async fn list_plugin_data(
    Extension(registry): Extension<PluginRegistry>,
    Extension(store): Extension<PluginDataStore>,
    Path(id): Path<String>,
    Query(query): Query<PluginDataListQuery>,
) -> Response {
    if let Err(e) = registry.get_record(&id, false).await {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    match store.list(&id, query.prefix.as_deref()) {
        Ok(entries) => Json(json!({
            "ok": true,
            "plugin_id": id,
            "entries": entries,
        }))
        .into_response(),
        Err(err) => map_data_error(err),
    }
}

pub async fn get_plugin_data(
    Extension(registry): Extension<PluginRegistry>,
    Extension(store): Extension<PluginDataStore>,
    Path((id, key)): Path<(String, String)>,
) -> Response {
    if let Err(e) = registry.get_record(&id, false).await {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    match store.get(&id, &key) {
        Ok(Some(entry)) => Json(json!({
            "ok": true,
            "entry": entry,
        }))
        .into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({
                "ok": false,
                "error": format!("未找到键 `{key}`"),
            })),
        )
            .into_response(),
        Err(err) => map_data_error(err),
    }
}

pub async fn put_plugin_data(
    Extension(registry): Extension<PluginRegistry>,
    Extension(store): Extension<PluginDataStore>,
    Path((id, key)): Path<(String, String)>,
    Json(body): Json<PutPluginDataBody>,
) -> Response {
    if let Err(e) = registry.get_record(&id, false).await {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    match store.put(&id, &key, body.value, body.expected_version) {
        Ok(entry) => Json(json!({
            "ok": true,
            "entry": entry,
        }))
        .into_response(),
        Err(err) => map_data_error(err),
    }
}

pub async fn delete_plugin_data(
    Extension(registry): Extension<PluginRegistry>,
    Extension(store): Extension<PluginDataStore>,
    Path((id, key)): Path<(String, String)>,
) -> Response {
    if let Err(e) = registry.get_record(&id, false).await {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    match store.delete(&id, &key) {
        Ok(deleted) => Json(json!({
            "ok": true,
            "deleted": deleted,
        }))
        .into_response(),
        Err(err) => map_data_error(err),
    }
}
