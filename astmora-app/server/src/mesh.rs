use std::{
    collections::{HashMap, HashSet},
    convert::Infallible,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex as StdMutex, RwLock,
    },
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
use astmora_mesh::{
    detect_is_android_linux, Ipv4Cidr, LinuxExitRoutingGuard, LinuxExitRoutingOptions,
};
use astmora_mesh::{
    alpn::PeerAuthInfo,
    identity::{load_or_create_at, DeviceKeypair},
    proto::{
        unseal_for_node, verify_control_ticket, ControlInviteKind, ControlInviteView,
        ControlInvitesResponse, ControlSessionView, CreateMeshGroupInviteRequest,
        CreateMeshGroupRequest, CreatePairInviteRequest, DeviceCapabilitiesDto, HubBellEvent,
        MeshGroupInviteView, MeshGroupMemberView, MeshGroupRole, MeshGroupView, NodeAddrResponse,
        NodeSummary, PairInviteMode, PeerGrantView, PeerRelation, RegisterDeviceRequest,
        SignedControlTicket, UpdateMeshGroupRequest,
    },
    open_system_tun_async, start_exit_stack_with_tun, Connection, ControlStreamHandler, EndpointId,
    ExitStackHandle, ExitStackOptions, GroupVoiceConnectionHandler, HubClient, LoopbackTunnel,
    MeshNode, MeshNodeConfig, MeshPairUri, MeshTunHandle, MeshTunRouter, PingReport, QuicBiIo,
    RecvStream, SendStream, TunStatusSnapshot, Url, WorkbenchStreamHandler,
    ASTMORA_MESH_DEFAULT_TUN_NAME, ASTMORA_MESH_TUN_MTU, ASTMORA_MESH_TUN_PREFIX_LEN,
    ASTMORA_MESH_VIRTUAL_NET_CIDR, DEFAULT_MAX_XFER_BYTES, LINUX_EXIT_BYPASS_SOCKET_MARK,
    SCOPE_COMPUTE, SCOPE_CONTROL, SCOPE_GROUP, SCOPE_WORKBENCH, SCOPE_XFER,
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
use tokio::sync::{broadcast, mpsc, watch, Mutex};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tower::ServiceExt;

use crate::{
    config::ConfigStore,
    llm::{AcpAgentInfo, AcpError, AcpEvent, AcpMcpServer, AcpTurnOutcome, AcpTurnRequest},
    mesh_network::{
        format_probe_summary, CreateJumpRuleRequest, ExitNetworkPatch, ExitProbeOutcome,
        MeshNetworkManager, MeshNetworkStatusView, UpdateJumpRuleRequest,
        EXIT_PROBE_INTERVAL_SECS, EXIT_PROBE_TIMEOUT_SECS,
    },
    runtime::{ApprovalDecision, ApprovalRequest, RiskLevel, Runtime, ToolExecutionOutput},
};

pub const DEFAULT_HUB_URL: &str = "";
pub const INTERNAL_MESH_STATE_KEY: &str = "__astmora.mesh_state";
pub const INTERNAL_CONTROL_TRUSTED_PEERS_KEY: &str = "__astmora.control_trusted_peers";
pub const MESH_DEVICE_PREFIX: &str = "mesh:";

/// Interactive confirmation timeout when a cross-group peer requests remote control.
const CONTROL_APPROVAL_TIMEOUT: Duration = Duration::from_secs(60);
/// Brief reconnect grace window after an `allow_once` live stream ends (covers seamless
/// monitor-switch reconnects without re-prompting, then expires cleanly).
const CONTROL_ONCE_STREAM_GRACE: Duration = Duration::from_secs(10);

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
/// mutual-Ed25519 QUIC tunnel (`MeshPeerContext` present) from a same-owner/same-mesh-group
/// device or a peer explicitly granted `workbench` scope. Never permits plain LAN/loopback
/// callers or collaboration-only `group_peer` nodes.
pub fn is_authorized_mesh_rpc_peer(extensions: &Extensions) -> Option<MeshPeerContext> {
    let ctx = extensions.get::<MeshPeerContext>()?;
    if ctx.is_trusted_mesh() || ctx.scopes.iter().any(|s| s == SCOPE_WORKBENCH) {
        Some(ctx.clone())
    } else {
        None
    }
}

/// Same-account / same-mesh-group devices, workbench peers, and compute-share peers.
/// Disk and shell routes must keep using [`is_authorized_mesh_rpc_peer`].
pub fn is_authorized_compute_share_peer(extensions: &Extensions) -> Option<MeshPeerContext> {
    let ctx = extensions.get::<MeshPeerContext>()?;
    if ctx.is_trusted_mesh()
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

/// Relay-only forwarders and embedded Android VPN peers do not host an HTTP workbench
/// server, so compute-share discovery must skip them instead of hanging on tunnel dial.
pub fn is_non_workbench_peer(node: &NodeSummary) -> bool {
    if node
        .capabilities
        .extra
        .get("embedded_android")
        .and_then(|v| v.as_bool())
        == Some(true)
    {
        return true;
    }
    matches!(
        node.capabilities
            .extra
            .get("node_flavor")
            .and_then(|v| v.as_str()),
        Some("mesh-relay-fwd" | "relay-only" | "relay")
    )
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
    pub is_same_mesh_group: bool,
    pub scopes: Vec<String>,
}

impl MeshPeerContext {
    /// True when the peer is under the same account OR shares a Device Mesh Group.
    /// Grants zero-authorization remote control and workbench/host switching.
    pub fn is_trusted_mesh(&self) -> bool {
        self.is_same_account || self.is_same_mesh_group
    }
}

/// Marker injected into Axum request extensions by the Web Access gateway when it forwards a
/// browser request into the API router.
///
/// The gateway strips `ConnectInfo` on purpose (so a browser session is not rejected by the
/// daemon's remote-device-token auth). Without this marker the forwarded request would look
/// exactly like an in-process call to [`is_true_local_request`] and would be accepted by the
/// loopback-only administrative endpoints even though it came from a browser.
#[derive(Clone, Debug)]
pub struct ForwardedWebAccessRequest;

/// Shared security check for loopback-only administrative actions (pairing, device revocation,
/// web-access gate, local desktop discovery, Mesh Hub login/grants).
///
/// Any request carrying [`MeshPeerContext`] is strictly rejected even though it runs in-process
/// without a remote TCP socket address. The same holds for a request the Web Access gateway
/// forwarded (see [`ForwardedWebAccessRequest`]): its `ConnectInfo` was stripped, so it must not
/// be mistaken for a local call.
pub fn is_true_local_request(extensions: &Extensions) -> bool {
    if extensions.get::<MeshPeerContext>().is_some() {
        return false;
    }
    if extensions.get::<ForwardedWebAccessRequest>().is_some() {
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
    #[serde(default)]
    pub tun_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tun_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_mesh_ip: Option<String>,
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
    pub mesh_ip: Option<String>,
    #[serde(default)]
    pub tun: TunStatusSnapshot,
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
    mesh_ip: Option<String>,
    tun_last_error: Option<String>,
    tun_exit_last_error: Option<String>,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrustedControlPeer {
    pub node_id: String,
    pub name: String,
    pub account_id: String,
    pub trusted_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlConsentError {
    Denied(Option<String>),
    TimedOut,
    Unavailable(String),
}

impl ControlConsentError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Denied(_) => "approval_denied",
            Self::TimedOut => "approval_timeout",
            Self::Unavailable(_) => "approval_unavailable",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Denied(Some(reason)) if !reason.trim().is_empty() => {
                format!("对方已拒绝远程控制授权：{}", reason.trim())
            }
            Self::Denied(_) => "对方已拒绝远程控制授权".to_owned(),
            Self::TimedOut => "等待对方点击确认远程控制授权超时（60秒）".to_owned(),
            Self::Unavailable(msg) => msg.clone(),
        }
    }
}

/// RAII lease holding an active `allow_once` live stream slot for a cross-group peer.
/// While alive, companion RPCs (e.g. clipboard / virtual app list) and monitor switches within
/// [`CONTROL_ONCE_STREAM_GRACE`] after stream close remain authorized without a duplicate popup.
pub struct ControlStreamLeaseGuard {
    consent: Arc<ControlConsentManager>,
    node_id: String,
    revocation_gen: u64,
}

impl Drop for ControlStreamLeaseGuard {
    fn drop(&mut self) {
        let mut st = self
            .consent
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // If this peer was explicitly revoked while the stream was still shutting down,
        // never resurrect a grace window after revocation!
        if st.revocation_gen.get(&self.node_id).copied().unwrap_or(0) != self.revocation_gen {
            return;
        }
        let rem = st
            .active_once_streams
            .entry(self.node_id.clone())
            .and_modify(|c| *c = c.saturating_sub(1))
            .or_insert(0);
        if *rem == 0 {
            st.active_once_streams.remove(&self.node_id);
            st.once_grace_until.insert(
                self.node_id.clone(),
                Instant::now() + CONTROL_ONCE_STREAM_GRACE,
            );
        }
    }
}

pub enum ControlConsentCheck {
    /// Immediately authorized (same mesh zero-auth, or already session/permanently trusted,
    /// or covered by an active `allow_once` stream lease).
    Immediate(Option<ControlStreamLeaseGuard>),
    /// Cross-group peer requires interactive user confirmation on this host.
    Pending(PendingControlApprovalWaiter),
    /// Fail-closed rejection (e.g. headless runtime without interactive approval support).
    Denied(ControlConsentError),
}

type InFlightConsentOutcome = Result<ApprovalDecision, ControlConsentError>;

struct InFlightControlApproval {
    approval_id: String,
    result_rx: watch::Receiver<Option<InFlightConsentOutcome>>,
    waiter_count: Arc<AtomicUsize>,
    cancel_tx: watch::Sender<bool>,
}

pub struct PendingControlApprovalWaiter {
    consent: Arc<ControlConsentManager>,
    node_id: String,
    approval_id: String,
    is_stream: bool,
    result_rx: watch::Receiver<Option<InFlightConsentOutcome>>,
    waiter_count: Arc<AtomicUsize>,
    cancel_tx: watch::Sender<bool>,
    completed: bool,
}

impl PendingControlApprovalWaiter {
    pub fn approval_id(&self) -> &str {
        &self.approval_id
    }

    pub async fn wait(mut self) -> Result<Option<ControlStreamLeaseGuard>, ControlConsentError> {
        let outcome = loop {
            if let Some(res) = self.result_rx.borrow().clone() {
                break res;
            }
            if self.result_rx.changed().await.is_err() {
                break Err(ControlConsentError::Denied(None));
            }
        };
        self.completed = true;
        match outcome {
            Ok(ApprovalDecision::AllowOnce) => {
                if self.is_stream {
                    Ok(Some(self.consent.acquire_once_stream_lease(&self.node_id)))
                } else {
                    Ok(None)
                }
            }
            Ok(ApprovalDecision::AllowSession | ApprovalDecision::AllowProject) => Ok(None),
            Ok(ApprovalDecision::Deny { reason }) | Ok(ApprovalDecision::Downgrade { reason }) => {
                Err(ControlConsentError::Denied(reason))
            }
            Err(err) => Err(err),
        }
    }
}

impl Drop for PendingControlApprovalWaiter {
    fn drop(&mut self) {
        let prev = self.waiter_count.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 && !self.completed {
            // Every requesting stream/RPC disconnected before host clicked Confirm/Deny:
            // cancel the pending approval immediately so the host popup auto-dismisses.
            let _ = self.cancel_tx.send(true);
        }
    }
}

#[derive(Default)]
struct ControlConsentState {
    trusted_peers: HashMap<String, TrustedControlPeer>,
    session_allowed: HashSet<String>,
    active_once_streams: HashMap<String, usize>,
    once_grace_until: HashMap<String, Instant>,
    revocation_gen: HashMap<String, u64>,
    in_flight: HashMap<String, InFlightControlApproval>,
}

/// Manages same-mesh zero-auth vs cross-group click-to-confirm authorization on the controlled host.
pub struct ControlConsentManager {
    store: ConfigStore,
    runtime_slot: RwLock<Option<Runtime>>,
    state: StdMutex<ControlConsentState>,
}

impl ControlConsentManager {
    pub fn new(store: ConfigStore) -> Self {
        let persisted = store
            .load_internal_json::<Vec<TrustedControlPeer>>(INTERNAL_CONTROL_TRUSTED_PEERS_KEY)
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut trusted_peers = HashMap::new();
        for peer in persisted {
            if !peer.node_id.trim().is_empty() {
                trusted_peers.insert(peer.node_id.clone(), peer);
            }
        }
        Self {
            store,
            runtime_slot: RwLock::new(None),
            state: StdMutex::new(ControlConsentState {
                trusted_peers,
                ..Default::default()
            }),
        }
    }

    pub fn attach_runtime(&self, runtime: Runtime) {
        *self.runtime_slot.write().unwrap_or_else(|e| e.into_inner()) = Some(runtime);
    }

    fn save_trusted_peers_list(&self, list: &[TrustedControlPeer]) {
        let owned = list.to_vec();
        let _ = self.store.save_internal_json(
            INTERNAL_CONTROL_TRUSTED_PEERS_KEY,
            "Trusted cross-group remote control peers",
            &owned,
        );
    }

    pub fn list_trusted_peers(&self) -> Vec<TrustedControlPeer> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<TrustedControlPeer> = st.trusted_peers.values().cloned().collect();
        out.sort_by(|a, b| b.trusted_at.cmp(&a.trusted_at));
        out
    }

    pub fn list_session_allowed_node_ids(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<String> = st.session_allowed.iter().cloned().collect();
        out.sort();
        out
    }

    pub fn revoke_peer(&self, node_id: &str) -> bool {
        let clean = node_id.trim();
        let (removed, snapshot) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let gen_entry = st.revocation_gen.entry(clean.to_owned()).or_insert(0);
            *gen_entry = gen_entry.wrapping_add(1);
            let r1 = st.trusted_peers.remove(clean).is_some();
            let r2 = st.session_allowed.remove(clean);
            let r3 = st.once_grace_until.remove(clean).is_some();
            let r4 = st.active_once_streams.remove(clean).is_some();
            if let Some(inflight) = st.in_flight.remove(clean) {
                let _ = inflight.cancel_tx.send(true);
            }
            let list: Vec<TrustedControlPeer> = st.trusted_peers.values().cloned().collect();
            (r1 || r2 || r3 || r4, list)
        };
        if removed {
            self.save_trusted_peers_list(&snapshot);
        }
        removed
    }

    fn acquire_once_stream_lease(self: &Arc<Self>, node_id: &str) -> ControlStreamLeaseGuard {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let revocation_gen = st.revocation_gen.get(node_id).copied().unwrap_or(0);
        *st.active_once_streams
            .entry(node_id.to_owned())
            .or_insert(0) += 1;
        st.once_grace_until.remove(node_id);
        ControlStreamLeaseGuard {
            consent: Arc::clone(self),
            node_id: node_id.to_owned(),
            revocation_gen,
        }
    }

    /// Evaluates whether an incoming peer may immediately control this host (same-mesh zero-auth
    /// or previously confirmed) or must pause for interactive click-to-confirm approval.
    pub fn check_or_request(
        self: &Arc<Self>,
        peer_auth: &PeerAuthInfo,
        peer_name: &str,
        relation_label: &str,
        request_desc: &str,
        is_stream: bool,
    ) -> ControlConsentCheck {
        // Same-mesh (same owner account / SameOwner trust ring) -> ZERO authorization required!
        if peer_auth.is_zero_auth_control() {
            return ControlConsentCheck::Immediate(None);
        }

        let node_id = peer_auth.remote_node_id.trim().to_owned();
        if node_id.is_empty() {
            return ControlConsentCheck::Denied(ControlConsentError::Denied(Some(
                "未知远端节点身份".to_owned(),
            )));
        }

        let now = Instant::now();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.trusted_peers.contains_key(&node_id) || st.session_allowed.contains(&node_id) {
                return ControlConsentCheck::Immediate(None);
            }
            let active_cnt = st.active_once_streams.get(&node_id).copied().unwrap_or(0);
            let within_grace = st
                .once_grace_until
                .get(&node_id)
                .is_some_and(|deadline| *deadline > now);
            if active_cnt > 0 || within_grace {
                if is_stream {
                    let revocation_gen = st.revocation_gen.get(&node_id).copied().unwrap_or(0);
                    *st.active_once_streams.entry(node_id.clone()).or_insert(0) += 1;
                    st.once_grace_until.remove(&node_id);
                    return ControlConsentCheck::Immediate(Some(ControlStreamLeaseGuard {
                        consent: Arc::clone(self),
                        node_id,
                        revocation_gen,
                    }));
                }
                return ControlConsentCheck::Immediate(None);
            }

            // Coalesce concurrent requests from the same peer into a single approval dialog.
            if let Some(existing) = st.in_flight.get(&node_id) {
                existing.waiter_count.fetch_add(1, Ordering::AcqRel);
                return ControlConsentCheck::Pending(PendingControlApprovalWaiter {
                    consent: Arc::clone(self),
                    node_id,
                    approval_id: existing.approval_id.clone(),
                    is_stream,
                    result_rx: existing.result_rx.clone(),
                    waiter_count: Arc::clone(&existing.waiter_count),
                    cancel_tx: existing.cancel_tx.clone(),
                    completed: false,
                });
            }

            // First waiter for this cross-group peer: fail-closed if no interactive Runtime attached.
            let runtime = self
                .runtime_slot
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let Some(runtime) = runtime else {
                return ControlConsentCheck::Denied(ControlConsentError::Unavailable(
                    "对方设备当前未开启交互式授权确认，已拒绝跨组远程控制".to_owned(),
                ));
            };

            let short_id: String = node_id.chars().take(12).collect();
            let display_peer = if peer_name.trim().is_empty() {
                short_id.clone()
            } else {
                peer_name.trim().to_owned()
            };
            let req = ApprovalRequest {
                id: String::new(),
                agent_id: "remote-control".to_owned(),
                session_id: format!("cross-group:{short_id}"),
                tool_name: "remote.control".to_owned(),
                risk: RiskLevel::High,
                reason: format!(
                    "设备「{display_peer}」属于外部组网（{relation_label}），与本机不在同一组网内，需要你点击确认授权后才允许访问画面或操控输入。"
                ),
                summary: format!("跨组设备「{display_peer}」请求{request_desc}"),
                approval_key: format!("remote_control:{short_id}"),
                created_at: chrono::Utc::now(),
                source: Some("mesh_control".to_owned()),
                category: Some("remote_control".to_owned()),
                title: Some(format!("跨组远程控制请求 · {display_peer}")),
                flow: None,
                stage_index: None,
                stage_total: None,
                stage_label: None,
                details: Some(json!({
                    "请求设备": display_peer,
                    "节点 ID": short_id,
                    "组网关系": relation_label,
                    "请求内容": request_desc,
                })),
                allowed_decisions: vec![
                    "allow_once".to_owned(),
                    "allow_session".to_owned(),
                    "allow_project".to_owned(),
                    "deny".to_owned(),
                ],
                downgrade_label: None,
            };

            let (registered, decision_rx) = runtime.register_external_approval(req);
            let approval_id = registered.id.clone();
            let (result_tx, result_rx) = watch::channel::<Option<InFlightConsentOutcome>>(None);
            let (cancel_tx, mut cancel_rx) = watch::channel(false);
            let waiter_count = Arc::new(AtomicUsize::new(1));

            st.in_flight.insert(
                node_id.clone(),
                InFlightControlApproval {
                    approval_id: approval_id.clone(),
                    result_rx: result_rx.clone(),
                    waiter_count: Arc::clone(&waiter_count),
                    cancel_tx: cancel_tx.clone(),
                },
            );

            let consent_bg = Arc::clone(self);
            let node_bg = node_id.clone();
            let account_bg = peer_auth.account_id.clone();
            let name_bg = display_peer;
            let approval_id_bg = approval_id.clone();
            tokio::spawn(async move {
                let outcome: InFlightConsentOutcome = match runtime
                    .wait_external_approval(
                        &registered,
                        decision_rx,
                        &mut cancel_rx,
                        CONTROL_APPROVAL_TIMEOUT,
                    )
                    .await
                {
                    Ok(dec) => Ok(dec),
                    Err(err) => {
                        if err.contains("timed out") {
                            Err(ControlConsentError::TimedOut)
                        } else {
                            Err(ControlConsentError::Denied(None))
                        }
                    }
                };

                let mut to_persist: Option<Vec<TrustedControlPeer>> = None;
                {
                    let mut st_bg = consent_bg.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st_bg
                        .in_flight
                        .get(&node_bg)
                        .is_some_and(|e| e.approval_id == approval_id_bg)
                    {
                        st_bg.in_flight.remove(&node_bg);
                    }
                    match &outcome {
                        Ok(ApprovalDecision::AllowSession) => {
                            st_bg.session_allowed.insert(node_bg.clone());
                        }
                        Ok(ApprovalDecision::AllowProject) => {
                            st_bg.session_allowed.insert(node_bg.clone());
                            st_bg.trusted_peers.insert(
                                node_bg.clone(),
                                TrustedControlPeer {
                                    node_id: node_bg.clone(),
                                    name: name_bg,
                                    account_id: account_bg,
                                    trusted_at: chrono::Utc::now().to_rfc3339(),
                                },
                            );
                            to_persist = Some(st_bg.trusted_peers.values().cloned().collect());
                        }
                        _ => {}
                    }
                }
                if let Some(list) = to_persist {
                    consent_bg.save_trusted_peers_list(&list);
                }
                let _ = result_tx.send(Some(outcome));
            });

            ControlConsentCheck::Pending(PendingControlApprovalWaiter {
                consent: Arc::clone(self),
                node_id,
                approval_id,
                is_stream,
                result_rx,
                waiter_count,
                cancel_tx,
                completed: false,
            })
        }
    }
}

/// View of an outbound standalone invite-code remote control session (in-memory only;
/// NEVER persisted to Mesh nodes or savedHosts).
#[derive(Clone, Debug, Serialize)]
pub struct OutboundControlSessionView {
    pub session_id: String,
    pub host_node_id: String,
    pub host_name: String,
    pub host_os: String,
    pub host_arch: String,
    pub invite_kind: ControlInviteKind,
    pub created_at: String,
}

#[derive(Clone, Debug)]
struct OutboundControlSession {
    session_id: String,
    host_node_id: String,
    host_name: String,
    host_os: String,
    host_arch: String,
    host_addr: NodeAddrResponse,
    invite_kind: ControlInviteKind,
    ticket: SignedControlTicket,
    created_at: String,
}

impl OutboundControlSession {
    fn to_view(&self) -> OutboundControlSessionView {
        OutboundControlSessionView {
            session_id: self.session_id.clone(),
            host_node_id: self.host_node_id.clone(),
            host_name: self.host_name.clone(),
            host_os: self.host_os.clone(),
            host_arch: self.host_arch.clone(),
            invite_kind: self.invite_kind,
            created_at: self.created_at.clone(),
        }
    }
}

struct InboundControlSessionEntry {
    session_id: String,
    controller_node_id: String,
    controller_name: String,
    invite_kind: ControlInviteKind,
    invite_version: i64,
    connected_at: String,
    expires_at_unix: i64,
    cancel_tx: watch::Sender<bool>,
    active_streams: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct InboundControlSessionView {
    pub session_id: String,
    pub controller_node_id: String,
    pub controller_name: String,
    pub invite_kind: ControlInviteKind,
    pub invite_version: i64,
    pub connected_at: String,
    pub active_streams: usize,
}

struct StandaloneControlInner {
    min_permanent_version: i64,
    permanent_enabled: bool,
    revoked_sessions: HashSet<String>,
    inbound_sessions: HashMap<String, InboundControlSessionEntry>,
    outbound_sessions: HashMap<String, OutboundControlSession>,
}

impl Default for StandaloneControlInner {
    fn default() -> Self {
        Self {
            min_permanent_version: 0,
            permanent_enabled: true,
            revoked_sessions: HashSet::new(),
            inbound_sessions: HashMap::new(),
            outbound_sessions: HashMap::new(),
        }
    }
}

pub struct InboundControlStreamGuard {
    registry: Arc<StandaloneControlRegistry>,
    session_id: String,
}

impl Drop for InboundControlStreamGuard {
    fn drop(&mut self) {
        let mut st = self
            .registry
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = st.inbound_sessions.get_mut(&self.session_id) {
            entry.active_streams = entry.active_streams.saturating_sub(1);
        }
    }
}

/// Thread-safe runtime state for standalone invite-code remote control (both Host A inbound
/// ticket validation/revocation and Controller B in-memory outbound sessions).
pub struct StandaloneControlRegistry {
    self_node_id: String,
    hub_signing_key: RwLock<Option<EndpointId>>,
    state: StdMutex<StandaloneControlInner>,
    events_tx: broadcast::Sender<Value>,
}

impl StandaloneControlRegistry {
    pub fn new(self_node_id: String) -> Self {
        let (events_tx, _) = broadcast::channel(128);
        Self {
            self_node_id,
            hub_signing_key: RwLock::new(None),
            state: StdMutex::new(StandaloneControlInner::default()),
            events_tx,
        }
    }

    pub fn set_hub_signing_key(&self, key: Option<EndpointId>) {
        *self
            .hub_signing_key
            .write()
            .unwrap_or_else(|e| e.into_inner()) = key;
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<Value> {
        self.events_tx.subscribe()
    }

    pub fn emit_event(&self, event: Value) {
        let _ = self.events_tx.send(event);
    }

    pub fn sync_permanent_policy(&self, version: i64, enabled: bool) -> Vec<String> {
        let mut kicked_peers = Vec::new();
        let mut revoked_ids = Vec::new();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if version > st.min_permanent_version {
                st.min_permanent_version = version;
            }
            st.permanent_enabled = enabled;
            let min_ver = st.min_permanent_version;
            let perm_enabled = st.permanent_enabled;
            st.inbound_sessions.retain(|sid, entry| {
                let invalidate = entry.invite_kind == ControlInviteKind::Permanent
                    && (!perm_enabled || entry.invite_version < min_ver);
                if invalidate {
                    let _ = entry.cancel_tx.send(true);
                    kicked_peers.push(entry.controller_node_id.clone());
                    revoked_ids.push(sid.clone());
                    false
                } else {
                    true
                }
            });
            for sid in &revoked_ids {
                st.revoked_sessions.insert(sid.clone());
            }
        }
        for sid in revoked_ids {
            self.emit_event(json!({
                "type": "control_session_revoked",
                "session_id": sid,
                "reason": if enabled { "permanent_invite_refreshed" } else { "permanent_invite_disabled" },
            }));
        }
        kicked_peers
    }

    pub fn revoke_session(&self, session_id: &str, reason: &str) -> Option<String> {
        let clean = session_id.trim();
        let mut kicked_peer = None;
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.revoked_sessions.len() > 4096 {
                st.revoked_sessions.clear();
            }
            st.revoked_sessions.insert(clean.to_owned());
            if let Some(entry) = st.inbound_sessions.remove(clean) {
                let _ = entry.cancel_tx.send(true);
                kicked_peer = Some(entry.controller_node_id);
            }
            st.outbound_sessions.remove(clean);
        }
        self.emit_event(json!({
            "type": "control_session_revoked",
            "session_id": clean,
            "reason": reason,
        }));
        kicked_peer
    }

    fn register_outbound(&self, session: OutboundControlSession) -> OutboundControlSessionView {
        let view = session.to_view();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.outbound_sessions.insert(session.session_id.clone(), session);
        view
    }

    fn get_outbound(&self, session_id: &str) -> Option<OutboundControlSession> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.outbound_sessions.get(session_id.trim()).cloned()
    }

    pub fn list_outbound(&self) -> Vec<OutboundControlSessionView> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut list: Vec<OutboundControlSessionView> =
            st.outbound_sessions.values().map(|s| s.to_view()).collect();
        list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        list
    }

    pub fn list_inbound(&self) -> Vec<InboundControlSessionView> {
        let now = chrono::Utc::now().timestamp();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.inbound_sessions.retain(|_, e| e.expires_at_unix > now);
        let mut list: Vec<InboundControlSessionView> = st
            .inbound_sessions
            .values()
            .map(|e| InboundControlSessionView {
                session_id: e.session_id.clone(),
                controller_node_id: e.controller_node_id.clone(),
                controller_name: e.controller_name.clone(),
                invite_kind: e.invite_kind,
                invite_version: e.invite_version,
                connected_at: e.connected_at.clone(),
                active_streams: e.active_streams,
            })
            .collect();
        list.sort_by(|a, b| b.connected_at.cmp(&a.connected_at));
        list
    }

    pub fn verify_and_enter_inbound(
        self: &Arc<Self>,
        peer_auth: &PeerAuthInfo,
        auth_payload: &[u8],
    ) -> Result<(InboundControlStreamGuard, watch::Receiver<bool>), (&'static str, String)> {
        let ticket: SignedControlTicket = serde_json::from_slice(auth_payload)
            .map_err(|_| ("invalid_ticket", "远控票据格式无效".to_owned()))?;
        let hub_key = self
            .hub_signing_key
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .ok_or_else(|| ("hub_key_missing", "本机未获取 Hub 签名公钥，无法校验远控票据".to_owned()))?;
        verify_control_ticket(&hub_key, &ticket)
            .map_err(|_| ("invalid_signature", "远控票据签名校验失败".to_owned()))?;

        let p = &ticket.payload;
        if p.host_node_id != self.self_node_id {
            return Err(("wrong_host", "远控票据目标主机不匹配".to_owned()));
        }
        if p.controller_node_id != peer_auth.remote_node_id {
            return Err(("wrong_controller", "远控票据控制端身份与当前连接不匹配".to_owned()));
        }

        let now = chrono::Utc::now().timestamp();
        let mut newly_connected: Option<Value> = None;
        let cancel_rx = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.revoked_sessions.contains(&p.session_id) {
                return Err(("session_revoked", "该远控会话已断开或已失效".to_owned()));
            }
            if p.invite_kind == ControlInviteKind::Permanent {
                if !st.permanent_enabled {
                    return Err(("invite_disabled", "主机已停用永久远控邀请码".to_owned()));
                }
                if p.invite_version < st.min_permanent_version {
                    return Err(("invite_refreshed", "主机已手动刷新永久远控邀请码，请使用新邀请码重连".to_owned()));
                }
            }

            if let Some(entry) = st.inbound_sessions.get_mut(&p.session_id) {
                if now > entry.expires_at_unix {
                    let _ = entry.cancel_tx.send(true);
                    st.inbound_sessions.remove(&p.session_id);
                    return Err(("session_expired", "远控会话已过期，请重新输入邀请码".to_owned()));
                }
                entry.active_streams += 1;
                entry.cancel_tx.subscribe()
            } else {
                if now > p.expires_at {
                    return Err(("ticket_expired", "远控票据已过期，请重新输入邀请码".to_owned()));
                }
                let (cancel_tx, cancel_rx) = watch::channel(false);
                let connected_at = chrono::Utc::now().to_rfc3339();
                st.inbound_sessions.insert(
                    p.session_id.clone(),
                    InboundControlSessionEntry {
                        session_id: p.session_id.clone(),
                        controller_node_id: p.controller_node_id.clone(),
                        controller_name: p.controller_name.clone(),
                        invite_kind: p.invite_kind,
                        invite_version: p.invite_version,
                        connected_at: connected_at.clone(),
                        expires_at_unix: now + 12 * 3600,
                        cancel_tx,
                        active_streams: 1,
                    },
                );
                newly_connected = Some(json!({
                    "type": "control_session_connected",
                    "session_id": p.session_id,
                    "controller_node_id": p.controller_node_id,
                    "controller_name": p.controller_name,
                    "invite_kind": p.invite_kind.as_str(),
                    "invite_version": p.invite_version,
                    "connected_at": connected_at,
                }));
                cancel_rx
            }
        };

        if let Some(ev) = newly_connected {
            self.emit_event(ev);
        }

        Ok((
            InboundControlStreamGuard {
                registry: Arc::clone(self),
                session_id: p.session_id.clone(),
            },
            cancel_rx,
        ))
    }
}

enum ActiveTunHandle {
    MeshOnly(MeshTunHandle),
    ExitStack {
        stack: ExitStackHandle,
        #[cfg(target_os = "linux")]
        routing_guard: Option<LinuxExitRoutingGuard>,
        /// True when the Netlink policy rules could not be (re-)installed. The rules are gone
        /// while this is set, so the host's traffic would silently escape the exit: the next
        /// reconcile must retry the install instead of treating "no guard" as "not wanted".
        #[cfg(target_os = "linux")]
        routing_install_failed: bool,
    },
}

impl ActiveTunHandle {
    fn status(&self) -> TunStatusSnapshot {
        match self {
            Self::MeshOnly(h) => h.status(),
            Self::ExitStack { stack, .. } => stack.status(),
        }
    }

    fn is_exit_active(&self) -> bool {
        match self {
            Self::MeshOnly(_) => false,
            Self::ExitStack {
                #[cfg(target_os = "linux")]
                routing_guard,
                ..
            } => {
                #[cfg(target_os = "linux")]
                {
                    routing_guard.is_some()
                }
                #[cfg(not(target_os = "linux"))]
                {
                    false
                }
            }
        }
    }

    fn clear_dns_cache(&self) {
        if let Self::ExitStack { stack, .. } = self {
            stack.clear_dns_cache();
        }
    }

    async fn update_peers(&self, peers: &[(EndpointId, Ipv4Addr)]) {
        match self {
            Self::MeshOnly(h) => h.update_peers(peers).await,
            Self::ExitStack { stack, .. } => stack.update_peers(peers).await,
        }
    }

    async fn shutdown(self) {
        match self {
            Self::MeshOnly(h) => h.shutdown().await,
            Self::ExitStack {
                stack,
                #[cfg(target_os = "linux")]
                mut routing_guard,
                ..
            } => {
                // Tear down Linux Netlink policy rules BEFORE closing TUN so traffic restores cleanly.
                #[cfg(target_os = "linux")]
                if let Some(ref mut guard) = routing_guard {
                    guard.teardown();
                }
                stack.shutdown().await;
            }
        }
    }
}

#[derive(Clone)]
pub struct MeshManager {
    inner: Arc<Mutex<MeshInner>>,
    /// Held independently from `inner` so slow Mesh network I/O never blocks `status_view`,
    /// `close_tunnel` or other concurrent in-memory operations. Never nest the two locks.
    node: Arc<tokio::sync::RwLock<Option<Arc<MeshNode>>>>,
    tun: Arc<Mutex<Option<ActiveTunHandle>>>,
    /// Fingerprint (`Debug` of [`LinuxExitRoutingOptions`]) of the Netlink policy-rule set currently
    /// installed for transparent exit. `refresh_exit_routing_rules` re-applies the rules when a
    /// routing-relevant option changes after a reconcile (e.g. remote advertised subnets learned
    /// after the early boot-time TUN start).
    #[cfg(target_os = "linux")]
    applied_exit_routing: Arc<StdMutex<Option<String>>>,
    /// Set when a persisted transparent-exit start failed at boot (typically a missing
    /// `CAP_NET_ADMIN` right after a binary upgrade). Suppresses exit for THIS process only so
    /// Mesh-only TUN can still come up, while keeping the persisted user intent — fixing the
    /// capability and restarting restores transparent exit instead of silently losing it.
    exit_suppressed: Arc<std::sync::atomic::AtomicBool>,
    store: ConfigStore,
    home: PathBuf,
    router_slot: Arc<RwLock<Option<Router>>>,
    group_voice_handler: Arc<RwLock<Option<GroupVoiceConnectionHandler>>>,
    peer_cache: Arc<RwLock<MeshPeerCache>>,
    control_consent: Arc<ControlConsentManager>,
    standalone_control: Arc<StandaloneControlRegistry>,
    network: Arc<MeshNetworkManager>,
    http: reqwest::Client,
}

pub fn resolve_default_hub_url() -> String {
    std::env::var("ASTMORA_HUB_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| validate_mesh_hub_url(s).is_ok())
        .unwrap_or_else(|| DEFAULT_HUB_URL.to_owned())
}

pub fn parse_env_startup_join_codes() -> Vec<String> {
    let mut out = Vec::new();
    for var_name in ["ASTMORA_JOIN_CODES", "ASTMORA_JOIN_CODE"] {
        if let Ok(raw) = std::env::var(var_name) {
            for part in raw.split([',', ';', '\n', '\r']) {
                let clean = part.trim().to_ascii_uppercase();
                if !clean.is_empty() && !out.contains(&clean) {
                    out.push(clean);
                }
            }
        }
    }
    out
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
        // A previous run that was killed hard (SIGKILL / OOM) leaves the transparent-exit policy
        // rules and the `table 200` default route behind on the persistent `astmora0`. With no
        // reader on the device every captured packet is dropped, so the host stays black-holed
        // until the rules are removed — even when this run never manages to connect to the Hub.
        // Install / Mesh-only start re-apply their own rules afterwards.
        #[cfg(target_os = "linux")]
        astmora_mesh::sweep_stale_linux_exit_rules();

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

        let control_consent = Arc::new(ControlConsentManager::new(store.clone()));
        let standalone_control = Arc::new(StandaloneControlRegistry::new(self_node_id.clone()));
        let network = Arc::new(MeshNetworkManager::new(store.clone()));
        let initial_mesh_ip = persisted.last_mesh_ip.clone();
        Self {
            inner: Arc::new(Mutex::new(MeshInner {
                identity,
                persisted,
                status: "disabled".to_owned(),
                relay_url: None,
                mesh_ip: initial_mesh_ip,
                tun_last_error: None,
                tun_exit_last_error: None,
                last_error: None,
                tunnels: HashMap::new(),
                capabilities,
            })),
            node: Arc::new(tokio::sync::RwLock::new(None)),
            tun: Arc::new(Mutex::new(None)),
            #[cfg(target_os = "linux")]
            applied_exit_routing: Arc::new(StdMutex::new(None)),
            exit_suppressed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            store,
            home,
            router_slot: Arc::new(RwLock::new(None)),
            group_voice_handler: Arc::new(RwLock::new(None)),
            peer_cache: Arc::new(RwLock::new(MeshPeerCache {
                self_node_id,
                ..Default::default()
            })),
            control_consent,
            standalone_control,
            network,
            http,
        }
    }

    pub fn attach_runtime(&self, runtime: Runtime) {
        self.control_consent.attach_runtime(runtime);
    }

    pub fn control_consent(&self) -> &Arc<ControlConsentManager> {
        &self.control_consent
    }

    pub fn list_trusted_control_peers(&self) -> Vec<TrustedControlPeer> {
        self.control_consent.list_trusted_peers()
    }

    pub fn list_session_control_peers(&self) -> Vec<String> {
        self.control_consent.list_session_allowed_node_ids()
    }

    pub async fn revoke_trusted_control_peer(&self, node_id: &str) -> bool {
        let removed = self.control_consent.revoke_peer(node_id);
        if let Ok(peer) = node_id.trim().parse::<EndpointId>() {
            let slot = self.node.read().await;
            if let Some(node) = slot.as_ref() {
                node.disconnect_peer(peer);
            }
        }
        removed
    }

    pub fn resolve_peer_display_info(&self, remote_node_id: &str) -> (String, &'static str) {
        if let Ok(cache) = self.peer_cache.read() {
            if let Some(node) = cache.nodes.iter().find(|n| n.node_id == remote_node_id) {
                let rel = match node.relation {
                    PeerRelation::SelfAccount | PeerRelation::MeshGroup => "同组网设备",
                    PeerRelation::GroupPeer => "跨组协作成员",
                    PeerRelation::PeerGrant => "跨组授权设备",
                };
                return (node.name.clone(), rel);
            }
        }
        (String::new(), "外部组网设备")
    }

    pub fn peer_requires_control_approval(&self, raw_node_id: &str) -> bool {
        if self.is_local_control_target(raw_node_id) {
            return false;
        }
        let clean = parse_mesh_node_id(raw_node_id).unwrap_or(raw_node_id.trim());
        self.cached_node(clean).is_some_and(|n| {
            !matches!(n.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
        })
    }

    pub async fn node_id(&self) -> String {
        self.inner.lock().await.identity.node_id_str()
    }

    pub async fn attach_router(&self, router: Router) {
        *self.router_slot.write().unwrap_or_else(|e| e.into_inner()) = Some(router);
        let slot = self.node.read().await;
        if let Some(node) = slot.as_ref() {
            node.set_workbench_handler(Some(in_process_axum_handler(self.router_slot.clone())));
            node.set_control_handler(Some(native_control_handler(
                Arc::clone(&self.control_consent),
                Arc::clone(&self.peer_cache),
                Arc::clone(&self.standalone_control),
            )));
            node.set_forward_handler(Some(self.network.forward_handler()));
            let gv_handler = self
                .group_voice_handler
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            node.set_group_voice_handler(gv_handler);
        }
    }

    pub async fn set_group_voice_handler(&self, handler: Option<GroupVoiceConnectionHandler>) {
        *self
            .group_voice_handler
            .write()
            .unwrap_or_else(|e| e.into_inner()) = handler.clone();
        let slot = self.node.read().await;
        if let Some(node) = slot.as_ref() {
            node.set_group_voice_handler(handler);
        }
    }

    /// Dials a peer's `/astmora/group-voice/1` QUIC endpoint (datagrams + control bi-stream).
    pub async fn connect_group_voice(&self, peer_node_id: &str) -> Result<Connection, String> {
        let peer: EndpointId = peer_node_id
            .trim()
            .parse()
            .map_err(|e| format!("无效的节点 ID `{peer_node_id}`：{e}"))?;
        let node = {
            let slot = self.node.read().await;
            slot.clone()
                .ok_or_else(|| "Mesh 节点尚未就绪，无法建立 P2P 语音连接".to_owned())?
        };
        node.connect_group_voice(peer)
            .await
            .map_err(|e| format!("建立 P2P 语音连接失败：{e}"))
    }

    pub async fn local_device_identity(&self) -> (String, String) {
        let guard = self.inner.lock().await;
        (guard.identity.node_id_str(), guard.identity.name.clone())
    }

    pub async fn local_account_identity(&self) -> (Option<String>, Option<String>) {
        let guard = self.inner.lock().await;
        let account_id = guard
            .persisted
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let account_handle = guard
            .persisted
            .account_handle
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        (account_id, account_handle)
    }

    pub async fn update_capabilities(&self, capabilities: DeviceCapabilitiesDto) {
        let mut guard = self.inner.lock().await;
        guard.capabilities = capabilities;
    }

    pub async fn status_view(&self) -> MeshStatusView {
        let tun = self.tun_status().await;
        let guard = self.inner.lock().await;
        Self::build_status_view(&guard, tun)
    }

    pub async fn tun_status(&self) -> TunStatusSnapshot {
        if let Some(handle) = self.tun.lock().await.as_ref() {
            return handle.status();
        }
        let guard = self.inner.lock().await;
        TunStatusSnapshot {
            enabled: guard.persisted.tun_enabled,
            running: false,
            interface_name: guard
                .persisted
                .tun_name
                .clone()
                .unwrap_or_else(|| ASTMORA_MESH_DEFAULT_TUN_NAME.to_owned()),
            mesh_ip: guard.mesh_ip.clone(),
            cidr: ASTMORA_MESH_VIRTUAL_NET_CIDR.to_owned(),
            mtu: ASTMORA_MESH_TUN_MTU,
            peer_count: 0,
            tx_packets: 0,
            rx_packets: 0,
            tx_bytes: 0,
            rx_bytes: 0,
            last_error: guard.tun_last_error.clone(),
        }
    }

    async fn stop_tun_internal(&self) {
        if let Some(handle) = self.tun.lock().await.take() {
            handle.shutdown().await;
        }
        #[cfg(target_os = "linux")]
        {
            *self
                .applied_exit_routing
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    /// Re-applies the Linux transparent-exit Netlink policy rules when a routing-relevant option
    /// changed since `start_tun_internal` installed them: remote advertised subnets, local bypass
    /// CIDRs, underlay bypass IPs, or iroh's bound UDP local ports.
    ///
    /// Without this the rules were installed exactly once — inside `start_tun_internal` — and the
    /// boot order starts the TUN before the first reconcile, when `active_remote_subnets()` is
    /// still empty. Remote SD-WAN subnets then stayed swallowed by the local LAN bypass rules
    /// forever, because `reconcile` only hot-updates the in-process router.
    #[cfg(target_os = "linux")]
    async fn refresh_exit_routing_rules(&self) {
        // Cheap pre-check first so Mesh-only TUN hosts never pay for underlay DNS resolution.
        // A failed install counts as "active": the rules are gone and the host's traffic would
        // silently escape the exit, so the install has to be retried.
        let exit_active = {
            let tun = self.tun.lock().await;
            match tun.as_ref() {
                Some(ActiveTunHandle::ExitStack {
                    routing_guard,
                    routing_install_failed,
                    ..
                }) => routing_guard.is_some() || *routing_install_failed,
                _ => false,
            }
        };
        if !exit_active {
            return;
        }
        let Some(node) = self.node.read().await.clone() else {
            return;
        };
        // Build the fresh option set BEFORE taking the TUN lock (underlay DNS may block).
        let local_cidrs = self.network.local_physical_cidrs();
        let opts = self
            .build_linux_exit_routing_options(&node, &local_cidrs)
            .await;
        let fingerprint = format!("{opts:?}");
        let if_name = {
            let guard = self.inner.lock().await;
            guard
                .persisted
                .tun_name
                .clone()
                .unwrap_or_else(|| ASTMORA_MESH_DEFAULT_TUN_NAME.to_owned())
        };

        let mut reinstall_error: Option<String> = None;
        {
            let mut tun_guard = self.tun.lock().await;
            let Some(ActiveTunHandle::ExitStack {
                routing_guard,
                routing_install_failed,
                ..
            }) = tun_guard.as_mut()
            else {
                return;
            };
            if routing_guard.is_none() && !*routing_install_failed {
                // The transparent routing was never installed on purpose (not enabled, or the
                // host lacks the privileges): there is nothing to re-apply.
                return;
            }
            let mut applied = self
                .applied_exit_routing
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if applied.as_deref() == Some(fingerprint.as_str()) {
                // Nothing routing-relevant changed: never restart anything on a status poll.
                return;
            }
            tracing::info!(
                interface = %if_name,
                remote_subnets = opts.remote_subnet_cidrs.len(),
                "re-applying Linux transparent exit Netlink routing rules after routing options changed"
            );
            // Rules are installed with `NLM_F_EXCL`, so the previous set must be removed first.
            if let Some(mut old) = routing_guard.take() {
                old.teardown();
            }
            match LinuxExitRoutingGuard::install_with_options(&if_name, &opts) {
                Ok(guard) => {
                    *routing_guard = Some(guard);
                    *routing_install_failed = false;
                    *applied = Some(fingerprint);
                }
                Err(err) => {
                    // Keep the fingerprint cleared so the next reconcile retries the install,
                    // and remember the failure so the retry is not skipped by the "no guard"
                    // early return above.
                    *applied = None;
                    *routing_install_failed = true;
                    reinstall_error = Some(err.to_string());
                }
            }
        }
        if let Some(err) = reinstall_error {
            tracing::warn!(%err, "failed to re-apply Linux transparent exit routing rules");
            self.inner.lock().await.tun_exit_last_error = Some(err);
        } else {
            self.inner.lock().await.tun_exit_last_error = None;
        }
    }

    async fn sync_tun_peers_from_nodes(&self, nodes: &[NodeSummary]) {
        let self_node_id = self.node_id().await;
        let mut self_ip_changed = false;
        if let Some(self_ip) = nodes
            .iter()
            .find(|n| n.node_id == self_node_id)
            .and_then(|n| n.mesh_ip.clone())
        {
            let mut guard = self.inner.lock().await;
            if guard.mesh_ip.as_deref() != Some(self_ip.as_str()) {
                self_ip_changed = guard.mesh_ip.is_some();
                guard.mesh_ip = Some(self_ip.clone());
                guard.persisted.last_mesh_ip = Some(self_ip);
                self.save_persisted(&guard.persisted);
            } else if guard.persisted.last_mesh_ip.as_deref() != Some(self_ip.as_str()) {
                guard.persisted.last_mesh_ip = Some(self_ip);
                self.save_persisted(&guard.persisted);
            }
        }
        let peers: Vec<(EndpointId, Ipv4Addr)> = nodes
            .iter()
            .filter(|n| {
                n.node_id != self_node_id
                    && matches!(n.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
            })
            .filter_map(|n| {
                let ep = n.node_id.parse::<EndpointId>().ok()?;
                let ip = n.mesh_ip.as_deref()?.parse::<Ipv4Addr>().ok()?;
                Some((ep, ip))
            })
            .collect();
        let tun_running = self.tun.lock().await.is_some();
        if self_ip_changed && tun_running {
            // Rebind local `astmora0` immediately when our own Mesh IP was updated/compacted.
            let _ = Box::pin(self.start_tun_internal()).await;
        }
        if let Some(handle) = self.tun.lock().await.as_ref() {
            handle.update_peers(&peers).await;
        }
    }

    /// Builds the Linux transparent-exit Netlink policy routing options.
    ///
    /// Non-root hosts carrying only `CAP_NET_ADMIN` cannot isolate `astmora-server` by UID, so the
    /// Mesh underlay MUST be exempted explicitly — `iroh`'s bound QUIC UDP source ports plus the
    /// public Hub / Relay / Peer underlay IPs — otherwise the tunnel loops back into `astmora0`.
    #[cfg(target_os = "linux")]
    async fn build_linux_exit_routing_options(
        &self,
        node: &Arc<MeshNode>,
        local_cidrs: &[Ipv4Cidr],
    ) -> LinuxExitRoutingOptions {
        async fn push_resolved_ipv4(host: &str, port: u16, out: &mut Vec<Ipv4Addr>) {
            if let Ok(ip) = host.parse::<Ipv4Addr>() {
                if !out.contains(&ip) {
                    out.push(ip);
                }
                return;
            }
            if let Ok(addrs) = tokio::net::lookup_host((host, port)).await {
                for addr in addrs {
                    if let SocketAddr::V4(v4) = addr {
                        let ip = *v4.ip();
                        if !out.contains(&ip) {
                            out.push(ip);
                        }
                    }
                }
            }
        }

        let is_android = detect_is_android_linux();

        // 1. `iroh` bound local UDP ports: QUIC underlay must never be captured into `astmora0`.
        let mut iroh_udp_local_ports: Vec<u16> = node
            .raw_endpoint()
            .bound_sockets()
            .iter()
            .map(|addr| addr.port())
            .filter(|port| *port != 0)
            .collect();
        iroh_udp_local_ports.sort_unstable();
        iroh_udp_local_ports.dedup();

        // 2. Public underlay IPs: Hub + every active Relay + peers' direct addrs.
        let mut underlay_bypass_ips: Vec<Ipv4Addr> = Vec::new();
        let hub_url = node.hub_client().hub_url();
        if let Some(host) = hub_url.host_str() {
            let port = hub_url.port_or_known_default().unwrap_or(80);
            push_resolved_ipv4(host, port, &mut underlay_bypass_ips).await;
        }
        for relay in node.active_relay_urls() {
            let url: &Url = &relay;
            if let Some(host) = url.host_str() {
                let port = url.port_or_known_default().unwrap_or(80);
                push_resolved_ipv4(host, port, &mut underlay_bypass_ips).await;
            }
        }
        if let Ok(cache) = self.peer_cache.read() {
            for peer in &cache.nodes {
                for addr in &peer.direct_addrs {
                    if let SocketAddr::V4(v4) = addr {
                        let ip = *v4.ip();
                        if !underlay_bypass_ips.contains(&ip) {
                            underlay_bypass_ips.push(ip);
                        }
                    }
                }
            }
        }

        LinuxExitRoutingOptions {
            local_bypass_cidrs: local_cidrs.to_vec(),
            bypass_lan: !is_android,
            remote_subnet_cidrs: self.network.active_remote_subnets(),
            underlay_bypass_ips,
            iroh_udp_local_ports,
            bypass_mark: LINUX_EXIT_BYPASS_SOCKET_MARK,
            is_android,
        }
    }

    async fn start_tun_internal(&self) -> Result<TunStatusSnapshot, String> {
        self.stop_tun_internal().await;
        let node = self
            .node
            .read()
            .await
            .clone()
            .ok_or_else(|| "Mesh 尚未连接，请先连接 Astmora Hub".to_owned())?;

        let (mut mesh_ip_opt, if_name) = {
            let guard = self.inner.lock().await;
            (
                guard.mesh_ip.clone(),
                guard
                    .persisted
                    .tun_name
                    .clone()
                    .unwrap_or_else(|| ASTMORA_MESH_DEFAULT_TUN_NAME.to_owned()),
            )
        };
        if mesh_ip_opt.is_none() {
            let _ = self.list_nodes().await;
            mesh_ip_opt = self.inner.lock().await.mesh_ip.clone();
        }
        let mesh_ip_str = mesh_ip_opt.ok_or_else(|| {
            "Hub 尚未为本机分配虚拟组网 IP（10.123.45.0/24），请先升级 Hub 后重试".to_owned()
        })?;
        let self_ip: Ipv4Addr = mesh_ip_str
            .parse()
            .map_err(|e| format!("无效的虚拟组网 IP '{mesh_ip_str}': {e}"))?;

        let cached_nodes = self
            .peer_cache
            .read()
            .map(|c| c.nodes.clone())
            .unwrap_or_default();
        let self_node_id = self.node_id().await;
        let peers: Vec<(EndpointId, Ipv4Addr)> = cached_nodes
            .iter()
            .filter(|n| {
                n.node_id != self_node_id
                    && matches!(n.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
            })
            .filter_map(|n| {
                let ep = n.node_id.parse::<EndpointId>().ok()?;
                let ip = n.mesh_ip.as_deref()?.parse::<Ipv4Addr>().ok()?;
                Some((ep, ip))
            })
            .collect();

        let want_tun_exit =
            self.network.tun_exit_enabled() && !self.exit_suppressed.load(Ordering::Relaxed);
        let active_handle = if want_tun_exit {
            // The open sequence blocks (ioctl + `ip` CLI + EBUSY retry): keep it off the
            // tokio worker threads.
            let real_tun = match open_system_tun_async(
                &if_name,
                self_ip,
                ASTMORA_MESH_TUN_PREFIX_LEN,
                ASTMORA_MESH_TUN_MTU,
            )
            .await
            {
                Ok(t) => t,
                Err(err) => {
                    let msg = err.to_string();
                    let mut guard = self.inner.lock().await;
                    guard.tun_last_error = Some(msg.clone());
                    guard.tun_exit_last_error = Some(msg.clone());
                    return Err(msg);
                }
            };
            #[cfg(target_os = "linux")]
            let bypass_mark = Some(LINUX_EXIT_BYPASS_SOCKET_MARK);
            #[cfg(not(target_os = "linux"))]
            let bypass_mark = None;

            let stack = match start_exit_stack_with_tun(
                Arc::clone(&node),
                self.network.exit_router(),
                real_tun,
                self_ip,
                if_name.clone(),
                ASTMORA_MESH_TUN_MTU,
                &peers,
                ExitStackOptions {
                    bypass_socket_mark: bypass_mark,
                    traffic_counters: Some(self.network.tun_exit_counters()),
                },
            ) {
                Ok(s) => s,
                Err(err) => {
                    let msg = err.to_string();
                    let mut guard = self.inner.lock().await;
                    guard.tun_last_error = Some(msg.clone());
                    guard.tun_exit_last_error = Some(msg.clone());
                    return Err(msg);
                }
            };

            #[cfg(target_os = "linux")]
            {
                let local_cidrs = self.network.local_physical_cidrs();
                let routing_opts = self
                    .build_linux_exit_routing_options(&node, &local_cidrs)
                    .await;
                match LinuxExitRoutingGuard::install_with_options(&if_name, &routing_opts) {
                    Ok(routing_guard) => {
                        *self
                            .applied_exit_routing
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) =
                            Some(format!("{routing_opts:?}"));
                        self.inner.lock().await.tun_exit_last_error = None;
                        ActiveTunHandle::ExitStack {
                            stack,
                            routing_guard: Some(routing_guard),
                            routing_install_failed: false,
                        }
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        stack.shutdown().await;
                        self.inner.lock().await.tun_exit_last_error = Some(msg.clone());
                        return Err(msg);
                    }
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                let msg = if cfg!(target_os = "windows") {
                    "Windows 桌面端不支持 Linux Root 透明出口策略路由，请使用「一键开启系统代理」或本地混合代理"
                } else if cfg!(target_os = "macos") {
                    "macOS 桌面端不支持 Linux Root 透明出口策略路由，请使用「一键开启系统代理」或本地混合代理"
                } else {
                    "当前平台不支持 Linux Root 透明出口策略路由，请使用本地混合代理"
                }
                .to_owned();
                stack.shutdown().await;
                self.inner.lock().await.tun_exit_last_error = Some(msg.clone());
                return Err(msg);
            }
        } else {
            // Not running the transparent exit (Mesh-only TUN, or the exit was suppressed after a
            // failed install): remove any policy rules a previous run left behind, otherwise they
            // keep capturing the host's IPv4 traffic into a reader-less `astmora0`.
            #[cfg(target_os = "linux")]
            astmora_mesh::sweep_stale_linux_exit_rules();
            let handle = match MeshTunRouter::start_system_async(node, self_ip, if_name.clone()).await {
                Ok(h) => h,
                Err(err) => {
                    let msg = err.to_string();
                    self.inner.lock().await.tun_last_error = Some(msg.clone());
                    return Err(msg);
                }
            };
            handle.update_peers(&peers).await;
            self.inner.lock().await.tun_exit_last_error = None;
            ActiveTunHandle::MeshOnly(handle)
        };

        let snapshot = active_handle.status();
        *self.tun.lock().await = Some(active_handle);
        self.inner.lock().await.tun_last_error = None;
        Ok(snapshot)
    }

    pub async fn set_tun_enabled(
        &self,
        enabled: bool,
        interface_name: Option<String>,
    ) -> Result<TunStatusSnapshot, String> {
        let clean_name = match interface_name {
            Some(raw) => {
                let t = raw.trim();
                if t.is_empty() {
                    None
                } else if t.len() > 15
                    || !t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    return Err("虚拟网卡名称仅允许 1~15 位字母、数字、- 或 _".to_owned());
                } else {
                    Some(t.to_owned())
                }
            }
            None => None,
        };

        if !enabled {
            self.stop_tun_internal().await;
            self.network.set_tun_exit_enabled_persisted(false);
            let (if_name, self_ip) = {
                let mut guard = self.inner.lock().await;
                guard.persisted.tun_enabled = false;
                if let Some(name) = clean_name {
                    guard.persisted.tun_name = Some(name);
                }
                guard.tun_last_error = None;
                guard.tun_exit_last_error = None;
                self.save_persisted(&guard.persisted);
                (
                    guard
                        .persisted
                        .tun_name
                        .clone()
                        .unwrap_or_else(|| ASTMORA_MESH_DEFAULT_TUN_NAME.to_owned()),
                    guard
                        .mesh_ip
                        .as_deref()
                        .and_then(|s| s.parse::<Ipv4Addr>().ok()),
                )
            };
            // User explicitly disabled TUN: tear down persistent `astmora0` & policy rule.
            astmora_mesh::destroy_persistent_tun(&if_name, self_ip, ASTMORA_MESH_TUN_PREFIX_LEN);
            return Ok(self.tun_status().await);
        }

        if self.node.read().await.is_none() {
            return Err("Mesh 尚未连接，请先接入组网后再开启虚拟网卡".to_owned());
        }

        {
            let mut guard = self.inner.lock().await;
            if let Some(name) = clean_name {
                guard.persisted.tun_name = Some(name);
            }
            guard.persisted.tun_enabled = true;
            self.save_persisted(&guard.persisted);
        }

        match self.start_tun_internal().await {
            Ok(snap) => Ok(snap),
            Err(err) => {
                let mut guard = self.inner.lock().await;
                guard.persisted.tun_enabled = false;
                guard.tun_last_error = Some(err.clone());
                self.save_persisted(&guard.persisted);
                Err(err)
            }
        }
    }

    fn build_status_view(guard: &MeshInner, tun: TunStatusSnapshot) -> MeshStatusView {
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
            mesh_ip: guard.mesh_ip.clone(),
            tun,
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
        mut capabilities: DeviceCapabilitiesDto,
    ) -> Result<MeshStatusView, String> {
        capabilities
            .extra
            .insert("control_v1".to_owned(), json!(true));
        self.network.apply_capabilities(&mut capabilities);
        let hub_client = HubClient::new(hub_url.clone(), identity.secret_key.clone())
            .map_err(|e| format!("create hub client: {e}"))?;
        let reg_req = RegisterDeviceRequest {
            name: identity.name.clone(),
            legacy_device_id: identity.legacy_device_id.clone(),
            machine_id: astmora_mesh::compute_machine_id(&self.home),
            os: astmora_control::host_platform().to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            capabilities: capabilities.clone(),
        };

        let (enrolled_account_id, enrolled_mesh_ip) = if session_token.is_some() {
            hub_client.set_session_token(session_token.clone());
            let dev = hub_client
                .register_device(&reg_req)
                .await
                .map_err(|e| format!("register device with hub failed: {e}"))?;
            (dev.account_id, dev.mesh_ip)
        } else {
            hub_client.set_access_key(access_key.clone());
            let dev = hub_client
                .enroll_device(&reg_req)
                .await
                .map_err(|e| format!("anonymous enroll with hub failed: {e}"))?;
            (dev.account_id, dev.mesh_ip)
        };

        {
            let mut guard = self.inner.lock().await;
            guard.persisted.account_id = Some(enrolled_account_id);
            guard.mesh_ip = enrolled_mesh_ip;
            self.save_persisted(&guard.persisted);
        }

        let xfer_dir = self.home.join("mesh-xfer");
        let mut cfg = MeshNodeConfig::new(hub_url, identity, xfer_dir);
        if let Ok(raw_relay) = std::env::var("ASTMORA_RELAY_URL") {
            let trimmed = raw_relay.trim();
            if !trimmed.is_empty() {
                if let Ok(parsed) = Url::parse(trimmed) {
                    cfg.relay_url = Some(parsed);
                }
            }
        }
        cfg.capabilities = capabilities;
        cfg.max_xfer_bytes = DEFAULT_MAX_XFER_BYTES;

        let node = MeshNode::start_with_session(cfg, session_token)
            .await
            .map_err(|e| format!("start mesh endpoint failed: {e}"))?;
        node.hub_client().set_access_key(access_key);
        self.standalone_control
            .set_hub_signing_key(node.hub_signing_key());
        node.set_workbench_handler(Some(in_process_axum_handler(self.router_slot.clone())));
        node.set_control_handler(Some(native_control_handler(
            Arc::clone(&self.control_consent),
            Arc::clone(&self.peer_cache),
            Arc::clone(&self.standalone_control),
        )));
        node.set_forward_handler(Some(self.network.forward_handler()));
        node.set_group_voice_handler(
            self.group_voice_handler
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        );

        // Auto-join any startup fixed Mesh group invite code(s) from ASTMORA_JOIN_CODES / ASTMORA_JOIN_CODE.
        for code in parse_env_startup_join_codes() {
            match node.hub_client().join_mesh_group(&code).await {
                Ok(group) => {
                    tracing::info!(
                        group_id = %group.id,
                        group_name = %group.name,
                        "astmora-server auto-joined Mesh group via startup fixed invite code"
                    );
                }
                Err(err) => {
                    tracing::warn!(
                        code = %code,
                        %err,
                        "astmora-server startup fixed invite code join failed"
                    );
                }
            }
        }

        let _ = node.sync_authorizations().await;
        // Prime permanent invite policy version right after boot so revoked/older permanent
        // tickets are rejected immediately even before the user opens `/remote-control`.
        {
            let hub_for_prime = node.hub_client().clone();
            let standalone = Arc::clone(&self.standalone_control);
            tokio::spawn(async move {
                if let Ok(invites) = hub_for_prime.get_control_invites().await {
                    if let Some(perm) = invites.permanent {
                        let _ = standalone.sync_permanent_policy(perm.version, perm.enabled);
                    }
                }
            });
        }

        let relay_url = node.relay_url().to_string();
        let should_auto_start_tun = {
            let guard = self.inner.lock().await;
            guard.persisted.tun_enabled || self.network.tun_exit_enabled()
        };

        self.stop_tun_internal().await;

        let prev_tunnels = {
            let mut guard = self.inner.lock().await;
            let prev_tunnels: Vec<OpenTunnelEntry> =
                guard.tunnels.drain().map(|(_, v)| v).collect();
            guard.status = "ready".to_owned();
            guard.relay_url = Some(relay_url);
            guard.last_error = None;
            prev_tunnels
        };

        let prev_node = self.node.write().await.replace(Arc::new(node));

        // Tear down replaced tunnels and previous iroh endpoint asynchronously so account
        // register/login/connect HTTP requests return immediately once the new node is ready
        // instead of blocking up to 60s waiting for old QUIC connections to drain.
        if !prev_tunnels.is_empty() || prev_node.is_some() {
            tokio::spawn(async move {
                for entry in prev_tunnels {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(3),
                        entry.tunnel.shutdown(),
                    )
                    .await;
                }
                if let Some(old) = prev_node {
                    let _ = tokio::time::timeout(Duration::from_secs(5), async move {
                        match Arc::try_unwrap(old) {
                            Ok(owned) => owned.shutdown().await,
                            Err(shared) => shared.raw_endpoint().close().await,
                        }
                    })
                    .await;
                }
            });
        }

        // Bring persisted Exit Proxy, Jump Rules, and optional TUN online automatically after Mesh connects.
        {
            let this = self.clone();
            tokio::spawn(async move {
                // If we already know our cached `mesh_ip`, immediately re-attach persistent `astmora0`
                // BEFORE waiting on WAN Hub roundtrips so restart gap is near-zero!
                let mut tun_started_early = false;
                if should_auto_start_tun && this.inner.lock().await.mesh_ip.is_some() {
                    if this.start_tun_internal().await.is_ok() {
                        tun_started_early = true;
                    }
                }
                let _ = this.list_nodes().await;
                let _ = this.network_status().await;
                if should_auto_start_tun && !tun_started_early {
                    if let Err(err) = this.start_tun_internal().await {
                        tracing::warn!(%err, "persisted Mesh TUN failed to auto-start on boot");
                        if this.network.tun_exit_enabled() {
                            // Fall back to Mesh-only TUN if transparent exit policy routing failed on boot.
                            // Keep the persisted intent (never write `tun_exit_enabled = false` here) so a
                            // capability lost during a binary upgrade cannot silently disable the feature —
                            // re-applying `sudo setcap cap_net_admin+ep` and restarting brings it straight back.
                            this.exit_suppressed.store(true, Ordering::Relaxed);
                            if this.inner.lock().await.persisted.tun_enabled {
                                let _ = this.start_tun_internal().await;
                            }
                        }
                    }
                }
            });
        }

        // iroh can rebind its UDP sockets (network change, path migration). The sport exemption
        // rules of the transparent-exit policy are a snapshot: until they are refreshed the
        // Mesh's own QUIC traffic is captured into `astmora0` and the underlay collapses.
        // Reconcile runs every 30 s; this watcher closes the gap to ~5 s.
        #[cfg(target_os = "linux")]
        {
            let this = self.clone();
            tokio::spawn(async move {
                let mut last: Option<Vec<u16>> = None;
                let mut ticker = tokio::time::interval(Duration::from_secs(5));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    ticker.tick().await;
                    let Some(node) = this.node.read().await.clone() else {
                        last = None;
                        continue;
                    };
                    let mut ports: Vec<u16> = node
                        .raw_endpoint()
                        .bound_sockets()
                        .iter()
                        .map(|addr| addr.port())
                        .filter(|port| *port != 0)
                        .collect();
                    ports.sort_unstable();
                    ports.dedup();
                    if last.as_ref() == Some(&ports) {
                        continue;
                    }
                    let had_previous = last.is_some();
                    last = Some(ports);
                    if had_previous {
                        this.refresh_exit_routing_rules().await;
                    }
                }
            });
        }

        Ok(self.status_view().await)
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
                tun_enabled: prev.tun_enabled,
                tun_name: prev.tun_name.clone(),
                last_mesh_ip: prev.last_mesh_ip.clone(),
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
        let (clean_hub, preserved_key, mut identity, caps) = {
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
            let key = guard.persisted.access_key.clone();
            (hub, key, guard.identity.clone(), guard.capabilities.clone())
        };
        let parsed_hub = validate_mesh_hub_url(&clean_hub)?;

        let clean_handle = handle.trim();
        if clean_handle.is_empty() || password.len() < 6 {
            return Err("账号名不能为空且密码至少 6 位".into());
        }
        let _ = &mut identity;

        let client = HubClient::new(parsed_hub.clone(), identity.secret_key.clone())
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        if let Some(ref k) = preserved_key {
            client.set_access_key(Some(k.clone()));
        }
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
            let prev_tun_enabled = guard.persisted.tun_enabled;
            let prev_tun_name = guard.persisted.tun_name.clone();
            let prev_last_mesh_ip = guard.persisted.last_mesh_ip.clone();
            guard.status = "connecting".to_owned();
            guard.last_error = None;
            guard.persisted = MeshPersistedState {
                hub_url: clean_hub,
                account_id: Some(auth.account_id),
                account_handle: Some(auth.handle),
                session_token: Some(auth.session_token.clone()),
                access_key: preserved_key.clone(),
                anonymous: false,
                enabled: true,
                user_disabled: false,
                tun_enabled: prev_tun_enabled,
                tun_name: prev_tun_name,
                last_mesh_ip: prev_last_mesh_ip,
            };
            self.save_persisted(&guard.persisted);
        }

        match self
            .boot_node(
                parsed_hub,
                Some(auth.session_token),
                preserved_key,
                identity,
                caps,
            )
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

    /// Unbinds this device from its bound password account and seamlessly transitions back to
    /// anonymous `device_key` mode (removing it from the account's personal default Mesh group
    /// while preserving custom Mesh groups).
    pub async fn hub_unbind_account(&self) -> Result<MeshStatusView, String> {
        if let Ok(hub) = self.active_hub_client().await {
            hub.unbind_device()
                .await
                .map_err(|e| format!("退出账号解绑失败：{e}"))?;
        }
        let (hub_url, access_key) = {
            let guard = self.inner.lock().await;
            (
                if guard.persisted.hub_url.trim().is_empty() {
                    None
                } else {
                    Some(guard.persisted.hub_url.clone())
                },
                guard.persisted.access_key.clone(),
            )
        };
        let view = self.connect_anonymous(hub_url, None, access_key).await?;
        let _ = self.list_nodes().await;
        Ok(view)
    }

    pub async fn hub_logout(&self) -> Result<MeshStatusView, String> {
        self.stop_tun_internal().await;
        let prev_tunnels = {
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
            guard.mesh_ip = None;
            guard.tun_last_error = None;
            guard.tun_exit_last_error = None;
            guard.last_error = None;
            self.save_persisted(&guard.persisted);
            prev_tunnels
        };

        let prev_node = self.node.write().await.take();
        self.network.shutdown_all().await;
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
            match Arc::try_unwrap(node) {
                Ok(owned) => owned.shutdown().await,
                Err(shared) => shared.raw_endpoint().close().await,
            }
        }
        Ok(self.status_view().await)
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
        self.sync_tun_peers_from_nodes(&resp.nodes).await;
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

    pub fn cached_remote_control_nodes(&self) -> Vec<NodeSummary> {
        let Ok(cache) = self.peer_cache.read() else {
            return Vec::new();
        };
        cache
            .nodes
            .iter()
            .filter(|n| {
                n.node_id != cache.self_node_id
                    && (matches!(n.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
                        || n.scopes.iter().any(|s| {
                            s == SCOPE_CONTROL
                                || s == SCOPE_GROUP
                                || s == SCOPE_WORKBENCH
                                || s == SCOPE_XFER
                        }))
            })
            .cloned()
            .collect()
    }

    pub async fn control_nodes(&self, refresh: bool) -> Vec<NodeSummary> {
        let cache_empty = self
            .peer_cache
            .read()
            .map(|c| c.nodes.is_empty())
            .unwrap_or(true);
        if (refresh || cache_empty) && self.has_node().await {
            let _ = self.list_nodes().await;
        }
        self.cached_remote_control_nodes()
    }

    pub fn is_local_control_target(&self, raw_id: &str) -> bool {
        let clean = parse_mesh_node_id(raw_id).unwrap_or(raw_id.trim());
        if clean.is_empty()
            || clean.eq_ignore_ascii_case("local")
            || clean.eq_ignore_ascii_case("self")
        {
            return true;
        }
        let self_id = self.self_node_id_cached();
        !self_id.is_empty() && clean.eq_ignore_ascii_case(&self_id)
    }

    /// Invokes a native `astmora-control` RPC action either locally or over `/astmora/control/1`
    /// QUIC P2P stream to a remote authorized peer.
    pub async fn invoke_control_rpc(
        &self,
        raw_node_id: &str,
        req: astmora_control::ControlRpcRequest,
        timeout: Duration,
    ) -> Result<astmora_control::ControlRpcResponse, String> {
        if self.is_local_control_target(raw_node_id) {
            return Ok(
                match astmora_control::execute_local_action(&req.action, &req.params, req.ai).await
                {
                    Ok(result) => astmora_control::ControlRpcResponse::ok(result),
                    Err(err) => astmora_control::ControlRpcResponse::err(err),
                },
            );
        }
        let clean = parse_mesh_node_id(raw_node_id).unwrap_or(raw_node_id.trim());
        let peer: EndpointId = clean
            .parse()
            .map_err(|_| format!("无效的 Mesh 节点 ID：{clean}"))?;

        let mut last_err = String::new();
        for attempt in 0..2 {
            let (send, recv) = {
                let slot = self.node.read().await;
                let node = slot
                    .as_ref()
                    .ok_or_else(|| "Mesh 尚未连接，无法控制远端节点".to_owned())?;
                match node.open_control_stream(peer).await {
                    Ok(pair) => pair,
                    Err(err) => {
                        last_err = format!("连接远端控制通道失败：{err}");
                        if attempt == 0 {
                            continue;
                        }
                        return Err(last_err);
                    }
                }
            };
            match tokio::time::timeout(
                timeout,
                astmora_control::invoke_control_rpc(send, recv, &req),
            )
            .await
            {
                Ok(Ok(resp)) => return Ok(resp),
                Ok(Err(err)) => {
                    last_err = format!("远端控制 RPC 失败：{err}");
                    if attempt == 0 {
                        continue;
                    }
                    return Err(last_err);
                }
                Err(_) => return Err("远端控制 RPC 超时".to_owned()),
            }
        }
        Err(last_err)
    }

    /// Opens a full-duplex live H.264/JPEG + input control stream over `/astmora/control/1`.
    pub async fn open_control_stream(
        &self,
        raw_node_id: &str,
        start: astmora_control::ControlStreamStart,
    ) -> Result<astmora_control::RemoteControlStream<SendStream, RecvStream>, String> {
        let (stream, _) = self.open_control_stream_with_conn(raw_node_id, start).await?;
        Ok(stream)
    }

    /// Opens a live control stream over `/astmora/control/1` and returns the underlying QUIC
    /// `Connection` for live Direct/Relay path and RTT monitoring.
    pub async fn open_control_stream_with_conn(
        &self,
        raw_node_id: &str,
        start: astmora_control::ControlStreamStart,
    ) -> Result<
        (
            astmora_control::RemoteControlStream<SendStream, RecvStream>,
            Connection,
        ),
        String,
    > {
        let clean = parse_mesh_node_id(raw_node_id).unwrap_or(raw_node_id.trim());
        let peer: EndpointId = clean
            .parse()
            .map_err(|_| format!("无效的 Mesh 节点 ID：{clean}"))?;

        let mut last_err = String::new();
        for attempt in 0..2 {
            let (send, recv, conn) = {
                let slot = self.node.read().await;
                let node = slot
                    .as_ref()
                    .ok_or_else(|| "Mesh 尚未连接，无法打开远端屏幕流".to_owned())?;
                match node.open_control_stream_with_conn(peer).await {
                    Ok(triple) => triple,
                    Err(err) => {
                        last_err = format!("连接远端控制流失败：{err}");
                        if attempt == 0 {
                            continue;
                        }
                        return Err(last_err);
                    }
                }
            };
            match tokio::time::timeout(
                Duration::from_secs(12),
                astmora_control::open_remote_control_stream(send, recv, &start),
            )
            .await
            {
                Ok(Ok(stream)) => return Ok((stream, conn)),
                Ok(Err(err)) => {
                    last_err = format!("初始化远端屏幕流失败：{err}");
                    if attempt == 0 {
                        continue;
                    }
                    return Err(last_err);
                }
                Err(_) => return Err("初始化远端屏幕流超时".to_owned()),
            }
        }
        Err(last_err)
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
                    && (matches!(n.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
                        || n.scopes.iter().any(|s| s == SCOPE_WORKBENCH))
            })
            .cloned()
            .collect()
    }

    /// Same-account / same-mesh-group machines and external peers granted only (or also) `compute`.
    pub fn cached_compute_share_nodes(&self) -> Vec<NodeSummary> {
        let Ok(cache) = self.peer_cache.read() else {
            return Vec::new();
        };
        cache
            .nodes
            .iter()
            .filter(|n| {
                n.node_id != cache.self_node_id
                    && !is_non_workbench_peer(n)
                    && (matches!(n.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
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
                    // Keep exit / subnet routing in sync with the refreshed node list (health
                    // flips, newly advertised subnets, nodes going offline) without another Hub
                    // round-trip.
                    let _ = manager.reconcile_network_with_nodes(&nodes).await;
                    let self_id = manager.self_node_id_cached();
                    for node in nodes {
                        let allowed = node.node_id != self_id
                            && node.online
                            && (matches!(
                                node.relation,
                                PeerRelation::SelfAccount | PeerRelation::MeshGroup
                            ) || node.scopes.iter().any(|s| s == SCOPE_WORKBENCH));
                        if !allowed {
                            continue;
                        }
                        let _ = manager.fetch_remote_info(&node.node_id).await;
                    }
                }
            }
        })
    }

    // ========================================================================
    // Multi-Group Device Mesh Management (Hub-managed + Local Unseal)
    // ========================================================================

    async fn local_secret_key(&self) -> astmora_mesh::SecretKey {
        self.inner.lock().await.identity.secret_key.clone()
    }

    fn unseal_mesh_group_invites_with_key(
        secret_key: &astmora_mesh::SecretKey,
        group: &mut MeshGroupView,
    ) {
        let aad = format!("mesh_group_invite:{}", group.id);
        if let Some(ref mut inv) = group.active_invite {
            if inv.code.is_none() {
                if let Some(ref sealed) = inv.code_sealed {
                    if let Ok(plain) = unseal_for_node(secret_key, aad.as_bytes(), sealed) {
                        if let Ok(code_str) = String::from_utf8(plain) {
                            inv.code = Some(code_str);
                        }
                    }
                }
            }
        }
    }

    fn unseal_control_invite_with_key(
        secret_key: &astmora_mesh::SecretKey,
        inv: &mut ControlInviteView,
    ) {
        if inv.code.is_none() {
            if let Some(ref sealed) = inv.code_sealed {
                let aad = format!("control_invite:{}", inv.kind.as_str());
                if let Ok(plain) = unseal_for_node(secret_key, aad.as_bytes(), sealed) {
                    if let Ok(code_str) = String::from_utf8(plain) {
                        inv.code = Some(code_str);
                    }
                }
            }
        }
    }

    async fn refresh_mesh_auth_and_nodes(&self) {
        let _ = self.sync_authorizations().await;
        let _ = self.list_nodes().await;
    }

    pub async fn set_device_mesh_ip(
        &self,
        node_id: &str,
        mesh_ip: &str,
        swap: bool,
    ) -> Result<astmora_mesh::proto::SetDeviceMeshIpResponse, String> {
        let hub = self.active_hub_client().await?;
        let resp = hub
            .set_device_mesh_ip(node_id, mesh_ip, swap)
            .await
            .map_err(|e| format!("修改设备 Mesh IP 失败：{e}"))?;
        let _ = self.list_nodes().await;
        Ok(resp)
    }

    pub async fn compact_mesh_ips(
        &self,
    ) -> Result<astmora_mesh::proto::CompactMeshIpsResponse, String> {
        let hub = self.active_hub_client().await?;
        let resp = hub
            .compact_mesh_ips()
            .await
            .map_err(|e| format!("连号整理 Mesh IP 失败：{e}"))?;
        let _ = self.list_nodes().await;
        Ok(resp)
    }

    pub async fn list_mesh_groups(&self) -> Result<Vec<MeshGroupView>, String> {
        let hub = self.active_hub_client().await?;
        let mut resp = hub
            .list_mesh_groups()
            .await
            .map_err(|e| format!("查询 Mesh 分组列表失败：{e}"))?;
        let sk = self.local_secret_key().await;
        let self_node_id = self.node_id().await;
        let mut peer_ips: HashMap<EndpointId, Ipv4Addr> = HashMap::new();
        let mut found_self_ip: Option<String> = None;
        for g in &mut resp.groups {
            Self::unseal_mesh_group_invites_with_key(&sk, g);
            for m in &g.members {
                if m.node_id == self_node_id {
                    if found_self_ip.is_none() {
                        found_self_ip = m.mesh_ip.clone();
                    }
                } else if let (Ok(ep), Some(Ok(ip))) = (
                    m.node_id.parse::<EndpointId>(),
                    m.mesh_ip.as_deref().map(str::parse::<Ipv4Addr>),
                ) {
                    peer_ips.insert(ep, ip);
                }
            }
        }
        if let Some(ip) = found_self_ip {
            let mut guard = self.inner.lock().await;
            if guard.mesh_ip.as_deref() != Some(ip.as_str()) {
                guard.mesh_ip = Some(ip);
            }
        }
        if let Some(handle) = self.tun.lock().await.as_ref() {
            if !peer_ips.is_empty() {
                let entries: Vec<(EndpointId, Ipv4Addr)> = peer_ips.into_iter().collect();
                handle.update_peers(&entries).await;
            }
        }
        Ok(resp.groups)
    }

    pub async fn create_mesh_group(
        &self,
        req: CreateMeshGroupRequest,
    ) -> Result<MeshGroupView, String> {
        let hub = self.active_hub_client().await?;
        let mut group = hub
            .create_mesh_group(&req)
            .await
            .map_err(|e| format!("创建 Mesh 分组失败：{e}"))?;
        let sk = self.local_secret_key().await;
        Self::unseal_mesh_group_invites_with_key(&sk, &mut group);
        self.refresh_mesh_auth_and_nodes().await;
        Ok(group)
    }

    pub async fn get_mesh_group(&self, group_id: &str) -> Result<MeshGroupView, String> {
        let hub = self.active_hub_client().await?;
        let mut group = hub
            .get_mesh_group(group_id)
            .await
            .map_err(|e| format!("获取 Mesh 分组详情失败：{e}"))?;
        let sk = self.local_secret_key().await;
        Self::unseal_mesh_group_invites_with_key(&sk, &mut group);
        Ok(group)
    }

    pub async fn update_mesh_group(
        &self,
        group_id: &str,
        req: UpdateMeshGroupRequest,
    ) -> Result<MeshGroupView, String> {
        let hub = self.active_hub_client().await?;
        let mut group = hub
            .update_mesh_group(group_id, &req)
            .await
            .map_err(|e| format!("更新 Mesh 分组失败：{e}"))?;
        let sk = self.local_secret_key().await;
        Self::unseal_mesh_group_invites_with_key(&sk, &mut group);
        Ok(group)
    }

    pub async fn delete_mesh_group(&self, group_id: &str) -> Result<(), String> {
        let hub = self.active_hub_client().await?;
        hub.delete_mesh_group(group_id)
            .await
            .map_err(|e| format!("解散 Mesh 分组失败：{e}"))?;
        self.refresh_mesh_auth_and_nodes().await;
        Ok(())
    }

    pub async fn create_mesh_group_invite(
        &self,
        group_id: &str,
        req: CreateMeshGroupInviteRequest,
    ) -> Result<MeshGroupInviteView, String> {
        let hub = self.active_hub_client().await?;
        let mut inv = hub
            .create_mesh_group_invite(group_id, &req)
            .await
            .map_err(|e| format!("生成 Mesh 分组邀请码失败：{e}"))?;
        if inv.code.is_none() {
            if let Some(ref sealed) = inv.code_sealed {
                let sk = self.local_secret_key().await;
                let aad = format!("mesh_group_invite:{group_id}");
                if let Ok(plain) = unseal_for_node(&sk, aad.as_bytes(), sealed) {
                    if let Ok(code_str) = String::from_utf8(plain) {
                        inv.code = Some(code_str);
                    }
                }
            }
        }
        Ok(inv)
    }

    pub async fn revoke_mesh_group_invite(
        &self,
        group_id: &str,
        invite_id: &str,
    ) -> Result<(), String> {
        let hub = self.active_hub_client().await?;
        hub.revoke_mesh_group_invite(group_id, invite_id)
            .await
            .map_err(|e| format!("撤销分组邀请码失败：{e}"))
    }

    pub async fn join_mesh_group(&self, code_or_uri: &str) -> Result<MeshGroupView, String> {
        let (code, hub_opt) = parse_mesh_group_join_input(code_or_uri)?;
        if let Some(hub_url) = hub_opt {
            if self.active_hub_client().await.is_err() {
                self.connect_anonymous(Some(hub_url), None, None).await?;
            }
        }
        let hub = self.active_hub_client().await?;
        let mut group = hub
            .join_mesh_group(&code)
            .await
            .map_err(|e| format!("加入 Mesh 分组失败：{e}"))?;
        let sk = self.local_secret_key().await;
        Self::unseal_mesh_group_invites_with_key(&sk, &mut group);
        self.refresh_mesh_auth_and_nodes().await;
        Ok(group)
    }

    pub async fn active_hub_url(&self) -> String {
        let status = self.status_view().await;
        status.hub_url
    }

    pub async fn update_mesh_group_member(
        &self,
        group_id: &str,
        node_id: &str,
        role: MeshGroupRole,
    ) -> Result<MeshGroupMemberView, String> {
        let hub = self.active_hub_client().await?;
        hub.update_mesh_group_member(group_id, node_id, role)
            .await
            .map_err(|e| format!("更新分组成员角色失败：{e}"))
    }

    pub async fn remove_mesh_group_member(
        &self,
        group_id: &str,
        node_id: &str,
    ) -> Result<(), String> {
        let hub = self.active_hub_client().await?;
        hub.remove_mesh_group_member(group_id, node_id)
            .await
            .map_err(|e| format!("移除分组成员失败：{e}"))?;
        self.refresh_mesh_auth_and_nodes().await;
        Ok(())
    }

    // ========================================================================
    // Standalone Remote Control (Dual Invite Codes + Zero Mesh Discovery)
    // ========================================================================

    pub fn subscribe_control_events(&self) -> broadcast::Receiver<Value> {
        self.standalone_control.subscribe_events()
    }

    pub async fn get_control_invites(&self) -> Result<ControlInvitesResponse, String> {
        let hub = self.active_hub_client().await?;
        let mut resp = hub
            .get_control_invites()
            .await
            .map_err(|e| format!("获取远控邀请码失败：{e}"))?;
        let sk = self.local_secret_key().await;
        if let Some(ref mut ot) = resp.one_time {
            Self::unseal_control_invite_with_key(&sk, ot);
        }
        if let Some(ref mut perm) = resp.permanent {
            Self::unseal_control_invite_with_key(&sk, perm);
            let kicked = self
                .standalone_control
                .sync_permanent_policy(perm.version, perm.enabled);
            self.disconnect_ticket_peers(&kicked).await;
        }
        Ok(resp)
    }

    pub async fn refresh_control_invite(
        &self,
        kind: ControlInviteKind,
    ) -> Result<ControlInviteView, String> {
        let hub = self.active_hub_client().await?;
        let mut inv = hub
            .refresh_control_invite(kind)
            .await
            .map_err(|e| format!("刷新远控邀请码失败：{e}"))?;
        let sk = self.local_secret_key().await;
        Self::unseal_control_invite_with_key(&sk, &mut inv);
        if inv.kind == ControlInviteKind::Permanent {
            let kicked = self
                .standalone_control
                .sync_permanent_policy(inv.version, inv.enabled);
            self.disconnect_ticket_peers(&kicked).await;
        }
        self.standalone_control.emit_event(json!({
            "type": "control_invite_rotated",
            "kind": inv.kind.as_str(),
            "version": inv.version,
            "reason": "manual_refresh",
            "invite": inv,
        }));
        Ok(inv)
    }

    pub async fn set_control_invite_enabled(
        &self,
        kind: ControlInviteKind,
        enabled: bool,
    ) -> Result<ControlInviteView, String> {
        let hub = self.active_hub_client().await?;
        let mut inv = hub
            .set_control_invite_enabled(kind, enabled)
            .await
            .map_err(|e| format!("更新远控邀请码状态失败：{e}"))?;
        let sk = self.local_secret_key().await;
        Self::unseal_control_invite_with_key(&sk, &mut inv);
        if inv.kind == ControlInviteKind::Permanent {
            let kicked = self
                .standalone_control
                .sync_permanent_policy(inv.version, inv.enabled);
            self.disconnect_ticket_peers(&kicked).await;
        }
        Ok(inv)
    }

    /// Redeems a standalone remote control invite code (`RC1-...` or `RCP-...`) and registers
    /// an ephemeral in-memory control session (NEVER persisted into Mesh nodes or savedHosts).
    pub async fn connect_control_by_code(
        &self,
        code: &str,
    ) -> Result<OutboundControlSessionView, String> {
        let hub = self.active_hub_client().await?;
        let redeemed = hub
            .redeem_control_invite(code)
            .await
            .map_err(|e| format!("连接远控邀请码失败：{e}"))?;
        let session = OutboundControlSession {
            session_id: redeemed.session_id,
            host_node_id: redeemed.host_node_id,
            host_name: redeemed.host_name,
            host_os: redeemed.host_os,
            host_arch: redeemed.host_arch,
            host_addr: redeemed.host_addr,
            invite_kind: redeemed.invite_kind,
            ticket: redeemed.ticket,
            created_at: chrono::Utc::now().to_rfc3339(),
        };
        Ok(self.standalone_control.register_outbound(session))
    }

    pub fn get_outbound_control_session_view(
        &self,
        session_id: &str,
    ) -> Option<OutboundControlSessionView> {
        self.standalone_control
            .get_outbound(session_id)
            .map(|s| s.to_view())
    }

    pub async fn list_control_sessions(
        &self,
    ) -> Result<(Vec<InboundControlSessionView>, Vec<OutboundControlSessionView>, Vec<ControlSessionView>), String>
    {
        let inbound = self.standalone_control.list_inbound();
        let outbound = self.standalone_control.list_outbound();
        let hub_sessions = match self.active_hub_client().await {
            Ok(hub) => hub
                .list_control_sessions()
                .await
                .map(|r| r.sessions)
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        Ok((inbound, outbound, hub_sessions))
    }

    pub async fn close_control_session(&self, session_id: &str) -> Result<(), String> {
        let clean = session_id.trim();
        if let Ok(hub) = self.active_hub_client().await {
            let _ = hub.revoke_control_session(clean).await;
        }
        if let Some(peer) = self.standalone_control.revoke_session(clean, "closed") {
            self.disconnect_ticket_peers(&[peer]).await;
        }
        Ok(())
    }

    async fn disconnect_ticket_peers(&self, node_ids: &[String]) {
        if node_ids.is_empty() {
            return;
        }
        let slot = self.node.read().await;
        let Some(node) = slot.as_ref() else {
            return;
        };
        for raw in node_ids {
            if let Ok(peer) = raw.trim().parse::<EndpointId>() {
                node.disconnect_ticket_peer(peer);
            }
        }
    }

    /// Invokes a single `astmora-control` RPC over a standalone invite-code session.
    pub async fn invoke_control_rpc_by_session(
        &self,
        session_id: &str,
        req: astmora_control::ControlRpcRequest,
        timeout: Duration,
    ) -> Result<astmora_control::ControlRpcResponse, String> {
        let session = self
            .standalone_control
            .get_outbound(session_id)
            .ok_or_else(|| "远控会话不存在或已断开，请重新输入邀请码".to_owned())?;
        let auth_bytes = serde_json::to_vec(&session.ticket)
            .map_err(|e| format!("序列化远控票据失败：{e}"))?;

        let (send, recv) = {
            let slot = self.node.read().await;
            let node = slot
                .as_ref()
                .ok_or_else(|| "Mesh 尚未连接，无法连接远控主机".to_owned())?;
            node.open_control_stream_direct(&session.host_addr)
                .await
                .map_err(|e| format!("直连远控主机失败：{e}"))?
        };
        match tokio::time::timeout(
            timeout,
            astmora_control::invoke_control_rpc_with_auth(send, recv, &auth_bytes, &req),
        )
        .await
        {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(err)) => Err(format!("远控指令执行失败：{err}")),
            Err(_) => Err("远控指令执行超时".to_owned()),
        }
    }

    /// Opens a full-duplex live H.264/JPEG screen stream over a standalone invite-code session
    /// using the direct `host_addr` returned at redeem time (bypassing Mesh discovery).
    pub async fn open_control_stream_by_session(
        &self,
        session_id: &str,
        start: astmora_control::ControlStreamStart,
    ) -> Result<astmora_control::RemoteControlStream<SendStream, RecvStream>, String> {
        let (stream, _) = self
            .open_control_stream_by_session_with_conn(session_id, start)
            .await?;
        Ok(stream)
    }

    /// Opens a standalone invite-code control stream and also returns its QUIC `Connection`.
    pub async fn open_control_stream_by_session_with_conn(
        &self,
        session_id: &str,
        start: astmora_control::ControlStreamStart,
    ) -> Result<
        (
            astmora_control::RemoteControlStream<SendStream, RecvStream>,
            Connection,
        ),
        String,
    > {
        let session = self
            .standalone_control
            .get_outbound(session_id)
            .ok_or_else(|| "远控会话不存在或已断开，请重新输入邀请码".to_owned())?;
        let auth_bytes = serde_json::to_vec(&session.ticket)
            .map_err(|e| format!("序列化远控票据失败：{e}"))?;

        let (send, recv, conn) = {
            let slot = self.node.read().await;
            let node = slot
                .as_ref()
                .ok_or_else(|| "Mesh 尚未连接，无法打开远控画面".to_owned())?;
            node.open_control_stream_direct_with_conn(&session.host_addr)
                .await
                .map_err(|e| format!("连接远控主机画面流失败：{e}"))?
        };
        match tokio::time::timeout(
            Duration::from_secs(12),
            astmora_control::open_remote_control_stream_with_auth(send, recv, &auth_bytes, &start),
        )
        .await
        {
            Ok(Ok(stream)) => Ok((stream, conn)),
            Ok(Err(err)) => Err(format!("初始化远控画面流失败：{err}")),
            Err(_) => Err("初始化远控画面流超时".to_owned()),
        }
    }

    /// Handles Hub Bell WebSocket push events (`WS /api/v1/events`) for Mesh groups and
    /// standalone remote control (one-time invite auto-rotation, permanent invite revocation,
    /// and real-time session disconnects).
    pub async fn handle_hub_bell_event(&self, ev: HubBellEvent) {
        match ev {
            HubBellEvent::DeviceRevoked { .. } => {
                let _ = self.sync_authorizations().await;
            }
            HubBellEvent::MeshGroupChanged { group_id, reason } => {
                self.refresh_mesh_auth_and_nodes().await;
                {
                    let slot = self.node.read().await;
                    if let Some(node) = slot.as_ref() {
                        let _ = node.sync_relays().await;
                    }
                }
                self.standalone_control.emit_event(json!({
                    "type": "mesh_group_changed",
                    "group_id": group_id,
                    "reason": reason,
                }));
            }
            HubBellEvent::RelaysChanged { .. } => {
                let slot = self.node.read().await;
                if let Some(node) = slot.as_ref() {
                    let _ = node.sync_relays().await;
                }
            }
            HubBellEvent::ControlInviteRotated {
                kind,
                version,
                reason,
            } => {
                if kind == ControlInviteKind::Permanent {
                    let kicked = self.standalone_control.sync_permanent_policy(version, true);
                    self.disconnect_ticket_peers(&kicked).await;
                }
                let invites = self.get_control_invites().await.ok();
                self.standalone_control.emit_event(json!({
                    "type": "control_invite_rotated",
                    "kind": kind.as_str(),
                    "version": version,
                    "reason": reason,
                    "invites": invites,
                }));
            }
            HubBellEvent::ControlSessionRevoked { session_id, reason } => {
                if let Some(peer) = self.standalone_control.revoke_session(&session_id, &reason) {
                    self.disconnect_ticket_peers(&[peer]).await;
                }
            }
            _ => {}
        }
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

    /// Pings one node with a hard timeout for background Exit Node health probing.
    async fn probe_exit_node_rtt(&self, node_id: &str) -> Result<(u64, String), String> {
        let peer_id: EndpointId = node_id
            .trim()
            .parse()
            .map_err(|e| format!("无效的节点 ID：{e}"))?;
        let slot = self.node.read().await;
        let node = slot
            .as_ref()
            .ok_or_else(|| "Mesh 尚未连接，请先登录 Astmora Hub".to_owned())?;
        match tokio::time::timeout(
            Duration::from_secs(EXIT_PROBE_TIMEOUT_SECS),
            node.ping(peer_id),
        )
        .await
        {
            Ok(Ok(report)) => {
                let path = match report.path_kind {
                    astmora_mesh::PathKind::Direct(ref addr) => format!("direct:{addr}"),
                    astmora_mesh::PathKind::Relay(ref addr) => format!("relay:{addr}"),
                    astmora_mesh::PathKind::Unknown => "unknown".to_owned(),
                };
                Ok((report.rtt_ms, path))
            }
            Ok(Err(err)) => Err(format!("Mesh Ping 失败：{err}")),
            Err(_) => Err(format!("Mesh Ping 超时（{EXIT_PROBE_TIMEOUT_SECS}s）")),
        }
    }

    /// Runs one health-probe cycle over the pinned + currently effective Exit Nodes and
    /// reconciles routing when the health state flips (degrade / recover).
    async fn probe_exit_health_once(&self) {
        if self.node.read().await.is_none() {
            return;
        }
        let targets = self.network.exit_probe_targets();
        if targets.is_empty() {
            return;
        }
        // Keep peer authorizations fresh so a probe failure reflects link health, not stale grants.
        {
            let slot = self.node.read().await;
            if let Some(node) = slot.as_ref() {
                let _ = node.sync_authorizations().await;
            }
        }
        let mut reconcile_needed = false;
        for node_id in targets {
            let name = self.network.candidate_name(&node_id);
            let outcome = match self.probe_exit_node_rtt(&node_id).await {
                Ok((rtt_ms, path)) => ExitProbeOutcome {
                    ok: true,
                    rtt_ms: Some(rtt_ms),
                    path: Some(path),
                    error: None,
                },
                Err(err) => ExitProbeOutcome {
                    ok: false,
                    rtt_ms: None,
                    path: None,
                    error: Some(err),
                },
            };
            let decision = self.network.record_exit_probe(&node_id, &name, outcome);
            reconcile_needed |= decision.reconcile_needed;
        }
        if reconcile_needed {
            let nodes = self.load_fresh_or_cached_nodes().await;
            let _ = self.reconcile_network_with_nodes(&nodes).await;
        }
    }

    /// Background task that probes the pinned / effective Exit Node so unhealthy exits are
    /// detected and failed over even when the node stays "online" from Hub's point of view.
    pub fn spawn_exit_health_probe(&self) -> tokio::task::JoinHandle<()> {
        let manager = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(15)).await;
            let mut ticker = tokio::time::interval(Duration::from_secs(EXIT_PROBE_INTERVAL_SECS));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                manager.probe_exit_health_once().await;
            }
        })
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
            let mut guard = self.inner.lock().await;
            if let Some(existing) = guard.tunnels.get(&clean_id) {
                if existing.tunnel.is_alive() {
                    return Ok(MeshTunnelResponse {
                        node_id: clean_id,
                        local_url: existing.local_url.clone(),
                        ws_url: existing.ws_url.clone(),
                    });
                }
            }
            if let Some(dead) = guard.tunnels.remove(&clean_id) {
                tokio::spawn(async move {
                    dead.tunnel.shutdown().await;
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
        self.stop_tun_internal().await;
        let tunnels = {
            let mut guard = self.inner.lock().await;
            let tunnels: Vec<OpenTunnelEntry> = guard.tunnels.drain().map(|(_, v)| v).collect();
            guard.status = "disabled".to_owned();
            tunnels
        };
        let node = self.node.write().await.take();
        self.network.shutdown_all().await;
        for entry in tunnels {
            let _ = tokio::time::timeout(Duration::from_secs(3), entry.tunnel.shutdown()).await;
        }
        if let Some(node) = node {
            match Arc::try_unwrap(node) {
                Ok(owned) => {
                    // iroh endpoint close drains live QUIC connections for up to 60s; run it in
                    // the background so HTTP drain / restart timing never blocks on it.
                    tokio::spawn(async move {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(5),
                            owned.shutdown(),
                        )
                        .await;
                    });
                }
                Err(shared) => shared.raw_endpoint().close().await,
            }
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
        self.stop_tun_internal().await;
        self.standalone_control
            .set_hub_signing_key(node.hub_signing_key());
        node.set_workbench_handler(Some(in_process_axum_handler(self.router_slot.clone())));
        node.set_control_handler(Some(native_control_handler(
            Arc::clone(&self.control_consent),
            Arc::clone(&self.peer_cache),
            Arc::clone(&self.standalone_control),
        )));
        node.set_forward_handler(Some(self.network.forward_handler()));
        node.set_group_voice_handler(
            self.group_voice_handler
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        );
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
        if let Some(old) = self.node.write().await.replace(Arc::new(node)) {
            match Arc::try_unwrap(old) {
                Ok(owned) => owned.shutdown().await,
                Err(shared) => shared.raw_endpoint().close().await,
            }
        }
    }

    fn forward_dial_fn(&self) -> astmora_mesh::ForwardDialFn {
        let node_slot = Arc::clone(&self.node);
        Arc::new(move |peer: EndpointId| {
            let node_slot = Arc::clone(&node_slot);
            Box::pin(async move {
                let guard = node_slot.read().await;
                let node = guard
                    .as_ref()
                    .ok_or_else(|| "Mesh 尚未就绪，无法建立跳板转发通道".to_owned())?;
                node.open_forward_stream(peer)
                    .await
                    .map_err(|e| format!("打开跳板 QUIC 通道失败：{e}"))
            })
        })
    }

    async fn reconcile_network_with_nodes(&self, nodes: &[NodeSummary]) -> MeshNetworkStatusView {
        let self_node_id = self.node_id().await;
        let mesh_ready = self.node.read().await.is_some();
        let dial = if mesh_ready {
            Some(self.forward_dial_fn())
        } else {
            None
        };
        let (exit_changed, effective_ep) = self
            .network
            .reconcile(mesh_ready, dial, &self_node_id, nodes)
            .await;
        // Re-apply the Linux Netlink policy rules when this reconcile changed a routing-relevant
        // option (remote advertised subnets, local bypass CIDRs, underlay IPs, iroh UDP ports).
        #[cfg(target_os = "linux")]
        self.refresh_exit_routing_rules().await;
        if exit_changed {
            // Flush Split-DNS cache whenever the effective exit node changes (e.g. boot
            // `None -> Some(exit)`, health failover, or recovery) so stale/poisoned answers
            // resolved before the switch do not linger for 5 minutes.
            if let Some(handle) = self.tun.lock().await.as_ref() {
                handle.clear_dns_cache();
            }
            if let (Some(node), Some(ep)) = (self.node.read().await.clone(), effective_ep) {
                tokio::spawn(async move {
                    let _ = node.warm_forward_connection(ep).await;
                });
            }
        }
        let tun_exit_active = self
            .tun
            .lock()
            .await
            .as_ref()
            .is_some_and(ActiveTunHandle::is_exit_active);
        let tun_exit_error = if tun_exit_active {
            None
        } else if self.network.tun_exit_enabled() {
            // Transparent exit is still wanted but not running: always surface the reason, even when
            // the host probe says "unsupported" (e.g. `CAP_NET_ADMIN` lost after an upgrade).
            self.inner.lock().await.tun_exit_last_error.clone()
        } else {
            None
        };
        self.network
            .status_view(mesh_ready, &self_node_id, nodes, tun_exit_active, tun_exit_error)
            .await
    }

    async fn load_fresh_or_cached_nodes(&self) -> Vec<NodeSummary> {
        if let Ok(fresh) = self.list_nodes().await {
            return fresh;
        }
        self.peer_cache
            .read()
            .map(|c| c.nodes.clone())
            .unwrap_or_default()
    }

    pub async fn network_status(&self) -> MeshNetworkStatusView {
        let nodes = self.load_fresh_or_cached_nodes().await;
        self.reconcile_network_with_nodes(&nodes).await
    }

    pub async fn update_exit_network(
        &self,
        patch: ExitNetworkPatch,
    ) -> Result<MeshNetworkStatusView, String> {
        let caps = self.network.host_capabilities().clone();
        if patch.tun_exit_enabled == Some(true) && !caps.tun_exit_supported {
            return Err(caps
                .tun_exit_unavailable_reason
                .unwrap_or_else(|| "当前环境不支持 Root 透明出口".to_owned()));
        }
        // An explicit user toggle always clears any boot-time suppression.
        if patch.tun_exit_enabled.is_some() {
            self.exit_suppressed.store(false, Ordering::Relaxed);
        }
        if patch.system_proxy_enabled == Some(true) && !caps.system_proxy_supported {
            return Err(caps
                .system_proxy_unavailable_reason
                .unwrap_or_else(|| "当前环境不支持桌面系统代理".to_owned()));
        }
        if patch.system_proxy_enabled == Some(true) && self.node.read().await.is_none() {
            return Err("Mesh 尚未连接，请先连接 Astmora Hub 后再开启桌面系统代理".to_owned());
        }

        let self_node_id = self.node_id().await;
        if let Some(Some(ref raw_id)) = patch.exit_node_id {
            let clean = raw_id.trim();
            if !clean.is_empty() {
                let nodes = self.load_fresh_or_cached_nodes().await;
                // Hub ids are lowercase hex; reject against the canonical form so an uppercase pin
                // cannot slip past the guard and then silently never match during reconcile.
                crate::mesh_network::reject_non_exit_pin(&nodes, &clean.to_ascii_lowercase())?;
            }
        }
        let prev_tun_exit = self.network.tun_exit_enabled();
        let prev_sys_proxy = self.network.system_proxy_enabled();
        let caps_changed = self.network.update_exit_config(patch, &self_node_id)?;
        let next_tun_exit = self.network.tun_exit_enabled();
        let next_sys_proxy = self.network.system_proxy_enabled();
        if prev_sys_proxy && !next_sys_proxy {
            self.network.mark_system_proxy_force_clear();
        }
        if caps_changed {
            let mut caps = {
                let mut guard = self.inner.lock().await;
                self.network.apply_capabilities(&mut guard.capabilities);
                guard.capabilities.clone()
            };
            caps.extra.insert("control_v1".to_owned(), json!(true));
            let slot = self.node.read().await;
            if let Some(node) = slot.as_ref() {
                node.set_capabilities(caps);
                if let Err(err) = node.publish_now().await {
                    tracing::warn!(%err, "failed to republish exit capabilities to Hub");
                }
            }
        }
        let nodes = self.load_fresh_or_cached_nodes().await;
        // Reconcile exit_router first so the L3 exit stack immediately sees the updated exit node & bypass rules.
        let _ = self.reconcile_network_with_nodes(&nodes).await;

        if next_tun_exit != prev_tun_exit {
            if next_tun_exit {
                let prev_tun_persisted = {
                    let mut guard = self.inner.lock().await;
                    let prev = guard.persisted.tun_enabled;
                    guard.persisted.tun_enabled = true;
                    guard.tun_exit_last_error = None;
                    self.save_persisted(&guard.persisted);
                    prev
                };
                if let Err(err) = self.start_tun_internal().await {
                    // Revert tun_exit_enabled on failure and restore plain Mesh TUN if it was previously running.
                    self.network.set_tun_exit_enabled_persisted(false);
                    {
                        let mut guard = self.inner.lock().await;
                        guard.persisted.tun_enabled = prev_tun_persisted;
                        guard.tun_exit_last_error = Some(err.clone());
                        self.save_persisted(&guard.persisted);
                    }
                    if prev_tun_persisted {
                        let _ = self.start_tun_internal().await;
                    }
                    return Err(err);
                }
            } else {
                // Turning OFF Root transparent exit: tear down exit stack + Netlink rules cleanly.
                self.inner.lock().await.tun_exit_last_error = None;
                let keep_mesh_tun = self.inner.lock().await.persisted.tun_enabled;
                if keep_mesh_tun && self.node.read().await.is_some() {
                    let _ = self.start_tun_internal().await;
                } else {
                    self.stop_tun_internal().await;
                }
            }
        } else if next_tun_exit {
            // Exit node or bypass rules changed while Root transparent exit is active: flush DNS cache immediately.
            if let Some(handle) = self.tun.lock().await.as_ref() {
                handle.clear_dns_cache();
            }
        }

        let view = self.reconcile_network_with_nodes(&nodes).await;
        if !prev_sys_proxy && next_sys_proxy && !view.system_proxy_active {
            self.network.set_system_proxy_enabled_persisted(false);
            let err = view
                .system_proxy_error
                .clone()
                .or_else(|| view.last_error.clone())
                .unwrap_or_else(|| "应用桌面系统代理失败".to_owned());
            return Err(err);
        }
        Ok(view)
    }

    pub async fn create_jump_rule(
        &self,
        req: CreateJumpRuleRequest,
    ) -> Result<MeshNetworkStatusView, String> {
        let self_node_id = self.node_id().await;
        let nodes = self.load_fresh_or_cached_nodes().await;
        let _ = self
            .network
            .create_jump_rule(req, &self_node_id, &nodes)?;
        Ok(self.reconcile_network_with_nodes(&nodes).await)
    }

    pub async fn update_jump_rule(
        &self,
        id: &str,
        req: UpdateJumpRuleRequest,
    ) -> Result<MeshNetworkStatusView, String> {
        let self_node_id = self.node_id().await;
        let nodes = self.load_fresh_or_cached_nodes().await;
        let _ = self
            .network
            .update_jump_rule(id, req, &self_node_id, &nodes)?;
        Ok(self.reconcile_network_with_nodes(&nodes).await)
    }

    pub async fn delete_jump_rule(&self, id: &str) -> Result<MeshNetworkStatusView, String> {
        if !self.network.delete_jump_rule(id) {
            return Err("未找到指定的跳板规则".to_owned());
        }
        let nodes = self.load_fresh_or_cached_nodes().await;
        Ok(self.reconcile_network_with_nodes(&nodes).await)
    }

    pub async fn probe_network_target(
        &self,
        jump_node_id: &str,
        host: &str,
        port: u16,
        purpose: astmora_mesh::ForwardPurpose,
    ) -> Result<Value, String> {
        let peer: EndpointId = jump_node_id
            .trim()
            .parse()
            .map_err(|_| format!("无效的节点 ID：{jump_node_id}"))?;
        let slot = self.node.read().await;
        let node = slot
            .as_ref()
            .ok_or_else(|| "Mesh 尚未连接，请先等待组网就绪".to_owned())?;
        let (rtt_ms, resolved) =
            astmora_mesh::probe_forward_target(node, peer, host, port, purpose).await?;
        Ok(format_probe_summary(rtt_ms, resolved))
    }

    /// Opens (or reuses an existing) encrypted Mesh P2P TCP forward tunnel (`0.0.0.0:0 ->
    /// <remote_host>:<remote_port>`) on the target peer, returning the bound local port so native
    /// desktop clients (FreeRDP / mstsc / SSH) can connect directly with zero VPN or port mapping.
    pub async fn open_ephemeral_tcp_forward(
        &self,
        target_node_id: &str,
        remote_host: &str,
        remote_port: u16,
    ) -> Result<u16, String> {
        static EPHEMERAL_FWDS: std::sync::LazyLock<
            tokio::sync::Mutex<HashMap<String, astmora_mesh::TcpForwardProxy>>,
        > = std::sync::LazyLock::new(|| tokio::sync::Mutex::new(HashMap::new()));

        let clean_id = target_node_id.trim();
        let peer: EndpointId = clean_id
            .parse()
            .map_err(|_| format!("无效的节点 ID：{clean_id}"))?;
        let key = format!("{clean_id}:{remote_host}:{remote_port}");

        {
            let mut guard = EPHEMERAL_FWDS.lock().await;
            if let Some(existing) = guard.get(&key) {
                if existing.is_alive() {
                    return Ok(existing.local_addr().port());
                }
                guard.remove(&key);
            }
        }

        // Fast reachability probe so closed RDP (3389) fails immediately with a clear reason.
        {
            let slot = self.node.read().await;
            let node = slot
                .as_ref()
                .ok_or_else(|| "Mesh 尚未连接，请先等待组网就绪".to_owned())?;
            astmora_mesh::probe_forward_target(
                node,
                peer,
                remote_host,
                remote_port,
                astmora_mesh::ForwardPurpose::Jump,
            )
            .await
            .map_err(|e| {
                format!(
                    "目标主机端口 {remote_host}:{remote_port} 不可达（请确认已开启 Windows 远程桌面 RDP）：{e}"
                )
            })?;
        }

        let dial = self.forward_dial_fn();
        let proxy = astmora_mesh::TcpForwardProxy::start(
            dial,
            peer,
            "0.0.0.0:0",
            remote_host.to_owned(),
            remote_port,
        )
        .await?;
        let local_port = proxy.local_addr().port();
        let mut guard = EPHEMERAL_FWDS.lock().await;
        if let Some(existing) = guard.get(&key) {
            if existing.is_alive() {
                let existing_port = existing.local_addr().port();
                drop(guard);
                proxy.shutdown().await;
                return Ok(existing_port);
            }
        }
        if let Some(prev) = guard.insert(key, proxy) {
            drop(guard);
            prev.shutdown().await;
        }
        Ok(local_port)
    }

    /// Opens (or reuses an existing) loopback-only encrypted Mesh P2P TCP forward tunnel
    /// (`127.0.0.1:0 -> <remote_host>:<remote_port>`) routed through `target_node_id`'s network.
    /// Used by managed plugin runtimes (authorized by host token + `network_domains` allowlist)
    /// to reach private LAN / IP-whitelisted services via any trusted Astmora Mesh peer.
    pub async fn open_loopback_tcp_forward(
        &self,
        target_node_id: &str,
        remote_host: &str,
        remote_port: u16,
    ) -> Result<u16, String> {
        static LOOPBACK_FWDS: std::sync::LazyLock<
            tokio::sync::Mutex<HashMap<String, astmora_mesh::TcpForwardProxy>>,
        > = std::sync::LazyLock::new(|| tokio::sync::Mutex::new(HashMap::new()));

        let clean_id = target_node_id.trim();
        let peer: EndpointId = clean_id
            .parse()
            .map_err(|_| format!("无效的 Mesh 节点 ID：{clean_id}"))?;
        let key = format!("{clean_id}:{remote_host}:{remote_port}");

        {
            let mut guard = LOOPBACK_FWDS.lock().await;
            if let Some(existing) = guard.get(&key) {
                if existing.is_alive() {
                    return Ok(existing.local_addr().port());
                }
                guard.remove(&key);
            }
        }

        // Fast reachability probe through target Mesh peer before binding local port
        {
            let slot = self.node.read().await;
            let node = slot
                .as_ref()
                .ok_or_else(|| "Astmora Mesh 尚未连接，请先等待组网就绪".to_owned())?;
            astmora_mesh::probe_forward_target(
                node,
                peer,
                remote_host,
                remote_port,
                astmora_mesh::ForwardPurpose::Jump,
            )
            .await
            .map_err(|e| {
                format!(
                    "经由 Mesh 节点转发访问 {remote_host}:{remote_port} 失败（请确认目标节点在线且已允许跳板转发）：{e}"
                )
            })?;
        }

        let dial = self.forward_dial_fn();
        let proxy = astmora_mesh::TcpForwardProxy::start(
            dial,
            peer,
            "127.0.0.1:0",
            remote_host.to_owned(),
            remote_port,
        )
        .await?;
        let local_port = proxy.local_addr().port();
        let mut guard = LOOPBACK_FWDS.lock().await;
        if let Some(existing) = guard.get(&key) {
            if existing.is_alive() {
                let existing_port = existing.local_addr().port();
                drop(guard);
                proxy.shutdown().await;
                return Ok(existing_port);
            }
        }
        if let Some(prev) = guard.insert(key, proxy) {
            drop(guard);
            prev.shutdown().await;
        }
        Ok(local_port)
    }
}

fn describe_control_initial_frame(tag: u8, payload: &[u8]) -> (String, bool) {
    match tag {
        astmora_control::FRAME_STREAM_START => ("实时查看并控制本机屏幕".to_owned(), true),
        astmora_control::FRAME_RPC_REQ => {
            let action = serde_json::from_slice::<astmora_control::ControlRpcRequest>(payload)
                .map(|r| r.action)
                .unwrap_or_else(|_| "control.rpc".to_owned());
            let label = match action.as_str() {
                "screen.capture" => "截取本机屏幕画面".to_owned(),
                "input.action" => "发送键鼠或触控输入".to_owned(),
                "clipboard.get" => "读取本机剪贴板".to_owned(),
                "clipboard.set" => "写入本机剪贴板".to_owned(),
                "desktop.ui" | "ui.tree" | "ui.screen" => "读取本机界面元素结构".to_owned(),
                other => format!("执行远控指令（{other}）"),
            };
            (label, false)
        }
        _ => ("发起远程控制请求".to_owned(), false),
    }
}

async fn write_control_consent_denied(
    send: &mut SendStream,
    tag: u8,
    err: &ControlConsentError,
) {
    use tokio::io::AsyncWriteExt as _;
    let msg = err.message();
    if tag == astmora_control::FRAME_RPC_REQ {
        let resp = astmora_control::ControlRpcResponse::err(msg);
        if let Ok(bytes) = serde_json::to_vec(&resp) {
            let _ = astmora_control::write_control_frame(
                send,
                astmora_control::FRAME_RPC_RESP,
                &bytes,
            )
            .await;
        }
    } else {
        let ev = json!({
            "type": "error",
            "code": err.code(),
            "fatal": true,
            "message": msg,
        });
        if let Ok(bytes) = serde_json::to_vec(&ev) {
            let _ = astmora_control::write_control_frame(
                send,
                astmora_control::FRAME_STREAM_EVENT,
                &bytes,
            )
            .await;
        }
    }
    let _ = send.shutdown().await;
}

async fn write_control_ticket_error<W: tokio::io::AsyncWrite + Unpin>(
    send: &mut W,
    tag: u8,
    code: &str,
    message: &str,
) {
    use tokio::io::AsyncWriteExt as _;
    if tag == astmora_control::FRAME_RPC_REQ {
        let resp = astmora_control::ControlRpcResponse::err(message);
        if let Ok(bytes) = serde_json::to_vec(&resp) {
            let _ = astmora_control::write_control_frame(
                send,
                astmora_control::FRAME_RPC_RESP,
                &bytes,
            )
            .await;
        }
    } else {
        let ev = json!({
            "type": "error",
            "code": code,
            "fatal": true,
            "message": message,
        });
        if let Ok(bytes) = serde_json::to_vec(&ev) {
            let _ = astmora_control::write_control_frame(
                send,
                astmora_control::FRAME_STREAM_EVENT,
                &bytes,
            )
            .await;
        }
    }
    let _ = send.shutdown().await;
}

/// Builds a native `/astmora/control/1` stream handler backed directly by `astmora-control`
/// (hardware H.264 streaming, screen capture, mouse/keyboard injection, UIA, clipboard, human takeover).
///
/// Authorization policy:
/// 1. Initial frame == `FRAME_CONTROL_AUTH`: standalone invite-code ticket verification via
///    [`StandaloneControlRegistry`] (Hub Ed25519 signature + controller identity + version/revocation).
/// 2. Unauthorized ticket-pending peer without `FRAME_CONTROL_AUTH`: fail-closed 403 reject.
/// 3. Same account or same Device Mesh Group (`peer_auth.is_zero_auth_control()`): **zero-auth**,
///    immediate handoff.
/// 4. Cross-group / different account (`GroupPeer` / `PeerGrant`): **fail-closed** interactive
///    click-to-confirm authorization via [`ControlConsentManager`].
fn native_control_handler(
    consent: Arc<ControlConsentManager>,
    peer_cache: Arc<RwLock<MeshPeerCache>>,
    standalone: Arc<StandaloneControlRegistry>,
) -> ControlStreamHandler {
    Arc::new(move |peer_auth, mut send, mut recv| {
        let consent = Arc::clone(&consent);
        let peer_cache = Arc::clone(&peer_cache);
        let standalone = Arc::clone(&standalone);
        Box::pin(async move {
            let (tag, payload) = match astmora_control::read_control_frame(&mut recv).await {
                Ok(pair) => pair,
                Err(_) => return,
            };

            // Branch 1: Standalone invite-code ticket authentication (works for both strangers
            // and same-mesh peers who explicitly dialed via an invite code).
            if tag == astmora_control::FRAME_CONTROL_AUTH {
                match standalone.verify_and_enter_inbound(&peer_auth, &payload) {
                    Ok((_session_guard, mut cancel_rx)) => {
                        let next = match tokio::time::timeout(
                            Duration::from_secs(10),
                            astmora_control::read_control_frame(&mut recv),
                        )
                        .await
                        {
                            Ok(Ok(pair)) => pair,
                            _ => return,
                        };
                        let (next_tag, next_payload) = next;
                        tokio::select! {
                            biased;
                            _ = async {
                                while !*cancel_rx.borrow() {
                                    if cancel_rx.changed().await.is_err() {
                                        break;
                                    }
                                }
                            } => {}
                            _ = astmora_control::handle_control_stream_with_initial_frame(
                                send,
                                recv,
                                next_tag,
                                next_payload,
                            ) => {}
                        }
                        return;
                    }
                    Err((code, msg)) => {
                        // Peek the follow-up frame tag (if sent in the same flight) so RPC callers
                        // receive `FRAME_RPC_RESP` and screen viewers receive `FRAME_STREAM_EVENT`.
                        let follow_tag = tokio::time::timeout(
                            Duration::from_millis(500),
                            astmora_control::read_control_frame(&mut recv),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .map(|(t, _)| t)
                        .unwrap_or(astmora_control::FRAME_STREAM_START);
                        write_control_ticket_error(&mut send, follow_tag, code, &msg).await;
                        return;
                    }
                }
            }

            // Branch 2: Unauthorized peer connecting on ALPN_CONTROL without a valid control ticket.
            if peer_auth.is_control_ticket_pending {
                write_control_ticket_error(
                    &mut send,
                    tag,
                    "ticket_required",
                    "需要有效的远控邀请码票据才能建立远程控制连接",
                )
                .await;
                return;
            }

            // Branch 3: Same-account / same-Mesh-group devices get zero-authorization remote control.
            if peer_auth.is_zero_auth_control() {
                astmora_control::handle_control_stream_with_initial_frame(send, recv, tag, payload)
                    .await;
                return;
            }

            // Branch 4: Cross-group peer -> interactive click-to-confirm authorization.
            let (request_desc, is_stream) = describe_control_initial_frame(tag, &payload);
            let (peer_name, relation_label) = peer_cache
                .read()
                .ok()
                .and_then(|cache| {
                    cache
                        .nodes
                        .iter()
                        .find(|n| n.node_id == peer_auth.remote_node_id)
                        .map(|n| {
                            let rel = match n.relation {
                                PeerRelation::SelfAccount | PeerRelation::MeshGroup => "同组网设备",
                                PeerRelation::GroupPeer => "跨组协作成员",
                                PeerRelation::PeerGrant => "跨组授权设备",
                            };
                            (n.name.clone(), rel)
                        })
                })
                .unwrap_or_else(|| (String::new(), "外部组网设备"));

            let _lease_guard = match consent.check_or_request(
                &peer_auth,
                &peer_name,
                relation_label,
                &request_desc,
                is_stream,
            ) {
                ControlConsentCheck::Immediate(guard) => guard,
                ControlConsentCheck::Denied(err) => {
                    write_control_consent_denied(&mut send, tag, &err).await;
                    return;
                }
                ControlConsentCheck::Pending(waiter) => {
                    if is_stream {
                        let ev = json!({
                            "type": "approval_pending",
                            "approval_id": waiter.approval_id(),
                            "message": "已向对方发送跨组远程控制请求，等待对方点击确认授权…",
                        });
                        if let Ok(bytes) = serde_json::to_vec(&ev) {
                            if astmora_control::write_control_frame(
                                &mut send,
                                astmora_control::FRAME_STREAM_EVENT,
                                &bytes,
                            )
                            .await
                            .is_err()
                            {
                                return;
                            }
                        }
                    }

                    let decision = tokio::select! {
                        biased;
                        res = waiter.wait() => res,
                        _ = send.stopped() => {
                            // Caller closed the stream while waiting -> dropping `waiter`
                            // automatically cancels the host confirmation popup.
                            return;
                        }
                    };
                    match decision {
                        Ok(guard) => {
                            if is_stream {
                                let ev = json!({
                                    "type": "approval_granted",
                                    "message": "对方已确认远程控制授权，正在建立画面…",
                                });
                                if let Ok(bytes) = serde_json::to_vec(&ev) {
                                    let _ = astmora_control::write_control_frame(
                                        &mut send,
                                        astmora_control::FRAME_STREAM_EVENT,
                                        &bytes,
                                    )
                                    .await;
                                }
                            }
                            guard
                        }
                        Err(err) => {
                            write_control_consent_denied(&mut send, tag, &err).await;
                            return;
                        }
                    }
                }
            };

            astmora_control::handle_control_stream_with_initial_frame(send, recv, tag, payload)
                .await;
        })
    })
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
                is_same_mesh_group: peer_auth.is_same_mesh_group,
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

pub const MESH_GROUP_URI_SCHEME: &str = "astmora://mesh-group?";

/// Parse either a bare `MG-...` fixed invite code or a scanned QR deep-link
/// `astmora://mesh-group?code=MG-...&hub=http%3A%2F%2F...` into `(normalized_code, optional_hub_url)`.
pub fn parse_mesh_group_join_input(raw: &str) -> Result<(String, Option<String>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请输入分组邀请码或扫描分组二维码".to_owned());
    }
    let lowered = trimmed.to_ascii_lowercase();
    if lowered.starts_with(MESH_GROUP_URI_SCHEME) {
        let parsed = reqwest::Url::parse(trimmed)
            .map_err(|e| format!("无法解析分组二维码链接：{e}"))?;
        let mut code: Option<String> = None;
        let mut hub: Option<String> = None;
        for (k, v) in parsed.query_pairs() {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            match key.as_str() {
                "code" | "invite" => code = Some(val.to_ascii_uppercase()),
                "hub" | "hub_url" => hub = Some(val.trim_end_matches('/').to_owned()),
                _ => {}
            }
        }
        let clean_code = code.ok_or_else(|| "分组二维码中缺少邀请码参数".to_owned())?;
        return Ok((clean_code, hub));
    }
    Ok((trimmed.to_ascii_uppercase(), None))
}

/// Build an `astmora://mesh-group?code=...&hub=...` deep-link URI and crisp SVG QR code
/// for an account Mesh group's fixed invite code.
pub fn build_mesh_group_invite_qr(hub_url: &str, code: &str) -> Option<(String, String)> {
    let clean_code = code.trim().to_ascii_uppercase();
    if clean_code.is_empty() {
        return None;
    }
    let mut uri = reqwest::Url::parse("astmora://mesh-group").ok()?;
    {
        let mut pairs = uri.query_pairs_mut();
        pairs.append_pair("code", &clean_code);
        let clean_hub = hub_url.trim().trim_end_matches('/');
        if !clean_hub.is_empty() {
            pairs.append_pair("hub", clean_hub);
        }
    }
    let invite_uri = uri.to_string();
    let qr = QrCode::new(invite_uri.as_bytes()).ok()?;
    let qr_svg = qr
        .render::<svg::Color<'_>>()
        .min_dimensions(220, 220)
        .dark_color(svg::Color("#111827"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Some((invite_uri, qr_svg))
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
            mesh_ip: None,
            direct_addrs: Vec::new(),
            relay_url: None,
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
            mesh_group_ids: Vec::new(),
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
                tun_enabled: false,
                tun_name: None,
                last_mesh_ip: None,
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

    #[test]
    fn mesh_group_qr_uri_builds_and_roundtrips() {
        let (uri, svg) = build_mesh_group_invite_qr("http://144.225.124.184:16990/", "mg-ab12-cd34-ef56")
            .expect("build qr");
        assert!(uri.starts_with("astmora://mesh-group?"));
        assert!(svg.contains("<svg"));

        let (code, hub) = parse_mesh_group_join_input(&uri).expect("parse uri");
        assert_eq!(code, "MG-AB12-CD34-EF56");
        assert_eq!(hub.as_deref(), Some("http://144.225.124.184:16990"));

        let (bare_code, bare_hub) =
            parse_mesh_group_join_input("  mg-9999-aaaa-bbbb  ").expect("parse bare code");
        assert_eq!(bare_code, "MG-9999-AAAA-BBBB");
        assert_eq!(bare_hub, None);
    }
}
