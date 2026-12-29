use std::{
    collections::HashMap,
    io::Read,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{any, post},
    Router,
};
use serde::{Deserialize, Serialize};
use tokio::{
    net::TcpListener,
    sync::{oneshot, Mutex},
    task::JoinHandle,
};
use tower::ServiceExt;
use uuid::Uuid;

use crate::config::ConfigStore;

include!(concat!(env!("OUT_DIR"), "/embedded_web_dist.rs"));

pub const INTERNAL_WEB_ACCESS_KEY: &str = "__astmora.web_access";
pub const INTERNAL_WEB_SESSIONS_KEY: &str = "__astmora.web_access_sessions";
pub const DEFAULT_WEB_ACCESS_PORT: u16 = 3000;
const TOKEN_COOKIE_NAME: &str = "astmora_web_token";
const OPEN_SESSION_COOKIE_NAME: &str = "astmora_web_sid";
const SESSION_SECRET_PREFIX: &str = "ws_";
const TOKEN_HEADER_NAME: &str = "x-astmora-web-token";
const UNLOCK_PATH: &str = "/__web_access/unlock";
const LOCK_PATH: &str = "/__web_access/lock";
const MAX_WEB_ASSET_BYTES: usize = 32 * 1024 * 1024;
const MAX_ACCESS_TOKEN_LEN: usize = 256;
const MAX_WEB_SESSIONS: usize = 128;
const MAX_SESSION_TTL_SECS: u64 = 365 * 86_400;
const SESSION_TOUCH_INTERVAL_SECS: i64 = 15;
const REVOKED_TOMBSTONE_SECS: i64 = 86_400;
const UNLOCK_RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const UNLOCK_RATE_LIMIT_MAX_FAILURES: usize = 20;
const UNLOCK_RATE_LIMIT_MAX_TRACKED_IPS: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerWebAccessConfig {
    /// Disabled by default: browsers cannot access the Web UI until explicitly enabled
    /// via native CLI/TUI (`astmora web on` / `/web on`) or native desktop.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_web_port")]
    pub port: u16,
    /// When enabled, listen on `0.0.0.0:<port>` (LAN/Mesh + localhost); when false, `127.0.0.1:<port>`.
    #[serde(default = "default_true")]
    pub allow_lan: bool,
    #[serde(default)]
    pub require_token: bool,
    #[serde(default)]
    pub access_token: String,
    /// Optional token session TTL in seconds (`0` = browser session cookie without fixed expiry).
    #[serde(default)]
    pub session_ttl_secs: u64,
}

fn default_web_port() -> u16 {
    DEFAULT_WEB_ACCESS_PORT
}

fn default_true() -> bool {
    true
}

impl Default for ServerWebAccessConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_WEB_ACCESS_PORT,
            allow_lan: true,
            require_token: false,
            access_token: String::new(),
            session_ttl_secs: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerWebAccessView {
    pub enabled: bool,
    pub running: bool,
    pub port: u16,
    pub allow_lan: bool,
    pub require_token: bool,
    pub access_token: String,
    #[serde(default)]
    pub session_ttl_secs: u64,
    #[serde(default)]
    pub active_sessions_count: usize,
    pub bind_address: String,
    pub urls: Vec<String>,
    pub embedded_assets_count: usize,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct SetServerWebAccessInput {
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

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WebAccessSessionRecord {
    id: String,
    secret: String,
    ip: String,
    #[serde(default)]
    user_agent: String,
    device_label: String,
    auth_mode: String,
    created_at: i64,
    last_seen_at: i64,
    #[serde(default)]
    expires_at: Option<i64>,
    #[serde(default)]
    is_local_desktop: bool,
    #[serde(default)]
    revoked: bool,
    #[serde(default)]
    revoked_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebAccessSessionView {
    pub id: String,
    pub ip: String,
    pub device_label: String,
    pub user_agent: String,
    pub auth_mode: String,
    pub created_at: i64,
    pub last_seen_at: i64,
    pub expires_at: Option<i64>,
    pub active: bool,
    pub is_local_desktop: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionCheck {
    Valid,
    Revoked,
    InvalidOrExpired,
}

struct WebSessionStore {
    sessions: Vec<WebAccessSessionRecord>,
    store: Option<ConfigStore>,
}

impl WebSessionStore {
    fn new(store: Option<ConfigStore>) -> Self {
        let mut sessions = store
            .as_ref()
            .and_then(|s| {
                s.load_internal_json::<Vec<WebAccessSessionRecord>>(INTERNAL_WEB_SESSIONS_KEY)
                    .ok()
                    .flatten()
            })
            .unwrap_or_default();
        let now = now_unix_secs();
        prune_sessions(&mut sessions, now);
        Self { sessions, store }
    }

    fn persist(&self) {
        if let Some(ref store) = self.store {
            let _ = store.save_internal_json(
                INTERNAL_WEB_SESSIONS_KEY,
                "Persisted Web Access browser sessions",
                &self.sessions,
            );
        }
    }

    fn issue(
        &mut self,
        ip: String,
        user_agent: String,
        auth_mode: &str,
        ttl_secs: u64,
        is_local_desktop: bool,
    ) -> WebAccessSessionRecord {
        let now = now_unix_secs();
        prune_sessions(&mut self.sessions, now);
        let ua_clean = truncate_utf8(user_agent.trim(), 256);
        let device_label = parse_device_label(&ua_clean, is_local_desktop);
        let id = format!("ws_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let secret = format!("{SESSION_SECRET_PREFIX}{}", Uuid::new_v4().simple());
        let expires_at = if ttl_secs > 0 {
            Some(now.saturating_add(ttl_secs.min(MAX_SESSION_TTL_SECS) as i64))
        } else {
            None
        };
        let rec = WebAccessSessionRecord {
            id,
            secret,
            ip,
            user_agent: ua_clean,
            device_label,
            auth_mode: auth_mode.to_owned(),
            created_at: now,
            last_seen_at: now,
            expires_at,
            is_local_desktop,
            revoked: false,
            revoked_at: None,
        };
        // Avoid piling up stale desktop sessions on desktop restarts.
        if is_local_desktop {
            self.sessions.retain(|s| !s.is_local_desktop);
        }
        self.sessions.push(rec.clone());
        if self.sessions.len() > MAX_WEB_SESSIONS {
            self.sessions.sort_by_key(|s| (s.revoked, std::cmp::Reverse(s.last_seen_at)));
            self.sessions.truncate(MAX_WEB_SESSIONS);
        }
        self.persist();
        rec
    }

    fn check_and_touch(
        &mut self,
        secret: &str,
        ip: Option<&str>,
        expected_auth_mode: Option<&str>,
    ) -> SessionCheck {
        let now = now_unix_secs();
        let mut touched_persist = false;
        let mut outcome = SessionCheck::InvalidOrExpired;
        for rec in &mut self.sessions {
            if constant_time_eq(&rec.secret, secret) {
                if rec.revoked {
                    outcome = SessionCheck::Revoked;
                    break;
                }
                if let Some(exp) = rec.expires_at {
                    if now >= exp {
                        outcome = SessionCheck::InvalidOrExpired;
                        break;
                    }
                }
                if let Some(mode) = expected_auth_mode {
                    if rec.auth_mode != mode {
                        outcome = SessionCheck::InvalidOrExpired;
                        break;
                    }
                }
                if now.saturating_sub(rec.last_seen_at) >= SESSION_TOUCH_INTERVAL_SECS {
                    rec.last_seen_at = now;
                    if let Some(new_ip) = ip {
                        if !new_ip.is_empty() && rec.ip != new_ip {
                            rec.ip = new_ip.to_owned();
                        }
                    }
                    touched_persist = true;
                }
                outcome = SessionCheck::Valid;
                break;
            }
        }
        if touched_persist {
            self.persist();
        }
        outcome
    }

    fn list_views(&mut self) -> Vec<WebAccessSessionView> {
        let now = now_unix_secs();
        let before = self.sessions.len();
        prune_sessions(&mut self.sessions, now);
        if self.sessions.len() != before {
            self.persist();
        }
        let mut out: Vec<WebAccessSessionView> = self
            .sessions
            .iter()
            .filter(|s| !s.revoked)
            .map(|s| WebAccessSessionView {
                id: s.id.clone(),
                ip: s.ip.clone(),
                device_label: s.device_label.clone(),
                user_agent: s.user_agent.clone(),
                auth_mode: s.auth_mode.clone(),
                created_at: s.created_at,
                last_seen_at: s.last_seen_at,
                expires_at: s.expires_at,
                active: now.saturating_sub(s.last_seen_at) <= 300,
                is_local_desktop: s.is_local_desktop,
            })
            .collect();
        out.sort_by(|a, b| {
            a.is_local_desktop
                .cmp(&b.is_local_desktop)
                .then_with(|| b.last_seen_at.cmp(&a.last_seen_at))
        });
        out
    }

    fn active_count(&self) -> usize {
        let now = now_unix_secs();
        self.sessions
            .iter()
            .filter(|s| !s.revoked && s.expires_at.map_or(true, |exp| now < exp))
            .count()
    }

    fn revoke_by_id(&mut self, id: &str) -> bool {
        let now = now_unix_secs();
        let mut changed = false;
        for rec in &mut self.sessions {
            if rec.id == id && !rec.revoked {
                rec.revoked = true;
                rec.revoked_at = Some(now);
                changed = true;
            }
        }
        if changed {
            prune_sessions(&mut self.sessions, now);
            self.persist();
        }
        changed
    }

    fn revoke_by_secret(&mut self, secret: &str) -> bool {
        let now = now_unix_secs();
        let mut changed = false;
        for rec in &mut self.sessions {
            if constant_time_eq(&rec.secret, secret) && !rec.revoked {
                rec.revoked = true;
                rec.revoked_at = Some(now);
                changed = true;
            }
        }
        if changed {
            self.persist();
        }
        changed
    }

    fn revoke_all(&mut self, include_desktop: bool) -> usize {
        let now = now_unix_secs();
        let mut count = 0;
        for rec in &mut self.sessions {
            if rec.revoked {
                continue;
            }
            if rec.is_local_desktop && !include_desktop {
                continue;
            }
            rec.revoked = true;
            rec.revoked_at = Some(now);
            count += 1;
        }
        if count > 0 {
            self.persist();
        }
        count
    }

    fn revoke_all_token_sessions(&mut self) -> usize {
        let now = now_unix_secs();
        let mut count = 0;
        for rec in &mut self.sessions {
            if !rec.revoked && rec.auth_mode == "token" {
                rec.revoked = true;
                rec.revoked_at = Some(now);
                count += 1;
            }
        }
        if count > 0 {
            self.persist();
        }
        count
    }
}

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn prune_sessions(sessions: &mut Vec<WebAccessSessionRecord>, now: i64) {
    sessions.retain(|s| {
        if s.revoked {
            let revoked_at = s.revoked_at.unwrap_or(s.last_seen_at);
            return now.saturating_sub(revoked_at) < REVOKED_TOMBSTONE_SECS;
        }
        if let Some(exp) = s.expires_at {
            if now >= exp {
                return false;
            }
        }
        // Expire idle open sessions after 30 days of total inactivity.
        if s.auth_mode == "open" && now.saturating_sub(s.last_seen_at) > 30 * 86_400 {
            return false;
        }
        true
    });
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_owned()
}

fn parse_device_label(ua: &str, is_local_desktop: bool) -> String {
    if is_local_desktop {
        return "本机 Astmora 桌面端".to_owned();
    }
    let lower = ua.to_ascii_lowercase();
    let os = if lower.contains("iphone") {
        "iPhone"
    } else if lower.contains("ipad") {
        "iPad"
    } else if lower.contains("android") {
        "Android"
    } else if lower.contains("harmonyos") || lower.contains("openharmony") {
        "HarmonyOS"
    } else if lower.contains("windows") {
        "Windows"
    } else if lower.contains("mac os x") || lower.contains("macintosh") {
        "macOS"
    } else if lower.contains("linux") {
        "Linux"
    } else {
        "未知设备"
    };

    let browser = if lower.contains("edg/") || lower.contains("edge/") {
        "Edge"
    } else if lower.contains("firefox/") {
        "Firefox"
    } else if lower.contains("opr/") || lower.contains("opera") {
        "Opera"
    } else if lower.contains("chrome/") || lower.contains("chromium/") || lower.contains("crios/") {
        "Chrome"
    } else if lower.contains("safari/") {
        "Safari"
    } else if lower.contains("curl/") {
        "curl"
    } else {
        "浏览器"
    };

    format!("{os} · {browser}")
}

struct RunningWebServer {
    bound_addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

struct WebAccessInner {
    config: ServerWebAccessConfig,
    api_router: Option<Router>,
    disk_fallback: Option<PathBuf>,
    running: Option<RunningWebServer>,
    last_error: Option<String>,
}

#[derive(Clone)]
pub struct ServerWebAccess {
    inner: Arc<Mutex<WebAccessInner>>,
    sessions: Arc<std::sync::Mutex<WebSessionStore>>,
    store: ConfigStore,
    ingress_port_cb: Arc<std::sync::RwLock<Option<Arc<dyn Fn(Option<u16>) + Send + Sync>>>>,
}

impl ServerWebAccess {
    pub fn new(store: ConfigStore, workspace_root: &Path) -> Self {
        let persisted = store
            .load_internal_json::<ServerWebAccessConfig>(INTERNAL_WEB_ACCESS_KEY)
            .ok()
            .flatten()
            .unwrap_or_default();
        let disk_fallback = locate_disk_dist(workspace_root);
        let sessions = Arc::new(std::sync::Mutex::new(WebSessionStore::new(Some(
            store.clone(),
        ))));
        Self {
            inner: Arc::new(Mutex::new(WebAccessInner {
                config: normalize_config(persisted),
                api_router: None,
                disk_fallback,
                running: None,
                last_error: None,
            })),
            sessions,
            store,
            ingress_port_cb: Arc::new(std::sync::RwLock::new(None)),
        }
    }

    fn notify_ingress_port(&self, port: Option<u16>) {
        let cb = self
            .ingress_port_cb
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(cb) = cb {
            cb(port);
        }
    }

    /// Registers a listener invoked whenever the token-protected Web Access ingress port changes.
    /// Reports `Some(port)` ONLY while Web Access is running AND `require_token` is enabled with a
    /// non-empty access token; reports `None` in every other state (fail-closed).
    pub async fn set_ingress_port_callback(&self, cb: Arc<dyn Fn(Option<u16>) + Send + Sync>) {
        let current_port = {
            let guard = self.inner.lock().await;
            if guard.config.enabled
                && guard.config.require_token
                && !guard.config.access_token.is_empty()
            {
                guard.running.as_ref().map(|r| r.bound_addr.port())
            } else {
                None
            }
        };
        *self
            .ingress_port_cb
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(cb);
        self.notify_ingress_port(current_port);
    }

    pub async fn list_sessions(&self) -> Vec<WebAccessSessionView> {
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.list_views()
    }

    pub async fn revoke_session(&self, id: &str) -> bool {
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.revoke_by_id(id.trim())
    }

    pub async fn revoke_all_sessions(&self, include_desktop: bool) -> usize {
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.revoke_all(include_desktop)
    }

    pub async fn attach_api_router(&self, router: Router) {
        let mut guard = self.inner.lock().await;
        guard.api_router = Some(router);
    }

    pub async fn set_disk_fallback(&self, dir: PathBuf) {
        let mut guard = self.inner.lock().await;
        guard.disk_fallback = Some(dir);
    }

    /// Start the Web Access listener on server boot.
    ///
    /// Startup resolution order (first match wins; the first-boot default is
    /// NOT persisted so `astmora web off` / `ASTMORA_WEB_ACCESS=0` stay in control):
    /// 1. Explicit CLI override (`astmora serve --web / --no-web / daemon --web`).
    /// 2. Persisted config written by `astmora web on|off` (CLI/TUI/Desktop).
    /// 3. First-boot default: ENABLED on `{ASTMORA_WEB_PORT or 3000}` unless
    ///    `ASTMORA_WEB_ACCESS=0` — keeps the README 5-minute path
    ///    ("open http://127.0.0.1:3000") working with zero configuration.
    ///    A port conflict only disables the web listener with a warning;
    ///    the main API port keeps serving.
    pub async fn apply_on_startup(&self, override_cfg: Option<ServerWebAccessConfig>) {
        let has_persisted = self
            .store
            .load_internal_json::<ServerWebAccessConfig>(INTERNAL_WEB_ACCESS_KEY)
            .map(|v| v.is_some())
            .unwrap_or(true);
        let cfg = if let Some(ov) = override_cfg {
            let norm = normalize_config(ov);
            let _ = self.store.save_internal_json(
                INTERNAL_WEB_ACCESS_KEY,
                "Persisted Web Access gate configuration",
                &norm,
            );
            norm
        } else {
            let current = {
                let guard = self.inner.lock().await;
                guard.config.clone()
            };
            if web_access_env_disabled() {
                tracing::info!(
                    "Web 工作台未启动：ASTMORA_WEB_ACCESS=0（如需 Web 工作台请移除该变量或设为 1）"
                );
                if current.enabled {
                    ServerWebAccessConfig {
                        enabled: false,
                        ..current
                    }
                } else {
                    current
                }
            } else if current.enabled || has_persisted {
                current
            } else {
                let port = web_access_env_port().unwrap_or(current.port);
                ServerWebAccessConfig {
                    enabled: true,
                    port,
                    allow_lan: true,
                    require_token: false,
                    access_token: String::new(),
                    session_ttl_secs: current.session_ttl_secs,
                }
            }
        };
        if !cfg.enabled {
            return;
        }
        if let Err(err) = self.apply_config(cfg).await {
            tracing::warn!(
                %err,
                "Web 工作台监听器启动失败（API 端口服务不受影响）；可稍后用 `astmora web on --port <端口>` 手动开启"
            );
        }
    }

    pub async fn state_view(&self, include_token: bool) -> ServerWebAccessView {
        let guard = self.inner.lock().await;
        let active_sessions_count = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_count();
        build_view(&guard, include_token, active_sessions_count)
    }

    pub async fn update(
        &self,
        input: SetServerWebAccessInput,
    ) -> Result<ServerWebAccessView, String> {
        let current = {
            let guard = self.inner.lock().await;
            guard.config.clone()
        };
        let next_token = if input.regenerate_token {
            generate_token()
        } else if let Some(tok) = input.access_token {
            validate_access_token(&tok)?
        } else {
            current.access_token.clone()
        };
        let next_ttl = input
            .session_ttl_secs
            .unwrap_or(current.session_ttl_secs)
            .min(MAX_SESSION_TTL_SECS);
        let mut next = ServerWebAccessConfig {
            enabled: input.enabled,
            port: input.port.unwrap_or(current.port),
            allow_lan: input.allow_lan.unwrap_or(current.allow_lan),
            require_token: input.require_token.unwrap_or(current.require_token),
            access_token: next_token,
            session_ttl_secs: next_ttl,
        };
        if next.require_token && next.access_token.is_empty() {
            next.access_token = generate_token();
        }
        let token_changed = input.regenerate_token || next.access_token != current.access_token;
        if token_changed {
            self.sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .revoke_all_token_sessions();
        }
        let view = self.apply_config(next).await?;
        let persisted = ServerWebAccessConfig {
            enabled: view.enabled,
            port: view.port,
            allow_lan: view.allow_lan,
            require_token: view.require_token,
            access_token: view.access_token.clone(),
            session_ttl_secs: view.session_ttl_secs,
        };
        self.store
            .save_internal_json(
                INTERNAL_WEB_ACCESS_KEY,
                "Persisted Web Access gate configuration",
                &persisted,
            )
            .map_err(|e| format!("保存 Web 访问配置失败：{e}"))?;
        Ok(view)
    }

    pub async fn apply_config(
        &self,
        next: ServerWebAccessConfig,
    ) -> Result<ServerWebAccessView, String> {
        let mut next = normalize_config(next);
        if next.port == 0 {
            return Err("Web 访问端口必须为 1–65535 之间的有效端口".into());
        }
        next.access_token = validate_access_token(&next.access_token)?;
        if next.require_token && next.access_token.is_empty() {
            next.access_token = generate_token();
        }

        let (previous, api_router, disk_fallback) = {
            let mut guard = self.inner.lock().await;
            (
                guard.running.take(),
                guard.api_router.clone(),
                guard.disk_fallback.clone(),
            )
        };
        if let Some(prev) = previous {
            stop_running(prev).await;
        }
        self.notify_ingress_port(None);

        if !next.enabled {
            let mut guard = self.inner.lock().await;
            guard.config = next;
            guard.last_error = None;
            let active_sessions_count = self
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active_count();
            return Ok(build_view(&guard, true, active_sessions_count));
        }

        let Some(api_router) = api_router else {
            return Err("后端路由尚未挂载，无法启动 Web 访问".into());
        };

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
                guard.config = ServerWebAccessConfig {
                    enabled: false,
                    ..next
                };
                guard.last_error = Some(msg.clone());
                return Err(msg);
            }
        };
        let bound_addr = listener.local_addr().unwrap_or(requested_addr);

        let web_state = WebGatewayState {
            api_router,
            disk_fallback,
            require_token: next.require_token,
            access_token: next.access_token.clone(),
            session_ttl_secs: next.session_ttl_secs,
            sessions: Arc::clone(&self.sessions),
            unlock_failures: Arc::new(std::sync::Mutex::new(HashMap::new())),
        };
        let web_router = Router::new()
            .route(UNLOCK_PATH, post(handle_unlock))
            .route(LOCK_PATH, post(handle_lock))
            .fallback(any(handle_web_request))
            .with_state(web_state);

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            use axum::serve::ListenerExt;
            let nodelay_listener = listener.tap_io(|tcp_stream| {
                let _ = tcp_stream.set_nodelay(true);
            });
            let server = axum::serve(
                nodelay_listener,
                web_router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            });
            if let Err(err) = server.await {
                tracing::warn!(%err, "Web Access listener stopped with error");
            }
        });

        tracing::info!(
            %bound_addr,
            allow_lan = next.allow_lan,
            require_token = next.require_token,
            embedded_assets = EMBEDDED_WEB_DIST.len(),
            "Web Access enabled and listening"
        );
        if next.require_token {
            tracing::info!(
                "🔒 Web 工作台已启用访问口令保护（口令由 CLI/桌面端持有，不打印到日志）"
            );
        }
        tracing::info!(
            "🌐 Web 工作台已就绪: http://127.0.0.1:{}（API 端口为独立主监听器，Web UI 不在 API 端口上伺服）",
            bound_addr.port()
        );

        let ingress_port = if next.enabled && next.require_token && !next.access_token.is_empty() {
            Some(bound_addr.port())
        } else {
            None
        };
        let mut guard = self.inner.lock().await;
        guard.config = ServerWebAccessConfig {
            port: bound_addr.port(),
            ..next
        };
        guard.last_error = None;
        guard.running = Some(RunningWebServer {
            bound_addr,
            shutdown_tx: Some(shutdown_tx),
            task,
        });
        let active_sessions_count = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_count();
        let view = build_view(&guard, true, active_sessions_count);
        drop(guard);
        self.notify_ingress_port(ingress_port);
        Ok(view)
    }

    pub async fn shutdown(&self) {
        self.notify_ingress_port(None);
        let prev = {
            let mut guard = self.inner.lock().await;
            guard.running.take()
        };
        if let Some(prev) = prev {
            stop_running(prev).await;
        }
    }
}

async fn stop_running(mut running: RunningWebServer) {
    if let Some(tx) = running.shutdown_tx.take() {
        let _ = tx.send(());
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), &mut running.task).await;
    running.task.abort();
}

fn normalize_config(mut cfg: ServerWebAccessConfig) -> ServerWebAccessConfig {
    if cfg.port == 0 {
        cfg.port = DEFAULT_WEB_ACCESS_PORT;
    }
    cfg.access_token = cfg.access_token.trim().to_owned();
    cfg
}

fn generate_token() -> String {
    Uuid::new_v4().simple().to_string()
}

/// `ASTMORA_WEB_ACCESS=0` / `false` / `no` / `off` disables the Web Access
/// listener at startup (grayscale kill switch). It never overrides an explicit
/// CLI override (`astmora serve --web`), but it does take precedence over both
/// the persisted config and the first-boot default.
pub fn web_access_env_disabled() -> bool {
    std::env::var("ASTMORA_WEB_ACCESS")
        .ok()
        .map(|s| {
            matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            )
        })
        .unwrap_or(false)
}

/// `ASTMORA_WEB_PORT` overrides the default Web Access port (1-65535).
/// Applies to the first-boot default; explicit CLI flags keep precedence.
pub fn web_access_env_port() -> Option<u16> {
    std::env::var("ASTMORA_WEB_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|p| *p > 0)
}

fn validate_access_token(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.chars().count() > MAX_ACCESS_TOKEN_LEN {
        return Err(format!(
            "访问口令长度不能超过 {MAX_ACCESS_TOKEN_LEN} 个字符"
        ));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || matches!(c, ';' | ',' | '"' | '\\'))
    {
        return Err("访问口令不能包含控制字符、空白字符或 ; , \" \\ 等字符".into());
    }
    Ok(trimmed.to_owned())
}

fn locate_disk_dist(workspace_root: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(explicit) = std::env::var("ASTMORA_WEB_DIST_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            candidates.push(PathBuf::from(trimmed));
        }
    }
    candidates.push(workspace_root.join("clients/app/dist"));
    candidates.push(workspace_root.join("astmora-app/clients/app/dist"));
    candidates.push(workspace_root.join("projects/astmora/astmora-app/clients/app/dist"));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("web-dist"));
            candidates.push(dir.join("dist"));
        }
    }
    candidates
        .into_iter()
        .find(|p| p.join("index.html").is_file())
}

fn build_view(
    inner: &WebAccessInner,
    include_token: bool,
    active_sessions_count: usize,
) -> ServerWebAccessView {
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
    ServerWebAccessView {
        enabled: inner.config.enabled && running,
        running,
        port: effective_port,
        allow_lan: inner.config.allow_lan,
        require_token: inner.config.require_token,
        access_token: if include_token {
            inner.config.access_token.clone()
        } else {
            String::new()
        },
        session_ttl_secs: inner.config.session_ttl_secs,
        active_sessions_count,
        bind_address,
        urls,
        embedded_assets_count: EMBEDDED_WEB_DIST.len(),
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
        || lower.starts_with("astmora")
        || lower.starts_with("wg")
        || lower.starts_with("utun")
        || lower.starts_with("tailscale")
        || lower.starts_with("tun")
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

#[derive(Clone)]
struct WebGatewayState {
    api_router: Router,
    disk_fallback: Option<PathBuf>,
    require_token: bool,
    access_token: String,
    session_ttl_secs: u64,
    sessions: Arc<std::sync::Mutex<WebSessionStore>>,
    unlock_failures: Arc<std::sync::Mutex<HashMap<IpAddr, Vec<std::time::Instant>>>>,
}

fn check_and_record_unlock_failure(
    failures: &std::sync::Mutex<HashMap<IpAddr, Vec<std::time::Instant>>>,
    ip: IpAddr,
    now: std::time::Instant,
    window: Duration,
    max: usize,
) -> bool {
    let mut guard = failures.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.contains_key(&ip) && guard.len() >= UNLOCK_RATE_LIMIT_MAX_TRACKED_IPS {
        guard.retain(|_, list| {
            list.retain(|ts| now.saturating_duration_since(*ts) < window);
            !list.is_empty()
        });
        while guard.len() >= UNLOCK_RATE_LIMIT_MAX_TRACKED_IPS {
            let oldest = guard
                .iter()
                .min_by_key(|(_, list)| list.last().copied().unwrap_or(now))
                .map(|(k, _)| *k);
            let Some(evict) = oldest else {
                break;
            };
            guard.remove(&evict);
        }
    }
    let entry = guard.entry(ip).or_default();
    entry.retain(|ts| now.saturating_duration_since(*ts) < window);
    if entry.len() >= max {
        return false;
    }
    entry.push(now);
    true
}

fn clear_unlock_failures_for_ip(
    failures: &std::sync::Mutex<HashMap<IpAddr, Vec<std::time::Instant>>>,
    ip: IpAddr,
) {
    failures.lock().unwrap_or_else(|e| e.into_inner()).remove(&ip);
}

fn apply_no_store_security_headers(resp: &mut Response) {
    let headers = resp.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
}

fn normalize_request_path(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 1);
    let mut prev_slash = false;
    for ch in raw.chars() {
        if ch == '/' {
            if !prev_slash {
                out.push('/');
            }
            prev_slash = true;
        } else {
            out.push(ch);
            prev_slash = false;
        }
    }
    if !out.starts_with('/') {
        out.insert(0, '/');
    }
    while out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    if out.is_empty() {
        "/".to_owned()
    } else {
        out
    }
}

fn path_has_traversal_or_control(raw: &str) -> bool {
    if raw.chars().any(|c| c.is_control()) || raw.contains('\\') {
        return true;
    }
    let lower = raw.to_ascii_lowercase();
    if lower.contains("%2f") || lower.contains("%5c") || lower.contains("%2e%2e") {
        return true;
    }
    raw.split('/').any(|seg| seg == "..")
}

fn is_forbidden_web_control_route(raw_path: &str, method: &Method) -> bool {
    let norm = normalize_request_path(raw_path);
    if (norm == "/api/web-access" || norm.starts_with("/api/web-access/")) && *method != Method::GET
    {
        return true;
    }
    if norm == "/api/pair/create" || norm.starts_with("/api/pair/create/") {
        return true;
    }
    if norm == "/api/pair/devices" || norm.starts_with("/api/pair/devices/") {
        return true;
    }
    if norm == "/api/daemon/auth" || norm.starts_with("/api/daemon/auth/") {
        return true;
    }
    if norm == "/api/compute-share" || norm.starts_with("/api/compute-share/") {
        return true;
    }
    if norm == "/api/control/invites"
        || norm.starts_with("/api/control/invites/")
        || norm == "/api/control/connect-code"
        || norm.starts_with("/api/control/connect-code/")
        || norm == "/api/control/sessions"
        || norm.starts_with("/api/control/sessions/")
        || norm == "/api/control/events"
    {
        return true;
    }
    if norm.starts_with("/api/control/devices/")
        && (norm.ends_with("/rdp-tunnel")
            || norm.ends_with("/invoke")
            || norm.ends_with("/screen/stream")
            || *method != Method::GET)
    {
        return true;
    }
    if norm == "/api/preview/proxy" || norm.starts_with("/api/preview/proxy/") {
        return true;
    }
    if norm == "/api/config/export" || norm.starts_with("/api/config/export/") {
        return true;
    }
    if norm == "/api/security/policy" || norm.starts_with("/api/security/policy/") {
        return true;
    }
    if norm.starts_with("/api/security/approvals/") && norm.ends_with("/resolve") {
        return true;
    }
    if norm.starts_with("/api/credentials/") && norm.ends_with("/reveal") {
        return true;
    }
    if norm == "/api/system/updates/apply"
        || norm.starts_with("/api/system/updates/apply/")
        || norm == "/api/system/updates/rollback"
        || norm.starts_with("/api/system/updates/rollback/")
        || (norm == "/api/system/updates/channel" && method == &Method::POST)
    {
        return true;
    }
    if norm == "/api/terminal" || norm.starts_with("/api/terminal/") {
        return true;
    }
    (norm == "/api/mesh" || norm.starts_with("/api/mesh/")) && norm != "/api/mesh/status"
}

fn is_local_or_private_v4(v4: Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        // Astmora Mesh overlay (`10.123.45.0/24`) and legacy Mesh range (`100.88.0.0/16`);
        // intentionally excludes broad ISP CGNAT `100.64.0.0/10`.
        || (a == 10 && b == 123 && c == 45)
        || (a == 100 && b == 88)
}

fn is_local_or_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_local_or_private_v4(v4),
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || (seg0 & 0xfe00) == 0xfc00 // fc00::/7 ULA
                || (seg0 & 0xffc0) == 0xfe80 // fe80::/10 link-local
                || v6.to_ipv4_mapped().is_some_and(is_local_or_private_v4)
        }
    }
}

fn parse_host_and_port(raw: &str) -> Option<(String, Option<u16>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains('@') {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = if after.is_empty() {
            None
        } else {
            Some(after.strip_prefix(':')?.parse::<u16>().ok()?)
        };
        return Some((host.to_ascii_lowercase(), port));
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        if !host.contains(':') {
            let port = port_str.parse::<u16>().ok()?;
            return Some((host.to_ascii_lowercase(), Some(port)));
        }
    }
    Some((trimmed.to_ascii_lowercase(), None))
}

fn is_local_or_private_host(host: &str) -> bool {
    let lower = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".local")
        || lower.ends_with(".lan")
        || lower.ends_with(".internal")
        || lower.ends_with(".home.arpa")
    {
        return true;
    }
    lower.parse::<IpAddr>().is_ok_and(is_local_or_private_ip)
}

fn parse_http_url_scheme_host_port(raw: &str) -> Option<(bool, String, Option<u16>)> {
    let trimmed = raw.trim();
    let (is_https, rest) = if let Some(rest) = trimmed.strip_prefix("http://") {
        (false, rest)
    } else if let Some(rest) = trimmed.strip_prefix("https://") {
        (true, rest)
    } else {
        return None;
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let (host, port) = parse_host_and_port(authority)?;
    Some((is_https, host, port))
}

fn url_matches_request_host(
    url_str: &str,
    req_host: &str,
    req_port: Option<u16>,
) -> bool {
    let Some((is_https, url_host, url_port)) = parse_http_url_scheme_host_port(url_str) else {
        return false;
    };
    if url_host.trim_end_matches('.') != req_host.trim_end_matches('.') {
        return false;
    }
    let default_port = if is_https { 443 } else { 80 };
    match req_port {
        Some(rp) => url_port.unwrap_or(default_port) == rp,
        None => url_port.is_none() || url_port == Some(default_port),
    }
}

fn is_websocket_upgrade_headers(headers: &HeaderMap) -> bool {
    headers.contains_key("sec-websocket-key")
        || headers
            .get(header::UPGRADE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

/// Allow control routes over the Web Access port for trusted, same-origin browser sessions:
/// - Always rejects `MeshPeerContext` (guest/compute peers), missing `ConnectInfo`, missing `Host`,
///   and any cross-site CSRF indicator (`Sec-Fetch-Site`, mismatched `Origin` or `Referer`).
/// - When `require_token` is enabled, requires a valid Web Access token (cookie/header/Bearer).
/// - When `require_token` is disabled, requires BOTH peer IP and `Host` to be local loopback or
///   private LAN/Astmora Mesh (`127.0.0.0/8`, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`,
///   `10.123.45.0/24`, `100.88.0.0/16`, `fc00::/7`, `fe80::/10`, `localhost`, `.local`/`.lan`/`.internal`),
///   and for non-GET/HEAD or WebSocket upgrade requests from non-loopback IPs requires a validated
///   same-origin `Origin` or `Referer` header, blocking unauthenticated scripts, CGNAT strangers,
///   public-internet exposure, and DNS rebinding.
fn is_trusted_web_control_allowed(state: &WebGatewayState, req: &Request) -> bool {
    if req.extensions().get::<crate::mesh::MeshPeerContext>().is_some() {
        return false;
    }
    let Some(axum::extract::ConnectInfo(addr)) =
        req.extensions().get::<axum::extract::ConnectInfo<SocketAddr>>()
    else {
        return false;
    };
    let Some((req_host, req_port)) = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_host_and_port)
    else {
        return false;
    };
    if let Some(sfs) = req
        .headers()
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_ascii_lowercase())
    {
        if sfs != "same-origin" && sfs != "none" {
            return false;
        }
    }
    let mut has_same_origin_header = false;
    if let Some(origin_raw) = req.headers().get(header::ORIGIN) {
        let Ok(origin_str) = origin_raw.to_str() else {
            return false;
        };
        if !url_matches_request_host(origin_str, &req_host, req_port) {
            return false;
        }
        has_same_origin_header = true;
    }
    if let Some(ref_raw) = req.headers().get(header::REFERER) {
        let Ok(ref_str) = ref_raw.to_str() else {
            return false;
        };
        if !url_matches_request_host(ref_str, &req_host, req_port) {
            return false;
        }
        has_same_origin_header = true;
    }
    if state.require_token && !state.access_token.is_empty() {
        return is_authorized(state, req.headers());
    }
    if !addr.ip().is_loopback()
        && (!matches!(*req.method(), Method::GET | Method::HEAD)
            || is_websocket_upgrade_headers(req.headers()))
        && !has_same_origin_header
    {
        return false;
    }
    is_local_or_private_ip(addr.ip()) && is_local_or_private_host(&req_host)
}

fn lookup_embedded_asset(rel: &str) -> Option<&'static [u8]> {
    EMBEDDED_WEB_DIST
        .binary_search_by_key(&rel, |(k, _)| *k)
        .ok()
        .map(|idx| EMBEDDED_WEB_DIST[idx].1)
        .or_else(|| {
            EMBEDDED_WEB_DIST
                .iter()
                .find(|(k, _)| *k == rel)
                .map(|(_, bytes)| *bytes)
        })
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

fn read_web_asset(disk_fallback: Option<&Path>, raw_path: &str) -> Option<(Vec<u8>, String)> {
    let clean = sanitize_asset_path(raw_path)?;
    let mime = mime_guess::from_path(&clean)
        .first_or_octet_stream()
        .essence_str()
        .to_owned();
    if let Some(bytes) = lookup_embedded_asset(&clean) {
        return Some((bytes.to_vec(), mime));
    }
    if let Some(dir) = disk_fallback {
        if let Some(bytes) = read_disk_asset_bounded(dir, &clean, MAX_WEB_ASSET_BYTES) {
            return Some((bytes, mime));
        }
    }
    None
}

fn read_disk_asset_bounded(dir: &Path, clean: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let target = dir.join(clean);
    let meta = std::fs::symlink_metadata(&target).ok()?;
    if !meta.file_type().is_file() || meta.len() > max_bytes as u64 {
        return None;
    }
    let canon_dir = std::fs::canonicalize(dir).ok()?;
    let canon_target = std::fs::canonicalize(&target).ok()?;
    if !canon_target.starts_with(&canon_dir) {
        return None;
    }
    let file = std::fs::File::open(&canon_target).ok()?;
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > max_bytes {
        return None;
    }
    Some(bytes)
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

fn strip_query_params(uri: &Uri, targets: &[&str]) -> String {
    let path = uri.path();
    let raw_full = uri.to_string();
    let unsafe_path = path.chars().any(|c| c.is_control())
        || path.contains('\\')
        || path.starts_with("//")
        || raw_full.chars().any(|c| c.is_control())
        || raw_full.contains('\\')
        || raw_full.starts_with("//");
    let base = if unsafe_path {
        "/".to_owned()
    } else if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    let Some(query) = uri.query() else {
        return base;
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            !pair.is_empty() && !targets.iter().any(|t| pair.split('=').next() == Some(*t))
        })
        .collect();
    if kept.is_empty() {
        base
    } else {
        format!("{base}?{}", kept.join("&"))
    }
}

#[cfg(test)]
fn strip_query_param(uri: &Uri, target: &str) -> String {
    strip_query_params(uri, &[target])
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

fn token_cookie_header_with_ttl(token: &str, ttl_secs: u64) -> String {
    if ttl_secs > 0 {
        format!(
            "{TOKEN_COOKIE_NAME}={token}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax",
            ttl_secs.min(MAX_SESSION_TTL_SECS)
        )
    } else {
        format!("{TOKEN_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax")
    }
}

fn open_session_cookie_header(secret: &str) -> String {
    format!("{OPEN_SESSION_COOKIE_NAME}={secret}; Path=/; HttpOnly; SameSite=Lax")
}

fn extract_client_ip_addr(req: &Request) -> IpAddr {
    req.extensions()
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

fn is_loopback_request_peer(req: &Request) -> bool {
    req.extensions()
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip().is_loopback())
        .unwrap_or(false)
}

fn extract_user_agent(headers: &HeaderMap) -> String {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned()
}

fn is_authorized(state: &WebGatewayState, headers: &HeaderMap) -> bool {
    is_authorized_with_ip(state, headers, None)
}

fn is_authorized_with_ip(
    state: &WebGatewayState,
    headers: &HeaderMap,
    client_ip: Option<&str>,
) -> bool {
    if !state.require_token || state.access_token.is_empty() {
        return true;
    }
    if let Some(cookie) = extract_cookie(headers, TOKEN_COOKIE_NAME) {
        if cookie.starts_with(SESSION_SECRET_PREFIX) {
            let check = state
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .check_and_touch(cookie, client_ip, Some("token"));
            if check == SessionCheck::Valid {
                return true;
            }
        } else if constant_time_eq(cookie, &state.access_token) {
            return true;
        }
    }
    if let Some(tok) = headers.get(TOKEN_HEADER_NAME).and_then(|v| v.to_str().ok()) {
        if constant_time_eq(tok.trim(), &state.access_token) {
            return true;
        }
    }
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some((scheme, rest)) = auth.trim().split_once(|c: char| c.is_ascii_whitespace()) {
            if scheme.eq_ignore_ascii_case("bearer")
                && constant_time_eq(rest.trim(), &state.access_token)
            {
                return true;
            }
        }
    }
    false
}

fn is_backend_route(raw_path: &str) -> bool {
    let norm = normalize_request_path(raw_path);
    norm == "/ws"
        || norm == "/health"
        || norm == "/install"
        || norm == "/install.sh"
        || norm == "/install.ps1"
        || norm == "/api"
        || norm.starts_with("/api/")
        || norm.starts_with("/install/")
        || norm == "/dav"
        || norm.starts_with("/dav/")
        || norm.starts_with("/s/")
}

fn is_public_self_authed_route(raw_path: &str) -> bool {
    if path_has_traversal_or_control(raw_path) {
        return false;
    }
    let norm = normalize_request_path(raw_path);
    norm == "/dav"
        || norm.starts_with("/dav/")
        || norm.starts_with("/s/")
        || norm.starts_with("/api/public/shares/")
        || norm.starts_with("/api/triggers/hook/")
}

async fn handle_unlock(State(state): State<WebGatewayState>, req: Request) -> Response {
    let is_json = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("application/json"));
    let client_ip_addr = extract_client_ip_addr(&req);
    let client_ip = client_ip_addr.to_string();
    let user_agent = extract_user_agent(req.headers());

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

    if !check_and_record_unlock_failure(
        &state.unlock_failures,
        client_ip_addr,
        std::time::Instant::now(),
        UNLOCK_RATE_LIMIT_WINDOW,
        UNLOCK_RATE_LIMIT_MAX_FAILURES,
    ) {
        let mut resp = if is_json {
            (
                StatusCode::TOO_MANY_REQUESTS,
                axum::Json(serde_json::json!({ "error": "too_many_unlock_attempts" })),
            )
                .into_response()
        } else {
            (
                StatusCode::TOO_MANY_REQUESTS,
                Html(render_unlock_page(Some("尝试次数过多，请稍后再试。"))),
            )
                .into_response()
        };
        resp.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
        apply_no_store_security_headers(&mut resp);
        return resp;
    }

    if !state.require_token
        || state.access_token.is_empty()
        || constant_time_eq(submitted.trim(), &state.access_token)
    {
        clear_unlock_failures_for_ip(&state.unlock_failures, client_ip_addr);
        let session = state
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .issue(
                client_ip,
                user_agent,
                "token",
                state.session_ttl_secs,
                false,
            );
        let mut resp = if is_json {
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({
                    "ok": true,
                    "session_id": session.id,
                    "expires_at": session.expires_at,
                })),
            )
                .into_response()
        } else {
            Redirect::to("/").into_response()
        };
        if let Ok(val) = HeaderValue::from_str(&token_cookie_header_with_ttl(
            &session.secret,
            state.session_ttl_secs,
        )) {
            resp.headers_mut().insert(header::SET_COOKIE, val);
        }
        apply_no_store_security_headers(&mut resp);
        return resp;
    }

    let mut resp = if is_json {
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
    };
    apply_no_store_security_headers(&mut resp);
    resp
}

async fn handle_lock(State(state): State<WebGatewayState>, req: Request) -> Response {
    if let Some(tok) = extract_cookie(req.headers(), TOKEN_COOKIE_NAME) {
        if tok.starts_with(SESSION_SECRET_PREFIX) {
            state
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .revoke_by_secret(tok);
        }
    }
    if let Some(sid) = extract_cookie(req.headers(), OPEN_SESSION_COOKIE_NAME) {
        if sid.starts_with(SESSION_SECRET_PREFIX) {
            state
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .revoke_by_secret(sid);
        }
    }
    let mut resp = Redirect::to("/").into_response();
    resp.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_static("astmora_web_token=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"),
    );
    resp.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_static("astmora_web_sid=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"),
    );
    apply_no_store_security_headers(&mut resp);
    resp
}

async fn handle_web_request(State(state): State<WebGatewayState>, mut req: Request) -> Response {
    let path = req.uri().path().to_owned();
    let client_ip_addr = extract_client_ip_addr(&req);
    let client_ip = client_ip_addr.to_string();
    let user_agent = extract_user_agent(req.headers());
    let is_loopback_peer = is_loopback_request_peer(&req);
    let is_desktop_handshake = is_loopback_peer
        && extract_query_param(req.uri().query(), "desktop").as_deref() == Some("1");

    // Allow local/LAN/VPN same-origin browser sessions (or token-authenticated remote sessions)
    // on the Web Access port to manage device pairing, compute share, and Web/daemon control
    // routes, while blocking cross-site CSRF, DNS rebinding, and unauthenticated public callers.
    let trusted_web_control = is_trusted_web_control_allowed(&state, &req);
    if is_forbidden_web_control_route(&path, req.method()) && !trusted_web_control {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(serde_json::json!({
                "error": "此操作仅允许本机/内网同源访问，或在开启 Web 访问口令验证后执行"
            })),
        )
            .into_response();
    }

    let mut set_open_cookie: Option<String> = None;

    if state.require_token && !state.access_token.is_empty() && !is_public_self_authed_route(&path)
    {
        if req.method() == Method::GET && !is_backend_route(&path) {
            if let Some(qtok) = extract_query_param(req.uri().query(), "token") {
                if constant_time_eq(qtok.trim(), &state.access_token) {
                    let clean_dest = strip_query_params(req.uri(), &["token", "desktop"]);
                    let session = state
                        .sessions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .issue(
                            client_ip,
                            user_agent,
                            "token",
                            state.session_ttl_secs,
                            is_desktop_handshake,
                        );
                    let mut resp = Redirect::to(&clean_dest).into_response();
                    if let Ok(val) = HeaderValue::from_str(&token_cookie_header_with_ttl(
                        &session.secret,
                        state.session_ttl_secs,
                    )) {
                        resp.headers_mut().insert(header::SET_COOKIE, val);
                    }
                    clear_unlock_failures_for_ip(&state.unlock_failures, client_ip_addr);
                    apply_no_store_security_headers(&mut resp);
                    return resp;
                }
            }
        }
        if !is_authorized_with_ip(&state, req.headers(), Some(&client_ip)) {
            let mut resp = if is_backend_route(&path) {
                (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(serde_json::json!({ "error": "web_access_token_required" })),
                )
                    .into_response()
            } else {
                (StatusCode::UNAUTHORIZED, Html(render_unlock_page(None))).into_response()
            };
            if extract_cookie(req.headers(), TOKEN_COOKIE_NAME).is_some() {
                resp.headers_mut().insert(
                    header::SET_COOKIE,
                    HeaderValue::from_static(
                        "astmora_web_token=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax",
                    ),
                );
            }
            apply_no_store_security_headers(&mut resp);
            return resp;
        }
    } else if !is_public_self_authed_route(&path) {
        // No-password mode: track each browser with a lightweight session cookie so the desktop
        // console can see all connected browsers and kick any specific device immediately.
        if req.method() == Method::GET && !is_backend_route(&path) && is_desktop_handshake {
            let clean_dest = strip_query_params(req.uri(), &["desktop"]);
            let session = state
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .issue(client_ip, user_agent, "open", 0, true);
            let mut resp = Redirect::to(&clean_dest).into_response();
            if let Ok(val) = HeaderValue::from_str(&open_session_cookie_header(&session.secret)) {
                resp.headers_mut().insert(header::SET_COOKIE, val);
            }
            apply_no_store_security_headers(&mut resp);
            return resp;
        }

        let sid_check = extract_cookie(req.headers(), OPEN_SESSION_COOKIE_NAME).map(|sid| {
            state
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .check_and_touch(sid, Some(&client_ip), Some("open"))
        });
        if sid_check == Some(SessionCheck::Revoked) {
            let mut resp = if is_backend_route(&path) {
                (
                    StatusCode::FORBIDDEN,
                    axum::Json(serde_json::json!({ "error": "web_session_revoked" })),
                )
                    .into_response()
            } else {
                (StatusCode::FORBIDDEN, Html(render_revoked_page())).into_response()
            };
            apply_no_store_security_headers(&mut resp);
            return resp;
        }
        let is_subresource = path.starts_with("/assets/")
            || path == "/favicon.svg"
            || path == "/favicon.ico"
            || path == "/manifest.webmanifest";
        if sid_check != Some(SessionCheck::Valid)
            && !is_subresource
            && !is_backend_route(&path)
            && req.method() == Method::GET
        {
            let session = state
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .issue(client_ip, user_agent, "open", 0, false);
            set_open_cookie = Some(open_session_cookie_header(&session.secret));
        }
    }

    if is_backend_route(&path) {
        // Requests entering via an explicitly enabled Web Access listener have already
        // cleared the Web Access gate; strip ConnectInfo so daemon remote-device-token auth
        // does not reject browser sessions on the Web Access port.
        req.extensions_mut()
            .remove::<axum::extract::ConnectInfo<SocketAddr>>();
        // Stripping ConnectInfo would make the forwarded request indistinguishable from an
        // in-process call, so loopback-only endpoints would accept a browser session. Always mark
        // forwarded requests (`is_true_local_request` stays strictly false), and only attach
        // `TrustedWebAccessControl` when `is_trusted_web_control_allowed` verified the session
        // (checked by `is_local_or_trusted_web_request` on Web-compatible management endpoints).
        req.extensions_mut()
            .insert(crate::mesh::ForwardedWebAccessRequest);
        if trusted_web_control {
            req.extensions_mut()
                .insert(crate::mesh::TrustedWebAccessControl);
        }
        let mut resp = match state.api_router.clone().oneshot(req).await {
            Ok(resp) => resp,
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
        if let Some(cookie) = set_open_cookie {
            if let Ok(val) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().append(header::SET_COOKIE, val);
            }
        }
        return resp;
    }

    let mut resp = serve_spa_asset(state.disk_fallback.as_deref(), req.method(), &path);
    if let Some(cookie) = set_open_cookie {
        if let Ok(val) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().append(header::SET_COOKIE, val);
        }
    }
    resp
}

fn serve_spa_asset(disk_fallback: Option<&Path>, method: &Method, path: &str) -> Response {
    if !matches!(*method, Method::GET | Method::HEAD) {
        return (StatusCode::METHOD_NOT_ALLOWED, "method not allowed").into_response();
    }

    let trimmed = path.trim_start_matches('/');
    let requested = if trimmed.is_empty() {
        "index.html"
    } else {
        trimmed
    };

    if let Some((bytes, mime)) = read_web_asset(disk_fallback, requested) {
        let cache = if requested.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        return build_asset_response(method, bytes, &mime, cache);
    }

    let looks_like_static_file = requested
        .rsplit('/')
        .next()
        .is_some_and(|seg| seg.contains('.'))
        && !requested.ends_with(".html");
    if looks_like_static_file {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }

    if let Some((bytes, mime)) = read_web_asset(disk_fallback, "index.html") {
        return build_asset_response(method, bytes, &mime, "no-cache");
    }

    (
        StatusCode::SERVICE_UNAVAILABLE,
        "Astmora Web 前端资源未内嵌，请先构建 clients/app/dist 后重新编译。",
    )
        .into_response()
}

fn build_asset_response(
    method: &Method,
    bytes: Vec<u8>,
    mime: &str,
    cache_control: &str,
) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, cache_control)
        .header("x-content-type-options", "nosniff")
        .header("referrer-policy", "no-referrer");
    if *method == Method::HEAD {
        builder = builder.header(header::CONTENT_LENGTH, bytes.len());
        builder
            .body(Body::empty())
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    } else {
        builder
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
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
    <p>服务端已启用访问口令保护，请输入口令后继续。</p>
    {err_html}
    <input type="password" name="token" placeholder="输入访问口令" autocomplete="current-password" autofocus required />
    <button type="submit">进入工作台</button>
  </form>
</body>
</html>"#
    )
}

fn render_revoked_page() -> String {
    r#"<!doctype html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Astmora · 会话已下线</title>
  <style>
    :root { color-scheme: dark light; }
    body { margin: 0; min-height: 100vh; display: grid; place-items: center; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; background: #0f1115; color: #e6e8ec; padding: 24px; }
    .card { width: 100%; max-width: 380px; background: #171a21; border: 1px solid #272c36; border-radius: 14px; padding: 24px; box-shadow: 0 18px 50px rgba(0,0,0,.35); }
    h1 { margin: 0 0 8px; font-size: 18px; font-weight: 600; }
    p { margin: 0; font-size: 13px; color: #9aa3b2; line-height: 1.6; }
  </style>
</head>
<body>
  <div class="card">
    <h1>此浏览器会话已被主机端下线</h1>
    <p>宿主机器已终止当前浏览器的访问会话。如需继续使用，请在宿主机器桌面端确认 Web 访问配置或重新获取访问链接。</p>
  </div>
</body>
</html>"#
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state(token: &str, require_token: bool) -> WebGatewayState {
        WebGatewayState {
            api_router: Router::new(),
            disk_fallback: None,
            require_token,
            access_token: token.to_owned(),
            session_ttl_secs: 0,
            sessions: Arc::new(std::sync::Mutex::new(WebSessionStore::new(None))),
            unlock_failures: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    static ENV_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn web_access_env_disabled_matches_kill_switch_values() {
        // One flat lock scope (no nested with_env_vars — the lock is not reentrant).
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var("ASTMORA_WEB_ACCESS").ok();
        let restore = |v: Option<String>| match v {
            Some(x) => std::env::set_var("ASTMORA_WEB_ACCESS", x),
            None => std::env::remove_var("ASTMORA_WEB_ACCESS"),
        };

        std::env::remove_var("ASTMORA_WEB_ACCESS");
        assert!(!web_access_env_disabled());
        for off in ["0", "false", "no", "off", " 0 ", "FALSE"] {
            std::env::set_var("ASTMORA_WEB_ACCESS", off);
            assert!(web_access_env_disabled(), "{off:?} must disable");
        }
        for on in ["1", "true", "yes", "on", ""] {
            std::env::set_var("ASTMORA_WEB_ACCESS", on);
            assert!(!web_access_env_disabled(), "{on:?} must not disable");
        }
        restore(saved);
    }

    #[test]
    fn web_access_env_port_accepts_valid_ports_only() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var("ASTMORA_WEB_PORT").ok();
        let restore = |v: Option<String>| match v {
            Some(x) => std::env::set_var("ASTMORA_WEB_PORT", x),
            None => std::env::remove_var("ASTMORA_WEB_PORT"),
        };

        std::env::remove_var("ASTMORA_WEB_PORT");
        assert_eq!(web_access_env_port(), None);
        for (raw, expect) in [
            ("3000", Some(3000u16)),
            ("8123", Some(8123u16)),
            (" 3000 ", Some(3000u16)),
            ("0", None),
            ("70000", None),
            ("abc", None),
        ] {
            std::env::set_var("ASTMORA_WEB_PORT", raw);
            assert_eq!(web_access_env_port(), expect, "{raw:?} mismatch");
        }
        restore(saved);
    }

    fn uri(raw: &str) -> Uri {
        raw.parse::<Uri>().expect("valid uri")
    }

    fn unlock_request(token: &str) -> Request {
        Request::builder()
            .method(Method::POST)
            .uri(UNLOCK_PATH)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::json!({ "token": token }).to_string(),
            ))
            .expect("request")
    }

    fn header_str(resp: &Response, name: &str) -> Option<String> {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    }

    #[test]
    fn strip_query_param_blocks_protocol_relative_redirects() {
        for raw in [
            "//evil.com/?token=abc",
            "///evil.com/x?token=abc",
            "/\\evil.com/?token=abc",
        ] {
            assert_eq!(
                strip_query_param(&uri(raw), "token"),
                "/",
                "must fall back to / for {raw}"
            );
        }
    }

    #[test]
    fn strip_query_param_keeps_safe_path_and_other_params() {
        assert_eq!(
            strip_query_param(&uri("/chat?token=abc&tab=1"), "token"),
            "/chat?tab=1"
        );
        assert_eq!(strip_query_param(&uri("/chat?token=abc"), "token"), "/chat");
        assert_eq!(strip_query_param(&uri("/chat"), "token"), "/chat");
    }

    #[test]
    fn forbidden_web_control_routes_are_blocked() {
        assert!(is_forbidden_web_control_route(
            "/api/pair/create/",
            &Method::POST
        ));
        assert!(is_forbidden_web_control_route(
            "//api/pair/create",
            &Method::POST
        ));
        assert!(is_forbidden_web_control_route(
            "/api/web-access/",
            &Method::PUT
        ));
        assert!(is_forbidden_web_control_route(
            "//api/daemon/auth",
            &Method::POST
        ));
        assert!(is_forbidden_web_control_route(
            "/api/mesh//hub/login",
            &Method::POST
        ));
        assert!(is_forbidden_web_control_route(
            "/api/pair/devices",
            &Method::GET
        ));
        assert!(is_forbidden_web_control_route("/api/mesh", &Method::GET));
    }

    #[test]
    fn allowed_web_control_routes_pass_through() {
        assert!(!is_forbidden_web_control_route(
            "/api/web-access",
            &Method::GET
        ));
        assert!(!is_forbidden_web_control_route(
            "/api/mesh/status",
            &Method::GET
        ));
        assert!(!is_forbidden_web_control_route("/api/llm", &Method::POST));
        assert!(!is_forbidden_web_control_route("/chat", &Method::GET));
    }

    #[test]
    fn public_self_authed_routes_allow_expected_paths() {
        assert!(is_public_self_authed_route("/dav/a"));
        assert!(is_public_self_authed_route("/dav"));
        assert!(is_public_self_authed_route("/s/tok"));
        assert!(is_public_self_authed_route("/api/public/shares/x"));
        assert!(is_public_self_authed_route("/api/triggers/hook/demo"));
        assert!(!is_public_self_authed_route("/api/triggers"));
        assert!(!is_public_self_authed_route("/api/agent"));
    }

    #[test]
    fn public_self_authed_routes_reject_traversal() {
        assert!(!is_public_self_authed_route(
            "/api/public/shares/../../agent"
        ));
        assert!(!is_public_self_authed_route(
            "/api/triggers/hook/../../agent"
        ));
        assert!(!is_public_self_authed_route("//dav/.."));
        assert!(!is_public_self_authed_route("/s/a%2f.."));
        assert!(!is_public_self_authed_route("/s/a%2E%2E"));
        assert!(!is_public_self_authed_route("/dav/a\\b"));
    }

    #[test]
    fn backend_route_detection_normalizes_duplicate_slashes() {
        assert!(is_backend_route("//api/agent/list"));
        assert!(is_backend_route("/api//agent"));
        assert!(is_backend_route("/ws"));
        assert!(!is_backend_route("/chat"));
    }

    #[test]
    fn read_web_asset_reads_regular_file_inside_dist() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("assets")).expect("mkdir");
        std::fs::write(dir.path().join("assets/app.js"), "console.log(1);").expect("write");
        let (bytes, mime) =
            read_web_asset(Some(dir.path()), "assets/app.js").expect("asset must be served");
        assert_eq!(bytes, b"console.log(1);");
        assert!(mime.contains("javascript"));
    }

    #[cfg(unix)]
    #[test]
    fn read_disk_asset_bounded_rejects_symlink_escape() {
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("secret.txt"), "TOP-SECRET").expect("write");
        let dir = tempfile::tempdir().expect("dist");
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            dir.path().join("link.txt"),
        )
        .expect("symlink");
        assert!(read_disk_asset_bounded(dir.path(), "link.txt", MAX_WEB_ASSET_BYTES).is_none());
        assert!(read_web_asset(Some(dir.path()), "link.txt").is_none());
    }

    #[test]
    fn read_disk_asset_bounded_rejects_oversized_and_missing_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("big.bin"), vec![0u8; 4096]).expect("write");
        assert!(read_disk_asset_bounded(dir.path(), "big.bin", 1024).is_none());
        assert!(read_disk_asset_bounded(dir.path(), "big.bin", 4096).is_some());
        assert!(read_disk_asset_bounded(dir.path(), "missing.bin", 4096).is_none());
    }

    #[test]
    fn validate_access_token_rejects_injection_and_overlong() {
        for bad in [
            "abc;def", "abc,def", "abc\"def", "abc\\def", "abc\ndef", "abc def", "abc\tdef",
        ] {
            assert!(validate_access_token(bad).is_err(), "must reject {bad:?}");
        }
        assert!(validate_access_token(&"a".repeat(MAX_ACCESS_TOKEN_LEN + 1)).is_err());
    }

    #[test]
    fn validate_access_token_accepts_normal_and_empty() {
        assert_eq!(
            validate_access_token("  s3cr3t-token  ").unwrap(),
            "s3cr3t-token"
        );
        assert_eq!(validate_access_token("   ").unwrap(), "");
        let max = "b".repeat(MAX_ACCESS_TOKEN_LEN);
        assert_eq!(validate_access_token(&max).unwrap(), max);
    }

    #[test]
    fn generate_token_is_32_hex_and_unique() {
        let a = generate_token();
        let b = generate_token();
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert!(validate_access_token(&a).is_ok());
    }

    #[test]
    fn is_authorized_accepts_case_insensitive_bearer_and_alternatives() {
        let state = test_state("tok-123", true);

        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("BEARER tok-123"),
        );
        assert!(is_authorized(&state, &headers));

        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer   tok-123"),
        );
        assert!(is_authorized(&state, &headers));

        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("other=1; astmora_web_token=tok-123"),
        );
        assert!(is_authorized(&state, &headers));

        let mut headers = HeaderMap::new();
        headers.insert(TOKEN_HEADER_NAME, HeaderValue::from_static("tok-123"));
        assert!(is_authorized(&state, &headers));
    }

    #[test]
    fn is_authorized_rejects_wrong_token() {
        let state = test_state("tok-123", true);

        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer nope"),
        );
        assert!(!is_authorized(&state, &headers));

        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Basic tok-123"),
        );
        assert!(!is_authorized(&state, &headers));

        assert!(!is_authorized(&state, &HeaderMap::new()));
    }

    #[tokio::test]
    async fn handle_unlock_rate_limits_after_twenty_failures() {
        let state = test_state("correct-token", true);
        for _ in 0..UNLOCK_RATE_LIMIT_MAX_FAILURES {
            let resp = handle_unlock(State(state.clone()), unlock_request("wrong")).await;
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        }
        let resp = handle_unlock(State(state.clone()), unlock_request("wrong")).await;
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(header_str(&resp, "retry-after").as_deref(), Some("60"));
        assert_eq!(
            header_str(&resp, "cache-control").as_deref(),
            Some("no-store")
        );
    }

    #[tokio::test]
    async fn handle_unlock_success_clears_failures_and_sets_headers() {
        let state = test_state("correct-token", true);
        for _ in 0..3 {
            let resp = handle_unlock(State(state.clone()), unlock_request("wrong")).await;
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        }
        let resp = handle_unlock(State(state.clone()), unlock_request("correct-token")).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            header_str(&resp, "cache-control").as_deref(),
            Some("no-store")
        );
        assert_eq!(
            header_str(&resp, "referrer-policy").as_deref(),
            Some("no-referrer")
        );
        assert_eq!(
            header_str(&resp, "x-content-type-options").as_deref(),
            Some("nosniff")
        );
        assert!(state.unlock_failures.lock().unwrap().is_empty());
    }

    #[test]
    fn build_asset_response_sets_nosniff_and_referrer_policy() {
        let resp = build_asset_response(&Method::GET, b"hello".to_vec(), "text/plain", "no-cache");
        assert_eq!(
            header_str(&resp, "x-content-type-options").as_deref(),
            Some("nosniff")
        );
        assert_eq!(
            header_str(&resp, "referrer-policy").as_deref(),
            Some("no-referrer")
        );
    }

    #[tokio::test]
    async fn handle_web_request_blocks_open_redirect_and_control_routes() {
        let state = test_state("valid-token", true);
        let req = Request::builder()
            .method(Method::GET)
            .uri("//evil.com/?token=valid-token")
            .body(Body::empty())
            .expect("request");
        let resp = handle_web_request(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(header_str(&resp, "location").as_deref(), Some("/"));

        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/pair/create/")
            .body(Body::empty())
            .expect("request");
        let resp = handle_web_request(State(state), req).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn trusted_local_and_private_web_sessions_can_use_control_routes_while_csrf_rebinding_and_public_unauth_stay_blocked() {
        let mut state = test_state("", false);
        state.api_router = Router::new().route(
            "/api/mesh/pair/redeem",
            post(|| async { axum::Json(serde_json::json!({ "ok": true })) }),
        );

        // 1. Same-origin loopback browser (127.0.0.1:3000) -> allowed.
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/mesh/pair/redeem")
            .header(header::HOST, "127.0.0.1:3000")
            .header(header::ORIGIN, "http://127.0.0.1:3000")
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .expect("request");
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [127, 0, 0, 1],
                54321,
            ))));
        let resp = handle_web_request(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::OK);

        // 2. Same-origin private LAN/Mesh browser (10.123.45.14 -> 10.123.45.4:3000) -> allowed.
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/mesh/pair/redeem")
            .header(header::HOST, "10.123.45.4:3000")
            .header(header::ORIGIN, "http://10.123.45.4:3000")
            .header(header::REFERER, "http://10.123.45.4:3000/settings")
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .expect("request");
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [10, 123, 45, 14],
                54322,
            ))));
        let resp = handle_web_request(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::OK);

        // 3. Cross-site CSRF from evil.example hitting 10.123.45.4:3000 -> blocked.
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/mesh/pair/redeem")
            .header(header::HOST, "10.123.45.4:3000")
            .header(header::ORIGIN, "https://evil.example")
            .header("sec-fetch-site", "cross-site")
            .body(Body::empty())
            .expect("request");
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [10, 123, 45, 14],
                54323,
            ))));
        let resp = handle_web_request(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // 4. DNS rebinding (Host: evil.example:3000 on private/loopback IP without token) -> blocked.
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/mesh/pair/redeem")
            .header(header::HOST, "evil.example:3000")
            .header(header::ORIGIN, "http://evil.example:3000")
            .body(Body::empty())
            .expect("request");
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [127, 0, 0, 1],
                54324,
            ))));
        let resp = handle_web_request(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // 5. Public internet IP (203.0.113.5) hitting unauthenticated Web Access -> blocked.
        assert!(is_forbidden_web_control_route(
            "/api/compute-share/key",
            &Method::POST
        ));
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/mesh/pair/redeem")
            .header(header::HOST, "10.123.45.4:3000")
            .header(header::ORIGIN, "http://10.123.45.4:3000")
            .body(Body::empty())
            .expect("request");
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [203, 0, 113, 5],
                54325,
            ))));
        let resp = handle_web_request(State(state), req).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // 6. Public/remote browser WITH valid Web Access token + same-origin -> allowed; without token -> blocked.
        let mut authed_state = test_state("secret-token-123", true);
        authed_state.api_router = Router::new().route(
            "/api/mesh/pair/redeem",
            post(|| async { axum::Json(serde_json::json!({ "ok": true })) }),
        );
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/mesh/pair/redeem")
            .header(header::HOST, "astmora.example.com")
            .header(header::ORIGIN, "https://astmora.example.com")
            .header("sec-fetch-site", "same-origin")
            .header(TOKEN_HEADER_NAME, "secret-token-123")
            .body(Body::empty())
            .expect("request");
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [203, 0, 113, 5],
                54326,
            ))));
        let resp = handle_web_request(State(authed_state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::OK);

        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/mesh/pair/redeem")
            .header(header::HOST, "10.123.45.4:3000")
            .header(header::ORIGIN, "http://10.123.45.4:3000")
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .expect("request");
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [10, 123, 45, 14],
                54327,
            ))));
        let resp = handle_web_request(State(authed_state), req).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn per_browser_token_sessions_support_ttl_and_individual_revocation() {
        let mut state = test_state("master-pass", true);
        state.session_ttl_secs = 3600;
        state.api_router = Router::new().route("/api/ping", axum::routing::get(|| async { "pong" }));

        let make_unlock = |ip: [u8; 4], ua: &str| {
            let mut req = Request::builder()
                .method(Method::POST)
                .uri(UNLOCK_PATH)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::USER_AGENT, ua)
                .body(Body::from(r#"{"token":"master-pass"}"#))
                .unwrap();
            req.extensions_mut()
                .insert(axum::extract::ConnectInfo(SocketAddr::from((ip, 50000))));
            req
        };

        // Device A (Windows Chrome) and Device B (Android Chrome) both unlock.
        let resp_a = handle_unlock(
            State(state.clone()),
            make_unlock([192, 168, 31, 10], "Mozilla/5.0 (Windows NT 10.0) Chrome/130.0"),
        )
        .await;
        assert_eq!(resp_a.status(), StatusCode::OK);
        let cookie_a_hdr = header_str(&resp_a, "set-cookie").unwrap();
        assert!(cookie_a_hdr.contains("Max-Age=3600"));
        let cookie_a = cookie_a_hdr.split(';').next().unwrap().to_owned();
        assert!(cookie_a.starts_with("astmora_web_token=ws_"));

        let resp_b = handle_unlock(
            State(state.clone()),
            make_unlock([192, 168, 31, 20], "Mozilla/5.0 (Linux; Android 14) Chrome/130.0"),
        )
        .await;
        assert_eq!(resp_b.status(), StatusCode::OK);
        let cookie_b = header_str(&resp_b, "set-cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        assert_ne!(cookie_a, cookie_b);

        // Both appear in active session list with parsed device labels.
        let views = state.sessions.lock().unwrap().list_views();
        assert_eq!(views.len(), 2);
        let sess_a = views.iter().find(|s| s.ip == "192.168.31.10").unwrap();
        assert_eq!(sess_a.device_label, "Windows · Chrome");
        assert!(sess_a.expires_at.is_some());
        let sess_b = views.iter().find(|s| s.ip == "192.168.31.20").unwrap();
        assert_eq!(sess_b.device_label, "Android · Chrome");

        // Revoke ONLY Device A.
        assert!(state.sessions.lock().unwrap().revoke_by_id(&sess_a.id));

        // Device A is immediately kicked (401), Device B keeps working (200).
        let req_a = Request::builder()
            .method(Method::GET)
            .uri("/api/ping")
            .header(header::COOKIE, cookie_a)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            handle_web_request(State(state.clone()), req_a).await.status(),
            StatusCode::UNAUTHORIZED
        );

        let req_b = Request::builder()
            .method(Method::GET)
            .uri("/api/ping")
            .header(header::COOKIE, cookie_b)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            handle_web_request(State(state.clone()), req_b).await.status(),
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn open_mode_tracks_browsers_and_blocks_revoked_while_sparing_local_desktop() {
        let mut state = test_state("", false);
        state.api_router = Router::new().route("/api/ping", axum::routing::get(|| async { "pong" }));

        // Local desktop handshake (?desktop=1 on 127.0.0.1).
        let mut desk_req = Request::builder()
            .method(Method::GET)
            .uri("/?desktop=1")
            .header(header::USER_AGENT, "Mozilla/5.0 (X11; Linux x86_64) WebKit")
            .body(Body::empty())
            .unwrap();
        desk_req
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [127, 0, 0, 1],
                51111,
            ))));
        let desk_resp = handle_web_request(State(state.clone()), desk_req).await;
        assert_eq!(desk_resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(header_str(&desk_resp, "location").as_deref(), Some("/"));
        let desk_cookie = header_str(&desk_resp, "set-cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();

        // External browser opens /.
        let mut ext_req = Request::builder()
            .method(Method::GET)
            .uri("/")
            .header(header::USER_AGENT, "Mozilla/5.0 (Macintosh; Intel Mac OS X) Safari/605.1")
            .body(Body::empty())
            .unwrap();
        ext_req
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [192, 168, 31, 77],
                51112,
            ))));
        let ext_resp = handle_web_request(State(state.clone()), ext_req).await;
        let ext_cookie = header_str(&ext_resp, "set-cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        assert!(ext_cookie.starts_with("astmora_web_sid=ws_"));

        let views = state.sessions.lock().unwrap().list_views();
        assert_eq!(views.len(), 2);
        assert!(views.iter().any(|v| v.is_local_desktop));
        assert!(views.iter().any(|v| !v.is_local_desktop && v.ip == "192.168.31.77"));

        // Revoke all non-desktop sessions -> external browser is blocked with 403, desktop survives!
        assert_eq!(state.sessions.lock().unwrap().revoke_all(false), 1);

        let ext_api = Request::builder()
            .method(Method::GET)
            .uri("/api/ping")
            .header(header::COOKIE, ext_cookie)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            handle_web_request(State(state.clone()), ext_api).await.status(),
            StatusCode::FORBIDDEN
        );

        let desk_api = Request::builder()
            .method(Method::GET)
            .uri("/api/ping")
            .header(header::COOKIE, desk_cookie)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            handle_web_request(State(state), desk_api).await.status(),
            StatusCode::OK
        );
    }

    #[test]
    fn forbidden_web_control_routes_cover_preview_config_security_updates_and_device_control() {
        for (path, method) in [
            ("/api/preview/proxy/8000", Method::GET),
            ("/api/preview/proxy/5173/index.html", Method::POST),
            ("/api/terminal/ws", Method::GET),
            ("/api/config/export", Method::GET),
            ("/api/security/policy", Method::POST),
            ("/api/system/updates/apply", Method::POST),
            ("/api/system/updates/channel", Method::POST),
            ("/api/system/updates/rollback", Method::POST),
            ("/api/control/devices/node-1/rdp-tunnel", Method::POST),
            ("/api/control/devices/node-1/invoke", Method::POST),
            ("/api/control/devices/node-1/screen/stream", Method::GET),
        ] {
            assert!(
                is_forbidden_web_control_route(path, &method),
                "expected forbidden control route: {method} {path}"
            );
        }
        // Read-only device listing remains allowed.
        assert!(!is_forbidden_web_control_route(
            "/api/control/devices",
            &Method::GET
        ));
    }

    #[test]
    fn cgnat_strangers_rejected_while_astmora_mesh_subnet_allowed() {
        assert!(is_local_or_private_ip(IpAddr::V4(Ipv4Addr::new(
            10, 123, 45, 7
        ))));
        assert!(is_local_or_private_ip(IpAddr::V4(Ipv4Addr::new(
            100, 88, 1, 2
        ))));
        // Broad ISP CGNAT addresses outside legacy 100.88.0.0/16 must NOT be implicitly trusted.
        assert!(!is_local_or_private_ip(IpAddr::V4(Ipv4Addr::new(
            100, 64, 1, 2
        ))));
        assert!(!is_local_or_private_ip(IpAddr::V4(Ipv4Addr::new(
            100, 100, 5, 9
        ))));
        assert!(!is_local_or_private_ip(IpAddr::V4(Ipv4Addr::new(
            100, 127, 255, 1
        ))));
    }

    #[tokio::test]
    async fn non_loopback_headerless_post_and_ws_upgrade_rejected_without_token() {
        let mut state = test_state("", false);
        state.api_router = Router::new().route(
            "/api/mesh/pair/redeem",
            any(|| async { axum::Json(serde_json::json!({ "ok": true })) }),
        );

        // Headerless POST from LAN (simulating `curl` without Origin/Referer) -> 403.
        let mut req_post = Request::builder()
            .method(Method::POST)
            .uri("/api/mesh/pair/redeem")
            .header(header::HOST, "192.168.1.10:3000")
            .body(Body::empty())
            .unwrap();
        req_post
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [192, 168, 1, 20],
                54001,
            ))));
        assert_eq!(
            handle_web_request(State(state.clone()), req_post)
                .await
                .status(),
            StatusCode::FORBIDDEN
        );

        // Headerless WebSocket upgrade from LAN -> 403.
        let mut req_ws = Request::builder()
            .method(Method::GET)
            .uri("/api/terminal/ws")
            .header(header::HOST, "192.168.1.10:3000")
            .header(header::UPGRADE, "websocket")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
            .body(Body::empty())
            .unwrap();
        req_ws
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [192, 168, 1, 20],
                54002,
            ))));
        assert_eq!(
            handle_web_request(State(state), req_ws).await.status(),
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn unlock_rate_limit_is_isolated_per_client_ip() {
        let state = test_state("correct-token", true);
        let req_from = |ip: [u8; 4], token: &str| {
            let mut req = unlock_request(token);
            req.extensions_mut()
                .insert(axum::extract::ConnectInfo(SocketAddr::from((ip, 50000))));
            req
        };

        // Attacker IP A exhausts its failure quota.
        for _ in 0..UNLOCK_RATE_LIMIT_MAX_FAILURES {
            let resp = handle_unlock(State(state.clone()), req_from([203, 0, 113, 9], "bad")).await;
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        }
        let locked = handle_unlock(State(state.clone()), req_from([203, 0, 113, 9], "bad")).await;
        assert_eq!(locked.status(), StatusCode::TOO_MANY_REQUESTS);

        // Legitimate user IP B must NOT be locked out by IP A's brute force.
        let ok_b = handle_unlock(
            State(state.clone()),
            req_from([192, 168, 1, 5], "correct-token"),
        )
        .await;
        assert_eq!(ok_b.status(), StatusCode::OK);
    }

    #[test]
    fn ignored_virtual_ifaces_skip_overlay_tun_prefixes() {
        for iface in ["astmora0", "wg0", "utun3", "tailscale0", "tun0", "docker0"] {
            assert!(
                is_ignored_virtual_iface(iface),
                "expected overlay/virtual iface ignored: {iface}"
            );
        }
        for iface in ["eth0", "en0", "wlan0", "enp3s0"] {
            assert!(
                !is_ignored_virtual_iface(iface),
                "expected physical iface kept: {iface}"
            );
        }
    }

    #[tokio::test]
    async fn forwarded_trusted_web_session_passes_mesh_control_guard_but_keeps_strict_local_routes_blocked() {
        let mut state = test_state("", false);
        state.api_router = Router::new()
            .route(
                "/api/mesh/pair/redeem",
                post(|req: Request| async move {
                    if crate::mesh::is_local_or_trusted_web_request(req.extensions()) {
                        StatusCode::OK
                    } else {
                        StatusCode::FORBIDDEN
                    }
                }),
            )
            .route(
                "/api/mesh/network/status",
                axum::routing::get(|req: Request| async move {
                    if crate::mesh::is_true_local_request(req.extensions()) {
                        StatusCode::OK
                    } else {
                        StatusCode::FORBIDDEN
                    }
                }),
            )
            .route(
                "/api/compute-share",
                axum::routing::get(|req: Request| async move {
                    if crate::mesh::is_local_or_trusted_web_request(req.extensions()) {
                        StatusCode::OK
                    } else {
                        StatusCode::FORBIDDEN
                    }
                }),
            );

        // 1. Local loopback browser (127.0.0.1:3000) -> passes mesh/pair/redeem & compute-share,
        //    but strictly native-only `/api/mesh/network/status` stays 403.
        let mut redeem_local = Request::builder()
            .method(Method::POST)
            .uri("/api/mesh/pair/redeem")
            .header(header::HOST, "127.0.0.1:3000")
            .header(header::ORIGIN, "http://127.0.0.1:3000")
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .unwrap();
        redeem_local
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [127, 0, 0, 1],
                54401,
            ))));
        assert_eq!(
            handle_web_request(State(state.clone()), redeem_local)
                .await
                .status(),
            StatusCode::OK
        );

        let mut cs_lan = Request::builder()
            .method(Method::GET)
            .uri("/api/compute-share")
            .header(header::HOST, "192.168.1.10:3000")
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .unwrap();
        cs_lan
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [192, 168, 1, 20],
                54402,
            ))));
        assert_eq!(
            handle_web_request(State(state.clone()), cs_lan)
                .await
                .status(),
            StatusCode::OK
        );

        let mut net_local = Request::builder()
            .method(Method::GET)
            .uri("/api/mesh/network/status")
            .header(header::HOST, "127.0.0.1:3000")
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .unwrap();
        net_local
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [127, 0, 0, 1],
                54403,
            ))));
        assert_eq!(
            handle_web_request(State(state), net_local).await.status(),
            StatusCode::FORBIDDEN
        );

        // 2. Token-authenticated remote browser -> passes mesh/pair/redeem, stays blocked on strict local.
        let mut authed = test_state("secret-pass", true);
        authed.api_router = Router::new()
            .route(
                "/api/mesh/pair/redeem",
                post(|req: Request| async move {
                    if crate::mesh::is_local_or_trusted_web_request(req.extensions()) {
                        StatusCode::OK
                    } else {
                        StatusCode::FORBIDDEN
                    }
                }),
            )
            .route(
                "/api/mesh/network/status",
                axum::routing::get(|req: Request| async move {
                    if crate::mesh::is_true_local_request(req.extensions()) {
                        StatusCode::OK
                    } else {
                        StatusCode::FORBIDDEN
                    }
                }),
            );

        let mut redeem_remote = Request::builder()
            .method(Method::POST)
            .uri("/api/mesh/pair/redeem")
            .header(header::HOST, "astmora.example.com")
            .header(header::ORIGIN, "https://astmora.example.com")
            .header("sec-fetch-site", "same-origin")
            .header(TOKEN_HEADER_NAME, "secret-pass")
            .body(Body::empty())
            .unwrap();
        redeem_remote
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [203, 0, 113, 9],
                54404,
            ))));
        assert_eq!(
            handle_web_request(State(authed.clone()), redeem_remote)
                .await
                .status(),
            StatusCode::OK
        );

        let mut net_remote = Request::builder()
            .method(Method::GET)
            .uri("/api/mesh/network/status")
            .header(header::HOST, "astmora.example.com")
            .header("sec-fetch-site", "same-origin")
            .header(TOKEN_HEADER_NAME, "secret-pass")
            .body(Body::empty())
            .unwrap();
        net_remote
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [203, 0, 113, 9],
                54405,
            ))));
        assert_eq!(
            handle_web_request(State(authed), net_remote).await.status(),
            StatusCode::FORBIDDEN
        );
    }
}
