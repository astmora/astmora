//! Private App Publishing Gateway & Cryptographic Zero-Login Astmora SSO.
//!
//! Exposes explicitly published managed HTTP apps (`astmora-pm`, `astmora-studio`, custom apps)
//! over Astmora Mesh wildcard private domains (`http://<app>.<device>.mora` &
//! `http://<app>.<device>.astmora`) on the host's `astmora0` interface (`:80`, fallback `:8088`).
//!
//! Security guarantees:
//! 1. Complete Workbench isolation: only explicitly published managed apps are reachable; never
//!    falls through to Astmora Workbench, AI agents, files, terminal, or Vault.
//! 2. Cryptographic anti-spoof SSO: every incoming Mesh TCP peer IP (`10.123.45.x`) is mapped back
//!    to its Ed25519-authenticated QUIC `EndpointId` on `MeshTunHandle` and Hub account profile.
//! 3. Anti-header-injection: strips every inbound `x-astmora-*` header from clients, then injects
//!    HMAC-SHA256 signed `X-Astmora-User-*` headers verifiable via `ASTMORA_APP_SSO_SECRET`.
//! 4. Sensitive host-bridge apps (declaring `credentials:read/write` or `mesh:read` without a
//!    standalone web UI, e.g. `ops-studio`) are blocked from publishing by default.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    extract::{
        ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade},
        ConnectInfo, FromRequestParts, Request, State,
    },
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::any,
    Router,
};
use chrono::Utc;
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{watch, Mutex};

use crate::{
    config::{ConfigStore, UpsertConfigItem},
    mesh::{MeshManager, MeshStatusView},
    plugins::PluginRegistry,
};

pub const CONFIG_KEY_APP_PUBLISH_ROUTES_JSON: &str = "ASTMORA_APP_PUBLISH_ROUTES_JSON";
pub const GATEWAY_PREFERRED_PORT: u16 = 80;
pub const GATEWAY_FALLBACK_PORT: u16 = 8088;
const GATE_COOKIE_NAME: &str = "__astmora_app_gate";
const MAX_GATEWAY_BODY_BYTES: usize = 64 * 1024 * 1024;
const PEER_IDENTITY_CACHE_TTL: Duration = Duration::from_secs(180);

const RESERVED_SUBDOMAINS: &[&str] = &[
    "www", "hub", "api", "admin", "relay", "astmora", "mora", "localhost", "local",
];

const SENSITIVE_BRIDGE_SCOPES: &[&str] = &[
    "credentials:read",
    "credentials:write",
    "mesh:read",
];

/// Verified Astmora account identity injected into published & hosted apps via signed headers.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AstmoraSsoIdentity {
    pub user_id: String,
    pub handle: String,
    pub display_name: String,
    #[serde(default)]
    pub avatar_url: String,
    pub node_id: String,
    pub device_name: String,
    /// `"owner"` | `"mesh_group"` | `"hubnet"`
    pub relation: String,
    /// `"admin"` | `"member"` | `"viewer"`
    pub role: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginPublishMetadata {
    pub plugin_id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub icon: String,
    pub enabled: bool,
    pub runtime_kind: Option<String>,
    pub ui_path: Option<String>,
    pub ui_url: Option<String>,
    pub has_native_ui: bool,
    pub has_bundled_ui: bool,
    pub bridge_scopes: Vec<String>,
}

impl PluginPublishMetadata {
    /// Checks whether this plugin can be safely published over the Private App Gateway.
    pub fn check_publishable(&self) -> Result<(), String> {
        let is_http = self
            .runtime_kind
            .as_deref()
            .is_some_and(|k| k.trim().eq_ignore_ascii_case("http_service"));
        if !is_http {
            return Err("仅支持「托管 HTTP 服务」类型的独立全栈应用发布到私网".to_owned());
        }
        let has_sensitive_scope = self.bridge_scopes.iter().any(|s| {
            let low = s.trim().to_ascii_lowercase();
            SENSITIVE_BRIDGE_SCOPES.iter().any(|blocked| *blocked == low)
        });
        let has_standalone_web = self
            .ui_path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
            || self
                .ui_url
                .as_deref()
                .is_some_and(|u| !u.trim().is_empty());
        if has_sensitive_scope && !has_standalone_web {
            return Err(
                "该应用声明了高敏感宿主权限（如凭证库 Vault / Mesh 跳板）且无独立 Web 界面，为防凭证泄露禁止对外发布"
                    .to_owned(),
            );
        }
        if !has_standalone_web {
            return Err(
                "该应用未提供独立 Web 访问界面（仅限 Astmora 宿主内模块加载），暂不支持浏览器直连发布"
                    .to_owned(),
            );
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppPublishScope {
    /// Only same-account and same-Mesh-group devices (`*.<device>.astmora` / `.mora`).
    Personal,
    /// All Astmora users connected to the same HubNet (`*.<device>.mora`).
    Hubnet,
}

impl Default for AppPublishScope {
    fn default() -> Self {
        Self::Hubnet
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppAccessMode {
    /// Direct Astmora zero-login SSO with no extra gate.
    Open,
    /// Astmora SSO + app-specific passcode cookie gate for non-owner users.
    Passcode,
    /// Astmora SSO restricted to owner + explicitly listed account handles/IDs.
    Allowlist,
}

impl Default for AppAccessMode {
    fn default() -> Self {
        Self::Open
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppPublishRoute {
    pub plugin_id: String,
    pub enabled: bool,
    pub subdomain: String,
    #[serde(default)]
    pub scope: AppPublishScope,
    #[serde(default)]
    pub access_mode: AppAccessMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passcode_hash: Option<String>,
    #[serde(default)]
    pub allowed_accounts: Vec<String>,
    #[serde(default = "default_member_role")]
    pub default_role: String,
    #[serde(default)]
    pub updated_at: String,
}

fn default_member_role() -> String {
    "member".to_owned()
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertAppPublishRequest {
    pub enabled: bool,
    pub subdomain: String,
    #[serde(default)]
    pub scope: AppPublishScope,
    #[serde(default)]
    pub access_mode: AppAccessMode,
    /// Optional raw passcode; when `access_mode == Passcode`, omitted/empty preserves existing hash.
    #[serde(default)]
    pub passcode: Option<String>,
    #[serde(default)]
    pub allowed_accounts: Vec<String>,
    #[serde(default = "default_member_role")]
    pub default_role: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SubmitPluginMarketRequest {
    #[serde(default)]
    pub subdomain: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub review_account: Option<String>,
    #[serde(default)]
    pub review_instructions: Option<String>,
    #[serde(default = "default_true_flag")]
    pub auto_enable_inbound: bool,
    #[serde(default = "default_true_flag")]
    pub auto_claim_domain: bool,
}

fn default_true_flag() -> bool {
    true
}

#[derive(Clone, Debug, Serialize)]
pub struct AppPublishEntryView {
    pub plugin_id: String,
    pub plugin_name: String,
    pub publishable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publish_blocked_reason: Option<String>,
    pub enabled: bool,
    pub subdomain: String,
    pub scope: AppPublishScope,
    pub access_mode: AppAccessMode,
    pub has_passcode: bool,
    pub allowed_accounts: Vec<String>,
    pub default_role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hubnet_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub personal_url: Option<String>,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct AppGatewayStatusView {
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listen_addr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub tun_running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub self_mesh_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub self_mesh_domain: Option<String>,
    pub hubnet_enabled: bool,
    pub hubnet_domain_suffix: String,
    pub hubnet_allow_inbound: bool,
    pub routes: Vec<AppPublishEntryView>,
}

/// Validates and normalizes an app publication subdomain label (e.g. `"pm"`, `"studio"`).
pub fn validate_publish_subdomain(raw: &str) -> Result<String, String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s.len() > 32 {
        return Err("子域名长度须为 1~32 个字符".to_owned());
    }
    if s.starts_with('-') || s.ends_with('-') {
        return Err("子域名不能以连字符 '-' 开头或结尾".to_owned());
    }
    if !s
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("子域名仅允许小写字母、数字和连字符 '-'".to_owned());
    }
    if RESERVED_SUBDOMAINS.contains(&s.as_str()) {
        return Err(format!("子域名 `{s}` 为系统保留名称，请换一个"));
    }
    Ok(s)
}

pub fn normalize_default_role(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "viewer" | "readonly" => "viewer".to_owned(),
        "admin" => "admin".to_owned(),
        _ => "member".to_owned(),
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Pure-Rust RFC 2104 HMAC-SHA256 returning lowercase hex.
pub fn hmac_sha256_hex(secret: &[u8], message: &[u8]) -> String {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if secret.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(secret);
        key_block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        key_block[..secret.len()].copy_from_slice(secret);
    }
    let mut o_key_pad = [0x5cu8; BLOCK_SIZE];
    let mut i_key_pad = [0x36u8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        o_key_pad[i] ^= key_block[i];
        i_key_pad[i] ^= key_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(i_key_pad);
    inner.update(message);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(o_key_pad);
    outer.update(inner_hash);
    let final_hash = outer.finalize();
    let mut out = String::with_capacity(64);
    for b in final_hash {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn ct_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// RFC 3986 percent-encodes arbitrary UTF-8 so non-ASCII display names (e.g. Chinese) are safe
/// in HTTP headers and natively decodable via `decodeURIComponent` / `percent_decode`.
pub fn percent_encode_header(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

pub fn sanitize_device_slug(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            out.push(c);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_end_matches('-').to_owned()
}

pub fn hash_passcode(plugin_id: &str, raw: &str) -> String {
    sha256_hex(format!("astmora-app-passcode:v1:{plugin_id}:{raw}").as_bytes())
}

/// Computes the standard signed `X-Astmora-*` SSO headers for forwarding into a managed plugin.
pub fn build_signed_sso_headers(
    sso_secret: &str,
    plugin_id: &str,
    identity: &AstmoraSsoIdentity,
) -> Vec<(&'static str, String)> {
    let ts = Utc::now().timestamp().to_string();
    let payload = format!(
        "{ts}\n{plugin_id}\n{}\n{}\n{}\n{}",
        identity.user_id, identity.handle, identity.role, identity.relation
    );
    let sig = hmac_sha256_hex(sso_secret.as_bytes(), payload.as_bytes());
    vec![
        ("x-astmora-user-id", identity.user_id.clone()),
        ("x-astmora-user-handle", identity.handle.clone()),
        ("x-astmora-user-name", percent_encode_header(&identity.display_name)),
        ("x-astmora-user-avatar", identity.avatar_url.clone()),
        ("x-astmora-node-id", identity.node_id.clone()),
        ("x-astmora-device-name", percent_encode_header(&identity.device_name)),
        ("x-astmora-user-relation", identity.relation.clone()),
        ("x-astmora-user-role", identity.role.clone()),
        ("x-astmora-auth-ts", ts),
        ("x-astmora-auth-sig", sig),
    ]
}

fn extract_subdomain_from_host(host_header: &str) -> Option<String> {
    let trimmed = host_header.trim();
    if trimmed.is_empty() {
        return None;
    }
    let host_only = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        trimmed.split(':').next().unwrap_or("")
    };
    let clean = host_only.trim_end_matches('.').to_ascii_lowercase();
    if clean.is_empty() || clean.parse::<IpAddr>().is_ok() {
        return None;
    }
    let labels: Vec<&str> = clean.split('.').filter(|s| !s.is_empty()).collect();
    // Require at least 3 labels: `<app>.<device>.<suffix>` (e.g. `pm.workstation.mora`).
    if labels.len() < 3 {
        return None;
    }
    Some(labels[0].to_owned())
}

fn gateway_proxy_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            // Intentionally NO total request timeout so SSE streams (`/api/events`) stay open.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn is_hop_by_hop(name: &str) -> bool {
    matches!(
        name,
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

fn parse_cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    for val in headers.get_all(header::COOKIE) {
        let Ok(raw) = val.to_str() else { continue };
        for part in raw.split(';') {
            let mut kv = part.trim().splitn(2, '=');
            let k = kv.next().unwrap_or("").trim();
            let v = kv.next().unwrap_or("").trim();
            if k == name && !v.is_empty() {
                return Some(v.to_owned());
            }
        }
    }
    None
}

fn compute_gate_cookie(sso_secret: &str, plugin_id: &str, user_id: &str, passcode_hash: &str) -> String {
    hmac_sha256_hex(
        sso_secret.as_bytes(),
        format!("gate:v1:{plugin_id}:{user_id}:{passcode_hash}").as_bytes(),
    )
}

fn html_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn render_passcode_gate_page(
    app_name: &str,
    subdomain: &str,
    identity: &AstmoraSsoIdentity,
    next_path: &str,
    error_msg: Option<&str>,
) -> String {
    let err_html = error_msg
        .map(|m| {
            format!(
                r#"<div class="err">{}</div>"#,
                html_escape(m)
            )
        })
        .unwrap_or_default();
    let who = if identity.display_name.is_empty() {
        format!("@{}", identity.handle)
    } else {
        format!("{} (@{})", identity.display_name, identity.handle)
    };
    format!(
        r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>{app} · Astmora 私网访问</title><style>body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#0b0f17;color:#e5e7eb;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif}}.card{{width:min(380px,92vw);background:#111827;border:1px solid #1f2937;border-radius:14px;padding:24px;box-shadow:0 18px 40px rgba(0,0,0,.4)}}h1{{margin:0 0 6px;font-size:18px;color:#fff}}.sub{{font-size:12px;color:#9ca3af;margin:0 0 18px}}.id{{background:#0f172a;border:1px solid #1e293b;border-radius:8px;padding:10px 12px;font-size:12px;color:#93c5fd;margin-bottom:16px}}label{{display:block;font-size:12px;color:#cbd5e1;margin-bottom:6px}}input{{width:100%;box-sizing:border-box;padding:10px 12px;border-radius:8px;border:1px solid #334155;background:#0b1220;color:#fff;font-size:14px;outline:none}}input:focus{{border-color:#10b981}}button{{margin-top:14px;width:100%;padding:10px;border:0;border-radius:8px;background:#10b981;color:#052e16;font-weight:600;font-size:14px;cursor:pointer}}button:hover{{background:#34d399}}.err{{margin-bottom:12px;padding:8px 10px;border-radius:8px;background:rgba(239,68,68,.15);border:1px solid rgba(239,68,68,.4);color:#fca5a5;font-size:12px}}</style></head><body><div class="card"><h1>{app}</h1><p class="sub">Astmora 私网发布应用（{sub}）已开启访问口令保护</p><div class="id">已自动识别你的 Astmora 身份：{who}</div>{err}<form method="post" action="/__astmora_gate/unlock"><input type="hidden" name="next" value="{next}"><label for="p">请输入应用访问口令</label><input id="p" name="passcode" type="password" autocomplete="current-password" autofocus required><button type="submit">验证并进入应用</button></form></div></body></html>"#,
        app = html_escape(app_name),
        sub = html_escape(subdomain),
        who = html_escape(&who),
        err = err_html,
        next = html_escape(next_path),
    )
}

fn render_error_page(status: StatusCode, title: &str, detail: &str) -> Response {
    let body = format!(
        r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>{code} · {title}</title><style>body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#0b0f17;color:#e5e7eb;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif}}.box{{max-width:440px;width:90vw;background:#111827;border:1px solid #1f2937;border-radius:14px;padding:24px}}h1{{margin:0 0 8px;font-size:18px;color:#fff}}p{{margin:0;font-size:13px;line-height:1.6;color:#9ca3af}}</style></head><body><div class="box"><h1>{code} · {title}</h1><p>{detail}</p></div></body></html>"#,
        code = status.as_u16(),
        title = html_escape(title),
        detail = html_escape(detail),
    );
    (status, Html(body)).into_response()
}

struct ActiveGatewayListener {
    addr: SocketAddr,
    stop_tx: watch::Sender<bool>,
}

struct CachedPeerIdentity {
    identity: AstmoraSsoIdentity,
    expires_at: Instant,
}

#[derive(Clone)]
pub struct AppGatewayManager {
    config: ConfigStore,
    plugins: PluginRegistry,
    mesh: MeshManager,
    routes: Arc<RwLock<Vec<AppPublishRoute>>>,
    listener: Arc<Mutex<Option<ActiveGatewayListener>>>,
    last_error: Arc<RwLock<Option<String>>>,
    peer_id_cache: Arc<RwLock<HashMap<Ipv4Addr, CachedPeerIdentity>>>,
}

impl AppGatewayManager {
    pub fn new(config: ConfigStore, plugins: PluginRegistry, mesh: MeshManager) -> Self {
        let loaded = load_routes_from_config(&config);
        Self {
            config,
            plugins,
            mesh,
            routes: Arc::new(RwLock::new(loaded)),
            listener: Arc::new(Mutex::new(None)),
            last_error: Arc::new(RwLock::new(None)),
            peer_id_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Starts the background reconciler that binds/unbinds the gateway listener automatically
    /// whenever `astmora0` comes up/down or published routes change.
    pub fn spawn_reconciler(&self) {
        let mgr = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(5));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                mgr.reconcile().await;
            }
        });
    }

    pub fn sso_secret(&self) -> &str {
        self.plugins.sso_secret()
    }

    fn save_routes(&self, routes: &[AppPublishRoute]) -> Result<(), String> {
        let json_str = serde_json::to_string(routes)
            .map_err(|e| format!("序列化应用发布配置失败: {e}"))?;
        self.config
            .upsert_item(UpsertConfigItem {
                key: CONFIG_KEY_APP_PUBLISH_ROUTES_JSON.to_owned(),
                value: json_str,
                category: Some("runtime".to_owned()),
                description: Some("Astmora 私网应用发布路由表（HubNet / 个人私网泛域名）".to_owned()),
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .map_err(|e| format!("保存应用发布配置失败: {e}"))?;
        *self.routes.write().unwrap_or_else(|e| e.into_inner()) = routes.to_vec();
        Ok(())
    }

    pub async fn status_view(&self) -> AppGatewayStatusView {
        let mesh_status = self.mesh.status_view().await;
        let listen_addr = {
            let guard = self.listener.lock().await;
            guard.as_ref().map(|l| l.addr)
        };
        let last_error = self
            .last_error
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let saved_routes = self
            .routes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let routes = saved_routes
            .iter()
            .map(|r| self.build_entry_view(r, &mesh_status, listen_addr.map(|a| a.port())))
            .collect();
        let self_mesh_ip = mesh_status
            .tun
            .mesh_ip
            .clone()
            .or_else(|| mesh_status.mesh_ip.clone());
        AppGatewayStatusView {
            running: listen_addr.is_some(),
            listen_addr: listen_addr.map(|a| a.to_string()),
            port: listen_addr.map(|a| a.port()),
            last_error,
            tun_running: mesh_status.tun.running,
            self_mesh_ip,
            self_mesh_domain: mesh_status.mesh_domain,
            hubnet_enabled: mesh_status.hubnet.enabled,
            hubnet_domain_suffix: mesh_status.hubnet.domain_suffix,
            hubnet_allow_inbound: mesh_status.hubnet_allow_inbound,
            routes,
        }
    }

    pub async fn get_plugin_publish_view(&self, plugin_id: &str) -> Result<AppPublishEntryView, String> {
        let meta = self
            .plugins
            .publish_metadata_for(plugin_id)
            .ok_or_else(|| format!("未找到应用 `{plugin_id}`"))?;
        let mesh_status = self.mesh.status_view().await;
        let port = self.listener.lock().await.as_ref().map(|l| l.addr.port());
        let existing = self
            .routes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|r| r.plugin_id == plugin_id)
            .cloned();
        let route = existing.unwrap_or_else(|| AppPublishRoute {
            plugin_id: plugin_id.to_owned(),
            enabled: false,
            subdomain: suggest_subdomain(plugin_id),
            scope: AppPublishScope::Hubnet,
            access_mode: AppAccessMode::Open,
            passcode_hash: None,
            allowed_accounts: Vec::new(),
            default_role: "member".to_owned(),
            updated_at: String::new(),
        });
        Ok(self.build_entry_view_with_meta(&route, Some(&meta), &mesh_status, port))
    }

    pub async fn upsert_publish_route(
        &self,
        plugin_id: &str,
        req: UpsertAppPublishRequest,
    ) -> Result<AppPublishEntryView, String> {
        let meta = self
            .plugins
            .publish_metadata_for(plugin_id)
            .ok_or_else(|| format!("未找到应用 `{plugin_id}`"))?;
        if req.enabled {
            if !meta.enabled {
                return Err(format!("应用 `{}` 当前已停用，请先启用后再发布", meta.name));
            }
            meta.check_publishable()?;
        }
        let subdomain = validate_publish_subdomain(&req.subdomain)?;
        let default_role = normalize_default_role(&req.default_role);
        let allowed_accounts: Vec<String> = req
            .allowed_accounts
            .into_iter()
            .map(|s| s.trim().trim_start_matches('@').to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        let mut routes = self
            .routes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        if req.enabled
            && routes
                .iter()
                .any(|r| r.enabled && r.plugin_id != plugin_id && r.subdomain == subdomain)
        {
            return Err(format!("子域名 `{subdomain}` 已被本机其他已发布应用占用"));
        }

        let prev_hash = routes
            .iter()
            .find(|r| r.plugin_id == plugin_id)
            .and_then(|r| r.passcode_hash.clone());
        let passcode_hash = match req.access_mode {
            AppAccessMode::Passcode => {
                let raw = req.passcode.as_deref().map(str::trim).unwrap_or("");
                if !raw.is_empty() {
                    if raw.len() < 4 {
                        return Err("应用访问口令至少需要 4 位字符".to_owned());
                    }
                    Some(hash_passcode(plugin_id, raw))
                } else if let Some(prev) = prev_hash {
                    Some(prev)
                } else if req.enabled {
                    return Err("已选择「访问口令」模式，请设置至少 4 位口令".to_owned());
                } else {
                    None
                }
            }
            _ => prev_hash,
        };

        let next = AppPublishRoute {
            plugin_id: plugin_id.to_owned(),
            enabled: req.enabled,
            subdomain,
            scope: req.scope,
            access_mode: req.access_mode,
            passcode_hash,
            allowed_accounts,
            default_role,
            updated_at: Utc::now().to_rfc3339(),
        };

        if let Some(slot) = routes.iter_mut().find(|r| r.plugin_id == plugin_id) {
            *slot = next.clone();
        } else {
            routes.push(next.clone());
        }
        self.save_routes(&routes)?;
        self.reconcile().await;

        let mesh_status = self.mesh.status_view().await;
        let port = self.listener.lock().await.as_ref().map(|l| l.addr.port());
        Ok(self.build_entry_view_with_meta(&next, Some(&meta), &mesh_status, port))
    }

    pub async fn delete_publish_route(&self, plugin_id: &str) -> Result<(), String> {
        let mut routes = self
            .routes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        routes.retain(|r| r.plugin_id != plugin_id);
        self.save_routes(&routes)?;
        self.reconcile().await;
        Ok(())
    }

    /// Lists approved HubNet online apps (and caller's own pending/rejected submissions when requested).
    pub async fn list_hub_market_apps(
        &self,
        include_mine: bool,
    ) -> Result<astmora_mesh::HubMarketAppsResponse, String> {
        let hub = self.mesh.active_hub_client().await?;
        hub.list_hub_market_apps(include_mine)
            .await
            .map_err(|e| format!("查询 Hub 组网应用市场失败：{e}"))
    }

    pub async fn find_own_hub_market_listing(
        &self,
        plugin_id: &str,
    ) -> Option<astmora_mesh::HubMarketAppView> {
        let self_node_id = self.mesh.node_id().await;
        let resp = self.list_hub_market_apps(true).await.ok()?;
        resp.apps.into_iter().find(|a| {
            a.plugin_id == plugin_id && a.host_node_id.eq_ignore_ascii_case(&self_node_id)
        })
    }

    /// One-click submission to the HubNet Market (pending Hub admin approval):
    /// 1. Ensures local Private App Gateway route is enabled with `scope = hubnet`.
    /// 2. Optionally enables `hubnet_allow_inbound = true` so other accounts can connect.
    /// 3. Optionally claims a `.mora` domain for this host if it does not have one yet.
    /// 4. Submits the app metadata to Hub for review (`pending`).
    pub async fn submit_plugin_to_hub_market(
        &self,
        plugin_id: &str,
        req: SubmitPluginMarketRequest,
    ) -> Result<astmora_mesh::HubMarketAppView, String> {
        let meta = self
            .plugins
            .publish_metadata_for(plugin_id)
            .ok_or_else(|| format!("未找到应用 `{plugin_id}`"))?;
        if !meta.enabled {
            return Err(format!("应用 `{}` 当前已停用，请先启用后再申请上架", meta.name));
        }
        meta.check_publishable()?;

        let existing = self
            .routes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|r| r.plugin_id == plugin_id)
            .cloned();

        let subdomain_raw = req
            .subdomain
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| existing.as_ref().map(|r| r.subdomain.clone()))
            .unwrap_or_else(|| suggest_subdomain(plugin_id));
        let subdomain = validate_publish_subdomain(&subdomain_raw)?;

        // Ensure local gateway route is enabled & HubNet-scoped.
        let access_mode = existing
            .as_ref()
            .map(|r| r.access_mode)
            .unwrap_or(AppAccessMode::Open);
        let allowed_accounts = existing
            .as_ref()
            .map(|r| r.allowed_accounts.clone())
            .unwrap_or_default();
        let default_role = existing
            .as_ref()
            .map(|r| r.default_role.clone())
            .unwrap_or_else(|| "member".to_owned());

        let _ = self
            .upsert_publish_route(
                plugin_id,
                UpsertAppPublishRequest {
                    enabled: true,
                    subdomain: subdomain.clone(),
                    scope: AppPublishScope::Hubnet,
                    access_mode,
                    passcode: None,
                    allowed_accounts,
                    default_role: default_role.clone(),
                },
            )
            .await?;

        // Auto-enable HubNet inbound if requested and currently disabled.
        let mut mesh_status = self.mesh.status_view().await;
        if req.auto_enable_inbound && !mesh_status.hubnet_allow_inbound {
            let patch = crate::mesh_network::ExitNetworkPatch {
                hubnet_allow_inbound: Some(true),
                ..Default::default()
            };
            let _ = self.mesh.update_exit_network(patch).await;
            mesh_status = self.mesh.status_view().await;
        }

        // Auto-claim a `.mora` domain if this host doesn't have one yet.
        if req.auto_claim_domain
            && mesh_status
                .mesh_domain
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
        {
            let self_node_id = self.mesh.node_id().await;
            let base = sanitize_device_slug(&mesh_status.device_name);
            let primary = if base.len() >= 3 {
                base.clone()
            } else {
                format!("node-{}", &self_node_id[..self_node_id.len().min(6)])
            };
            if self
                .mesh
                .set_device_mesh_domain(&self_node_id, Some(&primary))
                .await
                .is_err()
            {
                let suffix = &self_node_id[..self_node_id.len().min(6)];
                let fallback = format!("{}-{}", primary.chars().take(24).collect::<String>(), suffix);
                let _ = self
                    .mesh
                    .set_device_mesh_domain(&self_node_id, Some(&fallback))
                    .await;
            }
        }

        let port = self
            .listener
            .lock()
            .await
            .as_ref()
            .map(|l| l.addr.port())
            .unwrap_or(GATEWAY_PREFERRED_PORT);
        let name = req
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| meta.name.clone());
        let description = req
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| meta.description.clone());
        let category = req
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                if meta.category.is_empty() {
                    "general".to_owned()
                } else {
                    meta.category.clone()
                }
            });
        let access_mode_str = match access_mode {
            AppAccessMode::Passcode => "passcode",
            AppAccessMode::Allowlist => "allowlist",
            AppAccessMode::Open => "open",
        };
        let hub = self.mesh.active_hub_client().await?;
        hub.submit_hub_market_app(&astmora_mesh::SubmitHubMarketAppRequest {
            plugin_id: plugin_id.to_owned(),
            subdomain,
            port,
            name,
            description,
            category,
            icon: meta.icon,
            tags: req.tags,
            access_mode: access_mode_str.to_owned(),
            default_role,
            review_account: req
                .review_account
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            review_instructions: req
                .review_instructions
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        })
        .await
        .map_err(|e| format!("提交在线应用到 Hub 审核失败：{e}"))
    }

    pub async fn withdraw_plugin_from_hub_market(&self, plugin_id: &str) -> Result<(), String> {
        let Some(listing) = self.find_own_hub_market_listing(plugin_id).await else {
            return Ok(());
        };
        let hub = self.mesh.active_hub_client().await?;
        hub.withdraw_hub_market_app(&listing.id)
            .await
            .map_err(|e| format!("撤回在线应用申请失败：{e}"))
    }

    /// Lists this account's uploaded local app packages on Hub matching `plugin_id`.
    pub async fn list_own_hub_store_packages(
        &self,
        plugin_id: &str,
    ) -> Vec<astmora_mesh::HubStorePackageView> {
        let Ok(hub) = self.mesh.active_hub_client().await else {
            return Vec::new();
        };
        let Ok(resp) = hub.list_hub_store_packages(true).await else {
            return Vec::new();
        };
        resp.packages
            .into_iter()
            .filter(|p| p.app_id == plugin_id)
            .collect()
    }

    /// Packs an installed local app directory (`_ai/apps/<id>/`) into a `.tar.gz` bundle
    /// and uploads it to the Hub App Store for administrator review.
    pub async fn upload_plugin_package_to_hub(
        &self,
        plugin_id: &str,
        changelog: &str,
    ) -> Result<astmora_mesh::HubStorePackageView, String> {
        let src_dir = self.plugins.pack_source_dir(plugin_id)?;
        let archive_bytes = tokio::task::spawn_blocking(move || {
            crate::apps::store_market::pack_app_dir_to_tar_gz(&src_dir)
        })
        .await
        .map_err(|e| format!("应用打包任务异常：{e}"))??;
        let hub = self.mesh.active_hub_client().await?;
        hub.upload_hub_store_package(archive_bytes, changelog)
            .await
            .map_err(|e| format!("上传本地应用包到 Hub 失败：{e}"))
    }

    /// Withdraws a submitted local app package owned by this account from the Hub App Store.
    pub async fn withdraw_plugin_package_from_hub(&self, pkg_id: &str) -> Result<(), String> {
        let hub = self.mesh.active_hub_client().await?;
        hub.withdraw_hub_store_package(pkg_id)
            .await
            .map_err(|e| format!("撤回应用包提交失败：{e}"))
    }

    fn build_entry_view(
        &self,
        route: &AppPublishRoute,
        mesh_status: &MeshStatusView,
        listen_port: Option<u16>,
    ) -> AppPublishEntryView {
        let meta = self.plugins.publish_metadata_for(&route.plugin_id);
        self.build_entry_view_with_meta(route, meta.as_ref(), mesh_status, listen_port)
    }

    fn build_entry_view_with_meta(
        &self,
        route: &AppPublishRoute,
        meta: Option<&PluginPublishMetadata>,
        mesh_status: &MeshStatusView,
        listen_port: Option<u16>,
    ) -> AppPublishEntryView {
        let (publishable, publish_blocked_reason) = match meta {
            Some(m) => match m.check_publishable() {
                Ok(()) => (true, None),
                Err(reason) => (false, Some(reason)),
            },
            None => (false, Some("应用已卸载或未找到".to_owned())),
        };
        let port_suffix = match listen_port {
            Some(80) | None => String::new(),
            Some(p) => format!(":{p}"),
        };
        let hubnet_url = if route.scope == AppPublishScope::Hubnet && mesh_status.hubnet.enabled {
            mesh_status
                .mesh_domain
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|dom| {
                    format!(
                        "http://{}.{}.{}{}",
                        route.subdomain, dom, mesh_status.hubnet.domain_suffix, port_suffix
                    )
                })
        } else {
            None
        };
        let dev_slug = sanitize_device_slug(&mesh_status.device_name);
        let personal_url = if !dev_slug.is_empty() {
            Some(format!(
                "http://{}.{}.astmora{}",
                route.subdomain, dev_slug, port_suffix
            ))
        } else {
            None
        };
        AppPublishEntryView {
            plugin_id: route.plugin_id.clone(),
            plugin_name: meta
                .map(|m| m.name.clone())
                .unwrap_or_else(|| route.plugin_id.clone()),
            publishable,
            publish_blocked_reason,
            enabled: route.enabled,
            subdomain: route.subdomain.clone(),
            scope: route.scope,
            access_mode: route.access_mode,
            has_passcode: route.passcode_hash.is_some(),
            allowed_accounts: route.allowed_accounts.clone(),
            default_role: route.default_role.clone(),
            hubnet_url,
            personal_url,
            updated_at: route.updated_at.clone(),
        }
    }

    pub async fn reconcile(&self) {
        let any_enabled = self
            .routes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|r| r.enabled);
        let tun_ip: Option<Ipv4Addr> = {
            let st = self.mesh.tun_status().await;
            if st.running {
                st.mesh_ip.as_deref().and_then(|s| s.parse::<Ipv4Addr>().ok())
            } else {
                None
            }
        };

        let mut guard = self.listener.lock().await;
        if !any_enabled || tun_ip.is_none() {
            if let Some(active) = guard.take() {
                let _ = active.stop_tx.send(true);
                tracing::info!(addr = %active.addr, "stopped private app gateway listener");
            }
            if any_enabled && tun_ip.is_none() {
                *self.last_error.write().unwrap_or_else(|e| e.into_inner()) =
                    Some("请先在「网络管理」中开启虚拟网卡 (TUN)，私网应用网关将自动就绪".to_owned());
            } else {
                *self.last_error.write().unwrap_or_else(|e| e.into_inner()) = None;
            }
            return;
        }

        let ip = tun_ip.expect("checked above");
        if let Some(active) = guard.as_ref() {
            if active.addr.ip() == IpAddr::V4(ip) {
                return;
            }
            let _ = active.stop_tx.send(true);
            guard.take();
        }

        let preferred = SocketAddr::from((ip, GATEWAY_PREFERRED_PORT));
        let bound = match tokio::net::TcpListener::bind(preferred).await {
            Ok(l) => Ok(l),
            Err(e80) => {
                tracing::warn!(
                    addr = %preferred,
                    err = %e80,
                    "private app gateway could not bind :80, falling back to :8088"
                );
                let fallback = SocketAddr::from((ip, GATEWAY_FALLBACK_PORT));
                tokio::net::TcpListener::bind(fallback)
                    .await
                    .map_err(|e2| format!("绑定私网网关失败（:80 -> {e80}；:8088 -> {e2}）"))
            }
        };

        match bound {
            Ok(tcp) => {
                let actual_addr = tcp.local_addr().unwrap_or(preferred);
                let (stop_tx, mut stop_rx) = watch::channel(false);
                let router = Router::new()
                    .route("/", any(handle_gateway_request))
                    .route("/{*path}", any(handle_gateway_request))
                    .with_state(self.clone());
                let svc = router.into_make_service_with_connect_info::<SocketAddr>();
                tokio::spawn(async move {
                    let server = axum::serve(tcp, svc).with_graceful_shutdown(async move {
                        let _ = stop_rx.changed().await;
                    });
                    if let Err(err) = server.await {
                        tracing::warn!(%err, "private app gateway server exited with error");
                    }
                });
                tracing::info!(
                    addr = %actual_addr,
                    "started Astmora Private App Gateway (HubNet/Personal wildcard domains + SSO)"
                );
                *self.last_error.write().unwrap_or_else(|e| e.into_inner()) = None;
                *guard = Some(ActiveGatewayListener {
                    addr: actual_addr,
                    stop_tx,
                });
            }
            Err(err) => {
                tracing::warn!(%err, "failed to start private app gateway");
                *self.last_error.write().unwrap_or_else(|e| e.into_inner()) = Some(err);
            }
        }
    }

    async fn resolve_caller_identity(&self, peer_ip: IpAddr) -> Option<AstmoraSsoIdentity> {
        let v4 = match peer_ip {
            IpAddr::V4(v4) => v4,
            IpAddr::V6(v6) => v6.to_ipv4_mapped()?,
        };
        if v4.is_loopback() {
            return Some(self.mesh.self_sso_identity().await);
        }
        let now = Instant::now();
        if let Some(hit) = self
            .peer_id_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&v4)
            .filter(|c| c.expires_at > now)
            .map(|c| c.identity.clone())
        {
            return Some(hit);
        }
        let resolved = self.mesh.lookup_verified_mesh_identity(v4).await?;
        self.peer_id_cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                v4,
                CachedPeerIdentity {
                    identity: resolved.clone(),
                    expires_at: now + PEER_IDENTITY_CACHE_TTL,
                },
            );
        Some(resolved)
    }

    fn find_enabled_route_by_subdomain(&self, subdomain: &str) -> Option<AppPublishRoute> {
        self.routes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|r| r.enabled && r.subdomain.eq_ignore_ascii_case(subdomain))
            .cloned()
    }
}

fn suggest_subdomain(plugin_id: &str) -> String {
    let clean = plugin_id
        .trim()
        .strip_prefix("astmora-")
        .unwrap_or(plugin_id.trim());
    let slug = sanitize_device_slug(clean);
    if validate_publish_subdomain(&slug).is_ok() {
        slug
    } else {
        "app".to_owned()
    }
}

fn load_routes_from_config(config: &ConfigStore) -> Vec<AppPublishRoute> {
    let Ok((views, _)) = config.list_views(None) else {
        return Vec::new();
    };
    let Some(item) = views
        .into_iter()
        .find(|v| v.key == CONFIG_KEY_APP_PUBLISH_ROUTES_JSON)
    else {
        return Vec::new();
    };
    if !item.enabled || item.value.trim().is_empty() {
        return Vec::new();
    }
    serde_json::from_str::<Vec<AppPublishRoute>>(&item.value).unwrap_or_default()
}

fn evaluate_route_access(
    route: &AppPublishRoute,
    identity: &AstmoraSsoIdentity,
) -> Result<String, (StatusCode, &'static str, String)> {
    let is_owner = identity.relation == "owner";
    if !is_owner && route.scope == AppPublishScope::Personal && identity.relation != "mesh_group" {
        return Err((
            StatusCode::FORBIDDEN,
            "仅限个人私网访问",
            "该应用仅对宿主机同账号或同 Mesh 协作组设备开放，暂不对全局私网（HubNet）其他账号开放。"
                .to_owned(),
        ));
    }
    if !is_owner && route.access_mode == AppAccessMode::Allowlist {
        let user_id_low = identity.user_id.to_ascii_lowercase();
        let handle_low = identity.handle.to_ascii_lowercase();
        let allowed = route.allowed_accounts.iter().any(|entry| {
            let e = entry.trim().trim_start_matches('@').to_ascii_lowercase();
            !e.is_empty() && (e == user_id_low || (!handle_low.is_empty() && e == handle_low))
        });
        if !allowed {
            return Err((
                StatusCode::FORBIDDEN,
                "未在应用白名单内",
                format!(
                    "当前 Astmora 账号 @{} 未获授权访问此应用，请联系宿主机管理员将你加入白名单。",
                    identity.handle
                ),
            ));
        }
    }
    let role = if is_owner {
        "admin".to_owned()
    } else {
        normalize_default_role(&route.default_role)
    };
    Ok(role)
}

async fn handle_gateway_request(
    State(gateway): State<AppGatewayManager>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let host_raw = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let Some(subdomain) = extract_subdomain_from_host(&host_raw) else {
        return render_error_page(
            StatusCode::NOT_FOUND,
            "未指定已发布应用子域名",
            "请使用完整私网子域名访问（例如 http://pm.<设备名>.mora 或 http://pm.<设备名>.astmora）。",
        );
    };
    let Some(route) = gateway.find_enabled_route_by_subdomain(&subdomain) else {
        return render_error_page(
            StatusCode::NOT_FOUND,
            "应用未发布",
            &format!("未找到已启用的私网发布应用 `{subdomain}`。"),
        );
    };

    // 1. Cryptographically verify caller's Astmora identity from Mesh TUN table.
    let Some(mut identity) = gateway.resolve_caller_identity(peer_addr.ip()).await else {
        return render_error_page(
            StatusCode::FORBIDDEN,
            "无法验证 Astmora 身份",
            "仅允许通过已认证的 Astmora Mesh 虚拟网卡（TUN）访问已发布的私网应用。",
        );
    };

    // 2. Enforce scope & allowlist & resolve effective role.
    let role = match evaluate_route_access(&route, &identity) {
        Ok(r) => r,
        Err((status, title, detail)) => return render_error_page(status, title, &detail),
    };
    identity.role = role;

    let meta = gateway.plugins.publish_metadata_for(&route.plugin_id);
    let app_name = meta
        .as_ref()
        .map(|m| m.name.clone())
        .unwrap_or_else(|| route.plugin_id.clone());

    // 3. Passcode gate (if enabled and caller is not owner).
    let path = req.uri().path().to_owned();
    if identity.relation != "owner" && route.access_mode == AppAccessMode::Passcode {
        if let Some(expected_hash) = route.passcode_hash.as_deref() {
            if path == "/__astmora_gate/unlock" && req.method() == axum::http::Method::POST {
                return handle_passcode_unlock(
                    &gateway,
                    &route,
                    &app_name,
                    &identity,
                    expected_hash,
                    req,
                )
                .await;
            }
            let expected_cookie = compute_gate_cookie(
                gateway.sso_secret(),
                &route.plugin_id,
                &identity.user_id,
                expected_hash,
            );
            let got = parse_cookie_value(req.headers(), GATE_COOKIE_NAME).unwrap_or_default();
            if !ct_eq(&got, &expected_cookie) {
                let next_uri = req
                    .uri()
                    .path_and_query()
                    .map(|pq| pq.as_str())
                    .unwrap_or("/");
                return (
                    StatusCode::UNAUTHORIZED,
                    Html(render_passcode_gate_page(
                        &app_name,
                        &route.subdomain,
                        &identity,
                        next_uri,
                        None,
                    )),
                )
                    .into_response();
            }
        }
    }

    // 4. Smart root redirect if app UI lives under a dedicated subpath (e.g. `astmora-pm` -> `/ui`).
    if path == "/" && req.method() == axum::http::Method::GET {
        if let Some(ui_path) = meta
            .as_ref()
            .and_then(|m| m.ui_path.as_deref())
            .map(str::trim)
            .filter(|p| p.starts_with('/') && *p != "/")
        {
            let loc = match req.uri().query() {
                Some(q) if !q.is_empty() => format!("{ui_path}?{q}"),
                _ => ui_path.to_owned(),
            };
            if let Ok(hv) = HeaderValue::from_str(&loc) {
                let mut resp = Response::new(Body::empty());
                *resp.status_mut() = StatusCode::TEMPORARY_REDIRECT;
                resp.headers_mut().insert(header::LOCATION, hv);
                return resp;
            }
        }
    }

    // 5. Ensure plugin runtime is running and get local loopback upstream base URL.
    let base_url = match gateway.plugins.managed_runtime_base_url(&route.plugin_id).await {
        Ok(u) => u,
        Err(err) => {
            return render_error_page(
                StatusCode::SERVICE_UNAVAILABLE,
                "应用服务暂未就绪",
                &err,
            );
        }
    };

    // 6. Reverse-proxy HTTP / SSE / WebSocket with signed Astmora SSO identity headers.
    proxy_to_published_app(
        &gateway,
        &route.plugin_id,
        &base_url,
        &identity,
        req,
    )
    .await
}

async fn handle_passcode_unlock(
    gateway: &AppGatewayManager,
    route: &AppPublishRoute,
    app_name: &str,
    identity: &AstmoraSsoIdentity,
    expected_hash: &str,
    req: Request,
) -> Response {
    let bytes = match axum::body::to_bytes(req.into_body(), 16 * 1024).await {
        Ok(b) => b,
        Err(_) => {
            return render_error_page(StatusCode::BAD_REQUEST, "请求无效", "无法读取表单内容");
        }
    };
    let form_str = String::from_utf8_lossy(&bytes);
    let mut passcode = String::new();
    let mut next_path = "/".to_owned();
    for pair in form_str.split('&') {
        let mut kv = pair.splitn(2, '=');
        let k = kv.next().unwrap_or("");
        let v = percent_decode_form(kv.next().unwrap_or(""));
        if k == "passcode" {
            passcode = v;
        } else if k == "next" && v.starts_with('/') && !v.starts_with("//") {
            next_path = v;
        }
    }
    let candidate_hash = hash_passcode(&route.plugin_id, passcode.trim());
    if !ct_eq(&candidate_hash, expected_hash) {
        return (
            StatusCode::UNAUTHORIZED,
            Html(render_passcode_gate_page(
                app_name,
                &route.subdomain,
                identity,
                &next_path,
                Some("访问口令不正确，请重试"),
            )),
        )
            .into_response();
    }
    let cookie_val = compute_gate_cookie(
        gateway.sso_secret(),
        &route.plugin_id,
        &identity.user_id,
        expected_hash,
    );
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = StatusCode::SEE_OTHER;
    if let Ok(hv) = HeaderValue::from_str(&next_path) {
        resp.headers_mut().insert(header::LOCATION, hv);
    }
    if let Ok(cv) = HeaderValue::from_str(&format!(
        "{GATE_COOKIE_NAME}={cookie_val}; Path=/; HttpOnly; SameSite=Lax; Max-Age=604800"
    )) {
        resp.headers_mut().insert(header::SET_COOKIE, cv);
    }
    resp
}

fn percent_decode_form(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn proxy_to_published_app(
    gateway: &AppGatewayManager,
    plugin_id: &str,
    base_url: &str,
    identity: &AstmoraSsoIdentity,
    req: Request,
) -> Response {
    let (mut parts, body) = req.into_parts();
    let is_ws = parts
        .headers
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let ws = if is_ws {
        WebSocketUpgrade::from_request_parts(&mut parts, &()).await.ok()
    } else {
        None
    };

    let pq = parts
        .uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("/");
    let upstream_http_url = format!("{}{}", base_url.trim_end_matches('/'), pq);
    let sso_headers = build_signed_sso_headers(gateway.sso_secret(), plugin_id, identity);

    if let Some(ws_upgrade) = ws {
        let upstream_ws_url = if let Some(rest) = upstream_http_url.strip_prefix("http://") {
            format!("ws://{rest}")
        } else if let Some(rest) = upstream_http_url.strip_prefix("https://") {
            format!("wss://{rest}")
        } else {
            return render_error_page(StatusCode::BAD_GATEWAY, "网关错误", "无效的上游 WebSocket 地址");
        };
        return ws_upgrade
            .on_upgrade(move |socket| bridge_gateway_ws(socket, upstream_ws_url, sso_headers))
            .into_response();
    }

    let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())
        .unwrap_or(reqwest::Method::GET);
    let body_bytes = match axum::body::to_bytes(body, MAX_GATEWAY_BODY_BYTES).await {
        Ok(b) => b,
        Err(e) => {
            return render_error_page(
                StatusCode::BAD_REQUEST,
                "请求体过大或读取失败",
                &e.to_string(),
            );
        }
    };

    let mut builder = gateway_proxy_client().request(method, &upstream_http_url);
    for (k, v) in parts.headers.iter() {
        let lower = k.as_str().to_ascii_lowercase();
        // SECURITY: unconditionally strip ANY client-supplied `x-astmora-*` header to prevent spoofing.
        if is_hop_by_hop(&lower) || lower.starts_with("x-astmora-") {
            continue;
        }
        if let Ok(val) = v.to_str() {
            builder = builder.header(k.as_str(), val);
        }
    }
    for (k, v) in sso_headers {
        builder = builder.header(k, v);
    }
    if !body_bytes.is_empty() {
        builder = builder.body(body_bytes);
    }

    let upstream = match builder.send().await {
        Ok(r) => r,
        Err(e) => {
            return render_error_page(
                StatusCode::BAD_GATEWAY,
                "无法连接应用后端",
                &format!("转发至托管应用 `{plugin_id}` 失败：{e}"),
            );
        }
    };

    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::OK);
    let up_headers = upstream.headers().clone();
    let stream = upstream
        .bytes_stream()
        .map(|chunk| chunk.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e)));
    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = status;

    for (k, v) in up_headers.iter() {
        let lower = k.as_str().to_ascii_lowercase();
        if is_hop_by_hop(&lower) {
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(k.as_str().as_bytes()),
            HeaderValue::from_bytes(v.as_bytes()),
        ) {
            resp.headers_mut().append(hn, hv);
        }
    }
    resp
}

async fn bridge_gateway_ws(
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
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) {
            ws_req.headers_mut().insert(hn, hv);
        }
    }
    let Ok((upstream_ws, _)) = tokio_tungstenite::connect_async(ws_req).await else {
        return;
    };
    let (mut client_tx, mut client_rx) = client_ws.split();
    let (mut up_tx, mut up_rx) = upstream_ws.split();

    let c2u = async {
        while let Some(Ok(msg)) = client_rx.next().await {
            let mapped = match msg {
                AxumWsMsg::Text(t) => {
                    tokio_tungstenite::tungstenite::Message::Text(t.to_string().into())
                }
                AxumWsMsg::Binary(b) => tokio_tungstenite::tungstenite::Message::Binary(b),
                AxumWsMsg::Ping(p) => tokio_tungstenite::tungstenite::Message::Ping(p),
                AxumWsMsg::Pong(p) => tokio_tungstenite::tungstenite::Message::Pong(p),
                AxumWsMsg::Close(_) => {
                    let _ = up_tx
                        .send(tokio_tungstenite::tungstenite::Message::Close(None))
                        .await;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subdomain_validation_and_host_extraction() {
        assert_eq!(validate_publish_subdomain("PM").unwrap(), "pm");
        assert_eq!(validate_publish_subdomain("my-app-2").unwrap(), "my-app-2");
        assert!(validate_publish_subdomain("").is_err());
        assert!(validate_publish_subdomain("-bad").is_err());
        assert!(validate_publish_subdomain("bad-").is_err());
        assert!(validate_publish_subdomain("hub").is_err());
        assert!(validate_publish_subdomain("a.b").is_err());

        assert_eq!(
            extract_subdomain_from_host("pm.workstation.mora"),
            Some("pm".to_owned())
        );
        assert_eq!(
            extract_subdomain_from_host("pm.workstation.mora:8088"),
            Some("pm".to_owned())
        );
        assert_eq!(
            extract_subdomain_from_host("pm.workstation.astmora"),
            Some("pm".to_owned())
        );
        assert_eq!(extract_subdomain_from_host("workstation.mora"), None);
        assert_eq!(extract_subdomain_from_host("10.123.45.3:80"), None);
    }

    #[test]
    fn hmac_signing_and_percent_encoding_roundtrip() {
        let id = AstmoraSsoIdentity {
            user_id: "acct_123".to_owned(),
            handle: "alice".to_owned(),
            display_name: "张三 Alice".to_owned(),
            avatar_url: String::new(),
            node_id: "node_abc".to_owned(),
            device_name: "Alice电脑".to_owned(),
            relation: "hubnet".to_owned(),
            role: "member".to_owned(),
        };
        let headers = build_signed_sso_headers("topsecret", "astmora-pm", &id);
        let map: HashMap<&str, String> = headers.into_iter().collect();
        assert_eq!(map["x-astmora-user-id"], "acct_123");
        assert_eq!(map["x-astmora-user-name"], "%E5%BC%A0%E4%B8%89%20Alice");
        assert_eq!(map["x-astmora-auth-sig"].len(), 64);

        let payload = format!(
            "{}\nastmora-pm\nacct_123\nalice\nmember\nhubnet",
            map["x-astmora-auth-ts"]
        );
        assert!(ct_eq(
            &map["x-astmora-auth-sig"],
            &hmac_sha256_hex(b"topsecret", payload.as_bytes())
        ));
    }

    #[test]
    fn route_access_enforces_scope_and_allowlist() {
        let route = AppPublishRoute {
            plugin_id: "astmora-pm".to_owned(),
            enabled: true,
            subdomain: "pm".to_owned(),
            scope: AppPublishScope::Personal,
            access_mode: AppAccessMode::Open,
            passcode_hash: None,
            allowed_accounts: vec![],
            default_role: "member".to_owned(),
            updated_at: String::new(),
        };
        let hubnet_peer = AstmoraSsoIdentity {
            user_id: "u2".to_owned(),
            handle: "bob".to_owned(),
            display_name: "Bob".to_owned(),
            avatar_url: String::new(),
            node_id: "n2".to_owned(),
            device_name: "bob-pc".to_owned(),
            relation: "hubnet".to_owned(),
            role: "member".to_owned(),
        };
        assert!(evaluate_route_access(&route, &hubnet_peer).is_err());

        let mut allow_route = route.clone();
        allow_route.scope = AppPublishScope::Hubnet;
        allow_route.access_mode = AppAccessMode::Allowlist;
        allow_route.allowed_accounts = vec!["alice".to_owned()];
        assert!(evaluate_route_access(&allow_route, &hubnet_peer).is_err());
        allow_route.allowed_accounts.push("bob".to_owned());
        assert_eq!(evaluate_route_access(&allow_route, &hubnet_peer).unwrap(), "member");

        let owner = AstmoraSsoIdentity {
            relation: "owner".to_owned(),
            ..hubnet_peer
        };
        assert_eq!(evaluate_route_access(&allow_route, &owner).unwrap(), "admin");
    }

    #[test]
    fn sensitive_vault_plugin_is_blocked_from_publishing() {
        let ops = PluginPublishMetadata {
            plugin_id: "ops-studio".to_owned(),
            name: "运维工作台".to_owned(),
            description: String::new(),
            category: "ops".to_owned(),
            icon: "server".to_owned(),
            enabled: true,
            runtime_kind: Some("http_service".to_owned()),
            ui_path: None,
            ui_url: None,
            has_native_ui: false,
            has_bundled_ui: true,
            bridge_scopes: vec!["credentials:read".to_owned(), "mesh:read".to_owned()],
        };
        assert!(ops.check_publishable().is_err());

        let pm = PluginPublishMetadata {
            plugin_id: "astmora-pm".to_owned(),
            name: "Astmora 项目管理".to_owned(),
            description: String::new(),
            category: "engineering".to_owned(),
            icon: "folder-kanban".to_owned(),
            enabled: true,
            runtime_kind: Some("http_service".to_owned()),
            ui_path: Some("/ui".to_owned()),
            ui_url: None,
            has_native_ui: false,
            has_bundled_ui: false,
            bridge_scopes: vec![],
        };
        assert!(pm.check_publishable().is_ok());
    }
}
