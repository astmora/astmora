//! Independent HTTP API for Astmora Workbench Apps (`/api/apps/workbench/*`)
//! and the Standalone App Store (`/api/apps/store/*`).
//!
//! Mounted under `/api/apps` alongside the Launchpad bookmarks/local-apps router.

use axum::{
    extract::{DefaultBodyLimit, Extension, Path, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{any, delete, get, post, put},
    Json, Router,
};
use serde_json::{json, Value};

use crate::{
    apps::{
        AppStoreManager, InstallAppStoreRequest, PublishAppStoreRequest, UninstallAppStoreRequest,
    },
    daemon::DaemonManager,
    domain::validate_id,
    mesh::{
        is_local_or_same_account_mesh_or_trusted_web, ForwardedWebAccessRequest, MeshPeerContext,
    },
    plugins::{
        AddMarketSourceRequest, PluginRegistry, UpdatePluginConfigRequest,
        UpsertSkillPluginRequest, PLUGIN_PROTOCOL_SCHEMA_VERSION,
    },
};

/// Permits local loopback, same-account Mesh Attach peers, verified Web Access sessions,
/// AND paired LAN/WAN Attach clients carrying a valid non-revoked `device_token`.
/// Strictly rejects cross-account Mesh peers and unauthenticated LAN requests.
pub(crate) fn is_trusted_workbench_client(req: &Request) -> bool {
    if is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return true;
    }
    if req.extensions().get::<MeshPeerContext>().is_some()
        || req.extensions().get::<ForwardedWebAccessRequest>().is_some()
    {
        return false;
    }
    req.extensions()
        .get::<DaemonManager>()
        .is_some_and(|d| d.has_valid_paired_device_token(req.headers(), req.uri().query()))
}

use super::{
    plugins::{
        self as plugin_http, annotate_plugin_value_with_runtime_location,
        load_runtime_location_overrides,
    },
    ApiError, AppState,
};

pub fn workbench_apps_router(state: AppState) -> Router {
    Router::new()
        // Installed Workbench Apps (`/api/apps/workbench*`)
        .route("/workbench", get(list_workbench_apps).post(upsert_workbench_app))
        .route(
            "/workbench/{id}",
            get(get_workbench_app).delete(remove_workbench_app),
        )
        .route(
            "/workbench/{id}/config",
            put(update_workbench_app_config).post(update_workbench_app_config),
        )
        .route(
            "/workbench/{id}/runtime/restart",
            post(plugin_http::restart_plugin_runtime),
        )
        .route(
            "/workbench/{id}/runtime-location",
            get(plugin_http::get_plugin_runtime_location)
                .put(plugin_http::put_plugin_runtime_location),
        )
        // Runtime / UI delivery aliases under `/api/apps/workbench/{id}/*`
        .route("/workbench/{id}/icon", get(get_workbench_app_icon))
        .route(
            "/workbench/{id}/module",
            get(plugin_http::get_plugin_ui_module),
        )
        .route("/workbench/{id}/ui", get(plugin_http::get_plugin_ui_bundle))
        .route(
            "/workbench/{id}/ui/{*asset_path}",
            get(plugin_http::get_plugin_ui_asset),
        )
        .route("/workbench/{id}/rpc", post(plugin_http::call_plugin_rpc))
        .route("/workbench/{id}/methods", get(get_workbench_app_methods))
        .route("/workbench/{id}/cli", post(run_workbench_app_cli))
        .route(
            "/workbench/{id}/external-skills",
            get(plugin_http::get_plugin_external_skills),
        )
        .route(
            "/workbench/{id}/external-skills/install",
            post(plugin_http::install_plugin_external_skills),
        )
        .route(
            "/workbench/{id}/external-skills/uninstall",
            post(plugin_http::uninstall_plugin_external_skills),
        )
        .route(
            "/workbench/{id}/app",
            any(plugin_http::proxy_plugin_app_root)
                .layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route(
            "/workbench/{id}/app/",
            any(plugin_http::proxy_plugin_app_root)
                .layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route(
            "/workbench/{id}/app/{*rest}",
            any(plugin_http::proxy_plugin_app).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        // Independent App Store (`/api/apps/store*`)
        .route("/store", get(list_app_store))
        .route("/store/icon/{source_id}/{id}", get(get_store_app_icon))
        .route("/store/sync", post(sync_app_store))
        .route("/store/sources", post(add_app_store_source))
        .route("/store/sources/{id}", delete(remove_app_store_source))
        .route("/store/install", post(install_app_store_item))
        .route("/store/uninstall", post(uninstall_app_store_item))
        .route("/store/publish", post(publish_app_store_item))
        .with_state(state)
}

/// `GET /api/apps/workbench`
async fn list_workbench_apps(
    State(state): State<AppState>,
    Extension(registry): Extension<PluginRegistry>,
) -> Json<Value> {
    let (summary, apps) = registry.list_workbench_apps().await;
    let overrides = load_runtime_location_overrides(&state.config);
    let annotated: Vec<Value> = apps
        .iter()
        .map(|a| annotate_plugin_value_with_runtime_location(a, &overrides))
        .collect();
    Json(json!({
        "schema_version": PLUGIN_PROTOCOL_SCHEMA_VERSION,
        "summary": summary,
        "apps": annotated,
    }))
}

#[derive(Debug, serde::Deserialize)]
struct AppDetailQuery {
    #[serde(default)]
    include_body: Option<bool>,
}

/// `GET /api/apps/workbench/{id}`
async fn get_workbench_app(
    State(state): State<AppState>,
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    Query(query): Query<AppDetailQuery>,
) -> Result<Json<Value>, ApiError> {
    validate_id(&id).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let include_body = query.include_body.unwrap_or(true);
    let rec = registry
        .get_record(&id, include_body)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let overrides = load_runtime_location_overrides(&state.config);
    let app_val = annotate_plugin_value_with_runtime_location(&rec, &overrides);
    Ok(Json(json!({
        "ok": true,
        "app": app_val,
    })))
}

/// `POST /api/apps/workbench` — create or update a custom Workbench App in `_ai/apps/<id>/APP.yaml`.
async fn upsert_workbench_app(
    State(state): State<AppState>,
    Extension(registry): Extension<PluginRegistry>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端创建或编辑工作台应用",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 2 * 1024 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let payload: UpsertSkillPluginRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("请求体 JSON 格式错误: {e}")))?;
    let rec = registry
        .upsert_workbench_app(payload)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    let overrides = load_runtime_location_overrides(&state.config);
    let app_val = annotate_plugin_value_with_runtime_location(&rec, &overrides);
    Ok(Json(json!({
        "ok": true,
        "app": app_val,
    })))
}

/// `PUT /api/apps/workbench/{id}/config`
async fn update_workbench_app_config(
    State(state): State<AppState>,
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端修改工作台应用配置",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 256 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: UpdatePluginConfigRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("请求体 JSON 格式错误: {e}")))?;
    let rec = registry
        .update_config(&id, body)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    let overrides = load_runtime_location_overrides(&state.config);
    let app_val = annotate_plugin_value_with_runtime_location(&rec, &overrides);
    Ok(Json(json!({
        "ok": true,
        "app": app_val,
    })))
}

/// `DELETE /api/apps/workbench/{id}`
async fn remove_workbench_app(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端删除工作台应用",
        ));
    }
    registry
        .remove_plugin(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "id": id })))
}

fn safe_icon_response(bytes: Vec<u8>, mime: &'static str) -> Response {
    let mut resp = bytes.into_response();
    if let Ok(ct) = HeaderValue::from_str(mime) {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    resp.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=3600"),
    );
    resp
}

/// `GET /api/apps/workbench/{id}/methods` — list Skill + CLI RPC methods and usage metadata.
async fn get_workbench_app_methods(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    validate_id(&id).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let payload = registry
        .list_app_methods(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    Ok(Json(payload))
}

#[derive(Debug, serde::Deserialize)]
struct RunAppCliRequest {
    #[serde(default)]
    args: Vec<String>,
}

/// `POST /api/apps/workbench/{id}/cli` — execute an app's declared `agent.cli.entry` script safely.
async fn run_workbench_app_cli(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端执行工作台应用 CLI",
        ));
    }
    validate_id(&id).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let bytes = axum::body::to_bytes(req.into_body(), 256 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: RunAppCliRequest = if bytes.is_empty() {
        RunAppCliRequest { args: Vec::new() }
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("请求体 JSON 格式错误: {e}")))?
    };
    let result = registry
        .run_app_cli(&id, &body.args)
        .await
        .map_err(|e| {
            let code = if e.contains("未声明") || e.contains("未找到") {
                StatusCode::NOT_FOUND
            } else if e.contains("已停用") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(code, e)
        })?;
    Ok(Json(result))
}

/// `GET /api/apps/workbench/{id}/icon`
async fn get_workbench_app_icon(
    Extension(registry): Extension<PluginRegistry>,
    Path(id): Path<String>,
) -> Response {
    match registry.read_app_icon(&id) {
        Ok((bytes, mime)) => safe_icon_response(bytes, mime),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `GET /api/apps/store/icon/{source_id}/{id}`
async fn get_store_app_icon(
    Extension(store): Extension<AppStoreManager>,
    Path((source_id, id)): Path<(String, String)>,
) -> Response {
    match store.read_store_app_icon(&source_id, &id).await {
        Ok((bytes, mime)) => safe_icon_response(bytes, mime),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `GET /api/apps/store`
async fn list_app_store(
    Extension(store): Extension<AppStoreManager>,
    Extension(mesh): Extension<crate::mesh::MeshManager>,
) -> Json<Value> {
    let mut data = store.list_store().await;
    if let Ok(hub) = mesh.active_hub_client().await {
        if let Ok(hub_resp) = hub.list_hub_store_packages(false).await {
            store.merge_hub_store_packages(&mut data, hub_resp.packages);
        }
    }
    Json(serde_json::to_value(data).unwrap_or_else(|_| json!({ "sources": [], "apps": [] })))
}

/// `POST /api/apps/store/sync`
async fn sync_app_store(
    Extension(store): Extension<AppStoreManager>,
    Extension(mesh): Extension<crate::mesh::MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端同步应用商店索引",
        ));
    }
    let mut data = store.sync_sources().await;
    if let Ok(hub) = mesh.active_hub_client().await {
        if let Ok(hub_resp) = hub.list_hub_store_packages(false).await {
            store.merge_hub_store_packages(&mut data, hub_resp.packages);
        }
    }
    Ok(Json(
        serde_json::to_value(data).unwrap_or_else(|_| json!({ "sources": [], "apps": [] })),
    ))
}

/// `POST /api/apps/store/sources`
async fn add_app_store_source(
    Extension(store): Extension<AppStoreManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端添加应用商店源",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: AddMarketSourceRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误: {e}")))?;
    let sources = store
        .add_source(body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "sources": sources })))
}

/// `DELETE /api/apps/store/sources/{id}`
async fn remove_app_store_source(
    Extension(store): Extension<AppStoreManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端移除应用商店源",
        ));
    }
    let sources = store
        .remove_source(&id)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "sources": sources })))
}

/// `POST /api/apps/store/install`
async fn install_app_store_item(
    State(state): State<AppState>,
    Extension(store): Extension<AppStoreManager>,
    Extension(registry): Extension<PluginRegistry>,
    Extension(mesh): Extension<crate::mesh::MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端安装应用商店应用",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: InstallAppStoreRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误: {e}")))?;

    let version = if body.source_id.as_deref() == Some(crate::apps::store_market::HUB_STORE_SOURCE_ID)
    {
        let hub = mesh
            .active_hub_client()
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("未连接 Hub：{e}")))?;
        let target_version = match body
            .version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(v) => v.to_owned(),
            None => {
                let listing = hub
                    .list_hub_store_packages(false)
                    .await
                    .map_err(|e| {
                        ApiError::new(StatusCode::BAD_GATEWAY, format!("查询 Hub 应用商店失败：{e}"))
                    })?;
                let mut candidates: Vec<_> = listing
                    .packages
                    .into_iter()
                    .filter(|p| p.app_id == body.id && p.review_status == "approved")
                    .collect();
                candidates.sort_by(|a, b| {
                    crate::plugins::market::compare_version_keys(&a.version, &b.version)
                });
                candidates
                    .pop()
                    .map(|p| p.version)
                    .ok_or_else(|| {
                        ApiError::new(
                            StatusCode::NOT_FOUND,
                            format!("Hub 应用商店中未找到已上架的 `{}`", body.id),
                        )
                    })?
            }
        };
        let (meta_view, archive_bytes) = hub
            .download_hub_store_package(&body.id, &target_version)
            .await
            .map_err(|e| {
                ApiError::new(StatusCode::BAD_GATEWAY, format!("从 Hub 下载应用包失败：{e}"))
            })?;
        let explicit_version = body
            .version
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        // Stop any running process of this app before swapping its directory atomically.
        registry.stop_runtime_for(&body.id).await;
        store
            .install_hub_package_archive_with_options(
                &body.id,
                &target_version,
                meta_view.as_ref().map(|m| m.package_sha256.as_str()),
                &archive_bytes,
                explicit_version,
            )
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?
    } else {
        registry.stop_runtime_for(&body.id).await;
        store
            .install_app(body.source_id.as_deref(), &body.id, body.version.as_deref())
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?
    };

    let rec = registry
        .finalize_app_store_install(&body.id)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let overrides = load_runtime_location_overrides(&state.config);
    let app_val = annotate_plugin_value_with_runtime_location(&rec, &overrides);
    Ok(Json(json!({
        "ok": true,
        "version": version,
        "app": app_val,
    })))
}

/// `POST /api/apps/store/uninstall`
async fn uninstall_app_store_item(
    Extension(store): Extension<AppStoreManager>,
    Extension(registry): Extension<PluginRegistry>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端卸载应用商店应用",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: UninstallAppStoreRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误: {e}")))?;
    registry.stop_runtime_for(&body.id).await;
    store
        .uninstall_app(&body.id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    registry.finalize_app_store_uninstall(&body.id).await;
    Ok(Json(json!({ "ok": true, "id": body.id })))
}

/// `POST /api/apps/store/publish`
async fn publish_app_store_item(
    Extension(store): Extension<AppStoreManager>,
    Extension(registry): Extension<PluginRegistry>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端发布本地应用到应用商店",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: PublishAppStoreRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误: {e}")))?;
    let src_dir = registry
        .pack_source_dir(&body.id)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let res = store
        .publish_app(
            &src_dir,
            &body.id,
            body.source_id.as_deref(),
            body.version.as_deref(),
        )
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    registry.event_bus().publish(
        "plugin.updated",
        &res.id,
        json!({
            "action": "app_store_publish",
            "source_id": res.source_id,
            "version": res.version,
        }),
    );
    Ok(Json(json!({
        "ok": true,
        "published": res,
    })))
}
