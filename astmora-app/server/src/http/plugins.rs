//! Unified Plugin Control Plane & Marketplace HTTP API (`/api/plugins*`, APP/1.0).

use std::{convert::Infallible, time::Duration};

use axum::{
    body::Body,
    extract::{
        ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade},
        Extension, FromRequestParts, Path, Query, Request,
    },
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use futures::{stream::Stream, SinkExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_stream::{wrappers::BroadcastStream, StreamExt as _};

use crate::mesh::MeshManager;
use crate::plugins::{
    AddMarketSourceRequest, InstallMarketItemRequest, PluginDataError, PluginDataStore,
    PluginNetFetchRequest, PluginRegistry, PluginRpcRequest, PluginUpsertCredentialRequest,
    UpdatePluginConfigRequest, UpsertSkillPluginRequest, PLUGIN_PROTOCOL_SCHEMA_VERSION,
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

pub async fn get_plugin_ui_bundle(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    Query(query): Query<PluginUiBundleQuery>,
) -> Result<Json<Value>, ApiError> {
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

async fn bridge_plugin_app_ws(client_ws: WebSocket, upstream_ws_url: String) {
    let Ok((upstream_ws, _)) = tokio_tungstenite::connect_async(&upstream_ws_url).await else {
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
    let prefix = format!("/api/plugins/{id}/app");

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

    let query_suffix = match &orig_query {
        Some(q) if !q.is_empty() => format!("?{q}"),
        _ => String::new(),
    };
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
            .on_upgrade(move |socket| bridge_plugin_app_ws(socket, upstream_ws_url))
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
        if is_hop_by_hop_header(&lower) || lower == "x-astmora-device-token" || lower == "cookie" {
            continue;
        }
        if let Ok(val) = v.to_str() {
            builder = builder.header(k.as_str(), val);
        }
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
    let byte_stream = futures::StreamExt::map(upstream.bytes_stream(), |chunk| {
        chunk.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))
    });
    let mut resp = Response::new(Body::from_stream(byte_stream));
    *resp.status_mut() = status;

    for (k, v) in up_headers.iter() {
        let lower = k.as_str().to_ascii_lowercase();
        if is_stripped_plugin_app_resp_header(&lower) {
            continue;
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
