use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    extract::{Path, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    discover_local_apps, discover_local_browser_bookmarks, launch_local_target,
    parse_bookmark_file_content, AppsEngine, ImportBookmarksRequest, ReorderItemEntry,
    UpdatePrefsInput, UpsertAppItemInput, UpsertGroupInput,
};

#[derive(Clone)]
struct CachedFavicon {
    bytes: Vec<u8>,
    content_type: String,
    fetched_at: Instant,
}

#[derive(Clone)]
struct AppsRouterState {
    engine: AppsEngine,
    favicons: Arc<Mutex<HashMap<String, Option<CachedFavicon>>>>,
    http: reqwest::Client,
}

#[derive(Debug, Deserialize)]
struct ReorderGroupsBody {
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ReorderItemsBody {
    entries: Vec<ReorderItemEntry>,
}

#[derive(Debug, Deserialize)]
struct FaviconQuery {
    url: String,
}

#[derive(Debug, Deserialize)]
struct LocalLaunchBody {
    target: String,
}

#[derive(Debug, Deserialize)]
struct ParseBookmarkFileBody {
    content: String,
    #[serde(default)]
    filename: Option<String>,
}

fn api_err(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": msg.into() })))
}

pub fn apps_router(engine: AppsEngine) -> Router {
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::limited(4))
        .user_agent("Astmora-Apps/1.0")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let state = AppsRouterState {
        engine,
        favicons: Arc::new(Mutex::new(HashMap::new())),
        http,
    };

    Router::new()
        .route("/state", get(get_state))
        .route(
            "/prefs",
            put(update_prefs).post(update_prefs).patch(update_prefs),
        )
        .route("/groups", post(create_group))
        .route("/groups/reorder", post(reorder_groups))
        .route("/groups/{id}", put(update_group).delete(delete_group))
        .route("/items", post(create_item))
        .route("/items/reorder", post(reorder_items))
        .route("/items/{id}", put(update_item).delete(delete_item))
        .route("/items/{id}/launch", post(launch_item))
        .route("/favicon", get(get_favicon))
        .route("/local/discover", get(local_discover))
        .route("/local/launch", post(local_launch))
        .route("/bookmarks/discover", get(bookmarks_discover))
        .route("/bookmarks/parse-file", post(bookmarks_parse_file))
        .route("/bookmarks/import", post(bookmarks_import))
        .with_state(state)
}

async fn get_state(
    State(state): State<AppsRouterState>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let snap = state
        .engine
        .store
        .snapshot()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(
        serde_json::to_value(snap).unwrap_or_else(|_| json!({})),
    ))
}

async fn update_prefs(
    State(state): State<AppsRouterState>,
    Json(body): Json<UpdatePrefsInput>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let prefs = state
        .engine
        .store
        .update_prefs(body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "prefs": prefs })))
}

async fn create_group(
    State(state): State<AppsRouterState>,
    Json(body): Json<UpsertGroupInput>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let group = state
        .engine
        .store
        .create_group(body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "group": group })))
}

async fn update_group(
    State(state): State<AppsRouterState>,
    Path(id): Path<String>,
    Json(body): Json<UpsertGroupInput>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let group = state
        .engine
        .store
        .update_group(&id, body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "group": group })))
}

async fn delete_group(
    State(state): State<AppsRouterState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    state
        .engine
        .store
        .delete_group(&id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn reorder_groups(
    State(state): State<AppsRouterState>,
    Json(body): Json<ReorderGroupsBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    state
        .engine
        .store
        .reorder_groups(&body.ids)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn create_item(
    State(state): State<AppsRouterState>,
    Json(body): Json<UpsertAppItemInput>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let item = state
        .engine
        .store
        .create_item(body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "item": item })))
}

async fn update_item(
    State(state): State<AppsRouterState>,
    Path(id): Path<String>,
    Json(body): Json<UpsertAppItemInput>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let item = state
        .engine
        .store
        .update_item(&id, body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "item": item })))
}

async fn delete_item(
    State(state): State<AppsRouterState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    state
        .engine
        .store
        .delete_item(&id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn reorder_items(
    State(state): State<AppsRouterState>,
    Json(body): Json<ReorderItemsBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    state
        .engine
        .store
        .reorder_items(&body.entries)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn launch_item(
    State(state): State<AppsRouterState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let item = state
        .engine
        .store
        .record_launch(&id)
        .map_err(|e| api_err(StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({ "ok": true, "item": item })))
}

async fn local_discover(req: Request) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !crate::mesh::is_true_local_request(req.extensions()) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅允许本机回环连接扫描宿主桌面应用；远程主机请使用原生桌面端扫描本机应用",
        ));
    }
    let apps = tokio::task::spawn_blocking(discover_local_apps)
        .await
        .map_err(|e| {
            api_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("scan task failed: {e}"),
            )
        })?;
    Ok(Json(json!({ "apps": apps })))
}

async fn local_launch(req: Request) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !crate::mesh::is_true_local_request(req.extensions()) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅允许本机回环连接启动本机程序",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: LocalLaunchBody = serde_json::from_slice(&bytes)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let target = body.target;
    let message = tokio::task::spawn_blocking(move || launch_local_target(&target))
        .await
        .map_err(|e| {
            api_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("launch task failed: {e}"),
            )
        })?
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "message": message })))
}

async fn bookmarks_discover(req: Request) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !crate::mesh::is_true_local_request(req.extensions()) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅允许本机回环连接自动读取本机浏览器书签；远程访问请直接上传导出的 HTML/JSON 书签文件",
        ));
    }
    let sources = tokio::task::spawn_blocking(discover_local_browser_bookmarks)
        .await
        .map_err(|e| {
            api_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("scan bookmarks task failed: {e}"),
            )
        })?;
    Ok(Json(json!({ "sources": sources })))
}

async fn bookmarks_parse_file(req: Request) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let bytes = axum::body::to_bytes(req.into_body(), 8 * 1024 * 1024)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("读取书签文件失败: {e}")))?;
    let body: ParseBookmarkFileBody = serde_json::from_slice(&bytes)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("解析请求体失败: {e}")))?;
    let content = body.content;
    let filename = body.filename;
    let bookmarks = tokio::task::spawn_blocking(move || parse_bookmark_file_content(&content))
        .await
        .map_err(|e| {
            api_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("parse bookmarks task failed: {e}"),
            )
        })?
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;

    let mut folders = Vec::new();
    let mut seen_folders = HashSet::new();
    for bm in &bookmarks {
        if seen_folders.insert(bm.folder.clone()) {
            folders.push(bm.folder.clone());
        }
    }
    let bookmark_count = bookmarks.len();
    Ok(Json(json!({
        "ok": true,
        "filename": filename,
        "bookmark_count": bookmark_count,
        "folders": folders,
        "bookmarks": bookmarks,
    })))
}

async fn bookmarks_import(
    State(state): State<AppsRouterState>,
    req: Request,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let bytes = axum::body::to_bytes(req.into_body(), 4 * 1024 * 1024)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("读取导入数据失败: {e}")))?;
    let body: ImportBookmarksRequest = serde_json::from_slice(&bytes)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("导入参数格式错误: {e}")))?;
    let result = state
        .engine
        .store
        .import_bookmarks(body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "imported_count": result.imported_count,
        "skipped_count": result.skipped_count,
        "created_groups": result.created_groups,
        "state": result.state,
    })))
}

fn origin_of(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    let parsed = reqwest::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    let mut origin = format!("{}://{}", parsed.scheme(), host);
    if let Some(port) = parsed.port() {
        origin.push_str(&format!(":{port}"));
    }
    Some(origin)
}

fn extract_html_icon_href(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(idx) = lower[cursor..].find("<link") {
        let start = cursor + idx;
        let Some(end_rel) = lower[start..].find('>') else {
            break;
        };
        let tag_raw = &html[start..start + end_rel + 1];
        let tag_low = &lower[start..start + end_rel + 1];
        cursor = start + end_rel + 1;
        if tag_low.contains("rel=")
            && (tag_low.contains("icon") || tag_low.contains("shortcut icon"))
        {
            if let Some(href) = extract_attr_value(tag_raw, "href") {
                if !href.is_empty() && !href.starts_with("data:") {
                    return Some(href);
                }
            }
        }
    }
    None
}

fn extract_attr_value(tag: &str, attr: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{attr}=");
    let pos = lower.find(&needle)?;
    let rest = tag[pos + needle.len()..].trim_start();
    if let Some(stripped) = rest.strip_prefix('"') {
        let end = stripped.find('"')?;
        return Some(stripped[..end].trim().to_owned());
    }
    if let Some(stripped) = rest.strip_prefix('\'') {
        let end = stripped.find('\'')?;
        return Some(stripped[..end].trim().to_owned());
    }
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '>')
        .unwrap_or(rest.len());
    Some(rest[..end].trim().to_owned())
}

async fn fetch_image_bytes(client: &reqwest::Client, url: &str) -> Option<(Vec<u8>, String)> {
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let ct = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ct.starts_with("image/") && !ct.contains("icon") && !ct.contains("svg") && !ct.is_empty() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() > 512 * 1024 {
        return None;
    }
    let resolved_ct = if ct.starts_with("image/") {
        ct
    } else if bytes.starts_with(b"<svg") || bytes.starts_with(b"<?xml") {
        "image/svg+xml".to_owned()
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png".to_owned()
    } else {
        "image/x-icon".to_owned()
    };
    Some((bytes.to_vec(), resolved_ct))
}

async fn get_favicon(
    State(state): State<AppsRouterState>,
    Query(query): Query<FaviconQuery>,
) -> Response {
    let Some(origin) = origin_of(&query.url) else {
        return StatusCode::BAD_REQUEST.into_response();
    };

    // Check cache
    if let Ok(cache) = state.favicons.lock() {
        if let Some(entry) = cache.get(&origin) {
            match entry {
                Some(hit) if hit.fetched_at.elapsed() < Duration::from_secs(86400) => {
                    return favicon_response(hit.bytes.clone(), &hit.content_type);
                }
                None => {
                    return StatusCode::NOT_FOUND.into_response();
                }
                _ => {}
            }
        }
    }

    // 1. Try <origin>/favicon.ico first (fast path for almost all sites + LAN services)
    let mut found = fetch_image_bytes(&state.http, &format!("{origin}/favicon.ico")).await;

    // 2. If missing, fetch root HTML head and parse <link rel="icon">
    if found.is_none() {
        if let Ok(resp) = state.http.get(&query.url).send().await {
            if resp.status().is_success() {
                if let Ok(text) = resp.text().await {
                    let head_slice = if text.len() > 32 * 1024 {
                        &text[..text.floor_char_boundary(32 * 1024)]
                    } else {
                        &text
                    };
                    if let Some(href) = extract_html_icon_href(head_slice) {
                        if let Ok(base) = reqwest::Url::parse(&query.url) {
                            if let Ok(joined) = base.join(&href) {
                                found = fetch_image_bytes(&state.http, joined.as_str()).await;
                            }
                        }
                    }
                }
            }
        }
    }

    if let Ok(mut cache) = state.favicons.lock() {
        if cache.len() >= 256 {
            cache.clear();
        }
        cache.insert(
            origin,
            found.as_ref().map(|(bytes, ct)| CachedFavicon {
                bytes: bytes.clone(),
                content_type: ct.clone(),
                fetched_at: Instant::now(),
            }),
        );
    }

    match found {
        Some((bytes, ct)) => favicon_response(bytes, &ct),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn favicon_response(bytes: Vec<u8>, content_type: &str) -> Response {
    let mut resp = bytes.into_response();
    if let Ok(val) = HeaderValue::from_str(content_type) {
        resp.headers_mut().insert(header::CONTENT_TYPE, val);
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
        HeaderValue::from_static("public, max-age=86400"),
    );
    resp
}
