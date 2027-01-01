//! Unified Plugin Control Plane & Marketplace HTTP API (`/api/plugins*`, APP/1.0).

use std::{convert::Infallible, time::Duration};

use axum::{
    body::Body,
    extract::{
        ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade},
        Extension, FromRequestParts, Path, Query, Request, State,
    },
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use chrono::Utc;
use futures::{stream::Stream, SinkExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_stream::{wrappers::BroadcastStream, StreamExt as _};

use crate::domain::validate_id;
use crate::mesh::{is_local_or_same_account_mesh_or_trusted_web, MeshManager};
use crate::plugins::{
    inspect_external_skill_status, inspect_external_skill_status_for_source,
    install_external_skill, install_external_skill_for_source, merge_plugin_data_files,
    uninstall_external_skill, uninstall_external_skill_for_source, AddMarketSourceRequest,
    ConfigurePeerSyncRequest, CredentialSyncExchangeRequest, CredentialSyncExchangeResponse,
    DirectInspectExternalSkillRequest, DirectInstallExternalSkillRequest,
    DirectUninstallExternalSkillRequest, ExternalSkillOpResponse, ExternalSkillStatusResponse,
    InstallExternalSkillRequest, InstallMarketItemRequest, KvSyncExchangeRequest,
    KvSyncExchangeResponse, PluginDataError, PluginDataFilesSyncRequest,
    PluginDataFilesSyncResponse, PluginDataStore, PluginNetFetchRequest, PluginRegistry,
    PluginRpcRequest, PluginRuntimeLocation, PluginUpsertCredentialRequest,
    PublishMarketPluginRequest, SyncNativeModuleRequest, UninstallExternalSkillRequest,
    UpdatePluginConfigRequest, UpsertSkillPluginRequest, PLUGIN_PROTOCOL_SCHEMA_VERSION,
};

use super::{ApiError, AppState};

const INTERNAL_PLUGIN_RUNTIME_LOCATIONS_KEY: &str = "__astmora.plugin_runtime_locations";

pub(crate) fn load_runtime_location_overrides(
    config: &crate::config::ConfigStore,
) -> std::collections::HashMap<String, String> {
    config
        .load_internal_json::<std::collections::HashMap<String, String>>(
            INTERNAL_PLUGIN_RUNTIME_LOCATIONS_KEY,
        )
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn effective_runtime_location(
    plugin: &crate::plugins::PluginRecord,
    overrides: &std::collections::HashMap<String, String>,
) -> PluginRuntimeLocation {
    if let Some(raw) = overrides.get(&plugin.manifest.id) {
        if let Some(loc) = PluginRuntimeLocation::parse(raw) {
            return loc;
        }
    }
    plugin.manifest.runtime_location
}

pub(crate) fn annotate_plugin_value_with_runtime_location(
    plugin: &crate::plugins::PluginRecord,
    overrides: &std::collections::HashMap<String, String>,
) -> Value {
    let mut val = serde_json::to_value(plugin).unwrap_or_else(|_| json!({}));
    let eff = effective_runtime_location(plugin, overrides);
    let overridden = overrides.contains_key(&plugin.manifest.id);
    if let Some(map) = val.as_object_mut() {
        map.insert("runtime_location".to_owned(), json!(eff.as_str()));
        map.insert("runtime_location_overridden".to_owned(), json!(overridden));
    }
    val
}

#[derive(Debug, Deserialize)]
pub struct UpdatePluginRuntimeLocationBody {
    /// `"server_proxied"` | `"client_local"` | `null` (reset to manifest default)
    #[serde(default)]
    pub runtime_location: Option<String>,
}

/// `GET /api/plugins/{id}/runtime-location`
pub async fn get_plugin_runtime_location(
    axum::extract::State(state): axum::extract::State<AppState>,
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let record = registry
        .get_record(&id, false)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let overrides = load_runtime_location_overrides(&state.config);
    let eff = effective_runtime_location(&record, &overrides);
    let manifest_default = record.manifest.runtime_location;
    Ok(Json(json!({
        "ok": true,
        "plugin_id": id,
        "runtime_location": eff.as_str(),
        "manifest_default": manifest_default.as_str(),
        "overridden": overrides.contains_key(&id),
    })))
}

/// `PUT /api/plugins/{id}/runtime-location`
pub async fn put_plugin_runtime_location(
    axum::extract::State(state): axum::extract::State<AppState>,
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号接入端修改插件运行位置",
        ));
    }
    validate_id(&id).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let record = registry
        .get_record(&id, false)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败：{e}")))?;
    let body: UpdatePluginRuntimeLocationBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误：{e}")))?;

    let mut overrides = load_runtime_location_overrides(&state.config);
    match body.runtime_location.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => {
            overrides.remove(&id);
        }
        Some(raw) => {
            let parsed = PluginRuntimeLocation::parse(raw).ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("不支持的 runtime_location `{raw}`（可选 server_proxied | client_local）"),
                )
            })?;
            overrides.insert(id.clone(), parsed.as_str().to_owned());
        }
    }
    state
        .config
        .save_internal_json(
            INTERNAL_PLUGIN_RUNTIME_LOCATIONS_KEY,
            "Per-plugin Attach-mode runtime_location overrides",
            &overrides,
        )
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let eff = effective_runtime_location(&record, &overrides);
    registry.event_bus().publish(
        "plugin.updated",
        &id,
        json!({ "runtime_location": eff.as_str() }),
    );
    Ok(Json(json!({
        "ok": true,
        "plugin_id": id,
        "runtime_location": eff.as_str(),
        "overridden": overrides.contains_key(&id),
    })))
}

/// Strips Astmora host auth cookies (`astmora_device_token`, `astmora_web_session`) while
/// preserving the plugin backend's own session cookies across the Server proxy.
fn filter_plugin_inbound_cookie(raw_cookie: &str) -> Option<String> {
    let kept: Vec<&str> = raw_cookie
        .split(';')
        .map(str::trim)
        .filter(|pair| {
            if pair.is_empty() {
                return false;
            }
            let name = pair.split('=').next().unwrap_or("").trim();
            !name.eq_ignore_ascii_case("astmora_device_token")
                && !name.eq_ignore_ascii_case("astmora_web_session")
        })
        .collect();
    if kept.is_empty() {
        None
    } else {
        Some(kept.join("; "))
    }
}

/// Rewrites upstream plugin `Set-Cookie` attributes so session cookies scope cleanly to
/// `/api/plugins/{id}/app` and work over Mesh loopback tunnel ports without Domain mismatches.
fn rewrite_plugin_set_cookie(raw_set_cookie: &str, prefix: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut saw_path = false;
    for (idx, part) in raw_set_cookie.split(';').enumerate() {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if idx == 0 {
            parts.push(trimmed.to_owned());
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("domain=") {
            // Strip upstream Domain so browser binds cookie to the active host / loopback tunnel.
            continue;
        }
        if let Some(raw_path) = trimmed
            .strip_prefix("Path=")
            .or_else(|| trimmed.strip_prefix("path="))
        {
            saw_path = true;
            let p = raw_path.trim();
            let scoped = if p.is_empty() || p == "/" {
                prefix.to_owned()
            } else if p.starts_with(prefix) {
                p.to_owned()
            } else if p.starts_with('/') {
                format!("{prefix}{p}")
            } else {
                format!("{prefix}/{p}")
            };
            parts.push(format!("Path={scoped}"));
            continue;
        }
        parts.push(trimmed.to_owned());
    }
    if !saw_path {
        parts.push(format!("Path={prefix}"));
    }
    parts.join("; ")
}

#[derive(Debug, Deserialize)]
pub struct RegisterExternalPluginBody {
    pub url: String,
}

pub async fn list_plugins(
    axum::extract::State(state): axum::extract::State<AppState>,
    Extension(registry): Extension<PluginRegistry>,
) -> Json<Value> {
    let (summary, plugins) = registry.list_all().await;
    let overrides = load_runtime_location_overrides(&state.config);
    let annotated: Vec<Value> = plugins
        .iter()
        .map(|p| annotate_plugin_value_with_runtime_location(p, &overrides))
        .collect();
    Json(json!({
        "ok": true,
        "schema_version": PLUGIN_PROTOCOL_SCHEMA_VERSION,
        "summary": summary,
        "plugins": annotated,
    }))
}

pub async fn get_plugin(
    axum::extract::State(state): axum::extract::State<AppState>,
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let record = registry
        .get_record(&id, true)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let overrides = load_runtime_location_overrides(&state.config);
    Ok(Json(json!({
        "ok": true,
        "plugin": annotate_plugin_value_with_runtime_location(&record, &overrides),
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
    let record = registry
        .update_config(&id, body)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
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

pub async fn remove_plugin(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    registry
        .remove_plugin(&id)
        .await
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

/// `POST /api/plugins/market/publish` — Zero-Trust scan & publish a local app/skill/extension
/// into a writable local market source directory.
pub async fn publish_market_plugin(
    Extension(registry): Extension<PluginRegistry>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号接入端发布应用与能力到市场源",
        ));
    }
    let body_bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: PublishMarketPluginRequest = serde_json::from_slice(&body_bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("请求体 JSON 无效: {e}")))?;
    let result = registry
        .publish_market_plugin(body)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "published": result,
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

#[derive(Debug, Default, Deserialize)]
pub struct PluginUiBundleQuery {
    #[serde(default)]
    pub entry: Option<String>,
}

fn if_none_match_matches(headers: &HeaderMap, sha256: &str) -> bool {
    let Some(raw) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let target = sha256.trim();
    if target.is_empty() {
        return false;
    }
    raw.split(',').any(|part| {
        let token = part.trim();
        if token == "*" {
            return true;
        }
        let stripped = token
            .strip_prefix("W/")
            .or_else(|| token.strip_prefix("w/"))
            .unwrap_or(token)
            .trim()
            .trim_matches('"');
        stripped.eq_ignore_ascii_case(target)
    })
}

pub async fn get_plugin_ui_bundle(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    Query(query): Query<PluginUiBundleQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    registry
        .get_record(&id, false)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let bundled = registry
        .bundle_ui_html_for_entry(&id, query.entry.as_deref())
        .map_err(|e| {
            let code = if e.contains("未提供") || e.contains("未找到") || e.contains("缺少") || e.contains("未声明") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;
    let etag_val = format!("\"{}\"", bundled.sha256);
    if if_none_match_matches(&headers, &bundled.sha256) {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::NOT_MODIFIED;
        if let Ok(hv) = HeaderValue::from_str(&etag_val) {
            resp.headers_mut().insert(header::ETAG, hv);
        }
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        resp.headers_mut().insert(
            header::VARY,
            HeaderValue::from_static("x-astmora-device-token"),
        );
        return Ok(resp);
    }
    let mut resp = Json(json!({
        "ok": true,
        "plugin_id": bundled.plugin_id,
        "entry": bundled.entry,
        "html": bundled.html,
        "sha256": bundled.sha256,
        "bridge_scopes": bundled.bridge_scopes,
    }))
    .into_response();
    if let Ok(hv) = HeaderValue::from_str(&etag_val) {
        resp.headers_mut().insert(header::ETAG, hv);
    }
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp.headers_mut().insert(
        header::VARY,
        HeaderValue::from_static("x-astmora-device-token"),
    );
    Ok(resp)
}

pub async fn get_plugin_ui_module(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    Query(query): Query<PluginUiBundleQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    registry
        .get_record(&id, false)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let module = registry
        .bundle_ui_module_for_entry(&id, query.entry.as_deref())
        .map_err(|e| {
            let code = if e.contains("未提供")
                || e.contains("未找到")
                || e.contains("缺少")
                || e.contains("未声明")
            {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;
    let etag_val = format!("\"{}\"", module.sha256);
    if if_none_match_matches(&headers, &module.sha256) {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::NOT_MODIFIED;
        if let Ok(hv) = HeaderValue::from_str(&etag_val) {
            resp.headers_mut().insert(header::ETAG, hv);
        }
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        resp.headers_mut().insert(
            header::VARY,
            HeaderValue::from_static("x-astmora-device-token"),
        );
        return Ok(resp);
    }
    let mut resp = Json(json!({
        "ok": true,
        "plugin_id": module.plugin_id,
        "version": module.version,
        "entry": module.entry,
        "code": module.code,
        "css": module.css,
        "sha256": module.sha256,
        "bridge_scopes": module.bridge_scopes,
    }))
    .into_response();
    if let Ok(hv) = HeaderValue::from_str(&etag_val) {
        resp.headers_mut().insert(header::ETAG, hv);
    }
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp.headers_mut().insert(
        header::VARY,
        HeaderValue::from_static("x-astmora-device-token"),
    );
    Ok(resp)
}

pub async fn sync_local_native_module(
    Extension(registry): Extension<PluginRegistry>,
    Json(body): Json<SyncNativeModuleRequest>,
) -> Result<Json<Value>, ApiError> {
    let stored = registry
        .sync_local_native_module(body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "plugin_id": stored.plugin_id,
        "version": stored.version,
        "entry": stored.entry,
        "sha256": stored.sha256,
    })))
}

pub async fn get_local_native_module(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    Query(query): Query<PluginUiBundleQuery>,
) -> Result<Json<Value>, ApiError> {
    let Some(module) = registry
        .get_local_native_module(&id, query.entry.as_deref())
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?
    else {
        // Return 200 `{ installed: false }` on cache miss to avoid noisy 404 console errors
        // during cold P2P client auto-sync.
        return Ok(Json(json!({
            "ok": true,
            "installed": false,
            "plugin_id": id,
        })));
    };
    Ok(Json(json!({
        "ok": true,
        "installed": true,
        "plugin_id": module.plugin_id,
        "version": module.version,
        "entry": module.entry,
        "code": module.code,
        "css": module.css,
        "sha256": module.sha256,
        "bridge_scopes": module.bridge_scopes,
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
        Ok(entry) => {
            registry.event_bus().publish(
                "plugin.data_changed",
                &id,
                json!({
                    "key": entry.key,
                    "version": entry.version,
                    "action": "put",
                }),
            );
            registry.notify_local_data_changed();
            Json(json!({
                "ok": true,
                "entry": entry,
            }))
            .into_response()
        }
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
        Ok(deleted) => {
            if deleted {
                registry.event_bus().publish(
                    "plugin.data_changed",
                    &id,
                    json!({
                        "key": key,
                        "action": "delete",
                    }),
                );
                registry.notify_local_data_changed();
            }
            Json(json!({
                "ok": true,
                "deleted": deleted,
            }))
            .into_response()
        }
        Err(err) => map_data_error(err),
    }
}

pub async fn call_plugin_rpc(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    Json(body): Json<PluginRpcRequest>,
) -> Result<Json<Value>, ApiError> {
    let result = registry
        .call_rpc(&id, &body.method, body.params)
        .await
        .map_err(|e| {
            let code = if e.contains("未找到") || e.contains("未声明") {
                StatusCode::NOT_FOUND
            } else if e.contains("已停用") || e.contains("未启用") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;
    Ok(Json(json!({
        "ok": true,
        "plugin_id": id,
        "method": body.method,
        "result": result,
    })))
}

pub async fn list_plugin_runtimes(
    Extension(registry): Extension<PluginRegistry>,
) -> Json<Value> {
    let runtimes = registry.list_managed_runtimes().await;
    Json(json!({
        "ok": true,
        "runtimes": runtimes,
    }))
}

pub async fn ensure_plugin_runtime(
    State(state): State<AppState>,
    Extension(registry): Extension<PluginRegistry>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let runtime = registry
        .ensure_managed_runtime(&name)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    let norm = name.trim().to_ascii_lowercase();
    if matches!(norm.as_str(), "codex" | "codex-cli" | "codex-acp" | "codex_acp") {
        state.llm.acp().refresh_catalog();
        state.llm.acp().clear_probe_cooldown();
    }
    Ok(Json(json!({
        "ok": true,
        "runtime": runtime,
    })))
}

pub async fn get_plugin_runtime_status(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let runtime = registry
        .runtime_status(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({
        "ok": true,
        "plugin_id": id,
        "runtime": runtime,
    })))
}

pub async fn restart_plugin_runtime(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let runtime = registry
        .restart_runtime(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "plugin_id": id,
        "runtime": runtime,
    })))
}

pub async fn stream_plugin_events(
    Extension(registry): Extension<PluginRegistry>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = registry.event_bus().subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|item| match item {
        Ok(ev) => {
            let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_owned());
            Some(Ok::<Event, Infallible>(
                Event::default().event(ev.event_type).data(data),
            ))
        }
        Err(_) => None,
    });
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(25))
            .text("ping"),
    )
}

#[derive(Debug, Default, Deserialize)]
pub struct PluginCredentialsQuery {
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
}

pub async fn list_plugin_credentials(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    Query(query): Query<PluginCredentialsQuery>,
) -> Result<Json<Value>, ApiError> {
    let items = registry
        .list_plugin_credentials(
            &id,
            query.kind.as_deref(),
            query.tag.as_deref(),
            query.q.as_deref(),
        )
        .map_err(|e| {
            let code = if e.contains("未找到") {
                StatusCode::NOT_FOUND
            } else if e.contains("已停用") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;
    Ok(Json(json!({
        "ok": true,
        "plugin_id": id,
        "credentials": items,
    })))
}

pub async fn upsert_plugin_credential(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    Json(body): Json<PluginUpsertCredentialRequest>,
) -> Result<Json<Value>, ApiError> {
    let view = registry.upsert_plugin_credential(&id, body).map_err(|e| {
        let code = if e.contains("无权") || e.contains("已停用") {
            StatusCode::FORBIDDEN
        } else if e.contains("未找到") {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError::new(code, e)
    })?;
    Ok(Json(json!({
        "ok": true,
        "plugin_id": id,
        "credential": view,
    })))
}

pub async fn delete_plugin_credential(
    Extension(registry): Extension<PluginRegistry>,
    Path((id, cred_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let deleted = registry
        .delete_plugin_credential(&id, &cred_id)
        .map_err(|e| {
            let code = if e.contains("安全限制") || e.contains("已停用") {
                StatusCode::FORBIDDEN
            } else if e.contains("未找到") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;
    Ok(Json(json!({
        "ok": true,
        "deleted": deleted,
    })))
}

pub async fn resolve_plugin_runtime_credential(
    Extension(registry): Extension<PluginRegistry>,
    Path((id, cred_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let token = headers
        .get("x-astmora-plugin-host-token")
        .and_then(|v| v.to_str().ok())
        .or_else(|| {
            headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")))
        })
        .unwrap_or("");
    let credential = registry
        .resolve_credential_for_runtime(&id, token, &cred_id)
        .await
        .map_err(|e| {
            let code = if e.contains("授权令牌") || e.contains("权限") || e.contains("已停用") {
                StatusCode::FORBIDDEN
            } else if e.contains("未找到") || e.contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;
    Ok(Json(json!({
        "ok": true,
        "credential": credential,
    })))
}

#[derive(Debug, Deserialize)]
pub struct PluginMeshForwardBody {
    pub node_id: String,
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Default, Deserialize)]
pub struct PluginMeshCaptureSinkBody {
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub auto_advertise_exit: Option<bool>,
}

/// Read-only discovery of Astmora Mesh nodes (including local self node and peers) for plugins
/// declaring `mesh:read` or `network_domains`.
pub async fn list_plugin_mesh_nodes(
    Extension(registry): Extension<PluginRegistry>,
    Extension(mesh): Extension<MeshManager>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    registry
        .verify_plugin_mesh_read(&id)
        .map_err(|e| {
            let code = if e.contains("权限") || e.contains("已停用") {
                StatusCode::FORBIDDEN
            } else if e.contains("未找到") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;

    let status = mesh.status_view().await;
    let net_status = mesh.network_status().await;
    let mut nodes: Vec<Value> = Vec::new();
    let self_id = status.node_id.clone();
    if !self_id.is_empty() {
        nodes.push(json!({
            "node_id": self_id,
            "name": status.device_name,
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "online": true,
            "allow_jump_lan": true,
            "advertise_exit": net_status.config.advertise_exit,
            "is_self": true,
        }));
    }
    let mut peers = net_status.available_exit_nodes;
    peers.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.name.cmp(&b.name)));
    for p in peers {
        if p.node_id == self_id {
            continue;
        }
        nodes.push(json!({
            "node_id": p.node_id,
            "name": p.name,
            "os": p.os,
            "arch": p.arch,
            "online": p.online,
            "allow_jump_lan": p.allow_jump_lan,
            "advertise_exit": p.advertise_exit,
            "is_self": false,
        }));
    }
    Ok(Json(json!({
        "ok": true,
        "plugin_id": id,
        "mesh_ready": status.status == "ready",
        "self_node_id": self_id,
        "nodes": nodes,
    })))
}

/// Host-token-authenticated loopback TCP forwarder through any trusted Astmora Mesh peer.
/// Managed plugin runtimes call this endpoint to reach private/IP-whitelisted services via a
/// peer's network (`127.0.0.1:<local_port> -> peer -> host:port`), gated by `network_domains`.
pub async fn open_plugin_runtime_mesh_forward(
    Extension(registry): Extension<PluginRegistry>,
    Extension(mesh): Extension<MeshManager>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<PluginMeshForwardBody>,
) -> Result<Json<Value>, ApiError> {
    let token = headers
        .get("x-astmora-plugin-host-token")
        .and_then(|v| v.to_str().ok())
        .or_else(|| {
            headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")))
        })
        .unwrap_or("");
    registry
        .verify_runtime_mesh_forward(&id, token, &body.host)
        .await
        .map_err(|e| {
            let code = if e.contains("授权令牌") || e.contains("白名单") || e.contains("已停用") || e.contains("权限") {
                StatusCode::FORBIDDEN
            } else if e.contains("未找到") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;

    if body.port == 0 {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "目标端口不能为 0"));
    }

    let status = mesh.status_view().await;
    let clean_node = body.node_id.trim();
    if !status.node_id.is_empty() && status.node_id == clean_node {
        return Ok(Json(json!({
            "ok": true,
            "direct": true,
            "local_host": body.host.trim(),
            "local_port": body.port,
            "node_id": clean_node,
            "remote_host": body.host.trim(),
            "remote_port": body.port,
        })));
    }

    let local_port = mesh
        .open_loopback_tcp_forward(clean_node, body.host.trim(), body.port)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;

    Ok(Json(json!({
        "ok": true,
        "direct": false,
        "local_host": "127.0.0.1",
        "local_port": local_port,
        "node_id": clean_node,
        "remote_host": body.host.trim(),
        "remote_port": body.port,
    })))
}

fn extract_runtime_host_token(headers: &HeaderMap) -> &str {
    headers
        .get("x-astmora-plugin-host-token")
        .and_then(|v| v.to_str().ok())
        .or_else(|| {
            headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")))
        })
        .unwrap_or("")
}

async fn build_capture_sink_snapshot(mesh: &MeshManager) -> Value {
    let status = mesh.status_view().await;
    let net_status = mesh.network_status().await;
    let self_id = status.node_id.clone();
    let mut peers: Vec<Value> = Vec::new();
    for p in &net_status.available_exit_nodes {
        if p.node_id == self_id {
            continue;
        }
        peers.push(json!({
            "node_id": p.node_id,
            "name": p.name,
            "mesh_ip": p.mesh_ip,
            "mesh_domain": p.mesh_domain,
            "os": p.os,
            "arch": p.arch,
            "online": p.online,
            "advertise_exit": p.advertise_exit,
            "allow_jump_lan": p.allow_jump_lan,
        }));
    }
    json!({
        "ok": true,
        "mesh_ready": status.status == "ready",
        "self_node_id": self_id,
        "device_name": status.device_name,
        "mesh_ip": status.mesh_ip,
        "mesh_domain": status.mesh_domain,
        "advertise_exit": net_status.config.advertise_exit,
        "capture_proxy_port": mesh.capture_proxy_port(),
        "exit_proxy_active": net_status.proxy_active,
        "exit_proxy_addr": net_status.proxy_addr,
        "effective_exit_node_id": net_status.effective_exit_node_id,
        "effective_exit_node_name": net_status.effective_exit_node_name,
        "peers": peers,
    })
}

/// Host-token-authenticated status query for the local Mesh Exit capture-sink hook.
pub async fn get_plugin_runtime_mesh_capture_sink(
    Extension(registry): Extension<PluginRegistry>,
    Extension(mesh): Extension<MeshManager>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let token = extract_runtime_host_token(&headers);
    registry
        .verify_runtime_mesh_capture_sink(&id, token)
        .await
        .map_err(|e| {
            let code = if e.contains("授权令牌") || e.contains("已停用") || e.contains("权限") {
                StatusCode::FORBIDDEN
            } else if e.contains("未找到") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;
    Ok(Json(build_capture_sink_snapshot(&mesh).await))
}

/// Host-token-authenticated toggle wiring inbound Mesh `ForwardPurpose::Exit` streams into a
/// managed Workbench packet-capture app (`127.0.0.1:<port>`). Passing `port: null` or `0` unregisters.
pub async fn set_plugin_runtime_mesh_capture_sink(
    Extension(registry): Extension<PluginRegistry>,
    Extension(mesh): Extension<MeshManager>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<PluginMeshCaptureSinkBody>,
) -> Result<Json<Value>, ApiError> {
    let token = extract_runtime_host_token(&headers);
    registry
        .verify_runtime_mesh_capture_sink(&id, token)
        .await
        .map_err(|e| {
            let code = if e.contains("授权令牌") || e.contains("已停用") || e.contains("权限") {
                StatusCode::FORBIDDEN
            } else if e.contains("未找到") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;

    let target_port = body.port.filter(|&p| p > 0);
    if let Some(p) = target_port {
        if p < 1024 || matches!(p, 3000 | 8000 | 18765) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("抓包代理端口 {p} 非法或与受保护系统端口冲突（需 >= 1024）"),
            ));
        }
    }

    mesh.set_capture_proxy_port(target_port);

    if let Some(want_adv) = body.auto_advertise_exit {
        let current = mesh.network_status().await.config.advertise_exit;
        if current != want_adv {
            let patch = crate::mesh_network::ExitNetworkPatch {
                advertise_exit: Some(want_adv),
                ..Default::default()
            };
            let _ = mesh.update_exit_network(patch).await;
        }
    }

    Ok(Json(build_capture_sink_snapshot(&mesh).await))
}

pub async fn proxy_plugin_net_fetch(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    Json(body): Json<PluginNetFetchRequest>,
) -> Result<Json<Value>, ApiError> {
    let response = registry.proxy_net_fetch(&id, body).await.map_err(|e| {
        let code = if e.contains("白名单") || e.contains("禁止") || e.contains("权限") || e.contains("已停用") {
            StatusCode::FORBIDDEN
        } else if e.contains("未找到") {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError::new(code, e)
    })?;
    Ok(Json(json!({
        "ok": true,
        "response": response,
    })))
}

const MAX_PLUGIN_APP_REQUEST_BYTES: usize = 64 * 1024 * 1024;
const MAX_PLUGIN_APP_HTML_SHIM_BYTES: usize = 4 * 1024 * 1024;

fn strip_device_token_from_query(query: Option<&str>) -> String {
    let Some(q) = query else {
        return String::new();
    };
    let kept: Vec<&str> = q
        .split('&')
        .filter(|pair| {
            if pair.is_empty() {
                return false;
            }
            let key = pair.split('=').next().unwrap_or("");
            key != "device_token"
        })
        .collect();
    if kept.is_empty() {
        String::new()
    } else {
        format!("?{}", kept.join("&"))
    }
}

fn build_plugin_app_proxy_shim(prefix: &str) -> String {
    let prefix_json = serde_json::to_string(prefix)
        .unwrap_or_else(|_| "\"\"".to_owned())
        .replace("</", "<\\/");
    format!(
        r#"<script data-astmora-proxy-shim="1">(function(){{var P={prefix_json};window.__ASTMORA_PLUGIN_PROXY_PREFIX__=P;var tok="";try{{var sp=new URLSearchParams(window.location.search);tok=sp.get("device_token")||sp.get("token")||"";}}catch(_){{}}function rw(u){{if(typeof u!=="string"||!u)return u;if(u.charAt(0)==="/"&&u.charAt(1)!=="/"){{if(u===P||u.indexOf(P+"/")===0||u.indexOf(P+"?")===0)return u;return P+u;}}try{{var p=new URL(u,window.location.href);if(p.origin===window.location.origin){{var pn=p.pathname||"/";if(pn!==P&&pn.indexOf(P+"/")!==0){{p.pathname=P+(pn.charAt(0)==="/"?pn:"/"+pn);return p.toString();}}}}}}catch(_){{}}return u;}}function isOwn(u){{try{{var p=new URL(u,window.location.href);if(p.origin!==window.location.origin)return false;var pn=p.pathname||"";return pn===P||pn.indexOf(P+"/")===0;}}catch(_){{return false;}}}}function addTok(u){{if(!tok||!isOwn(u))return u;try{{var p=new URL(u,window.location.href);if(!p.searchParams.has("device_token"))p.searchParams.set("device_token",tok);return p.toString();}}catch(_){{return u;}}}}if(typeof window.fetch==="function"){{var of=window.fetch.bind(window);window.fetch=function(input,init){{var s=null;if(typeof input==="string"){{s=rw(input);input=s;}}else if(typeof URL!=="undefined"&&input instanceof URL){{s=rw(input.toString());input=s;}}else if(typeof Request!=="undefined"&&input instanceof Request){{s=rw(input.url);if(s!==input.url)input=new Request(s,input);}}if(tok&&s&&isOwn(s)){{var ni=init?Object.assign({{}},init):{{}};var h=new Headers(ni.headers||(typeof Request!=="undefined"&&input instanceof Request?input.headers:undefined));if(!h.has("x-astmora-device-token"))h.set("x-astmora-device-token",tok);ni.headers=h;return of(input,ni);}}return of(input,init);}};}}if(typeof XMLHttpRequest!=="undefined"&&XMLHttpRequest.prototype){{var oo=XMLHttpRequest.prototype.open,os=XMLHttpRequest.prototype.send;XMLHttpRequest.prototype.open=function(m,u){{var r=typeof u==="string"?rw(u):u;this.__astmoraNeedTok=Boolean(tok&&typeof r==="string"&&isOwn(r));var a=Array.prototype.slice.call(arguments);a[1]=r;return oo.apply(this,a);}};XMLHttpRequest.prototype.send=function(){{if(this.__astmoraNeedTok){{try{{this.setRequestHeader("X-Astmora-Device-Token",tok);}}catch(_){{}}this.__astmoraNeedTok=false;}}return os.apply(this,arguments);}};}}if(typeof window.EventSource==="function"){{var OES=window.EventSource;var PES=function(u,c){{var r=addTok(rw(String(u)));return c!==undefined?new OES(r,c):new OES(r);}};PES.prototype=OES.prototype;PES.CONNECTING=OES.CONNECTING;PES.OPEN=OES.OPEN;PES.CLOSED=OES.CLOSED;window.EventSource=PES;}}if(typeof window.WebSocket==="function"){{var OWS=window.WebSocket;var PWS=function(u,pr){{var r=String(u);try{{var p=new URL(r,window.location.href);var wo=(window.location.protocol==="https:"?"wss:":"ws:")+"//"+window.location.host;if(p.origin===wo){{var pn=p.pathname||"/";if(pn!==P&&pn.indexOf(P+"/")!==0)p.pathname=P+(pn.charAt(0)==="/"?pn:"/"+pn);if(tok&&!p.searchParams.has("device_token"))p.searchParams.set("device_token",tok);r=p.toString();}}}}catch(_){{}}return pr!==undefined?new OWS(r,pr):new OWS(r);}};PWS.prototype=OWS.prototype;PWS.CONNECTING=OWS.CONNECTING;PWS.OPEN=OWS.OPEN;PWS.CLOSING=OWS.CLOSING;PWS.CLOSED=OWS.CLOSED;window.WebSocket=PWS;}}}})();</script>"#
    )
}

fn inject_plugin_app_proxy_shim(html: &str, prefix: &str) -> String {
    if html.contains("data-astmora-proxy-shim=\"1\"") {
        return html.to_owned();
    }
    let shim = build_plugin_app_proxy_shim(prefix);
    let lower = html.to_ascii_lowercase();
    if let Some(head_start) = lower.find("<head") {
        if let Some(rel_end) = lower[head_start..].find('>') {
            let insert_at = head_start + rel_end + 1;
            let mut out = String::with_capacity(html.len() + shim.len());
            out.push_str(&html[..insert_at]);
            out.push_str(&shim);
            out.push_str(&html[insert_at..]);
            return out;
        }
    }
    if let Some(script_pos) = lower.find("<script") {
        let mut out = String::with_capacity(html.len() + shim.len());
        out.push_str(&html[..script_pos]);
        out.push_str(&shim);
        out.push_str(&html[script_pos..]);
        return out;
    }
    format!("{shim}{html}")
}

fn plugin_app_proxy_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default()
    })
}

fn is_hop_by_hop_header(lower: &str) -> bool {
    matches!(
        lower,
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "host"
            | "content-length"
    )
}

fn is_stripped_plugin_app_resp_header(lower: &str) -> bool {
    matches!(
        lower,
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "x-frame-options"
            | "content-security-policy"
    )
}

fn extract_query_device_token(query: Option<&str>) -> Option<String> {
    let q = query?;
    for pair in q.split('&') {
        let mut it = pair.splitn(2, '=');
        let k = it.next().unwrap_or("");
        let v = it.next().unwrap_or("").trim();
        if (k == "device_token" || k == "token")
            && !v.is_empty()
            && v.len() <= 256
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Some(v.to_owned());
        }
    }
    None
}

async fn bridge_plugin_app_ws(
    client_ws: WebSocket,
    upstream_ws_url: String,
    sso_headers: Vec<(&'static str, String)>,
) {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let Ok(mut ws_req) = upstream_ws_url.into_client_request() else {
        return;
    };
    for (k, v) in sso_headers {
        if let (Ok(hn), Ok(hv)) = (
            header::HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) {
            ws_req.headers_mut().insert(hn, hv);
        }
    }
    let Ok((upstream_ws, _)) = tokio_tungstenite::connect_async(ws_req).await else {
        return;
    };
    let (mut client_tx, mut client_rx) = futures::StreamExt::split(client_ws);
    let (mut up_tx, mut up_rx) = futures::StreamExt::split(upstream_ws);

    let c2u = async {
        while let Some(Ok(msg)) = futures::StreamExt::next(&mut client_rx).await {
            let mapped = match msg {
                AxumWsMsg::Text(t) => tokio_tungstenite::tungstenite::Message::Text(t.to_string().into()),
                AxumWsMsg::Binary(b) => tokio_tungstenite::tungstenite::Message::Binary(b),
                AxumWsMsg::Ping(p) => tokio_tungstenite::tungstenite::Message::Ping(p),
                AxumWsMsg::Pong(p) => tokio_tungstenite::tungstenite::Message::Pong(p),
                AxumWsMsg::Close(_) => {
                    let _ = up_tx.send(tokio_tungstenite::tungstenite::Message::Close(None)).await;
                    break;
                }
            };
            if up_tx.send(mapped).await.is_err() {
                break;
            }
        }
    };

    let u2c = async {
        while let Some(Ok(msg)) = futures::StreamExt::next(&mut up_rx).await {
            let mapped = match msg {
                tokio_tungstenite::tungstenite::Message::Text(t) => AxumWsMsg::Text(t.to_string().into()),
                tokio_tungstenite::tungstenite::Message::Binary(b) => AxumWsMsg::Binary(b),
                tokio_tungstenite::tungstenite::Message::Ping(p) => AxumWsMsg::Ping(p),
                tokio_tungstenite::tungstenite::Message::Pong(p) => AxumWsMsg::Pong(p),
                tokio_tungstenite::tungstenite::Message::Close(_) => {
                    let _ = client_tx.send(AxumWsMsg::Close(None)).await;
                    break;
                }
                tokio_tungstenite::tungstenite::Message::Frame(_) => continue,
            };
            if client_tx.send(mapped).await.is_err() {
                break;
            }
        }
    };

    tokio::select! {
        _ = c2u => {},
        _ = u2c => {},
    }
}

async fn proxy_plugin_app_inner(
    registry: PluginRegistry,
    id: String,
    rest: Option<String>,
    req: Request,
) -> Result<Response, ApiError> {
    let base_url = registry.managed_runtime_base_url(&id).await.map_err(|e| {
        let code = if e.contains("已停用") {
            StatusCode::FORBIDDEN
        } else if e.contains("未声明") || e.contains("未找到") {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        ApiError::new(code, e)
    })?;

    let mesh_opt = req.extensions().get::<crate::mesh::MeshManager>().cloned();
    let sso_headers: Vec<(&'static str, String)> = if let Some(mesh) = mesh_opt {
        let identity = mesh.self_sso_identity().await;
        crate::plugins::build_signed_sso_headers(registry.sso_secret(), &id, &identity)
    } else {
        Vec::new()
    };

    let (mut parts, body) = req.into_parts();
    let is_ws_upgrade = parts
        .headers
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let ws = if is_ws_upgrade {
        WebSocketUpgrade::from_request_parts(&mut parts, &()).await.ok()
    } else {
        None
    };

    let orig_path = parts.uri.path().to_owned();
    let orig_query = parts.uri.query().map(ToOwned::to_owned);
    let full_orig_path = parts
        .extensions
        .get::<axum::extract::OriginalUri>()
        .map(|u| u.0.path().to_owned())
        .unwrap_or_else(|| orig_path.clone());
    let workbench_prefix = format!("/api/apps/workbench/{id}/app");
    let prefix = if full_orig_path.starts_with(&workbench_prefix)
        || orig_path.starts_with(&format!("/workbench/{id}/app"))
    {
        workbench_prefix
    } else {
        format!("/api/plugins/{id}/app")
    };

    // Ensure bare `/api/plugins/{id}/app` redirects to trailing slash so relative SPA assets work.
    if rest.is_none()
        && parts.method == axum::http::Method::GET
        && !orig_path.ends_with('/')
        && ws.is_none()
    {
        let location = match &orig_query {
            Some(q) if !q.is_empty() => format!("{prefix}/?{q}"),
            _ => format!("{prefix}/"),
        };
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::TEMPORARY_REDIRECT;
        if let Ok(val) = HeaderValue::from_str(&location) {
            resp.headers_mut().insert(header::LOCATION, val);
        }
        return Ok(resp);
    }

    let sub_path = rest.unwrap_or_default();
    let clean_sub = sub_path.trim_start_matches('/');
    if clean_sub.contains("..") {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "非法插件路径"));
    }

    let query_suffix = strip_device_token_from_query(orig_query.as_deref());
    let upstream_http_url = format!(
        "{}/{}{}",
        base_url.trim_end_matches('/'),
        clean_sub,
        query_suffix
    );

    if let Some(ws_upgrade) = ws {
        let upstream_ws_url = if let Some(rest_url) = upstream_http_url.strip_prefix("http://") {
            format!("ws://{rest_url}")
        } else if let Some(rest_url) = upstream_http_url.strip_prefix("https://") {
            format!("wss://{rest_url}")
        } else {
            return Err(ApiError::new(StatusCode::BAD_GATEWAY, "无效的上游 WebSocket 地址"));
        };
        return Ok(ws_upgrade
            .on_upgrade(move |socket| bridge_plugin_app_ws(socket, upstream_ws_url, sso_headers))
            .into_response());
    }

    let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())
        .unwrap_or(reqwest::Method::GET);
    let in_headers = parts.headers;
    let body_bytes = axum::body::to_bytes(body, MAX_PLUGIN_APP_REQUEST_BYTES)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;

    let mut builder = plugin_app_proxy_client().request(method, &upstream_http_url);
    for (k, v) in in_headers.iter() {
        let lower = k.as_str().to_ascii_lowercase();
        if is_hop_by_hop_header(&lower)
            || lower.starts_with("x-astmora-")
            || lower == "accept-encoding"
        {
            continue;
        }
        if lower == "cookie" {
            if let Ok(raw_cookie) = v.to_str() {
                if let Some(filtered) = filter_plugin_inbound_cookie(raw_cookie) {
                    builder = builder.header(header::COOKIE, filtered);
                }
            }
            continue;
        }
        if let Ok(val) = v.to_str() {
            builder = builder.header(k.as_str(), val);
        }
    }
    for (k, v) in &sso_headers {
        builder = builder.header(*k, v.as_str());
    }
    builder = builder.header("x-forwarded-prefix", &prefix);
    if !body_bytes.is_empty() {
        builder = builder.body(body_bytes);
    }

    let upstream = builder.send().await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("插件 `{id}` 托管服务代理请求失败: {e}"),
        )
    })?;

    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::OK);
    let up_headers = upstream.headers().clone();
    let is_plain_html = status.is_success()
        && up_headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("text/html"))
        && up_headers
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .is_none_or(|enc| enc.trim().is_empty() || enc.eq_ignore_ascii_case("identity"))
        && upstream
            .content_length()
            .is_none_or(|len| len <= MAX_PLUGIN_APP_HTML_SHIM_BYTES as u64);

    let mut resp = if is_plain_html {
        let raw_bytes = upstream.bytes().await.map_err(|e| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                format!("读取插件 `{id}` HTML 响应失败: {e}"),
            )
        })?;
        if raw_bytes.len() <= MAX_PLUGIN_APP_HTML_SHIM_BYTES {
            if let Ok(html) = std::str::from_utf8(&raw_bytes) {
                let rewritten = inject_plugin_app_proxy_shim(html, &prefix);
                Response::new(Body::from(rewritten))
            } else {
                Response::new(Body::from(raw_bytes))
            }
        } else {
            Response::new(Body::from(raw_bytes))
        }
    } else {
        let byte_stream = futures::StreamExt::map(upstream.bytes_stream(), |chunk| {
            chunk.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))
        });
        Response::new(Body::from_stream(byte_stream))
    };
    *resp.status_mut() = status;

    for (k, v) in up_headers.iter() {
        let lower = k.as_str().to_ascii_lowercase();
        if is_stripped_plugin_app_resp_header(&lower)
            || (is_plain_html && matches!(lower.as_str(), "content-length" | "etag"))
        {
            continue;
        }
        if lower == "set-cookie" {
            if let Ok(raw_sc) = v.to_str() {
                let rewritten = rewrite_plugin_set_cookie(raw_sc, &prefix);
                if let Ok(hv) = HeaderValue::from_str(&rewritten) {
                    resp.headers_mut().append(header::SET_COOKIE, hv);
                    continue;
                }
            }
        }
        if lower == "location" {
            if let Ok(loc) = v.to_str() {
                if loc.starts_with('/') && !loc.starts_with("//") && !loc.starts_with(&prefix) {
                    if let Ok(rewritten) = HeaderValue::from_str(&format!("{prefix}{loc}")) {
                        resp.headers_mut().insert(header::LOCATION, rewritten);
                        continue;
                    }
                }
            }
        }
        if let (Ok(name), Ok(val)) = (
            header::HeaderName::from_bytes(k.as_str().as_bytes()),
            HeaderValue::from_bytes(v.as_bytes()),
        ) {
            resp.headers_mut().append(name, val);
        }
    }

    if let Some(tok) = extract_query_device_token(orig_query.as_deref()) {
        let cookie_val = format!("astmora_device_token={tok}; Path={prefix}; HttpOnly; SameSite=Lax");
        if let Ok(hv) = HeaderValue::from_str(&cookie_val) {
            resp.headers_mut().append(header::SET_COOKIE, hv);
        }
    }

    Ok(resp)
}

pub async fn proxy_plugin_app_root(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Response, ApiError> {
    proxy_plugin_app_inner(registry, id, None, req).await
}

pub async fn proxy_plugin_app(
    Extension(registry): Extension<PluginRegistry>,
    Path((id, rest)): Path<(String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    proxy_plugin_app_inner(registry, id, Some(rest), req).await
}

// --- Private App Publishing Gateway (HubNet / Personal Wildcard Domains + Zero-Login SSO) ---

pub async fn get_app_gateway_status(
    Extension(gateway): Extension<crate::plugins::AppGatewayManager>,
    req: Request,
) -> Result<Json<crate::plugins::AppGatewayStatusView>, ApiError> {
    if !crate::mesh::is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或可信会话查看私网应用发布状态",
        ));
    }
    Ok(Json(gateway.status_view().await))
}

pub async fn get_plugin_publish(
    Extension(gateway): Extension<crate::plugins::AppGatewayManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !crate::mesh::is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或可信会话查看应用私网发布配置",
        ));
    }
    let entry = gateway.get_plugin_publish_view(&id).await.map_err(|e| {
        let code = if e.contains("未找到") {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError::new(code, e)
    })?;
    let gateway_status = gateway.status_view().await;
    let market_listing = gateway.find_own_hub_market_listing(&id).await;
    let package_listings = gateway.list_own_hub_store_packages(&id).await;
    Ok(Json(json!({
        "entry": entry,
        "market_listing": market_listing,
        "package_listings": package_listings,
        "gateway": {
            "running": gateway_status.running,
            "listen_addr": gateway_status.listen_addr,
            "port": gateway_status.port,
            "last_error": gateway_status.last_error,
            "tun_running": gateway_status.tun_running,
            "self_mesh_ip": gateway_status.self_mesh_ip,
            "self_mesh_domain": gateway_status.self_mesh_domain,
            "hubnet_enabled": gateway_status.hubnet_enabled,
            "hubnet_domain_suffix": gateway_status.hubnet_domain_suffix,
            "hubnet_allow_inbound": gateway_status.hubnet_allow_inbound,
        }
    })))
}

pub async fn put_plugin_publish(
    Extension(gateway): Extension<crate::plugins::AppGatewayManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !crate::mesh::is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或可信会话修改应用私网发布配置",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let payload: crate::plugins::UpsertAppPublishRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("无效 JSON 参数: {e}")))?;
    let entry = gateway
        .upsert_publish_route(&id, payload)
        .await
        .map_err(|e| {
            let code = if e.contains("占用") {
                StatusCode::CONFLICT
            } else if e.contains("未找到") {
                StatusCode::NOT_FOUND
            } else if e.contains("禁止") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;
    let gateway_status = gateway.status_view().await;
    Ok(Json(json!({
        "ok": true,
        "entry": entry,
        "gateway": {
            "running": gateway_status.running,
            "listen_addr": gateway_status.listen_addr,
            "port": gateway_status.port,
            "last_error": gateway_status.last_error,
            "tun_running": gateway_status.tun_running,
            "self_mesh_ip": gateway_status.self_mesh_ip,
            "self_mesh_domain": gateway_status.self_mesh_domain,
            "hubnet_enabled": gateway_status.hubnet_enabled,
            "hubnet_domain_suffix": gateway_status.hubnet_domain_suffix,
            "hubnet_allow_inbound": gateway_status.hubnet_allow_inbound,
        }
    })))
}

pub async fn delete_plugin_publish(
    Extension(gateway): Extension<crate::plugins::AppGatewayManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !crate::mesh::is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或可信会话取消应用私网发布",
        ));
    }
    gateway
        .delete_publish_route(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn list_hub_market_apps(
    Extension(gateway): Extension<crate::plugins::AppGatewayManager>,
    Extension(mesh): Extension<crate::mesh::MeshManager>,
) -> Result<Json<Value>, ApiError> {
    let mesh_status = mesh.status_view().await;
    if mesh_status.status != "ready" {
        return Ok(Json(json!({
            "apps": [],
            "hubnet": mesh_status.hubnet,
            "mesh_ready": false,
            "tun_running": mesh_status.tun.running,
            "self_node_id": mesh_status.node_id,
            "self_account_id": mesh_status.account_id,
        })));
    }
    let resp = gateway
        .list_hub_market_apps(true)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({
        "apps": resp.apps,
        "hubnet": resp.hubnet,
        "mesh_ready": true,
        "tun_running": mesh_status.tun.running,
        "self_node_id": mesh_status.node_id,
        "self_account_id": mesh_status.account_id,
    })))
}

pub async fn submit_plugin_hub_market(
    Extension(gateway): Extension<crate::plugins::AppGatewayManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !crate::mesh::is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或可信会话申请上架到 Hub 组网市场",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let payload: crate::plugins::SubmitPluginMarketRequest = if bytes.is_empty() {
        serde_json::from_str("{}").unwrap()
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("无效 JSON 参数: {e}")))?
    };
    let listing = gateway
        .submit_plugin_to_hub_market(&id, payload)
        .await
        .map_err(|e| {
            let code = if e.contains("封禁") || e.contains("禁止") {
                StatusCode::FORBIDDEN
            } else if e.contains("未找到") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;
    let entry = gateway.get_plugin_publish_view(&id).await.ok();
    let gateway_status = gateway.status_view().await;
    Ok(Json(json!({
        "ok": true,
        "market_listing": listing,
        "entry": entry,
        "gateway": {
            "running": gateway_status.running,
            "listen_addr": gateway_status.listen_addr,
            "port": gateway_status.port,
            "last_error": gateway_status.last_error,
            "tun_running": gateway_status.tun_running,
            "self_mesh_ip": gateway_status.self_mesh_ip,
            "self_mesh_domain": gateway_status.self_mesh_domain,
            "hubnet_enabled": gateway_status.hubnet_enabled,
            "hubnet_domain_suffix": gateway_status.hubnet_domain_suffix,
            "hubnet_allow_inbound": gateway_status.hubnet_allow_inbound,
        }
    })))
}

pub async fn withdraw_plugin_hub_market(
    Extension(gateway): Extension<crate::plugins::AppGatewayManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !crate::mesh::is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或可信会话撤回在线应用上架申请",
        ));
    }
    gateway
        .withdraw_plugin_from_hub_market(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct UploadPluginPackageBody {
    #[serde(default)]
    pub changelog: String,
}

pub async fn upload_plugin_hub_package(
    Extension(gateway): Extension<crate::plugins::AppGatewayManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !crate::mesh::is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或可信会话打包上传应用到 Hub 应用商店",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let payload: UploadPluginPackageBody = if bytes.is_empty() {
        UploadPluginPackageBody::default()
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("无效 JSON 参数: {e}")))?
    };
    let pkg = gateway
        .upload_plugin_package_to_hub(&id, &payload.changelog)
        .await
        .map_err(|e| {
            let code = if e.contains("已被其他开发者") || e.contains("封禁") {
                StatusCode::FORBIDDEN
            } else if e.contains("已审核上架不可覆盖") {
                StatusCode::CONFLICT
            } else if e.contains("未找到") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;
    let package_listings = gateway.list_own_hub_store_packages(&id).await;
    Ok(Json(json!({
        "ok": true,
        "package": pkg,
        "package_listings": package_listings,
    })))
}

pub async fn withdraw_plugin_hub_package(
    Extension(gateway): Extension<crate::plugins::AppGatewayManager>,
    Path((_id, pkg_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !crate::mesh::is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或可信会话撤回应用包提交",
        ));
    }
    gateway
        .withdraw_plugin_package_from_hub(&pkg_id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "ok": true, "id": pkg_id })))
}

// --- P2P Local-First Plugin Pack & Bidirectional Data Sync Routes ---

pub async fn get_plugin_sync_catalog(
    Extension(registry): Extension<PluginRegistry>,
    Extension(store): Extension<PluginDataStore>,
) -> Json<Value> {
    let catalog = registry.build_sync_catalog(&store);
    Json(serde_json::to_value(catalog).unwrap_or_else(|_| json!({ "ok": true })))
}

pub async fn get_plugin_pack(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let bundle = registry.export_plugin_pack(&id).map_err(|e| {
        let code = if e.contains("未找到") {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError::new(code, e)
    })?;
    let etag_val = format!("\"{}\"", bundle.tree_sha256);
    if if_none_match_matches(&headers, &bundle.tree_sha256) {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::NOT_MODIFIED;
        if let Ok(hv) = HeaderValue::from_str(&etag_val) {
            resp.headers_mut().insert(header::ETAG, hv);
        }
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        return Ok(resp);
    }
    let mut resp = Json(bundle).into_response();
    if let Ok(hv) = HeaderValue::from_str(&etag_val) {
        resp.headers_mut().insert(header::ETAG, hv);
    }
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok(resp)
}

pub async fn sync_plugin_kv(
    Extension(registry): Extension<PluginRegistry>,
    Extension(store): Extension<PluginDataStore>,
    Json(body): Json<KvSyncExchangeRequest>,
) -> Response {
    match store.merge_sync_entries(&body.entries) {
        Ok((merged, touched_plugins)) => {
            for pid in touched_plugins {
                registry.event_bus().publish(
                    "plugin.data_changed",
                    &pid,
                    json!({ "action": "sync" }),
                );
            }
            match store.export_sync_entries(body.since.as_deref()) {
                Ok(entries) => Json(KvSyncExchangeResponse {
                    ok: true,
                    server_time: Utc::now().to_rfc3339(),
                    merged,
                    entries,
                })
                .into_response(),
                Err(err) => map_data_error(err),
            }
        }
        Err(err) => map_data_error(err),
    }
}

pub async fn sync_plugin_credentials(
    Extension(registry): Extension<PluginRegistry>,
    Json(body): Json<CredentialSyncExchangeRequest>,
) -> Result<Json<CredentialSyncExchangeResponse>, ApiError> {
    let merged = registry
        .credentials()
        .merge_sync_records(&body.records)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("合并凭证同步数据失败: {e}")))?;
    if merged.applied > 0 || merged.deleted > 0 {
        registry.event_bus().publish(
            "plugin.credentials_changed",
            "system",
            json!({
                "action": "sync",
                "applied": merged.applied,
                "deleted": merged.deleted,
            }),
        );
    }
    let records = registry
        .credentials()
        .export_sync_records(body.since.as_deref())
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("导出凭证同步数据失败: {e}")))?;
    Ok(Json(CredentialSyncExchangeResponse {
        ok: true,
        server_time: Utc::now().to_rfc3339(),
        merged,
        records,
    }))
}

pub async fn sync_plugin_data_files(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    Json(body): Json<PluginDataFilesSyncRequest>,
) -> Result<Json<PluginDataFilesSyncResponse>, ApiError> {
    validate_id(&id).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("无效插件 ID: {e}")))?;
    let data_dir = registry.plugin_data_dir(&id);
    let (applied, files) = merge_plugin_data_files(&data_dir, &body.files)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    if applied > 0 {
        registry.event_bus().publish(
            "plugin.data_changed",
            &id,
            json!({ "action": "files_sync", "applied": applied }),
        );
    }
    Ok(Json(PluginDataFilesSyncResponse {
        ok: true,
        plugin_id: id,
        applied,
        files,
    }))
}

pub async fn configure_plugin_peer_sync(
    Extension(registry): Extension<PluginRegistry>,
    Extension(store): Extension<PluginDataStore>,
    Json(body): Json<ConfigurePeerSyncRequest>,
) -> Result<Json<Value>, ApiError> {
    let status = registry
        .sync_coordinator()
        .configure_peer(registry.clone(), store, body)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({
        "ok": true,
        "status": status,
    })))
}

pub async fn get_plugin_peer_sync_status(
    Extension(registry): Extension<PluginRegistry>,
) -> Json<Value> {
    let status = registry.sync_coordinator().status().await;
    Json(json!({
        "ok": true,
        "status": status,
    }))
}

/// `GET /api/plugins/{id}/external-skills` (and `/api/apps/workbench/{id}/external-skills`)
/// Inspects installation & update status of this app/plugin's `SKILL.md` across external AI tools
/// (Codex, Claude Code, Grok, Antigravity/AGY, Pi, Cursor, OpenCode, Gemini CLI, Universal `~/.agents`).
pub async fn get_plugin_external_skills(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<ExternalSkillStatusResponse>, ApiError> {
    if !super::workbench_apps::is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端查看外部 AI 工具 Skill 状态",
        ));
    }
    validate_id(&id)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("无效应用/插件 ID: {e}")))?;
    let record = registry
        .get_record(&id, true)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let status = tokio::task::spawn_blocking(move || inspect_external_skill_status(&record))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("任务执行失败: {e}")))?
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(status))
}

/// `POST /api/plugins/{id}/external-skills/install` (and `/api/apps/workbench/{id}/external-skills/install`)
/// One-click installs or updates this app/plugin's `SKILL.md` to one or more external AI tools.
pub async fn install_plugin_external_skills(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<ExternalSkillOpResponse>, ApiError> {
    if !super::workbench_apps::is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端安装或更新外部 AI 工具 Skill",
        ));
    }
    validate_id(&id)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("无效应用/插件 ID: {e}")))?;
    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: InstallExternalSkillRequest = if bytes.is_empty() {
        InstallExternalSkillRequest::default()
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("请求体 JSON 格式错误: {e}")))?
    };
    let record = registry
        .get_record(&id, true)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let resp = tokio::task::spawn_blocking(move || install_external_skill(&record, &body))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("任务执行失败: {e}")))?
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(resp))
}

/// `POST /api/plugins/{id}/external-skills/uninstall` (and `/api/apps/workbench/{id}/external-skills/uninstall`)
/// Removes this app/plugin's `SKILL.md` from one or more external AI tools.
pub async fn uninstall_plugin_external_skills(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<ExternalSkillOpResponse>, ApiError> {
    if !super::workbench_apps::is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端卸载外部 AI 工具 Skill",
        ));
    }
    validate_id(&id)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("无效应用/插件 ID: {e}")))?;
    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: UninstallExternalSkillRequest = if bytes.is_empty() {
        UninstallExternalSkillRequest::default()
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("请求体 JSON 格式错误: {e}")))?
    };
    let record = registry
        .get_record(&id, true)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let resp = tokio::task::spawn_blocking(move || uninstall_external_skill(&record, &body))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("任务执行失败: {e}")))?
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(resp))
}

/// `POST /api/plugins/external-skills/inspect`
/// Inspects local external AI tool sync status using caller-supplied `SKILL.md` content.
/// Used by Desktop Attach mode so a Windows/macOS/Linux client connected to a remote host
/// can install/update a remote app's `SKILL.md` directly into local external AI tools.
pub async fn inspect_direct_external_skills(
    req: Request,
) -> Result<Json<ExternalSkillStatusResponse>, ApiError> {
    if !super::workbench_apps::is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端查看外部 AI 工具 Skill 状态",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: DirectInspectExternalSkillRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("请求体 JSON 格式错误: {e}")))?;
    validate_id(&body.plugin_id)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("无效应用/插件 ID: {e}")))?;
    let status = tokio::task::spawn_blocking(move || {
        inspect_external_skill_status_for_source(&body.as_source())
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("任务执行失败: {e}")))?
    .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(status))
}

/// `POST /api/plugins/external-skills/install`
/// Installs or updates caller-supplied `SKILL.md` content into local external AI tool directories.
pub async fn install_direct_external_skills(
    req: Request,
) -> Result<Json<ExternalSkillOpResponse>, ApiError> {
    if !super::workbench_apps::is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端安装或更新外部 AI 工具 Skill",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: DirectInstallExternalSkillRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("请求体 JSON 格式错误: {e}")))?;
    validate_id(&body.plugin_id)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("无效应用/插件 ID: {e}")))?;
    let resp = tokio::task::spawn_blocking(move || {
        let source = body.as_source();
        let req = body.to_install_request();
        install_external_skill_for_source(&source, &req)
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("任务执行失败: {e}")))?
    .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(resp))
}

/// `POST /api/plugins/external-skills/uninstall`
/// Uninstalls a skill by ID from local external AI tool directories without requiring local plugin install.
pub async fn uninstall_direct_external_skills(
    req: Request,
) -> Result<Json<ExternalSkillOpResponse>, ApiError> {
    if !super::workbench_apps::is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端卸载外部 AI 工具 Skill",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: DirectUninstallExternalSkillRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("请求体 JSON 格式错误: {e}")))?;
    validate_id(&body.plugin_id)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("无效应用/插件 ID: {e}")))?;
    let resp = tokio::task::spawn_blocking(move || {
        let source = body.as_source();
        let req = body.to_uninstall_request();
        uninstall_external_skill_for_source(&source, &req)
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("任务执行失败: {e}")))?
    .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(resp))
}

#[cfg(test)]
mod plugin_proxy_cookie_tests {
    use super::*;

    #[test]
    fn inbound_cookie_strips_host_auth_but_preserves_plugin_session() {
        let filtered = filter_plugin_inbound_cookie(
            "astmora_device_token=secret1; plugin_sid=abc123; astmora_web_session=secret2; theme=dark",
        )
        .unwrap();
        assert_eq!(filtered, "plugin_sid=abc123; theme=dark");
        assert!(filter_plugin_inbound_cookie("astmora_device_token=only").is_none());
    }

    #[test]
    fn outbound_set_cookie_scopes_path_and_strips_domain() {
        let prefix = "/api/plugins/crm/app";
        assert_eq!(
            rewrite_plugin_set_cookie(
                "sid=xyz; Path=/; Domain=localhost; HttpOnly; SameSite=Lax",
                prefix
            ),
            "sid=xyz; Path=/api/plugins/crm/app; HttpOnly; SameSite=Lax"
        );
        assert_eq!(
            rewrite_plugin_set_cookie("sid=xyz; HttpOnly", prefix),
            "sid=xyz; HttpOnly; Path=/api/plugins/crm/app"
        );
        assert_eq!(
            rewrite_plugin_set_cookie("sid=xyz; Path=/api", prefix),
            "sid=xyz; Path=/api/plugins/crm/app/api"
        );
    }
}
