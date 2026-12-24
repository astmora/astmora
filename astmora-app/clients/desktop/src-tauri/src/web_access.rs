use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use axum::{
    body::Body,
    extract::{
        ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade},
        FromRequestParts, Request, State,
    },
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{any, post},
    Router,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Webview};
use tokio::{
    net::TcpListener,
    sync::{oneshot, Mutex},
    task::JoinHandle,
};
use tokio_tungstenite::tungstenite::Message as TungsteniteMessage;
use uuid::Uuid;

use crate::node_bridge::{DesktopNodeBridge, WebAccessConfig, DEFAULT_WEB_ACCESS_PORT};

const TOKEN_COOKIE_NAME: &str = "astmora_web_token";
const TOKEN_HEADER_NAME: &str = "x-astmora-web-token";
const UNLOCK_PATH: &str = "/__web_access/unlock";
const LOCK_PATH: &str = "/__web_access/lock";

#[derive(Clone, Debug, Serialize)]
pub struct DesktopWebAccessStateView {
    pub enabled: bool,
    pub running: bool,
    pub port: u16,
    pub allow_lan: bool,
    pub require_token: bool,
    pub access_token: String,
    pub session_ttl_secs: u64,
    pub active_sessions_count: usize,
    pub bind_address: String,
    pub backend_base_url: String,
    pub urls: Vec<String>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DesktopWebSessionView {
    pub id: String,
    pub ip: String,
    pub device_label: String,
    #[serde(default)]
    pub user_agent: String,
    pub auth_mode: String,
    pub created_at: i64,
    pub last_seen_at: i64,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub is_local_desktop: bool,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct SetWebAccessInput {
    pub enabled: bool,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub allow_lan: Option<bool>,
    #[serde(default)]
    pub require_token: Option<bool>,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub session_ttl_secs: Option<u64>,
    #[serde(default)]
    pub regenerate_token: bool,
}

#[derive(Clone)]
pub enum AssetSource {
    Tauri {
        app: AppHandle,
        dev_dist: Option<PathBuf>,
    },
    #[cfg_attr(not(test), allow(dead_code))]
    Disk(PathBuf),
}

impl AssetSource {
    fn from_app(app: AppHandle) -> Self {
        let dev_dist = locate_dev_dist_dir();
        Self::Tauri { app, dev_dist }
    }

    fn get(&self, raw_path: &str) -> Option<(Vec<u8>, String)> {
        let clean = sanitize_asset_path(raw_path)?;
        match self {
            Self::Tauri { app, dev_dist } => {
                let resolver = app.asset_resolver();
                if let Some(asset) = resolver
                    .get(clean.clone())
                    .or_else(|| resolver.get(format!("/{clean}")))
                {
                    let mime = if asset.mime_type.trim().is_empty() {
                        guess_mime(&clean)
                    } else {
                        asset.mime_type
                    };
                    return Some((asset.bytes, mime));
                }
                if let Some(dir) = dev_dist {
                    return read_disk_asset(dir, &clean);
                }
                None
            }
            Self::Disk(dir) => read_disk_asset(dir, &clean),
        }
    }
}

fn sanitize_asset_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('/');
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains('\\') {
        return None;
    }
    let mut parts = Vec::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => parts.push(seg.to_str()?.to_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn guess_mime(path: &str) -> String {
    mime_guess::from_path(path)
        .first_or_octet_stream()
        .essence_str()
        .to_owned()
}

fn read_disk_asset(dir: &Path, clean_rel: &str) -> Option<(Vec<u8>, String)> {
    let target = dir.join(clean_rel);
    if !target.is_file() {
        return None;
    }
    let bytes = std::fs::read(&target).ok()?;
    Some((bytes, guess_mime(clean_rel)))
}

fn locate_dev_dist_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(explicit) = std::env::var("ASTMORA_WEB_DIST_DIR") {
        let p = PathBuf::from(explicit.trim());
        if p.is_dir() {
            candidates.push(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("web-dist"));
            candidates.push(dir.join("dist"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("clients/app/dist"));
        candidates.push(cwd.join("../app/dist"));
        candidates.push(cwd.join("../../app/dist"));
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../app/dist"));
    candidates
        .into_iter()
        .find(|p| p.join("index.html").is_file())
}

type BackendUrlFn = Arc<dyn Fn() -> String + Send + Sync>;

#[derive(Clone)]
struct ProxyState {
    assets: AssetSource,
    backend_url: BackendUrlFn,
    http: reqwest::Client,
    require_token: bool,
    access_token: String,
}

struct RunningServer {
    bound_addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

struct WebAccessInner {
    config: WebAccessConfig,
    running: Option<RunningServer>,
    last_error: Option<String>,
}

pub struct DesktopWebAccess {
    inner: Mutex<WebAccessInner>,
}

impl DesktopWebAccess {
    pub fn new(initial: WebAccessConfig) -> Self {
        Self {
            inner: Mutex::new(WebAccessInner {
                config: normalize_config(initial),
                running: None,
                last_error: None,
            }),
        }
    }

    /// Start the Web Access listener only when explicitly enabled in persisted profile
    /// AND not already managed by a local `astmora` server's `/api/web-access`.
    /// By default `config.enabled == false`, so no Web port is opened on startup.
    pub async fn apply_on_startup(&self, app: AppHandle, backend_url: BackendUrlFn) {
        let base = backend_url();
        if fetch_server_web_access(&base).await.is_some() {
            // Local `astmora` server is the single owner of Web Access; never double-bind :3000.
            return;
        }
        let cfg = {
            let guard = self.inner.lock().await;
            guard.config.clone()
        };
        if !cfg.enabled {
            return;
        }
        let assets = AssetSource::from_app(app);
        if let Err(err) = self.apply_config(cfg, assets, backend_url).await {
            eprintln!("astmora desktop web access startup skipped: {err}");
        }
    }

    pub async fn state_view(&self, backend_base_url: String) -> DesktopWebAccessStateView {
        let guard = self.inner.lock().await;
        build_state_view(&guard, backend_base_url)
    }

    pub async fn apply_config(
        &self,
        mut next: WebAccessConfig,
        assets: AssetSource,
        backend_url: BackendUrlFn,
    ) -> Result<DesktopWebAccessStateView, String> {
        next = normalize_config(next);
        if next.port == 0 {
            return Err("Web 访问端口必须为 1–65535 之间的有效端口".into());
        }
        if next.require_token && next.access_token.is_empty() {
            next.access_token = generate_access_token();
        }

        // Tear down any existing listener cleanly before rebinding.
        let previous = {
            let mut guard = self.inner.lock().await;
            guard.running.take()
        };
        if let Some(prev) = previous {
            stop_running_server(prev).await;
        }

        if !next.enabled {
            let mut guard = self.inner.lock().await;
            guard.config = next;
            guard.last_error = None;
            return Ok(build_state_view(&guard, backend_url()));
        }

        let bind_ip = if next.allow_lan {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        } else {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        };
        let requested_addr = SocketAddr::new(bind_ip, next.port);
        let listener = match TcpListener::bind(requested_addr).await {
            Ok(l) => l,
            Err(error) => {
                let msg = format!("无法启动 Web 访问（监听 {requested_addr} 失败）：{error}");
                let mut guard = self.inner.lock().await;
                guard.config = WebAccessConfig {
                    enabled: false,
                    ..next
                };
                guard.last_error = Some(msg.clone());
                return Err(msg);
            }
        };

        let bound_addr = listener
            .local_addr()
            .unwrap_or(requested_addr);

        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .tcp_keepalive(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("初始化 Web 访问代理客户端失败：{e}"))?;

        let proxy_state = ProxyState {
            assets,
            backend_url: backend_url.clone(),
            http,
            require_token: next.require_token,
            access_token: next.access_token.clone(),
        };

        let router = build_router(proxy_state);
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let server = axum::serve(listener, router).with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            });
            if let Err(err) = server.await {
                eprintln!("astmora desktop web access server exited with error: {err}");
            }
        });

        let mut guard = self.inner.lock().await;
        guard.config = WebAccessConfig {
            port: bound_addr.port(),
            ..next
        };
        guard.last_error = None;
        guard.running = Some(RunningServer {
            bound_addr,
            shutdown_tx: Some(shutdown_tx),
            task,
        });
        Ok(build_state_view(&guard, backend_url()))
    }

    pub async fn shutdown_async(&self) {
        let prev = {
            let mut guard = self.inner.lock().await;
            guard.config.enabled = false;
            guard.running.take()
        };
        if let Some(prev) = prev {
            stop_running_server(prev).await;
        }
    }

    /// Best-effort synchronous shutdown for app exit / Drop.
    pub fn shutdown_blocking(&self) {
        if let Ok(mut guard) = self.inner.try_lock() {
            if let Some(mut running) = guard.running.take() {
                if let Some(tx) = running.shutdown_tx.take() {
                    let _ = tx.send(());
                }
                running.task.abort();
            }
        }
    }
}

impl Drop for DesktopWebAccess {
    fn drop(&mut self) {
        self.shutdown_blocking();
    }
}

async fn stop_running_server(mut running: RunningServer) {
    if let Some(tx) = running.shutdown_tx.take() {
        let _ = tx.send(());
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), &mut running.task).await;
    running.task.abort();
}

fn normalize_config(mut cfg: WebAccessConfig) -> WebAccessConfig {
    if cfg.port == 0 {
        cfg.port = DEFAULT_WEB_ACCESS_PORT;
    }
    cfg.access_token = cfg.access_token.trim().to_owned();
    cfg
}

fn generate_access_token() -> String {
    let raw = Uuid::new_v4().simple().to_string();
    raw[..16].to_owned()
}

fn build_state_view(
    inner: &WebAccessInner,
    backend_base_url: String,
) -> DesktopWebAccessStateView {
    let running = inner.running.is_some();
    let effective_port = inner
        .running
        .as_ref()
        .map(|r| r.bound_addr.port())
        .unwrap_or(inner.config.port);
    let bind_address = if let Some(ref r) = inner.running {
        r.bound_addr.to_string()
    } else if inner.config.allow_lan {
        format!("0.0.0.0:{effective_port}")
    } else {
        format!("127.0.0.1:{effective_port}")
    };
    let urls = if running {
        discover_web_urls(effective_port, inner.config.allow_lan)
    } else {
        Vec::new()
    };
    DesktopWebAccessStateView {
        enabled: inner.config.enabled && running,
        running,
        port: effective_port,
        allow_lan: inner.config.allow_lan,
        require_token: inner.config.require_token,
        access_token: inner.config.access_token.clone(),
        session_ttl_secs: 0,
        active_sessions_count: 0,
        bind_address,
        backend_base_url,
        urls,
        last_error: inner.last_error.clone(),
    }
}

fn is_ignored_virtual_iface(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("docker")
        || lower.starts_with("br-")
        || lower.starts_with("veth")
        || lower.starts_with("virbr")
        || lower.starts_with("cni")
        || lower.starts_with("flannel")
        || lower.starts_with("podman")
}

fn ip_priority(ip: Ipv4Addr) -> u8 {
    let [a, b, _, _] = ip.octets();
    if a == 192 && b == 168 {
        0
    } else if a == 10 {
        1
    } else if a == 172 && (16..=31).contains(&b) {
        2
    } else {
        3
    }
}

pub fn discover_web_urls(port: u16, allow_lan: bool) -> Vec<String> {
    let mut urls = vec![format!("http://127.0.0.1:{port}")];
    if !allow_lan {
        return urls;
    }
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return urls;
    };
    let mut ips: Vec<Ipv4Addr> = Vec::new();
    for iface in ifaces {
        if iface.is_loopback() || is_ignored_virtual_iface(&iface.name) {
            continue;
        }
        if let IpAddr::V4(v4) = iface.ip() {
            if v4.is_loopback() || v4.is_link_local() || v4.is_unspecified() {
                continue;
            }
            if !ips.contains(&v4) {
                ips.push(v4);
            }
        }
    }
    ips.sort_by_key(|ip| (ip_priority(*ip), *ip));
    for ip in ips {
        urls.push(format!("http://{ip}:{port}"));
    }
    urls
}

fn build_router(state: ProxyState) -> Router {
    Router::new()
        .route(UNLOCK_PATH, post(handle_unlock))
        .route(LOCK_PATH, post(handle_lock))
        .fallback(any(handle_request))
        .with_state(state)
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn extract_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let mut iter = part.trim().splitn(2, '=');
        let k = iter.next()?.trim();
        let v = iter.next()?.trim();
        if k == name {
            return Some(v);
        }
    }
    None
}

fn extract_query_param(query: Option<&str>, target: &str) -> Option<String> {
    let query = query?;
    for pair in query.split('&') {
        let mut iter = pair.splitn(2, '=');
        let k = iter.next()?;
        let v = iter.next().unwrap_or("");
        if k == target {
            return Some(percent_decode(v));
        }
    }
    None
}

fn strip_query_param(uri: &Uri, target: &str) -> String {
    let path = uri.path();
    let Some(query) = uri.query() else {
        return path.to_owned();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| !pair.is_empty() && pair.split('=').next() != Some(target))
        .collect();
    if kept.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{}", kept.join("&"))
    }
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn token_cookie_header(token: &str) -> String {
    format!("{TOKEN_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax")
}

fn is_authorized(state: &ProxyState, headers: &HeaderMap) -> bool {
    if !state.require_token || state.access_token.is_empty() {
        return true;
    }
    if let Some(cookie) = extract_cookie(headers, TOKEN_COOKIE_NAME) {
        if constant_time_eq(cookie, &state.access_token) {
            return true;
        }
    }
    if let Some(header_tok) = headers
        .get(TOKEN_HEADER_NAME)
        .and_then(|v| v.to_str().ok())
    {
        if constant_time_eq(header_tok.trim(), &state.access_token) {
            return true;
        }
    }
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(bearer) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
        {
            if constant_time_eq(bearer.trim(), &state.access_token) {
                return true;
            }
        }
    }
    false
}

fn is_backend_route(path: &str) -> bool {
    path == "/ws"
        || path == "/health"
        || path == "/install"
        || path == "/install.sh"
        || path == "/install.ps1"
        || path.starts_with("/api/")
        || path == "/api"
        || path.starts_with("/install/")
}

fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
    headers
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

async fn handle_unlock(State(state): State<ProxyState>, req: Request) -> Response {
    let is_json = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("application/json"));

    let Ok(bytes) = axum::body::to_bytes(req.into_body(), 16 * 1024).await else {
        return (StatusCode::BAD_REQUEST, "invalid request body").into_response();
    };
    let submitted = if is_json {
        serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|v| v.get("token").and_then(|t| t.as_str()).map(str::to_owned))
            .unwrap_or_default()
    } else {
        let body_str = String::from_utf8_lossy(&bytes);
        extract_query_param(Some(&body_str), "token").unwrap_or_default()
    };

    if !state.require_token
        || state.access_token.is_empty()
        || constant_time_eq(submitted.trim(), &state.access_token)
    {
        let mut resp = if is_json {
            (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true }))).into_response()
        } else {
            Redirect::to("/").into_response()
        };
        if let Ok(val) = HeaderValue::from_str(&token_cookie_header(&state.access_token)) {
            resp.headers_mut().insert(header::SET_COOKIE, val);
        }
        return resp;
    }

    if is_json {
        (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "invalid_web_access_token" })),
        )
            .into_response()
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Html(render_unlock_page(Some("访问口令不正确，请重试。"))),
        )
            .into_response()
    }
}

async fn handle_lock() -> Response {
    let mut resp = Redirect::to("/").into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_static("astmora_web_token=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"),
    );
    resp
}

async fn handle_request(State(state): State<ProxyState>, req: Request) -> Response {
    let path = req.uri().path().to_owned();

    if state.require_token && !state.access_token.is_empty() {
        // Allow one-click URL login via `?token=...` on GET page requests.
        if req.method() == Method::GET && !is_backend_route(&path) {
            if let Some(qtok) = extract_query_param(req.uri().query(), "token") {
                if constant_time_eq(qtok.trim(), &state.access_token) {
                    let clean_dest = strip_query_param(req.uri(), "token");
                    let mut resp = Redirect::to(&clean_dest).into_response();
                    if let Ok(val) =
                        HeaderValue::from_str(&token_cookie_header(&state.access_token))
                    {
                        resp.headers_mut().insert(header::SET_COOKIE, val);
                    }
                    return resp;
                }
            }
        }

        if !is_authorized(&state, req.headers()) {
            if is_backend_route(&path) || is_websocket_upgrade(req.headers()) {
                return (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(serde_json::json!({ "error": "web_access_token_required" })),
                )
                    .into_response();
            }
            return (StatusCode::UNAUTHORIZED, Html(render_unlock_page(None))).into_response();
        }
    }

    if is_backend_route(&path) {
        if is_websocket_upgrade(req.headers()) {
            let (mut parts, body) = req.into_parts();
            match WebSocketUpgrade::from_request_parts(&mut parts, &state).await {
                Ok(ws_upgrade) => {
                    let upstream_ws = build_upstream_ws_url(&(state.backend_url)(), &parts.uri);
                    return ws_upgrade
                        .on_upgrade(move |socket| proxy_websocket(socket, upstream_ws));
                }
                Err(_) => {
                    let req = Request::from_parts(parts, body);
                    return proxy_http(state, req).await;
                }
            }
        }
        return proxy_http(state, req).await;
    }

    serve_spa_asset(&state.assets, req.method(), &path)
}

fn serve_spa_asset(assets: &AssetSource, method: &Method, path: &str) -> Response {
    if !matches!(*method, Method::GET | Method::HEAD) {
        return (StatusCode::METHOD_NOT_ALLOWED, "method not allowed").into_response();
    }

    let trimmed = path.trim_start_matches('/');
    let requested = if trimmed.is_empty() {
        "index.html"
    } else {
        trimmed
    };

    if let Some((bytes, mime)) = assets.get(requested) {
        let cache = if requested.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        return build_asset_response(method, bytes, &mime, cache);
    }

    // Direct static asset miss (has file extension and wasn't found) -> 404.
    let looks_like_static_file = requested
        .rsplit('/')
        .next()
        .is_some_and(|seg| seg.contains('.'))
        && !requested.ends_with(".html");
    if looks_like_static_file {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }

    // SPA client-side route fallback -> index.html.
    if let Some((bytes, mime)) = assets.get("index.html") {
        return build_asset_response(method, bytes, &mime, "no-cache");
    }

    (
        StatusCode::SERVICE_UNAVAILABLE,
        "Astmora Web 前端资源未就绪，请先构建 clients/app/dist。",
    )
        .into_response()
}

fn build_asset_response(method: &Method, bytes: Vec<u8>, mime: &str, cache_control: &str) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, cache_control);
    if *method == Method::HEAD {
        builder = builder.header(header::CONTENT_LENGTH, bytes.len());
        builder.body(Body::empty()).unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    } else {
        builder.body(Body::from(bytes)).unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    }
}

fn build_upstream_http_url(base: &str, uri: &Uri) -> String {
    let clean_base = base.trim().trim_end_matches('/');
    let path_and_query = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("/");
    format!("{clean_base}{path_and_query}")
}

fn build_upstream_ws_url(base: &str, uri: &Uri) -> String {
    let http_url = build_upstream_http_url(base, uri);
    if let Some(rest) = http_url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = http_url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        http_url
    }
}

fn is_hop_by_hop(name: &HeaderName) -> bool {
    let s = name.as_str();
    s.eq_ignore_ascii_case("connection")
        || s.eq_ignore_ascii_case("keep-alive")
        || s.eq_ignore_ascii_case("proxy-authenticate")
        || s.eq_ignore_ascii_case("proxy-authorization")
        || s.eq_ignore_ascii_case("te")
        || s.eq_ignore_ascii_case("trailer")
        || s.eq_ignore_ascii_case("transfer-encoding")
        || s.eq_ignore_ascii_case("upgrade")
        || s.eq_ignore_ascii_case("host")
}

async fn proxy_http(state: ProxyState, req: Request) -> Response {
    let upstream_url = build_upstream_http_url(&(state.backend_url)(), req.uri());
    let method = match reqwest::Method::from_bytes(req.method().as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => return (StatusCode::BAD_REQUEST, "unsupported HTTP method").into_response(),
    };

    let mut forward_headers = reqwest::header::HeaderMap::new();
    for (name, value) in req.headers() {
        if is_hop_by_hop(name) || name == header::COOKIE {
            continue;
        }
        if let (Ok(rn), Ok(rv)) = (
            reqwest::header::HeaderName::from_bytes(name.as_str().as_bytes()),
            reqwest::header::HeaderValue::from_bytes(value.as_bytes()),
        ) {
            forward_headers.append(rn, rv);
        }
    }

    let body_stream = req.into_body().into_data_stream();
    let reqwest_body = reqwest::Body::wrap_stream(body_stream);

    let upstream_resp = match state
        .http
        .request(method, &upstream_url)
        .headers(forward_headers)
        .body(reqwest_body)
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(error) => {
            return (
                StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({
                    "error": format!("无法连接到后端服务 ({upstream_url}): {error}")
                })),
            )
                .into_response();
        }
    };

    let status = StatusCode::from_u16(upstream_resp.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = Response::builder().status(status);
    for (name, value) in upstream_resp.headers() {
        if let Ok(an) = HeaderName::from_bytes(name.as_str().as_bytes()) {
            if is_hop_by_hop(&an) || an == header::CONTENT_LENGTH {
                continue;
            }
            if let Ok(av) = HeaderValue::from_bytes(value.as_bytes()) {
                builder = builder.header(an, av);
            }
        }
    }
    let stream = upstream_resp.bytes_stream();
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn proxy_websocket(client_ws: WebSocket, upstream_url: String) {
    let Ok((upstream_ws, _)) = tokio_tungstenite::connect_async(&upstream_url).await else {
        return;
    };
    let (mut client_tx, mut client_rx) = client_ws.split();
    let (mut up_tx, mut up_rx) = upstream_ws.split();

    let c2u = async {
        while let Some(Ok(msg)) = client_rx.next().await {
            let mapped = match msg {
                AxumWsMessage::Text(t) => TungsteniteMessage::Text(t.as_str().to_owned()),
                AxumWsMessage::Binary(b) => TungsteniteMessage::Binary(b.to_vec()),
                AxumWsMessage::Ping(p) => TungsteniteMessage::Ping(p.to_vec()),
                AxumWsMessage::Pong(p) => TungsteniteMessage::Pong(p.to_vec()),
                AxumWsMessage::Close(_) => {
                    let _ = up_tx.send(TungsteniteMessage::Close(None)).await;
                    break;
                }
            };
            if up_tx.send(mapped).await.is_err() {
                break;
            }
        }
    };

    let u2c = async {
        while let Some(Ok(msg)) = up_rx.next().await {
            let mapped = match msg {
                TungsteniteMessage::Text(t) => AxumWsMessage::Text(t.into()),
                TungsteniteMessage::Binary(b) => AxumWsMessage::Binary(b.into()),
                TungsteniteMessage::Ping(p) => AxumWsMessage::Ping(p.into()),
                TungsteniteMessage::Pong(p) => AxumWsMessage::Pong(p.into()),
                TungsteniteMessage::Close(_) => {
                    let _ = client_tx.send(AxumWsMessage::Close(None)).await;
                    break;
                }
                TungsteniteMessage::Frame(_) => continue,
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

fn render_unlock_page(error: Option<&str>) -> String {
    let err_html = match error {
        Some(msg) => format!(r#"<p class="err">{msg}</p>"#),
        None => String::new(),
    };
    format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>Astmora · Web 访问验证</title>
<style>
  :root {{ color-scheme: dark; }}
  body {{ margin: 0; min-height: 100vh; display: grid; place-items: center; background: #0f1115; color: #e6e8ec; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }}
  .card {{ width: min(360px, calc(100vw - 32px)); padding: 24px; border-radius: 12px; border: 1px solid #262b33; background: #161a20; box-sizing: border-box; }}
  h1 {{ margin: 0 0 8px; font-size: 18px; font-weight: 600; }}
  p {{ margin: 0 0 16px; font-size: 13px; color: #9aa3b2; line-height: 1.5; }}
  .err {{ color: #f87171; margin-top: -6px; margin-bottom: 12px; }}
  input {{ width: 100%; box-sizing: border-box; height: 38px; padding: 0 12px; border-radius: 8px; border: 1px solid #303744; background: #0f1115; color: #e6e8ec; font-size: 14px; outline: none; }}
  input:focus {{ border-color: #2d8b62; }}
  button {{ margin-top: 12px; width: 100%; height: 38px; border: 0; border-radius: 8px; background: #2d8b62; color: #fff; font-size: 14px; font-weight: 500; cursor: pointer; }}
  button:hover {{ background: #339c6f; }}
</style>
</head>
<body>
  <form class="card" method="post" action="{UNLOCK_PATH}">
    <h1>Astmora Web 访问</h1>
    <p>原生桌面端已启用访问口令保护，请输入口令后继续。</p>
    {err_html}
    <input type="password" name="token" placeholder="输入访问口令" autocomplete="current-password" autofocus required />
    <button type="submit">进入工作台</button>
  </form>
</body>
</html>"#
    )
}

#[derive(Debug, Deserialize)]
struct ServerWebAccessViewPayload {
    enabled: bool,
    running: bool,
    port: u16,
    allow_lan: bool,
    require_token: bool,
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    session_ttl_secs: u64,
    #[serde(default)]
    active_sessions_count: usize,
    #[serde(default)]
    bind_address: String,
    #[serde(default)]
    urls: Vec<String>,
    #[serde(default)]
    last_error: Option<String>,
}

impl ServerWebAccessViewPayload {
    fn into_desktop_view(self, backend_base_url: String) -> DesktopWebAccessStateView {
        DesktopWebAccessStateView {
            enabled: self.enabled,
            running: self.running,
            port: self.port,
            allow_lan: self.allow_lan,
            require_token: self.require_token,
            access_token: self.access_token,
            session_ttl_secs: self.session_ttl_secs,
            active_sessions_count: self.active_sessions_count,
            bind_address: self.bind_address,
            backend_base_url,
            urls: self.urls,
            last_error: self.last_error,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ServerWebSessionsPayload {
    #[serde(default)]
    sessions: Vec<DesktopWebSessionView>,
}

pub fn is_loopback_http_url(base: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base.trim()) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
    )
}

fn loopback_http_client(timeout_ms: u64) -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_millis(timeout_ms.min(250)))
        .timeout(Duration::from_millis(timeout_ms))
        .build()
        .ok()
}

pub async fn fetch_server_web_access(backend_base_url: &str) -> Option<DesktopWebAccessStateView> {
    let base = backend_base_url.trim().trim_end_matches('/');
    if !is_loopback_http_url(base) {
        return None;
    }
    let client = loopback_http_client(1500)?;
    let resp = client.get(format!("{base}/api/web-access")).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let payload: ServerWebAccessViewPayload = resp.json().await.ok()?;
    Some(payload.into_desktop_view(base.to_owned()))
}

async fn update_server_web_access(
    backend_base_url: &str,
    input: &SetWebAccessInput,
) -> Result<Option<DesktopWebAccessStateView>, String> {
    let base = backend_base_url.trim().trim_end_matches('/');
    if !is_loopback_http_url(base) {
        return Ok(None);
    }
    let Some(client) = loopback_http_client(3000) else {
        return Ok(None);
    };
    let resp = match client
        .put(format!("{base}/api/web-access"))
        .json(input)
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return Ok(None),
    };
    if resp.status() == reqwest::StatusCode::NOT_FOUND
        || resp.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED
    {
        return Ok(None);
    }
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body) {
            if let Some(msg) = val
                .get("error")
                .or_else(|| val.get("message"))
                .and_then(|v| v.as_str())
            {
                return Err(msg.to_owned());
            }
        }
        return Err(format!("服务端更新 Web 访问失败（HTTP {status}）"));
    }
    let payload: ServerWebAccessViewPayload = resp
        .json()
        .await
        .map_err(|e| format!("解析服务端 Web 访问状态失败：{e}"))?;
    Ok(Some(payload.into_desktop_view(base.to_owned())))
}

/// Resolve the live local Web UI URL served by `astmora` server (single frontend
/// source of truth). Returns `None` when disabled, forced embedded, or not yet reachable so the
/// desktop shell seamlessly stays on its bundled fallback.
pub async fn resolve_live_workbench_url(backend_base_url: &str) -> Option<tauri::Url> {
    if matches!(
        std::env::var("ASTMORA_DESKTOP_FORCE_EMBEDDED")
            .ok()
            .as_deref()
            .map(str::trim),
        Some("1" | "true" | "TRUE" | "yes")
    ) {
        return None;
    }
    let view = fetch_server_web_access(backend_base_url).await?;
    if !view.running || view.port == 0 {
        return None;
    }
    let probe_url = format!("http://127.0.0.1:{}/", view.port);
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_millis(200))
        .timeout(Duration::from_millis(600))
        .build()
        .ok()?;
    let probe = client.get(&probe_url).send().await.ok()?;
    let status = probe.status();
    if !(status.is_success() || status == reqwest::StatusCode::UNAUTHORIZED) {
        return None;
    }
    let target = if view.require_token && !view.access_token.is_empty() {
        let encoded = crate::percent_encode_query(&view.access_token);
        format!("http://127.0.0.1:{}/?token={encoded}&desktop=1", view.port)
    } else {
        format!("http://127.0.0.1:{}/?desktop=1", view.port)
    };
    tauri::Url::parse(&target).ok()
}

#[tauri::command]
pub async fn list_desktop_web_sessions(
    webview: Webview,
    bridge: tauri::State<'_, DesktopNodeBridge>,
) -> Result<Vec<DesktopWebSessionView>, String> {
    ensure_main_webview(&webview)?;
    let base = bridge.active_base_url();
    let trimmed = base.trim().trim_end_matches('/');
    if !is_loopback_http_url(trimmed) {
        return Ok(Vec::new());
    }
    let Some(client) = loopback_http_client(2000) else {
        return Ok(Vec::new());
    };
    let resp = client
        .get(format!("{trimmed}/api/web-access/sessions"))
        .send()
        .await
        .map_err(|e| format!("读取 Web 浏览器会话失败：{e}"))?;
    if !resp.status().is_success() {
        return Ok(Vec::new());
    }
    let payload: ServerWebSessionsPayload = resp
        .json()
        .await
        .map_err(|e| format!("解析 Web 浏览器会话失败：{e}"))?;
    Ok(payload.sessions)
}

#[tauri::command]
pub async fn revoke_desktop_web_session(
    webview: Webview,
    bridge: tauri::State<'_, DesktopNodeBridge>,
    session_id: String,
) -> Result<Vec<DesktopWebSessionView>, String> {
    ensure_main_webview(&webview)?;
    let clean_id = session_id.trim();
    if clean_id.is_empty() || clean_id.contains('/') || clean_id.contains("..") {
        return Err("无效的会话 ID".into());
    }
    let base = bridge.active_base_url();
    let trimmed = base.trim().trim_end_matches('/');
    if !is_loopback_http_url(trimmed) {
        return Err("仅支持在连接本机服务时下线浏览器会话".into());
    }
    let client = loopback_http_client(3000).ok_or_else(|| "无法创建本机 HTTP 客户端".to_owned())?;
    let resp = client
        .delete(format!(
            "{trimmed}/api/web-access/sessions/{}",
            crate::percent_encode_query(clean_id)
        ))
        .send()
        .await
        .map_err(|e| format!("下线浏览器会话失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("服务端拒绝下线请求（HTTP {}）", resp.status()));
    }
    let payload: ServerWebSessionsPayload = resp
        .json()
        .await
        .map_err(|e| format!("解析下线结果失败：{e}"))?;
    Ok(payload.sessions)
}

#[tauri::command]
pub async fn revoke_all_desktop_web_sessions(
    webview: Webview,
    bridge: tauri::State<'_, DesktopNodeBridge>,
) -> Result<Vec<DesktopWebSessionView>, String> {
    ensure_main_webview(&webview)?;
    let base = bridge.active_base_url();
    let trimmed = base.trim().trim_end_matches('/');
    if !is_loopback_http_url(trimmed) {
        return Err("仅支持在连接本机服务时批量下线浏览器会话".into());
    }
    let client = loopback_http_client(3000).ok_or_else(|| "无法创建本机 HTTP 客户端".to_owned())?;
    let resp = client
        .delete(format!("{trimmed}/api/web-access/sessions"))
        .send()
        .await
        .map_err(|e| format!("批量下线浏览器会话失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("服务端拒绝批量下线请求（HTTP {}）", resp.status()));
    }
    let payload: ServerWebSessionsPayload = resp
        .json()
        .await
        .map_err(|e| format!("解析批量下线结果失败：{e}"))?;
    Ok(payload.sessions)
}

fn ensure_main_webview(webview: &Webview) -> Result<(), String> {
    if webview.label() != "main" {
        return Err("仅原生主窗口允许控制 Web 访问".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn get_desktop_web_access_state(
    webview: Webview,
    bridge: tauri::State<'_, DesktopNodeBridge>,
    web_access: tauri::State<'_, DesktopWebAccess>,
) -> Result<DesktopWebAccessStateView, String> {
    ensure_main_webview(&webview)?;
    let active_base = bridge.active_base_url();
    if let Some(server_view) = fetch_server_web_access(&active_base).await {
        return Ok(server_view);
    }
    Ok(web_access.state_view(active_base).await)
}

#[tauri::command]
pub async fn set_desktop_web_access(
    app: AppHandle,
    webview: Webview,
    bridge: tauri::State<'_, DesktopNodeBridge>,
    web_access: tauri::State<'_, DesktopWebAccess>,
    input: SetWebAccessInput,
) -> Result<DesktopWebAccessStateView, String> {
    ensure_main_webview(&webview)?;
    let active_base = bridge.active_base_url();
    if let Some(server_view) = update_server_web_access(&active_base, &input).await? {
        // Server is the single owner of Web Access: shut down any legacy in-process desktop
        // listener and keep desktop-profile `web_access.enabled = false` so they never collide.
        web_access.shutdown_async().await;
        let mut profile_cfg = bridge.web_access_config();
        profile_cfg.enabled = false;
        profile_cfg.port = server_view.port;
        profile_cfg.allow_lan = server_view.allow_lan;
        profile_cfg.require_token = server_view.require_token;
        profile_cfg.access_token = server_view.access_token.clone();
        let _ = bridge.save_web_access_config(profile_cfg);
        return Ok(server_view);
    }

    let current = bridge.web_access_config();
    let next_token = if input.regenerate_token {
        generate_access_token()
    } else if let Some(tok) = input.access_token {
        tok.trim().to_owned()
    } else {
        current.access_token
    };
    let mut next = WebAccessConfig {
        enabled: input.enabled,
        port: input.port.unwrap_or(current.port),
        allow_lan: input.allow_lan.unwrap_or(current.allow_lan),
        require_token: input.require_token.unwrap_or(current.require_token),
        access_token: next_token,
    };
    if next.require_token && next.access_token.is_empty() {
        next.access_token = generate_access_token();
    }

    let app_for_backend = app.clone();
    let backend_url: BackendUrlFn = Arc::new(move || {
        use tauri::Manager;
        app_for_backend
            .state::<DesktopNodeBridge>()
            .active_base_url()
    });
    let assets = AssetSource::from_app(app);
    let view = web_access
        .apply_config(next.clone(), assets, backend_url)
        .await?;

    let persisted = WebAccessConfig {
        enabled: view.enabled,
        port: view.port,
        allow_lan: view.allow_lan,
        require_token: view.require_token,
        access_token: view.access_token.clone(),
    };
    bridge.save_web_access_config(persisted)?;
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;

    fn write_test_spa(dir: &Path) {
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(
            dir.join("index.html"),
            "<!doctype html><html><body>AST-SPA-OK</body></html>",
        )
        .unwrap();
        std::fs::write(dir.join("assets/app.js"), "console.log('ok');").unwrap();
    }

    async fn spawn_mock_backend() -> (String, JoinHandle<()>) {
        let app = Router::new()
            .route("/health", get(|| async { "ok-backend" }))
            .route(
                "/api/echo",
                post(|body: String| async move { format!("echo:{body}") }),
            )
            .route(
                "/ws",
                get(|ws: WebSocketUpgrade| async move {
                    ws.on_upgrade(|mut socket| async move {
                        while let Some(Ok(msg)) = socket.recv().await {
                            if let AxumWsMessage::Text(text) = msg {
                                let reply = format!("pong:{text}");
                                let _ = socket.send(AxumWsMessage::Text(reply.into())).await;
                            }
                        }
                    })
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), handle)
    }

    #[tokio::test]
    async fn web_access_is_disabled_by_default_and_gates_http_ws_and_shutdown() {
        let spa = tempfile::tempdir().unwrap();
        write_test_spa(spa.path());
        let (backend, backend_task) = spawn_mock_backend().await;
        let backend_fn: BackendUrlFn = Arc::new({
            let b = backend.clone();
            move || b.clone()
        });

        let mgr = DesktopWebAccess::new(WebAccessConfig::default());
        let initial = mgr.state_view(backend.clone()).await;
        assert!(!initial.enabled);
        assert!(!initial.running);
        assert!(initial.urls.is_empty());

        // Find a free ephemeral port first, then enable Web Access on it.
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let started = mgr
            .apply_config(
                WebAccessConfig {
                    enabled: true,
                    port,
                    allow_lan: false,
                    require_token: false,
                    access_token: String::new(),
                },
                AssetSource::Disk(spa.path().to_path_buf()),
                backend_fn.clone(),
            )
            .await
            .unwrap();
        assert!(started.enabled);
        assert!(started.running);
        assert_eq!(started.port, port);
        assert_eq!(started.urls, vec![format!("http://127.0.0.1:{port}")]);

        let client = reqwest::Client::new();
        // 1. SPA root + client-side route fallback + static asset
        let root_html = client
            .get(format!("http://127.0.0.1:{port}/"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(root_html.contains("AST-SPA-OK"));

        let route_html = client
            .get(format!("http://127.0.0.1:{port}/settings"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(route_html.contains("AST-SPA-OK"));

        let js_resp = client
            .get(format!("http://127.0.0.1:{port}/assets/app.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(js_resp.status(), reqwest::StatusCode::OK);
        assert!(js_resp
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("javascript"));

        // 2. HTTP proxy to backend (/health + POST /api/echo)
        let health = client
            .get(format!("http://127.0.0.1:{port}/health"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(health, "ok-backend");

        let echoed = client
            .post(format!("http://127.0.0.1:{port}/api/echo"))
            .body("hello-web")
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(echoed, "echo:hello-web");

        // 3. WebSocket proxy (/ws)
        let (mut ws_stream, _) =
            tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/ws"))
                .await
                .unwrap();
        ws_stream
            .send(TungsteniteMessage::Text("ping123".into()))
            .await
            .unwrap();
        let reply = ws_stream.next().await.unwrap().unwrap();
        assert_eq!(reply.into_text().unwrap(), "pong:ping123");
        drop(ws_stream);

        // 4. Turning OFF immediately closes the listening port.
        let stopped = mgr
            .apply_config(
                WebAccessConfig {
                    enabled: false,
                    port,
                    allow_lan: false,
                    require_token: false,
                    access_token: String::new(),
                },
                AssetSource::Disk(spa.path().to_path_buf()),
                backend_fn,
            )
            .await
            .unwrap();
        assert!(!stopped.enabled);
        assert!(!stopped.running);
        assert!(stopped.urls.is_empty());

        let refused = client
            .get(format!("http://127.0.0.1:{port}/"))
            .timeout(Duration::from_secs(1))
            .send()
            .await;
        assert!(refused.is_err(), "closed web port must refuse connections");

        backend_task.abort();
    }

    #[tokio::test]
    async fn web_access_optional_token_gate_blocks_until_unlocked() {
        let spa = tempfile::tempdir().unwrap();
        write_test_spa(spa.path());
        let (backend, backend_task) = spawn_mock_backend().await;
        let backend_fn: BackendUrlFn = Arc::new({
            let b = backend.clone();
            move || b.clone()
        });

        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let mgr = DesktopWebAccess::new(WebAccessConfig::default());
        let state = mgr
            .apply_config(
                WebAccessConfig {
                    enabled: true,
                    port,
                    allow_lan: false,
                    require_token: true,
                    access_token: "secret-pass-42".into(),
                },
                AssetSource::Disk(spa.path().to_path_buf()),
                backend_fn,
            )
            .await
            .unwrap();
        assert!(state.require_token);
        assert_eq!(state.access_token, "secret-pass-42");

        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();

        // Unauthenticated HTML and API calls are rejected with 401.
        let unauth_html = client
            .get(format!("http://127.0.0.1:{port}/"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth_html.status(), reqwest::StatusCode::UNAUTHORIZED);

        let unauth_api = client
            .get(format!("http://127.0.0.1:{port}/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth_api.status(), reqwest::StatusCode::UNAUTHORIZED);

        // Header token works for API.
        let auth_api = client
            .get(format!("http://127.0.0.1:{port}/health"))
            .header(TOKEN_HEADER_NAME, "secret-pass-42")
            .send()
            .await
            .unwrap();
        assert_eq!(auth_api.status(), reqwest::StatusCode::OK);
        assert_eq!(auth_api.text().await.unwrap(), "ok-backend");

        // Query token sets cookie and redirects cleanly.
        let unlock = client
            .get(format!("http://127.0.0.1:{port}/settings?token=secret-pass-42"))
            .send()
            .await
            .unwrap();
        assert_eq!(unlock.status(), reqwest::StatusCode::SEE_OTHER);
        assert_eq!(
            unlock.headers().get("location").unwrap().to_str().unwrap(),
            "/settings"
        );
        let cookie = unlock
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert!(cookie.contains("astmora_web_token=secret-pass-42"));

        // Cookie unlocks SPA access.
        let unlocked_html = client
            .get(format!("http://127.0.0.1:{port}/"))
            .header("cookie", "astmora_web_token=secret-pass-42")
            .send()
            .await
            .unwrap();
        assert_eq!(unlocked_html.status(), reqwest::StatusCode::OK);
        assert!(unlocked_html.text().await.unwrap().contains("AST-SPA-OK"));

        mgr.shutdown_blocking();
        backend_task.abort();
    }

    #[tokio::test]
    async fn delegates_to_local_server_web_access_and_resolves_live_workbench_url() {
        use axum::routing::get;
        use std::sync::Arc;
        use tokio::sync::Mutex as TokioMutex;

        // Spawn a tiny mock web UI listener representing server :3000.
        let web_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let web_port = web_listener.local_addr().unwrap().port();
        let web_app = Router::new().route("/", get(|| async { "<!doctype html>LIVE-WEB" }));
        let web_task = tokio::spawn(async move {
            let _ = axum::serve(web_listener, web_app).await;
        });

        #[derive(Clone)]
        struct MockState {
            enabled: bool,
            port: u16,
            allow_lan: bool,
            require_token: bool,
            access_token: String,
        }

        let state = Arc::new(TokioMutex::new(MockState {
            enabled: true,
            port: web_port,
            allow_lan: true,
            require_token: false,
            access_token: String::new(),
        }));

        let api_app = Router::new().route(
            "/api/web-access",
            get({
                let st = state.clone();
                move || {
                    let st = st.clone();
                    async move {
                        let s = st.lock().await;
                        axum::Json(serde_json::json!({
                            "enabled": s.enabled,
                            "running": s.enabled,
                            "port": s.port,
                            "allow_lan": s.allow_lan,
                            "require_token": s.require_token,
                            "access_token": s.access_token,
                            "bind_address": format!("0.0.0.0:{}", s.port),
                            "urls": [format!("http://127.0.0.1:{}", s.port)],
                            "last_error": null
                        }))
                    }
                }
            })
            .put({
                let st = state.clone();
                move |axum::Json(input): axum::Json<SetWebAccessInput>| {
                    let st = st.clone();
                    async move {
                        let mut s = st.lock().await;
                        s.enabled = input.enabled;
                        if let Some(p) = input.port {
                            s.port = p;
                        }
                        if let Some(lan) = input.allow_lan {
                            s.allow_lan = lan;
                        }
                        if let Some(req_tok) = input.require_token {
                            s.require_token = req_tok;
                        }
                        if let Some(tok) = input.access_token {
                            s.access_token = tok;
                        }
                        axum::Json(serde_json::json!({
                            "enabled": s.enabled,
                            "running": s.enabled,
                            "port": s.port,
                            "allow_lan": s.allow_lan,
                            "require_token": s.require_token,
                            "access_token": s.access_token,
                            "bind_address": format!("0.0.0.0:{}", s.port),
                            "urls": if s.enabled { vec![format!("http://127.0.0.1:{}", s.port)] } else { vec![] },
                            "last_error": null
                        }))
                    }
                }
            }),
        );

        let api_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_addr = api_listener.local_addr().unwrap();
        let api_task = tokio::spawn(async move {
            let _ = axum::serve(api_listener, api_app).await;
        });
        let base = format!("http://{api_addr}");

        // 1. Live state read & live URL resolution (no token).
        let view = fetch_server_web_access(&base).await.expect("server view");
        assert!(view.running);
        assert_eq!(view.port, web_port);
        assert_eq!(view.backend_base_url, base);
        let live_url = resolve_live_workbench_url(&base)
            .await
            .expect("live workbench url");
        assert_eq!(live_url.as_str(), format!("http://127.0.0.1:{web_port}/?desktop=1"));

        // 2. Enabling token gate via unified update appends unlock token query.
        let updated = update_server_web_access(
            &base,
            &SetWebAccessInput {
                enabled: true,
                port: Some(web_port),
                allow_lan: Some(false),
                require_token: Some(true),
                access_token: Some("tok-live-99".into()),
                session_ttl_secs: Some(86400),
                regenerate_token: false,
            },
        )
        .await
        .unwrap()
        .expect("updated view");
        assert!(updated.require_token);
        assert_eq!(updated.access_token, "tok-live-99");
        let tok_url = resolve_live_workbench_url(&base)
            .await
            .expect("token-gated live url");
        assert_eq!(
            tok_url.as_str(),
            format!("http://127.0.0.1:{web_port}/?token=tok-live-99&desktop=1")
        );

        // 3. Disabling Web Access turns off live URL so desktop falls back to embedded dist.
        let disabled = update_server_web_access(
            &base,
            &SetWebAccessInput {
                enabled: false,
                port: None,
                allow_lan: None,
                require_token: None,
                access_token: None,
                session_ttl_secs: None,
                regenerate_token: false,
            },
        )
        .await
        .unwrap()
        .expect("disabled view");
        assert!(!disabled.running);
        assert!(resolve_live_workbench_url(&base).await.is_none());

        // 4. Remote non-loopback URLs never trigger local delegation.
        assert!(!is_loopback_http_url("http://192.168.31.110:8000"));
        assert!(fetch_server_web_access("http://192.168.31.110:8000").await.is_none());

        api_task.abort();
        web_task.abort();
    }
}
