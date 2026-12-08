use std::{
    collections::HashMap,
    convert::Infallible,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use astmora_mesh::{
    identity::{load_or_create_at, DeviceKeypair},
    proto::{
        CreatePairInviteRequest, DeviceCapabilitiesDto, NodeSummary, PairInviteMode, PeerGrantView,
        PeerRelation, RegisterDeviceRequest,
    },
    EndpointId, HubClient, LoopbackTunnel, MeshNode, MeshNodeConfig, MeshPairUri, PingReport,
    QuicBiIo, Url, WorkbenchStreamHandler, DEFAULT_MAX_XFER_BYTES, SCOPE_COMPUTE, SCOPE_GROUP,
    SCOPE_WORKBENCH, SCOPE_XFER,
};
use axum::{extract::ConnectInfo, http::Extensions, response::IntoResponse, Router};
use futures::{Sink, SinkExt, StreamExt};
use hyper_util::rt::TokioIo;
use qrcode::{
    render::{svg, unicode},
    QrCode,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch, Mutex};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tower::ServiceExt;

use crate::{
    config::ConfigStore,
    llm::{AcpAgentInfo, AcpError, AcpEvent, AcpMcpServer, AcpTurnOutcome, AcpTurnRequest},
    runtime::ToolExecutionOutput,
};

pub const DEFAULT_HUB_URL: &str = "";
pub const INTERNAL_MESH_STATE_KEY: &str = "__astmora.mesh_state";
pub const MESH_DEVICE_PREFIX: &str = "mesh:";

/// Hard cap for any Mesh RPC HTTP response body buffered in memory.
const MAX_MESH_RPC_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Timeout for the remote ACP WebSocket upgrade over a Mesh tunnel.
const MESH_ACP_WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Timeout for control frames (start / cancel / pong / close) on the remote ACP WebSocket.
const MESH_ACP_WS_CONTROL_TIMEOUT: Duration = Duration::from_secs(5);

/// Validates an untrusted identifier that is spliced into a Mesh RPC URL path segment.
/// Rejects traversal, path separators, query/fragment markers, percent-encoding, whitespace and
/// control characters so a peer-controlled value can never escape its path segment.
fn validate_rpc_path_segment<'a>(raw: &'a str, label: &str) -> Result<&'a str, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{label}不能为空"));
    }
    if trimmed.chars().count() > 128 {
        return Err(format!("{label}过长（最多 128 个字符）"));
    }
    if trimmed == "." || trimmed == ".." {
        return Err(format!("{label}非法"));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return Err(format!("{label}含非法字符"));
    }
    Ok(trimmed)
}

fn mcp_ip_is_forbidden(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() || v6.is_unicast_link_local() {
                return true;
            }
            match v6.to_ipv4_mapped() {
                Some(mapped) => {
                    mapped.is_loopback() || mapped.is_unspecified() || mapped.is_link_local()
                }
                None => false,
            }
        }
    }
}

fn hub_ip_is_forbidden(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_unspecified() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if v6.is_unspecified() || v6.is_unicast_link_local() {
                return true;
            }
            match v6.to_ipv4_mapped() {
                Some(mapped) => mapped.is_unspecified() || mapped.is_link_local(),
                None => false,
            }
        }
    }
}

/// Validates an untrusted Hub base URL (env override, pairing URI, or API request).
/// Keeps loopback / LAN hubs working (local `HubServer` integration tests, self-hosted hubs)
/// while rejecting wildcard, link-local and cloud-metadata targets plus userinfo/query noise.
fn validate_mesh_hub_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Hub 地址不能为空".to_owned());
    }
    if trimmed.chars().count() > 512 {
        return Err("Hub 地址过长（最多 512 个字符）".to_owned());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("Hub 地址含控制字符".to_owned());
    }
    let parsed = Url::parse(trimmed).map_err(|e| format!("Hub 地址无效：{e}"))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("Hub 地址仅支持 http/https 协议".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Hub 地址不得包含用户名或密码".to_owned());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Hub 地址不得包含查询串或片段".to_owned());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "Hub 地址缺少主机名".to_owned())?;
    let clean = host.trim().trim_matches(|c| c == '[' || c == ']');
    if clean.is_empty() {
        return Err("Hub 地址缺少主机名".to_owned());
    }
    if let Ok(ip) = clean.parse::<IpAddr>() {
        if hub_ip_is_forbidden(&ip) {
            return Err(format!("Hub 地址指向受限地址：{clean}"));
        }
    }
    Ok(parsed)
}

/// Streams a Mesh RPC response body into memory with a strict byte budget, rejecting oversized
/// bodies both by declared `Content-Length` and by actual accumulated bytes.
async fn read_bounded_response_text(
    resp: reqwest::Response,
    max_bytes: usize,
) -> Result<String, String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(format!(
                "Mesh RPC 响应体过大（{len} 字节，超过 {max_bytes} 字节上限）"
            ));
        }
    }
    let mut buf: Vec<u8> = Vec::new();
    let mut stream = Box::pin(resp.bytes_stream());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("读取 Mesh RPC 响应失败：{e}"))?;
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("Mesh RPC 响应体超过 {max_bytes} 字节上限"));
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8(buf).map_err(|e| format!("Mesh RPC 响应不是合法 UTF-8：{e}"))
}

/// Sends one ACP control frame over the remote Mesh WebSocket under a strict timeout so a
/// half-open remote peer can never block cancellation. Returns whether the frame was flushed.
async fn send_control_frame<S>(tx: &mut S, msg: WsMessage) -> bool
where
    S: Sink<WsMessage> + Unpin,
{
    matches!(
        tokio::time::timeout(MESH_ACP_WS_CONTROL_TIMEOUT, tx.send(msg)).await,
        Ok(Ok(()))
    )
}

/// Closes the remote ACP WebSocket under the same control-frame timeout budget.
async fn close_control_stream<S>(tx: &mut S)
where
    S: Sink<WsMessage> + Unpin,
{
    let _ = tokio::time::timeout(MESH_ACP_WS_CONTROL_TIMEOUT, tx.close()).await;
}

pub fn parse_mesh_node_id(raw: &str) -> Option<&str> {
    let rest = raw.trim().strip_prefix(MESH_DEVICE_PREFIX)?;
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// Checks that an incoming HTTP/WS request arrived over an authenticated `astmora-mesh`
/// mutual-Ed25519 QUIC tunnel (`MeshPeerContext` present) from a same-owner device or a peer
/// explicitly granted `workbench` scope. Never permits plain LAN/loopback callers or
/// collaboration-only `group_peer` nodes.
pub fn is_authorized_mesh_rpc_peer(extensions: &Extensions) -> Option<MeshPeerContext> {
    let ctx = extensions.get::<MeshPeerContext>()?;
    if ctx.is_same_account || ctx.scopes.iter().any(|s| s == SCOPE_WORKBENCH) {
        Some(ctx.clone())
    } else {
        None
    }
}

/// Same-account devices, workbench peers, and compute-share peers.
/// Disk and shell routes must keep using [`is_authorized_mesh_rpc_peer`].
pub fn is_authorized_compute_share_peer(extensions: &Extensions) -> Option<MeshPeerContext> {
    let ctx = extensions.get::<MeshPeerContext>()?;
    if ctx.is_same_account
        || ctx
            .scopes
            .iter()
            .any(|s| s == SCOPE_WORKBENCH || s == SCOPE_COMPUTE)
    {
        Some(ctx.clone())
    } else {
        None
    }
}

fn is_remote_reachable_mcp_server(server: &AcpMcpServer) -> bool {
    let Some((url, _)) = server.http_endpoint() else {
        return false;
    };
    let Ok(parsed) = Url::parse(url.trim()) else {
        return false;
    };
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let clean = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if clean.is_empty() {
        return false;
    }
    if clean == "localhost" || clean.ends_with(".localhost") {
        return false;
    }
    match clean.parse::<IpAddr>() {
        Ok(ip) => !mcp_ip_is_forbidden(&ip),
        Err(_) => true,
    }
}

/// Authenticated peer context injected into Axum request extensions for traffic arriving over
/// `astmora-mesh` (`/astmora/workbench/1`). Presence of this extension proves the request came
/// from a remote Mesh tunnel rather than local loopback.
#[derive(Clone, Debug)]
pub struct MeshPeerContext {
    pub remote_node_id: String,
    pub account_id: String,
    pub is_same_account: bool,
    pub scopes: Vec<String>,
}

/// Shared security check for loopback-only administrative actions (pairing, device revocation,
/// web-access gate, local desktop discovery, Mesh Hub login/grants).
///
/// Any request carrying [`MeshPeerContext`] is strictly rejected even though it runs in-process
/// without a remote TCP socket address.
pub fn is_true_local_request(extensions: &Extensions) -> bool {
    if extensions.get::<MeshPeerContext>().is_some() {
        return false;
    }
    match extensions.get::<ConnectInfo<SocketAddr>>() {
        Some(ConnectInfo(addr)) => addr.ip().is_loopback(),
        // In-process unit/oneshot tests without ConnectInfo stay permitted when MeshPeerContext is absent.
        None => true,
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MeshPersistedState {
    #[serde(default)]
    pub hub_url: String,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub account_handle: Option<String>,
    #[serde(default)]
    pub session_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_key: Option<String>,
    #[serde(default)]
    pub anonymous: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub user_disabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActiveTunnelView {
    pub node_id: String,
    pub local_url: String,
    pub ws_url: String,
    pub opened_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshStatusView {
    pub node_id: String,
    pub device_name: String,
    pub hub_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_handle: Option<String>,
    #[serde(default)]
    pub auth_mode: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default)]
    pub active_tunnels: Vec<ActiveTunnelView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshPairInviteView {
    pub code: String,
    pub expires_at: String,
    pub scopes: Vec<String>,
    #[serde(default)]
    pub mode: PairInviteMode,
    pub pair_uri: String,
    pub qr_svg: String,
    pub qr_ascii: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshTunnelResponse {
    pub node_id: String,
    pub local_url: String,
    pub ws_url: String,
}

struct OpenTunnelEntry {
    tunnel: LoopbackTunnel,
    local_url: String,
    ws_url: String,
    opened_at: String,
}

struct MeshInner {
    identity: DeviceKeypair,
    persisted: MeshPersistedState,
    status: String,
    relay_url: Option<String>,
    last_error: Option<String>,
    tunnels: HashMap<String, OpenTunnelEntry>,
    capabilities: DeviceCapabilitiesDto,
}

#[derive(Default)]
struct MeshPeerCache {
    self_node_id: String,
    nodes: Vec<NodeSummary>,
    acp_agents: HashMap<String, Vec<AcpAgentInfo>>,
    workspaces: HashMap<String, String>,
    compute_catalogs: Vec<Value>,
    compute_catalogs_at: Option<Instant>,
}

#[derive(Clone)]
pub struct MeshManager {
    inner: Arc<Mutex<MeshInner>>,
    /// Held independently from `inner` so slow Mesh network I/O never blocks `status_view`,
    /// `close_tunnel` or other concurrent in-memory operations. Never nest the two locks.
    node: Arc<tokio::sync::RwLock<Option<MeshNode>>>,
    store: ConfigStore,
    home: PathBuf,
    router_slot: Arc<RwLock<Option<Router>>>,
    peer_cache: Arc<RwLock<MeshPeerCache>>,
    http: reqwest::Client,
}

pub fn resolve_default_hub_url() -> String {
    std::env::var("ASTMORA_HUB_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| validate_mesh_hub_url(s).is_ok())
        .unwrap_or_else(|| DEFAULT_HUB_URL.to_owned())
}

fn is_ephemeral_home(home: &Path) -> bool {
    home.starts_with(std::env::temp_dir())
        || home.starts_with(Path::new("/tmp"))
        || home
            .components()
            .any(|c| c.as_os_str() == std::ffi::OsStr::new(".fixture"))
}

fn is_loopback_hub_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let clean = host.trim().trim_matches(|c| c == '[' || c == ']');
    if clean.eq_ignore_ascii_case("localhost") {
        return true;
    }
    clean.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

impl MeshManager {
    pub fn new(store: ConfigStore, home: PathBuf) -> Self {
        Self::new_with_capabilities(store, home, DeviceCapabilitiesDto::default())
    }

    pub fn new_with_capabilities(
        store: ConfigStore,
        home: PathBuf,
        capabilities: DeviceCapabilitiesDto,
    ) -> Self {
        let identity = load_or_create_at(&home).unwrap_or_else(|err| {
            tracing::warn!(%err, home = %home.display(), "failed to load device.key; using ephemeral keypair");
            DeviceKeypair::generate("astmora-host")
        });

        let mut persisted = store
            .load_internal_json::<MeshPersistedState>(INTERNAL_MESH_STATE_KEY)
            .ok()
            .flatten()
            .unwrap_or_default();
        if persisted.hub_url.trim().is_empty() {
            persisted.hub_url = resolve_default_hub_url();
        } else {
            persisted.hub_url = persisted.hub_url.trim().trim_end_matches('/').to_owned();
        }

        let self_node_id = identity.node_id_str();
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            inner: Arc::new(Mutex::new(MeshInner {
                identity,
                persisted,
                status: "disabled".to_owned(),
                relay_url: None,
                last_error: None,
                tunnels: HashMap::new(),
                capabilities,
            })),
            node: Arc::new(tokio::sync::RwLock::new(None)),
            store,
            home,
            router_slot: Arc::new(RwLock::new(None)),
            peer_cache: Arc::new(RwLock::new(MeshPeerCache {
                self_node_id,
                ..Default::default()
            })),
            http,
        }
    }

    pub async fn node_id(&self) -> String {
        self.inner.lock().await.identity.node_id_str()
    }

    pub async fn attach_router(&self, router: Router) {
        *self.router_slot.write().unwrap_or_else(|e| e.into_inner()) = Some(router);
        let slot = self.node.read().await;
        if let Some(node) = slot.as_ref() {
            node.set_workbench_handler(Some(in_process_axum_handler(self.router_slot.clone())));
        }
    }

    pub async fn update_capabilities(&self, capabilities: DeviceCapabilitiesDto) {
        let mut guard = self.inner.lock().await;
        guard.capabilities = capabilities;
    }

    pub async fn status_view(&self) -> MeshStatusView {
        let guard = self.inner.lock().await;
        Self::build_status_view(&guard)
    }

    fn build_status_view(guard: &MeshInner) -> MeshStatusView {
        let active_tunnels = guard
            .tunnels
            .iter()
            .map(|(node_id, t)| ActiveTunnelView {
                node_id: node_id.clone(),
                local_url: t.local_url.clone(),
                ws_url: t.ws_url.clone(),
                opened_at: t.opened_at.clone(),
            })
            .collect();
        let auth_mode = if guard.persisted.session_token.is_some() {
            "account"
        } else if guard.persisted.anonymous {
            "anonymous"
        } else {
            "none"
        }
        .to_owned();
        MeshStatusView {
            node_id: guard.identity.node_id_str(),
            device_name: guard.identity.name.clone(),
            hub_url: guard.persisted.hub_url.clone(),
            account_id: guard.persisted.account_id.clone(),
            account_handle: guard.persisted.account_handle.clone(),
            auth_mode,
            status: guard.status.clone(),
            relay_url: guard.relay_url.clone(),
            last_error: guard.last_error.clone(),
            active_tunnels,
        }
    }

    fn save_persisted(&self, persisted: &MeshPersistedState) {
        let _ = self.store.save_internal_json(
            INTERNAL_MESH_STATE_KEY,
            "Persisted Astmora Mesh Hub binding state",
            persisted,
        );
    }

    pub async fn start_if_configured(&self) {
        if std::env::var("ASTMORA_MESH_DISABLE").as_deref() == Ok("1") {
            return;
        }
        enum BootAction {
            Account {
                hub_url: String,
                token: String,
                identity: DeviceKeypair,
                caps: DeviceCapabilitiesDto,
            },
            Anonymous {
                hub_url: String,
                access_key: Option<String>,
                identity: DeviceKeypair,
                caps: DeviceCapabilitiesDto,
            },
            AutoEnroll {
                hub_url: String,
            },
        }

        let action = {
            let mut guard = self.inner.lock().await;
            if guard.persisted.user_disabled {
                return;
            }
            if guard.persisted.enabled {
                if let Some(token) = guard.persisted.session_token.clone() {
                    guard.status = "connecting".to_owned();
                    BootAction::Account {
                        hub_url: guard.persisted.hub_url.clone(),
                        token,
                        identity: guard.identity.clone(),
                        caps: guard.capabilities.clone(),
                    }
                } else if guard.persisted.anonymous {
                    guard.status = "connecting".to_owned();
                    BootAction::Anonymous {
                        hub_url: guard.persisted.hub_url.clone(),
                        access_key: guard.persisted.access_key.clone(),
                        identity: guard.identity.clone(),
                        caps: guard.capabilities.clone(),
                    }
                } else {
                    return;
                }
            } else if guard.persisted.session_token.is_none() {
                let hub_url = guard.persisted.hub_url.trim().to_owned();
                if hub_url.is_empty() {
                    return;
                }
                if is_ephemeral_home(&self.home)
                    && !is_loopback_hub_url(&hub_url)
                    && std::env::var("ASTMORA_MESH_ALLOW_TEMP_AUTO_ENROLL").as_deref() != Ok("1")
                {
                    tracing::info!(
                        home = %self.home.display(),
                        hub = %hub_url,
                        "skipping astmora-mesh auto-enroll for ephemeral home against non-loopback hub"
                    );
                    return;
                }
                BootAction::AutoEnroll { hub_url }
            } else {
                return;
            }
        };

        match action {
            BootAction::AutoEnroll { hub_url } => {
                match self.connect_anonymous(Some(hub_url), None, None).await {
                    Ok(view) => {
                        tracing::info!(
                            node_id = %view.node_id,
                            hub = %view.hub_url,
                            relay = ?view.relay_url,
                            "astmora-mesh auto-enrolled in accountless mode"
                        );
                    }
                    Err(err) => {
                        tracing::debug!(%err, "astmora-mesh auto-enroll skipped/unavailable on startup");
                    }
                }
            }
            BootAction::Account {
                hub_url,
                token,
                identity,
                caps,
            } => {
                let parsed_hub = match Url::parse(&hub_url) {
                    Ok(u) => u,
                    Err(err) => {
                        let mut guard = self.inner.lock().await;
                        guard.status = "error".to_owned();
                        guard.last_error = Some(format!("invalid hub url: {err}"));
                        return;
                    }
                };
                match self
                    .boot_node(parsed_hub, Some(token), None, identity, caps)
                    .await
                {
                    Ok(view) => {
                        tracing::info!(
                            node_id = %view.node_id,
                            hub = %view.hub_url,
                            relay = ?view.relay_url,
                            "astmora-mesh node online"
                        );
                    }
                    Err(err) => {
                        tracing::warn!(%err, "failed to connect astmora-mesh on startup");
                        let mut guard = self.inner.lock().await;
                        guard.status = "error".to_owned();
                        guard.last_error = Some(err);
                    }
                }
            }
            BootAction::Anonymous {
                hub_url,
                access_key,
                identity,
                caps,
            } => {
                let parsed_hub = match Url::parse(&hub_url) {
                    Ok(u) => u,
                    Err(err) => {
                        let mut guard = self.inner.lock().await;
                        guard.status = "error".to_owned();
                        guard.last_error = Some(format!("invalid hub url: {err}"));
                        return;
                    }
                };
                match self
                    .boot_node(parsed_hub, None, access_key, identity, caps)
                    .await
                {
                    Ok(view) => {
                        tracing::info!(
                            node_id = %view.node_id,
                            hub = %view.hub_url,
                            relay = ?view.relay_url,
                            "astmora-mesh anonymous node online"
                        );
                    }
                    Err(err) => {
                        tracing::warn!(%err, "failed to connect anonymous astmora-mesh on startup");
                        let mut guard = self.inner.lock().await;
                        guard.status = "error".to_owned();
                        guard.last_error = Some(err);
                    }
                }
            }
        }
    }

    async fn boot_node(
        &self,
        hub_url: Url,
        session_token: Option<String>,
        access_key: Option<String>,
        identity: DeviceKeypair,
        capabilities: DeviceCapabilitiesDto,
    ) -> Result<MeshStatusView, String> {
        let hub_client = HubClient::new(hub_url.clone(), identity.secret_key.clone())
            .map_err(|e| format!("create hub client: {e}"))?;
        let reg_req = RegisterDeviceRequest {
            name: identity.name.clone(),
            legacy_device_id: identity.legacy_device_id.clone(),
            machine_id: astmora_mesh::compute_machine_id(&self.home),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            capabilities: capabilities.clone(),
        };

        let enrolled_account_id = if session_token.is_some() {
            hub_client.set_session_token(session_token.clone());
            let dev = hub_client
                .register_device(&reg_req)
                .await
                .map_err(|e| format!("register device with hub failed: {e}"))?;
            dev.account_id
        } else {
            hub_client.set_access_key(access_key.clone());
            let dev = hub_client
                .enroll_device(&reg_req)
                .await
                .map_err(|e| format!("anonymous enroll with hub failed: {e}"))?;
            dev.account_id
        };

        {
            let mut guard = self.inner.lock().await;
            guard.persisted.account_id = Some(enrolled_account_id);
            self.save_persisted(&guard.persisted);
        }

        let xfer_dir = self.home.join("mesh-xfer");
        let mut cfg = MeshNodeConfig::new(hub_url, identity, xfer_dir);
        cfg.capabilities = capabilities;
        cfg.max_xfer_bytes = DEFAULT_MAX_XFER_BYTES;

        let node = MeshNode::start_with_session(cfg, session_token)
            .await
            .map_err(|e| format!("start mesh endpoint failed: {e}"))?;
        node.hub_client().set_access_key(access_key);
        node.set_workbench_handler(Some(in_process_axum_handler(self.router_slot.clone())));
        let _ = node.sync_authorizations().await;

        let relay_url = node.relay_url().to_string();

        let (prev_tunnels, view) = {
            let mut guard = self.inner.lock().await;
            let prev_tunnels: Vec<OpenTunnelEntry> =
                guard.tunnels.drain().map(|(_, v)| v).collect();
            guard.status = "ready".to_owned();
            guard.relay_url = Some(relay_url);
            guard.last_error = None;
            (prev_tunnels, Self::build_status_view(&guard))
        };

        let prev_node = self.node.write().await.replace(node);

        for entry in prev_tunnels {
            entry.tunnel.shutdown().await;
        }
        if let Some(old) = prev_node {
            old.shutdown().await;
        }

        Ok(view)
    }

    pub async fn connect_anonymous(
        &self,
        hub_url: Option<String>,
        device_name: Option<String>,
        access_key: Option<String>,
    ) -> Result<MeshStatusView, String> {
        let (clean_hub, resolved_key, identity, caps) = {
            let mut guard = self.inner.lock().await;
            if let Some(name) = device_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                guard.identity.name = name.chars().take(64).collect();
                let _ = astmora_mesh::identity::save_device_keypair(
                    &astmora_mesh::identity::device_key_path(&self.home),
                    &guard.identity,
                );
            }
            let hub = hub_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.trim_end_matches('/').to_owned())
                .unwrap_or_else(|| {
                    if guard.persisted.hub_url.trim().is_empty() {
                        resolve_default_hub_url()
                    } else {
                        guard.persisted.hub_url.clone()
                    }
                });
            let key = access_key
                .and_then(|k| {
                    let t = k.trim().to_owned();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t)
                    }
                })
                .or_else(|| guard.persisted.access_key.clone())
                .or_else(|| {
                    std::env::var("ASTMORA_HUB_ACCESS_KEY")
                        .ok()
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                });

            guard.status = "connecting".to_owned();
            guard.last_error = None;
            (hub, key, guard.identity.clone(), guard.capabilities.clone())
        };

        let parsed_hub = validate_mesh_hub_url(&clean_hub)?;

        let prev_persisted = {
            let mut guard = self.inner.lock().await;
            let prev = guard.persisted.clone();
            guard.persisted = MeshPersistedState {
                hub_url: clean_hub,
                account_id: None,
                account_handle: None,
                session_token: None,
                access_key: resolved_key.clone(),
                anonymous: true,
                enabled: true,
                user_disabled: false,
            };
            self.save_persisted(&guard.persisted);
            prev
        };

        match self
            .boot_node(parsed_hub, None, resolved_key, identity, caps)
            .await
        {
            Ok(view) => Ok(view),
            Err(err) => {
                let mut guard = self.inner.lock().await;
                guard.persisted = prev_persisted;
                self.save_persisted(&guard.persisted);
                guard.status = "error".to_owned();
                guard.last_error = Some(err.clone());
                Err(err)
            }
        }
    }

    pub async fn hub_auth(
        &self,
        register: bool,
        hub_url: Option<String>,
        handle: String,
        password: String,
        device_name: Option<String>,
    ) -> Result<MeshStatusView, String> {
        let clean_hub = hub_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_owned())
            .unwrap_or_else(resolve_default_hub_url);
        let parsed_hub = validate_mesh_hub_url(&clean_hub)?;

        let clean_handle = handle.trim();
        if clean_handle.is_empty() || password.len() < 6 {
            return Err("账号名不能为空且密码至少 6 位".into());
        }

        let (mut identity, caps) = {
            let mut guard = self.inner.lock().await;
            if let Some(name) = device_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                guard.identity.name = name.chars().take(64).collect();
                let _ = astmora_mesh::identity::save_device_keypair(
                    &astmora_mesh::identity::device_key_path(&self.home),
                    &guard.identity,
                );
            }
            guard.status = "connecting".to_owned();
            guard.last_error = None;
            (guard.identity.clone(), guard.capabilities.clone())
        };
        let _ = &mut identity;

        let client = HubClient::new(parsed_hub.clone(), identity.secret_key.clone())
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        let auth = if register {
            client
                .register_account(clean_handle, &password)
                .await
                .map_err(|e| format!("注册 Hub 账号失败：{e}"))?
        } else {
            client
                .login(clean_handle, &password)
                .await
                .map_err(|e| format!("登录 Hub 账号失败：{e}"))?
        };

        {
            let mut guard = self.inner.lock().await;
            guard.persisted = MeshPersistedState {
                hub_url: clean_hub,
                account_id: Some(auth.account_id),
                account_handle: Some(auth.handle),
                session_token: Some(auth.session_token.clone()),
                access_key: None,
                anonymous: false,
                enabled: true,
                user_disabled: false,
            };
            self.save_persisted(&guard.persisted);
        }

        match self
            .boot_node(parsed_hub, Some(auth.session_token), None, identity, caps)
            .await
        {
            Ok(view) => Ok(view),
            Err(err) => {
                let mut guard = self.inner.lock().await;
                guard.status = "error".to_owned();
                guard.last_error = Some(err.clone());
                Err(err)
            }
        }
    }

    pub async fn hub_logout(&self) -> Result<MeshStatusView, String> {
        let (prev_tunnels, view) = {
            let mut guard = self.inner.lock().await;
            let prev_tunnels: Vec<OpenTunnelEntry> =
                guard.tunnels.drain().map(|(_, v)| v).collect();
            guard.persisted.session_token = None;
            guard.persisted.account_id = None;
            guard.persisted.account_handle = None;
            guard.persisted.access_key = None;
            guard.persisted.anonymous = false;
            guard.persisted.enabled = false;
            guard.persisted.user_disabled = true;
            guard.status = "disabled".to_owned();
            guard.relay_url = None;
            guard.last_error = None;
            self.save_persisted(&guard.persisted);
            (prev_tunnels, Self::build_status_view(&guard))
        };

        let prev_node = self.node.write().await.take();
        {
            let mut cache = self.peer_cache.write().unwrap_or_else(|e| e.into_inner());
            cache.nodes.clear();
            cache.acp_agents.clear();
            cache.workspaces.clear();
        }

        for entry in prev_tunnels {
            entry.tunnel.shutdown().await;
        }
        if let Some(node) = prev_node {
            let _ = node.hub_client().logout().await;
            node.shutdown().await;
        }
        Ok(view)
    }

    pub async fn active_hub_client(&self) -> Result<Arc<HubClient>, String> {
        let slot = self.node.read().await;
        let node = slot
            .as_ref()
            .ok_or_else(|| "Mesh 尚未连接，请先登录 Astmora Hub".to_owned())?;
        Ok(node.hub_client().clone())
    }

    pub async fn list_nodes(&self) -> Result<Vec<NodeSummary>, String> {
        let hub = self.active_hub_client().await?;
        let resp = hub
            .list_nodes()
            .await
            .map_err(|e| format!("查询 Mesh 节点列表失败：{e}"))?;
        self.update_cached_nodes(&resp.nodes);
        Ok(resp.nodes)
    }

    fn update_cached_nodes(&self, nodes: &[NodeSummary]) {
        let mut cache = self.peer_cache.write().unwrap_or_else(|e| e.into_inner());
        cache.nodes = nodes.to_vec();
        let known: std::collections::HashSet<&str> =
            nodes.iter().map(|n| n.node_id.as_str()).collect();
        cache.workspaces.retain(|k, _| known.contains(k.as_str()));
        cache.acp_agents.retain(|k, _| known.contains(k.as_str()));
        for node in nodes {
            if let Some(ws) = node
                .capabilities
                .extra
                .get("workspace")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                cache
                    .workspaces
                    .entry(node.node_id.clone())
                    .or_insert_with(|| ws.to_owned());
            }
        }
    }

    pub fn self_node_id_cached(&self) -> String {
        self.peer_cache
            .read()
            .map(|c| c.self_node_id.clone())
            .unwrap_or_default()
    }

    pub fn cached_remote_workbench_nodes(&self) -> Vec<NodeSummary> {
        let Ok(cache) = self.peer_cache.read() else {
            return Vec::new();
        };
        cache
            .nodes
            .iter()
            .filter(|n| {
                n.node_id != cache.self_node_id
                    && (n.relation == PeerRelation::SelfAccount
                        || n.scopes.iter().any(|s| s == SCOPE_WORKBENCH))
            })
            .cloned()
            .collect()
    }

    /// Same-account machines and external peers granted only (or also) `compute`.
    pub fn cached_compute_share_nodes(&self) -> Vec<NodeSummary> {
        let Ok(cache) = self.peer_cache.read() else {
            return Vec::new();
        };
        cache
            .nodes
            .iter()
            .filter(|n| {
                n.node_id != cache.self_node_id
                    && (n.relation == PeerRelation::SelfAccount
                        || n.scopes.iter().any(|s| s == SCOPE_COMPUTE))
            })
            .cloned()
            .collect()
    }

    pub fn compute_catalogs(&self) -> Option<(Instant, Vec<Value>)> {
        let cache = self.peer_cache.read().ok()?;
        let fetched_at = cache.compute_catalogs_at?;
        Some((fetched_at, cache.compute_catalogs.clone()))
    }

    pub fn set_compute_catalogs(&self, peers: Vec<Value>) {
        if let Ok(mut cache) = self.peer_cache.write() {
            cache.compute_catalogs = peers;
            cache.compute_catalogs_at = Some(Instant::now());
        }
    }

    pub async fn has_node(&self) -> bool {
        self.node.read().await.is_some()
    }

    pub fn cached_node(&self, node_id: &str) -> Option<NodeSummary> {
        let clean = node_id.trim();
        let cache = self.peer_cache.read().ok()?;
        cache
            .nodes
            .iter()
            .find(|n| n.node_id.eq_ignore_ascii_case(clean))
            .cloned()
    }

    pub fn cached_workspace(&self, node_id: &str) -> Option<String> {
        let clean = node_id.trim();
        let cache = self.peer_cache.read().ok()?;
        if let Some(ws) = cache.workspaces.get(clean) {
            if !ws.trim().is_empty() {
                return Some(ws.clone());
            }
        }
        cache
            .nodes
            .iter()
            .find(|n| n.node_id.eq_ignore_ascii_case(clean))
            .and_then(|n| {
                n.capabilities
                    .extra
                    .get("workspace")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            })
    }

    pub fn cached_acp_agents(&self, node_id: &str) -> Vec<AcpAgentInfo> {
        let clean = node_id.trim();
        let Ok(cache) = self.peer_cache.read() else {
            return Vec::new();
        };
        if let Some(list) = cache.acp_agents.get(clean) {
            return list.clone();
        }
        cache
            .nodes
            .iter()
            .find(|n| n.node_id.eq_ignore_ascii_case(clean))
            .map(|n| {
                n.capabilities
                    .acp_agents
                    .iter()
                    .map(|id| AcpAgentInfo {
                        id: id.clone(),
                        name: id.clone(),
                        available: true,
                        modes: Vec::new(),
                        models: Vec::new(),
                        current_mode: None,
                        current_model: None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Background task that keeps cached remote Mesh peer presence, workspaces, and ACP catalogs
    /// warm for synchronous runtime lookups (`RemoteWorkspaceExecutor::device_context`,
    /// `RemoteAcpExecutor::list_agents`, `/api/clients`, `/api/devices`).
    pub fn spawn_peer_sync(&self) -> tokio::task::JoinHandle<()> {
        let manager = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let mut ticker = tokio::time::interval(Duration::from_secs(30));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                if let Ok(nodes) = manager.list_nodes().await {
                    let self_id = manager.self_node_id_cached();
                    for node in nodes {
                        let allowed = node.node_id != self_id
                            && node.online
                            && (node.relation == PeerRelation::SelfAccount
                                || node.scopes.iter().any(|s| s == SCOPE_WORKBENCH));
                        if !allowed {
                            continue;
                        }
                        let _ = manager.fetch_remote_info(&node.node_id).await;
                    }
                }
            }
        })
    }

    async fn rpc_post_json(
        &self,
        node_id: &str,
        path: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let mut last_err = String::new();
        for attempt in 0..2 {
            let tunnel = self.open_tunnel(node_id).await?;
            let url = format!("{}{}", tunnel.local_url.trim_end_matches('/'), path);
            match self
                .http
                .post(&url)
                .json(body)
                .timeout(timeout)
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status();
                    let text =
                        read_bounded_response_text(resp, MAX_MESH_RPC_RESPONSE_BYTES).await?;
                    if status.is_success() {
                        return serde_json::from_str::<Value>(&text)
                            .map_err(|e| format!("Mesh RPC 响应解析失败：{e}"));
                    }
                    let msg = serde_json::from_str::<Value>(&text)
                        .ok()
                        .and_then(|v| {
                            v.get("error")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                        })
                        .unwrap_or_else(|| text.chars().take(240).collect());
                    return Err(format!("Mesh RPC HTTP {status}: {msg}"));
                }
                Err(err) => {
                    last_err = format!("Mesh RPC 请求失败：{err}");
                    if attempt == 0 {
                        let _ = self.close_tunnel(node_id).await;
                        continue;
                    }
                }
            }
        }
        Err(last_err)
    }

    async fn rpc_get_json(
        &self,
        node_id: &str,
        path: &str,
        timeout: Duration,
    ) -> Result<Value, String> {
        let mut last_err = String::new();
        for attempt in 0..2 {
            let tunnel = self.open_tunnel(node_id).await?;
            let url = format!("{}{}", tunnel.local_url.trim_end_matches('/'), path);
            match self.http.get(&url).timeout(timeout).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    let text =
                        read_bounded_response_text(resp, MAX_MESH_RPC_RESPONSE_BYTES).await?;
                    if status.is_success() {
                        return serde_json::from_str::<Value>(&text)
                            .map_err(|e| format!("Mesh RPC 响应解析失败：{e}"));
                    }
                    let msg = serde_json::from_str::<Value>(&text)
                        .ok()
                        .and_then(|v| {
                            v.get("error")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                        })
                        .unwrap_or_else(|| text.chars().take(240).collect());
                    return Err(format!("Mesh RPC HTTP {status}: {msg}"));
                }
                Err(err) => {
                    last_err = format!("Mesh RPC 请求失败：{err}");
                    if attempt == 0 {
                        let _ = self.close_tunnel(node_id).await;
                        continue;
                    }
                }
            }
        }
        Err(last_err)
    }

    pub async fn fetch_remote_info(&self, node_id: &str) -> Result<Value, String> {
        let clean = node_id.trim();
        let val = self
            .rpc_get_json(clean, "/api/mesh/rpc/info", Duration::from_secs(10))
            .await?;
        let mut cache = self.peer_cache.write().unwrap_or_else(|e| e.into_inner());
        if let Some(ws) = val
            .get("workspace")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cache.workspaces.insert(clean.to_owned(), ws.to_owned());
        }
        if let Some(arr) = val.get("acp_agents") {
            if let Ok(parsed) = serde_json::from_value::<Vec<AcpAgentInfo>>(arr.clone()) {
                cache.acp_agents.insert(clean.to_owned(), parsed);
            }
        }
        Ok(val)
    }

    pub async fn execute_workspace_tool(
        &self,
        node_id: &str,
        tool_name: &str,
        arguments: &Value,
    ) -> ToolExecutionOutput {
        let payload = json!({
            "name": tool_name,
            "arguments": arguments,
        });
        match self
            .rpc_post_json(
                node_id.trim(),
                "/api/mesh/rpc/tool",
                &payload,
                Duration::from_secs(315),
            )
            .await
        {
            Ok(val) => {
                let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
                let content = val
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let error_code = val
                    .get("error_code")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let tool_path = val
                    .get("tool_path")
                    .and_then(Value::as_str)
                    .map(|p| format!("mesh:{}:{p}", node_id.trim()));
                let tool_paths = val
                    .get("tool_paths")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|p| format!("mesh:{}:{p}", node_id.trim()))
                            .collect()
                    })
                    .unwrap_or_default();
                ToolExecutionOutput {
                    ok,
                    content,
                    images: Vec::new(),
                    tool_path,
                    tool_paths,
                    fork_done_summary: None,
                    compact_applied: None,
                    error_code,
                    spilled_path: None,
                }
            }
            Err(err) => ToolExecutionOutput::err(format!(
                "Mesh 远端节点 '{}' 执行 `{tool_name}` 失败：{err}",
                node_id.trim()
            )),
        }
    }

    pub async fn fetch_remote_acp_agents(
        &self,
        node_id: &str,
        refresh: bool,
    ) -> Result<Vec<AcpAgentInfo>, String> {
        let clean = node_id.trim();
        let path = if refresh {
            "/api/mesh/rpc/acp/agents?refresh=true"
        } else {
            "/api/mesh/rpc/acp/agents"
        };
        let val = self
            .rpc_get_json(clean, path, Duration::from_secs(15))
            .await?;
        let agents_val = val.get("agents").cloned().unwrap_or_else(|| json!([]));
        let agents: Vec<AcpAgentInfo> = serde_json::from_value(agents_val)
            .map_err(|e| format!("解析远端 ACP 列表失败：{e}"))?;
        self.peer_cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .acp_agents
            .insert(clean.to_owned(), agents.clone());
        Ok(agents)
    }

    pub async fn probe_remote_acp_agent(
        &self,
        node_id: &str,
        acp_agent: &str,
        refresh: bool,
    ) -> Result<Option<AcpAgentInfo>, String> {
        let clean = node_id.trim();
        let safe_agent = validate_rpc_path_segment(acp_agent, "ACP 代理 ID")?;
        let path = format!(
            "/api/mesh/rpc/acp/agents/{}/probe?refresh={}",
            safe_agent,
            if refresh { "true" } else { "false" }
        );
        let val = self
            .rpc_post_json(clean, &path, &json!({}), Duration::from_secs(25))
            .await?;
        let info: AcpAgentInfo =
            serde_json::from_value(val).map_err(|e| format!("解析远端 ACP 探测结果失败：{e}"))?;
        let mut cache = self.peer_cache.write().unwrap_or_else(|e| e.into_inner());
        let entry = cache.acp_agents.entry(clean.to_owned()).or_default();
        if let Some(slot) = entry.iter_mut().find(|a| a.id == info.id) {
            *slot = info.clone();
        } else {
            entry.push(info.clone());
        }
        Ok(Some(info))
    }

    pub async fn run_remote_acp_turn(
        &self,
        node_id: &str,
        mut request: AcpTurnRequest,
        events: Option<mpsc::UnboundedSender<AcpEvent>>,
        mut cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<AcpTurnOutcome, AcpError> {
        if cancel.as_deref().is_some_and(|rx| *rx.borrow()) {
            return Err(AcpError::Stopped);
        }
        // Preserve the local loopback `astmora-core` HTTP MCP bridge locally so we can
        // serve reverse `mcp_request` frames over the Mesh ACP WebSocket without exposing
        // our local bearer token or loopback URL to the remote peer.
        let local_mcp_bridge: Option<(String, Option<String>)> = request
            .mcp_servers
            .iter()
            .find(|srv| srv.name == "astmora-core" && !is_remote_reachable_mcp_server(srv))
            .and_then(|srv| {
                srv.http_endpoint()
                    .map(|(url, tok)| (url.to_owned(), tok.map(ToOwned::to_owned)))
            });
        request.mcp_servers.retain(is_remote_reachable_mcp_server);

        let clean = node_id.trim();
        let mut ws_stream = None;
        let mut connect_err = String::new();
        for attempt in 0..2 {
            if cancel.as_deref().is_some_and(|rx| *rx.borrow()) {
                return Err(AcpError::Stopped);
            }
            let tunnel = self
                .open_tunnel(clean)
                .await
                .map_err(AcpError::Unavailable)?;
            let ws_url = format!(
                "{}/api/mesh/rpc/acp/turn/ws",
                tunnel
                    .local_url
                    .trim_end_matches('/')
                    .replacen("http://", "ws://", 1)
                    .replacen("https://", "wss://", 1)
            );
            let connected = match cancel.as_deref_mut() {
                Some(rx) => {
                    tokio::select! {
                        biased;
                        changed = rx.changed() => {
                            if changed.is_ok() && *rx.borrow() {
                                return Err(AcpError::Stopped);
                            }
                            tokio::time::timeout(
                                MESH_ACP_WS_CONNECT_TIMEOUT,
                                tokio_tungstenite::connect_async(&ws_url),
                            )
                            .await
                        }
                        res = tokio::time::timeout(
                            MESH_ACP_WS_CONNECT_TIMEOUT,
                            tokio_tungstenite::connect_async(&ws_url),
                        ) => res,
                    }
                }
                None => {
                    tokio::time::timeout(
                        MESH_ACP_WS_CONNECT_TIMEOUT,
                        tokio_tungstenite::connect_async(&ws_url),
                    )
                    .await
                }
            };
            match connected {
                Ok(Ok((stream, _))) => {
                    ws_stream = Some(stream);
                    break;
                }
                Ok(Err(err)) => {
                    connect_err = format!("连接远端 Mesh ACP 隧道失败：{err}");
                }
                Err(_) => {
                    connect_err = "连接远端 Mesh ACP 隧道超时".to_owned();
                }
            }
            if attempt == 0 {
                let _ = self.close_tunnel(clean).await;
            }
        }
        let Some(stream) = ws_stream else {
            return Err(AcpError::Unavailable(connect_err));
        };

        let (mut ws_tx, mut ws_rx) = stream.split();
        let start_frame = json!({
            "type": "start",
            "request": request,
            "mcp_tunnel": local_mcp_bridge.is_some(),
        })
        .to_string();
        tokio::time::timeout(
            MESH_ACP_WS_CONTROL_TIMEOUT,
            ws_tx.send(WsMessage::Text(start_frame.into())),
        )
        .await
        .map_err(|_| AcpError::Unavailable("发送 Mesh ACP 请求超时".to_owned()))?
        .map_err(|e| AcpError::Unavailable(format!("发送 Mesh ACP 请求失败：{e}")))?;

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsMessage>();
        let mut mcp_tasks = tokio::task::JoinSet::new();

        loop {
            let next_msg = if let Some(rx) = cancel.as_deref_mut() {
                if *rx.borrow() {
                    mcp_tasks.abort_all();
                    let _ = send_control_frame(
                        &mut ws_tx,
                        WsMessage::Text(json!({ "type": "cancel" }).to_string().into()),
                    )
                    .await;
                    close_control_stream(&mut ws_tx).await;
                    return Err(AcpError::Stopped);
                }
                tokio::select! {
                    biased;
                    changed = rx.changed() => {
                        if changed.is_ok() && *rx.borrow() {
                            mcp_tasks.abort_all();
                            let _ = send_control_frame(
                                &mut ws_tx,
                                WsMessage::Text(json!({ "type": "cancel" }).to_string().into()),
                            )
                            .await;
                            close_control_stream(&mut ws_tx).await;
                            return Err(AcpError::Stopped);
                        }
                        continue;
                    }
                    Some(outbound) = out_rx.recv() => {
                        let _ = send_control_frame(&mut ws_tx, outbound).await;
                        continue;
                    }
                    msg = ws_rx.next() => msg,
                }
            } else {
                tokio::select! {
                    biased;
                    Some(outbound) = out_rx.recv() => {
                        let _ = send_control_frame(&mut ws_tx, outbound).await;
                        continue;
                    }
                    msg = ws_rx.next() => msg,
                }
            };

            let Some(msg) = next_msg else {
                mcp_tasks.abort_all();
                return Err(AcpError::Process("远端 Mesh ACP 流提前关闭".into()));
            };
            let msg = msg.map_err(|e| {
                mcp_tasks.abort_all();
                AcpError::Process(format!("Mesh ACP 流读取失败：{e}"))
            })?;
            match msg {
                WsMessage::Text(text) => {
                    let Ok(val) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    match val.get("type").and_then(Value::as_str).unwrap_or("") {
                        "event" => {
                            if let Some(ev_val) = val.get("event") {
                                if let Ok(ev) = serde_json::from_value::<AcpEvent>(ev_val.clone()) {
                                    if let Some(ref tx) = events {
                                        let _ = tx.send(ev);
                                    }
                                }
                            }
                        }
                        "mcp_request" => {
                            let req_id = val
                                .get("requestId")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            let payload = val.get("payload").cloned().unwrap_or(Value::Null);
                            let Some((bridge_url, bridge_token)) = local_mcp_bridge.clone() else {
                                let _ = out_tx.send(WsMessage::Text(
                                    json!({
                                        "type": "mcp_response",
                                        "requestId": req_id,
                                        "status": 404,
                                        "body": { "error": "no local MCP bridge attached" },
                                    })
                                    .to_string()
                                    .into(),
                                ));
                                continue;
                            };
                            let http = self.http.clone();
                            let reply_tx = out_tx.clone();
                            mcp_tasks.spawn(async move {
                                let mut req = http
                                    .post(&bridge_url)
                                    .timeout(Duration::from_secs(320))
                                    .json(&payload);
                                if let Some(tok) = bridge_token
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|t| !t.is_empty())
                                {
                                    req = req.bearer_auth(tok);
                                }
                                let (status, body) = match req.send().await {
                                    Ok(resp) => {
                                        let code = resp.status().as_u16();
                                        let text = resp.text().await.unwrap_or_default();
                                        let body = if code == 202 || text.trim().is_empty() {
                                            None
                                        } else {
                                            Some(
                                                serde_json::from_str::<Value>(&text)
                                                    .unwrap_or_else(|_| json!({ "error": text })),
                                            )
                                        };
                                        (code, body)
                                    }
                                    Err(err) => (
                                        502,
                                        Some(json!({
                                            "jsonrpc": "2.0",
                                            "id": payload.get("id").cloned().unwrap_or(Value::Null),
                                            "error": {
                                                "code": -32000,
                                                "message": format!("local MCP bridge unreachable: {err}")
                                            }
                                        })),
                                    ),
                                };
                                let _ = reply_tx.send(WsMessage::Text(
                                    json!({
                                        "type": "mcp_response",
                                        "requestId": req_id,
                                        "status": status,
                                        "body": body,
                                    })
                                    .to_string()
                                    .into(),
                                ));
                            });
                        }
                        "done" => {
                            mcp_tasks.abort_all();
                            let out_val = val.get("outcome").cloned().unwrap_or(Value::Null);
                            let outcome: AcpTurnOutcome =
                                serde_json::from_value(out_val).map_err(|e| {
                                    AcpError::Protocol(format!("解析远端 ACP 结果失败：{e}"))
                                })?;
                            close_control_stream(&mut ws_tx).await;
                            return Ok(outcome);
                        }
                        "error" => {
                            mcp_tasks.abort_all();
                            let err_msg = val
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("远端 ACP 执行失败")
                                .to_owned();
                            close_control_stream(&mut ws_tx).await;
                            if err_msg.contains("stopped") || err_msg.contains("cancelled") {
                                return Err(AcpError::Stopped);
                            }
                            return Err(AcpError::Process(err_msg));
                        }
                        _ => {}
                    }
                }
                WsMessage::Ping(payload) => {
                    let _ = send_control_frame(&mut ws_tx, WsMessage::Pong(payload)).await;
                }
                WsMessage::Close(_) => {
                    mcp_tasks.abort_all();
                    return Err(AcpError::Process("远端 Mesh ACP 连接已关闭".into()));
                }
                _ => {}
            }
        }
    }

    pub async fn close_remote_acp_window(&self, node_id: &str, agent_id: &str, window_id: &str) {
        let _ = self
            .rpc_post_json(
                node_id.trim(),
                "/api/mesh/rpc/acp/close",
                &json!({
                    "agent_id": agent_id,
                    "window_id": window_id,
                }),
                Duration::from_secs(5),
            )
            .await;
    }

    pub async fn ping_node(&self, node_id: &str) -> Result<PingReport, String> {
        let peer_id: EndpointId = node_id
            .trim()
            .parse()
            .map_err(|e| format!("无效的节点 ID：{e}"))?;
        let slot = self.node.read().await;
        let node = slot
            .as_ref()
            .ok_or_else(|| "Mesh 尚未连接，请先登录 Astmora Hub".to_owned())?;
        let _ = node.sync_authorizations().await;
        node.ping(peer_id)
            .await
            .map_err(|e| format!("Mesh Ping 失败：{e}"))
    }

    pub async fn create_pair_invite(
        &self,
        scopes: Vec<String>,
        ttl_secs: Option<u64>,
        mode: PairInviteMode,
    ) -> Result<MeshPairInviteView, String> {
        let hub = self.active_hub_client().await?;
        let scopes = if scopes.is_empty() {
            if mode == PairInviteMode::SameOwner {
                vec![
                    SCOPE_WORKBENCH.to_owned(),
                    SCOPE_XFER.to_owned(),
                    SCOPE_GROUP.to_owned(),
                ]
            } else {
                vec![SCOPE_WORKBENCH.to_owned(), SCOPE_XFER.to_owned()]
            }
        } else {
            scopes
        };
        let created = hub
            .create_pair_invite(&CreatePairInviteRequest {
                scopes,
                ttl_secs,
                mode,
            })
            .await
            .map_err(|e| format!("生成 Mesh 配对码失败：{e}"))?;
        let qr =
            QrCode::new(created.pair_uri.as_bytes()).map_err(|e| format!("生成二维码失败：{e}"))?;
        let qr_svg = qr
            .render::<svg::Color<'_>>()
            .min_dimensions(220, 220)
            .dark_color(svg::Color("#111827"))
            .light_color(svg::Color("#ffffff"))
            .build();
        let qr_ascii = qr
            .render::<unicode::Dense1x2>()
            .dark_color(unicode::Dense1x2::Light)
            .light_color(unicode::Dense1x2::Dark)
            .quiet_zone(true)
            .build();

        Ok(MeshPairInviteView {
            code: created.code,
            expires_at: created.expires_at,
            scopes: created.scopes,
            mode: created.mode,
            pair_uri: created.pair_uri,
            qr_svg,
            qr_ascii,
        })
    }

    pub async fn redeem_pair_invite(&self, code_or_uri: &str) -> Result<PeerGrantView, String> {
        let trimmed = code_or_uri.trim();
        let code = if trimmed.starts_with(astmora_mesh::proto::MESH_PAIR_SCHEME) {
            let parsed = MeshPairUri::parse(trimmed).map_err(|e| e.to_string())?;
            if self.active_hub_client().await.is_err() {
                self.connect_anonymous(Some(parsed.hub_url.clone()), None, None)
                    .await?;
            }
            parsed.code
        } else {
            trimmed.to_owned()
        };
        let hub = self.active_hub_client().await?;
        let grant = hub
            .redeem_pair_invite(&code)
            .await
            .map_err(|e| format!("兑换 Mesh 配对码失败：{e}"))?;
        {
            let mut guard = self.inner.lock().await;
            if grant.mode == PairInviteMode::SameOwner {
                guard.persisted.account_id = Some(grant.owner_account_id.clone());
                self.save_persisted(&guard.persisted);
            }
        }
        let slot = self.node.read().await;
        if let Some(node) = slot.as_ref() {
            let _ = node.sync_authorizations().await;
        }
        Ok(grant)
    }

    pub async fn list_grants(&self) -> Result<Vec<PeerGrantView>, String> {
        let hub = self.active_hub_client().await?;
        let resp = hub
            .list_grants()
            .await
            .map_err(|e| format!("读取 Mesh 授权列表失败：{e}"))?;
        Ok(resp.grants)
    }

    pub async fn revoke_grant(&self, grant_id: &str) -> Result<(), String> {
        let hub = self.active_hub_client().await?;
        hub.revoke_grant(grant_id)
            .await
            .map_err(|e| format!("吊销 Mesh 授权失败：{e}"))?;
        let slot = self.node.read().await;
        if let Some(node) = slot.as_ref() {
            let _ = node.sync_authorizations().await;
        }
        Ok(())
    }

    pub fn xfer_dest_dir(&self) -> PathBuf {
        self.home.join("mesh-xfer")
    }

    pub async fn sync_authorizations(&self) -> Result<(), String> {
        let slot = self.node.read().await;
        let node = slot
            .as_ref()
            .ok_or_else(|| "Mesh 尚未连接，请先登录 Astmora Hub".to_owned())?;
        node.sync_authorizations()
            .await
            .map_err(|e| format!("同步 Mesh 授权列表失败：{e}"))
    }

    pub async fn send_file_to_peer(
        &self,
        target_node_id: &str,
        src_path: &Path,
        transfer_id: &str,
    ) -> Result<astmora_mesh::XferComplete, String> {
        let peer_id: EndpointId = target_node_id
            .trim()
            .parse()
            .map_err(|e| format!("无效的对端节点 ID：{e}"))?;
        let slot = self.node.read().await;
        let node = slot
            .as_ref()
            .ok_or_else(|| "Mesh 尚未连接，请先登录 Astmora Hub".to_owned())?;
        let _ = node.sync_authorizations().await;
        node.send_file(peer_id, src_path, transfer_id)
            .await
            .map_err(|e| format!("经 /astmora/xfer/1 发送产物失败：{e}"))
    }

    pub async fn open_tunnel(&self, node_id: &str) -> Result<MeshTunnelResponse, String> {
        let clean_id = node_id.trim().to_owned();
        let peer_id: EndpointId = clean_id
            .parse()
            .map_err(|e| format!("无效的目标节点 ID：{e}"))?;

        {
            let guard = self.inner.lock().await;
            if let Some(existing) = guard.tunnels.get(&clean_id) {
                return Ok(MeshTunnelResponse {
                    node_id: clean_id,
                    local_url: existing.local_url.clone(),
                    ws_url: existing.ws_url.clone(),
                });
            }
        }

        let tunnel = {
            let slot = self.node.read().await;
            let node = slot
                .as_ref()
                .ok_or_else(|| "Mesh 尚未连接，请先登录 Astmora Hub".to_owned())?;
            let _ = node.sync_authorizations().await;
            node.open_workbench_tunnel(peer_id)
                .await
                .map_err(|e| format!("建立 Mesh 工作台隧道失败：{e}"))?
        };

        let local_url = tunnel.base_url();
        let ws_url = tunnel.ws_url("/ws");
        let opened_at = chrono::Utc::now().to_rfc3339();
        let entry = OpenTunnelEntry {
            tunnel,
            local_url: local_url.clone(),
            ws_url: ws_url.clone(),
            opened_at,
        };

        let mut guard = self.inner.lock().await;
        if let Some(old) = guard.tunnels.insert(clean_id.clone(), entry) {
            tokio::spawn(async move {
                old.tunnel.shutdown().await;
            });
        }

        Ok(MeshTunnelResponse {
            node_id: clean_id,
            local_url,
            ws_url,
        })
    }

    pub async fn close_tunnel(&self, node_id: &str) -> bool {
        let removed = {
            let mut guard = self.inner.lock().await;
            guard.tunnels.remove(node_id.trim())
        };
        if let Some(entry) = removed {
            entry.tunnel.shutdown().await;
            true
        } else {
            false
        }
    }

    pub async fn shutdown(&self) {
        let tunnels = {
            let mut guard = self.inner.lock().await;
            let tunnels: Vec<OpenTunnelEntry> = guard.tunnels.drain().map(|(_, v)| v).collect();
            guard.status = "disabled".to_owned();
            tunnels
        };
        let node = self.node.write().await.take();
        for entry in tunnels {
            entry.tunnel.shutdown().await;
        }
        if let Some(node) = node {
            node.shutdown().await;
        }
    }

    /// Test / embedded helper: directly install a pre-built `MeshNode` attached to `router_slot`.
    pub async fn attach_started_node(
        &self,
        node: MeshNode,
        hub_url: String,
        account_id: String,
        account_handle: String,
    ) {
        node.set_workbench_handler(Some(in_process_axum_handler(self.router_slot.clone())));
        let relay_url = node.relay_url().to_string();
        {
            let mut guard = self.inner.lock().await;
            guard.persisted.hub_url = hub_url;
            guard.persisted.account_id = Some(account_id);
            guard.persisted.account_handle = Some(account_handle);
            guard.persisted.enabled = true;
            guard.status = "ready".to_owned();
            guard.relay_url = Some(relay_url);
            guard.last_error = None;
        }
        if let Some(old) = self.node.write().await.replace(node) {
            old.shutdown().await;
        }
    }
}

/// Builds an in-process `/astmora/workbench/1` stream handler that serves HTTP/1.1 + WebSocket
/// upgrades directly against the Axum `Router` while forcefully injecting [`MeshPeerContext`].
///
/// Traffic never touches local TCP `127.0.0.1:8000`, so `is_true_local_request` cleanly rejects
/// any remote attempt to spoof loopback privileges.
pub fn in_process_axum_handler(router_slot: Arc<RwLock<Option<Router>>>) -> WorkbenchStreamHandler {
    Arc::new(move |peer_auth, mut send, recv| {
        let router_slot = router_slot.clone();
        Box::pin(async move {
            let router = {
                router_slot
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
            };
            let Some(router) = router else {
                let _ = send.reset(503u32.into());
                return;
            };

            let peer_ctx = MeshPeerContext {
                remote_node_id: peer_auth.remote_node_id,
                account_id: peer_auth.account_id,
                is_same_account: peer_auth.is_same_account,
                scopes: peer_auth.scopes,
            };

            let io = TokioIo::new(QuicBiIo::new(send, recv));
            let service = hyper::service::service_fn(
                move |mut req: hyper::Request<hyper::body::Incoming>| {
                    let router = router.clone();
                    let peer_ctx = peer_ctx.clone();
                    async move {
                        req.extensions_mut().insert(peer_ctx);
                        let axum_req = req.map(axum::body::Body::new);
                        let resp = match router.oneshot(axum_req).await {
                            Ok(r) => r,
                            Err(err) => {
                                tracing::warn!(%err, "mesh in-process router error");
                                axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
                            }
                        };
                        Ok::<_, Infallible>(resp)
                    }
                },
            );

            if let Err(err) = hyper::server::conn::http1::Builder::new()
                .serve_connection(io, service)
                .with_upgrades()
                .await
            {
                tracing::debug!(%err, "mesh workbench http1 stream ended");
            }
        })
    })
}

pub fn default_home_for_tests(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".astmora-mesh-home")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{open_shared_sqlite, DataPaths};
    use std::collections::BTreeMap;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn test_manager() -> (MeshManager, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join(".data");
        let paths = DataPaths::new(data_dir.clone(), data_dir.join("test.db"));
        let shared = open_shared_sqlite(paths.db_path()).unwrap();
        let store = ConfigStore::from_shared(shared).unwrap();
        let manager = MeshManager::new(store, dir.path().join(".astmora"));
        (manager, dir)
    }

    fn node_summary(node_id: &str, workspace: Option<&str>) -> NodeSummary {
        let mut extra = BTreeMap::new();
        if let Some(ws) = workspace {
            extra.insert("workspace".to_owned(), json!(ws));
        }
        NodeSummary {
            node_id: node_id.to_owned(),
            account_id: "acct".to_owned(),
            name: node_id.to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            online: true,
            last_seen_at: String::new(),
            capabilities: DeviceCapabilitiesDto {
                hands: false,
                full_disk: false,
                acp_agents: Vec::new(),
                extra,
            },
            relation: PeerRelation::SelfAccount,
            scopes: vec![SCOPE_WORKBENCH.to_owned()],
        }
    }

    fn sample_turn_request() -> AcpTurnRequest {
        serde_json::from_value(json!({
            "agent_id": "agent",
            "window_id": "win",
            "acp_agent": "claude",
            "cwd": "/tmp",
            "prompt": "hi",
            "bootstrap_prompt": null,
            "images": [],
            "existing_session_id": null,
            "read_only": false,
            "remote_hands_only": false,
            "acp_mode": null,
            "acp_model": null,
            "mcp_servers": [],
        }))
        .unwrap()
    }

    async fn spawn_stub_http(raw_response: String) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let _ = sock.write_all(raw_response.as_bytes()).await;
                let _ = sock.flush().await;
                let _ = sock.shutdown().await;
            }
        });
        format!("http://{addr}")
    }

    struct StalledSink;

    impl Sink<WsMessage> for StalledSink {
        type Error = std::io::Error;

        fn poll_ready(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Pending
        }

        fn start_send(self: Pin<&mut Self>, _item: WsMessage) -> Result<(), Self::Error> {
            Ok(())
        }

        fn poll_flush(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Pending
        }

        fn poll_close(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Pending
        }
    }

    #[test]
    fn validate_rpc_path_segment_accepts_safe_ids() {
        assert_eq!(
            validate_rpc_path_segment(" claude-code ", "ACP 代理 ID").unwrap(),
            "claude-code"
        );
        assert_eq!(
            validate_rpc_path_segment("agent_1.2", "ACP 代理 ID").unwrap(),
            "agent_1.2"
        );
    }

    #[test]
    fn validate_rpc_path_segment_rejects_injection_and_traversal() {
        for bad in [
            "..",
            ".",
            "../etc/passwd",
            "a/b",
            "a\\b",
            "a?b=1",
            "a#frag",
            "a%2fb",
            "a b",
            "a\nb",
        ] {
            assert!(
                validate_rpc_path_segment(bad, "ACP 代理 ID").is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn validate_rpc_path_segment_rejects_empty_and_overlong() {
        assert!(validate_rpc_path_segment("   ", "ACP 代理 ID").is_err());
        let long = "a".repeat(129);
        assert!(validate_rpc_path_segment(&long, "ACP 代理 ID").is_err());
        assert!(validate_rpc_path_segment(&"a".repeat(128), "ACP 代理 ID").is_ok());
    }

    #[test]
    fn mcp_rejects_loopback_metadata_and_wildcard_hosts() {
        for url in [
            "http://127.0.0.1:8000/api/mcp",
            "http://127.9.9.9:8000/api/mcp",
            "http://localhost:8000/api/mcp",
            "http://LOCALHOST.:8000/api/mcp",
            "http://foo.localhost:8000/api/mcp",
            "http://[::1]:8000/api/mcp",
            "http://0.0.0.0:8000/api/mcp",
            "http://[::]:8000/api/mcp",
            "http://169.254.169.254/latest/meta-data",
            "http://[fe80::1]:8000/api/mcp",
            "http://[::ffff:127.0.0.1]:8000/api/mcp",
            "http://[::ffff:169.254.169.254]/latest",
        ] {
            let srv = AcpMcpServer::http("mcp", url, None);
            assert!(
                !is_remote_reachable_mcp_server(&srv),
                "expected reject: {url}"
            );
        }
    }

    #[test]
    fn mcp_rejects_non_http_and_userinfo() {
        let stdio = AcpMcpServer::stdio("local", "python3", vec![], vec![]);
        assert!(!is_remote_reachable_mcp_server(&stdio));
        for url in [
            "ftp://10.0.0.5/api/mcp",
            "file:///etc/passwd",
            "http://user:pass@10.0.0.5/api/mcp",
            "not a url",
        ] {
            let srv = AcpMcpServer::http("mcp", url, None);
            assert!(
                !is_remote_reachable_mcp_server(&srv),
                "expected reject: {url}"
            );
        }
    }

    #[test]
    fn mcp_allows_lan_and_public_hosts() {
        for url in [
            "http://10.0.0.6:8000/api/mcp/demo-agent",
            "http://192.168.1.110:8000/api/mcp",
            "http://172.16.5.4:8000/api/mcp",
            "https://mcp.example.com/api/mcp",
            "http://[fd00::1]:8000/api/mcp",
        ] {
            let srv = AcpMcpServer::http("mcp", url, Some("tok".into()));
            assert!(
                is_remote_reachable_mcp_server(&srv),
                "expected allow: {url}"
            );
        }
    }

    #[test]
    fn validate_mesh_hub_url_allows_loopback_and_lan() {
        for url in [
            "http://127.0.0.1:16990",
            "http://localhost:16990",
            "http://[::1]:16990",
            "http://10.0.0.6:16990",
            "https://hub.example.com",
        ] {
            assert!(validate_mesh_hub_url(url).is_ok(), "expected allow: {url}");
        }
    }

    #[test]
    fn validate_mesh_hub_url_rejects_wildcard_link_local_and_metadata() {
        for url in [
            "http://0.0.0.0:16990",
            "http://[::]:16990",
            "http://169.254.169.254",
            "http://[fe80::1]:16990",
            "http://[::ffff:0.0.0.0]:16990",
            "http://[::ffff:169.254.169.254]:16990",
        ] {
            assert!(
                validate_mesh_hub_url(url).is_err(),
                "expected reject: {url}"
            );
        }
    }

    #[test]
    fn validate_mesh_hub_url_rejects_shape_and_userinfo() {
        for url in [
            "",
            "   ",
            "ftp://hub.example.com",
            "http://user:pass@hub.example.com",
            "http://hub.example.com?x=1",
            "http://hub.example.com#frag",
            "http://hub.example.com/\n/",
        ] {
            assert!(
                validate_mesh_hub_url(url).is_err(),
                "expected reject: {url:?}"
            );
        }
        let long = format!("http://{}.example.com", "a".repeat(600));
        assert!(validate_mesh_hub_url(&long).is_err());
    }

    #[tokio::test]
    async fn read_bounded_response_text_reads_small_body() {
        let base = spawn_stub_http(
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_owned(),
        )
        .await;
        let resp = reqwest::Client::new().get(&base).send().await.unwrap();
        assert_eq!(
            read_bounded_response_text(resp, 1024).await.unwrap(),
            "hello"
        );
    }

    #[tokio::test]
    async fn read_bounded_response_text_rejects_declared_oversize() {
        let base = spawn_stub_http(
            "HTTP/1.1 200 OK\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n".to_owned(),
        )
        .await;
        let resp = reqwest::Client::new().get(&base).send().await.unwrap();
        let err = read_bounded_response_text(resp, 16).await.unwrap_err();
        assert!(
            err.contains("过大") || err.contains("上限"),
            "unexpected: {err}"
        );
    }

    #[tokio::test]
    async fn read_bounded_response_text_rejects_streamed_oversize() {
        let body = "x".repeat(64);
        let raw = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n40\r\n{body}\r\n0\r\n\r\n"
        );
        let base = spawn_stub_http(raw).await;
        let resp = reqwest::Client::new().get(&base).send().await.unwrap();
        let err = read_bounded_response_text(resp, 16).await.unwrap_err();
        assert!(err.contains("上限"), "unexpected: {err}");
    }

    #[tokio::test]
    async fn mesh_http_client_does_not_follow_redirects() {
        let (manager, _dir) = test_manager();
        let followed = spawn_stub_http(
            "HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nfollowed".to_owned(),
        )
        .await;
        let redirect = spawn_stub_http(format!(
            "HTTP/1.1 302 Found\r\nLocation: {followed}/next\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope"
        ))
        .await;
        let resp = manager.http.get(&redirect).send().await.unwrap();
        assert_eq!(resp.status().as_u16(), 302);
        assert_eq!(
            read_bounded_response_text(resp, MAX_MESH_RPC_RESPONSE_BYTES)
                .await
                .unwrap(),
            "nope"
        );
    }

    #[tokio::test]
    async fn connect_anonymous_rejects_forbidden_hub_without_mutating_state() {
        let (manager, _dir) = test_manager();
        {
            let mut guard = manager.inner.lock().await;
            guard.persisted.hub_url = "http://127.0.0.1:16990".to_owned();
            guard.persisted.session_token = Some("tok".to_owned());
            guard.persisted.enabled = true;
        }
        let err = manager
            .connect_anonymous(Some("http://169.254.169.254".to_owned()), None, None)
            .await
            .unwrap_err();
        assert!(
            err.contains("受限") || err.contains("Hub"),
            "unexpected: {err}"
        );
        let guard = manager.inner.lock().await;
        assert_eq!(guard.persisted.session_token.as_deref(), Some("tok"));
        assert!(!guard.persisted.anonymous);
        assert_eq!(guard.persisted.hub_url, "http://127.0.0.1:16990");
    }

    #[tokio::test]
    async fn connect_anonymous_failure_restores_previous_persisted_state() {
        let (manager, _dir) = test_manager();
        {
            let mut guard = manager.inner.lock().await;
            guard.persisted = MeshPersistedState {
                hub_url: "http://127.0.0.1:16990".to_owned(),
                account_id: Some("acct".to_owned()),
                account_handle: Some("handle".to_owned()),
                session_token: Some("tok".to_owned()),
                access_key: None,
                anonymous: false,
                enabled: true,
                user_disabled: false,
            };
            manager.save_persisted(&guard.persisted);
        }
        let err = manager
            .connect_anonymous(Some("http://127.0.0.1:1".to_owned()), None, None)
            .await
            .unwrap_err();
        assert!(!err.is_empty());
        let guard = manager.inner.lock().await;
        assert_eq!(guard.persisted.session_token.as_deref(), Some("tok"));
        assert_eq!(guard.persisted.account_id.as_deref(), Some("acct"));
        assert_eq!(guard.persisted.hub_url, "http://127.0.0.1:16990");
        assert!(!guard.persisted.anonymous);
        assert!(guard.persisted.enabled);
        assert_eq!(guard.status, "error");
    }

    #[tokio::test]
    async fn hub_logout_clears_peer_cache_but_keeps_self_node_id() {
        let (manager, _dir) = test_manager();
        {
            let mut cache = manager.peer_cache.write().unwrap();
            cache.nodes.push(node_summary("node-a", Some("/ws")));
            cache
                .workspaces
                .insert("node-a".to_owned(), "/ws".to_owned());
            cache.acp_agents.insert(
                "node-a".to_owned(),
                vec![AcpAgentInfo {
                    id: "claude".to_owned(),
                    name: "claude".to_owned(),
                    available: true,
                    modes: Vec::new(),
                    models: Vec::new(),
                    current_mode: None,
                    current_model: None,
                }],
            );
        }
        manager.hub_logout().await.unwrap();
        let cache = manager.peer_cache.read().unwrap();
        assert!(cache.nodes.is_empty());
        assert!(cache.acp_agents.is_empty());
        assert!(cache.workspaces.is_empty());
        assert!(!cache.self_node_id.is_empty());
    }

    #[test]
    fn update_cached_nodes_prunes_stale_entries() {
        let (manager, _dir) = test_manager();
        {
            let mut cache = manager.peer_cache.write().unwrap();
            cache
                .workspaces
                .insert("ghost".to_owned(), "/old".to_owned());
            cache.acp_agents.insert("ghost".to_owned(), Vec::new());
            cache
                .workspaces
                .insert("node-a".to_owned(), "/stale".to_owned());
        }
        manager.update_cached_nodes(&[node_summary("node-a", Some("/fresh"))]);
        let cache = manager.peer_cache.read().unwrap();
        assert_eq!(cache.nodes.len(), 1);
        assert!(!cache.workspaces.contains_key("ghost"));
        assert!(!cache.acp_agents.contains_key("ghost"));
        assert_eq!(
            cache.workspaces.get("node-a").map(String::as_str),
            Some("/stale")
        );
    }

    #[tokio::test]
    async fn probe_remote_acp_agent_rejects_injected_agent_id() {
        let (manager, _dir) = test_manager();
        let err = manager
            .probe_remote_acp_agent("node-a", "../../etc/passwd", false)
            .await
            .unwrap_err();
        assert!(err.contains("非法"), "unexpected: {err}");
    }

    #[tokio::test]
    async fn run_remote_acp_turn_returns_stopped_when_pre_cancelled() {
        let (manager, _dir) = test_manager();
        let (_tx, mut rx) = watch::channel(true);
        let err = manager
            .run_remote_acp_turn("node-a", sample_turn_request(), None, Some(&mut rx))
            .await
            .unwrap_err();
        assert!(matches!(err, AcpError::Stopped));
    }

    #[tokio::test]
    async fn run_remote_acp_turn_fails_fast_without_node() {
        let (manager, _dir) = test_manager();
        let err = manager
            .run_remote_acp_turn("node-a", sample_turn_request(), None, None)
            .await
            .unwrap_err();
        assert!(matches!(err, AcpError::Unavailable(_)));
    }

    #[tokio::test]
    async fn node_lock_does_not_block_status_view() {
        let (manager, _dir) = test_manager();
        let _slot = manager.node.read().await;
        let view = tokio::time::timeout(Duration::from_secs(2), manager.status_view()).await;
        assert!(
            view.is_ok(),
            "status_view must not wait on the Mesh node lock"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn control_frame_send_times_out_on_stalled_sink() {
        let mut sink = StalledSink;
        assert!(!send_control_frame(&mut sink, WsMessage::Text("cancel".into())).await);
        close_control_stream(&mut sink).await;
    }

    #[tokio::test(start_paused = true)]
    async fn ws_connect_times_out_against_stalled_listener() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = listener.accept().await {
                held.push(sock);
            }
        });
        let url = format!("ws://{addr}/api/mesh/rpc/acp/turn/ws");
        let res = tokio::time::timeout(
            MESH_ACP_WS_CONNECT_TIMEOUT,
            tokio_tungstenite::connect_async(&url),
        )
        .await;
        assert!(
            res.is_err(),
            "stalled WS upgrade must hit the connect timeout"
        );
    }

    #[test]
    fn ephemeral_home_and_loopback_hub_guards_classify_correctly() {
        assert!(is_ephemeral_home(Path::new("/tmp/ast70-home")));
        assert!(is_ephemeral_home(Path::new("/a/b/e2e/.fixture/home")));
        assert!(!is_ephemeral_home(Path::new("/home/maxen/.astmora")));

        assert!(is_loopback_hub_url("http://127.0.0.1:16990"));
        assert!(is_loopback_hub_url("http://localhost:16990"));
        assert!(is_loopback_hub_url("http://[::1]:16990"));
        assert!(!is_loopback_hub_url("http://144.225.124.184:16990"));
        assert!(!is_loopback_hub_url(""));
    }
}
