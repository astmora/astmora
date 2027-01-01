mod control;
mod groups;
mod lifecycle;
mod network;
mod rpc;
#[cfg(test)]
mod tests;
mod tun;

use std::{
    collections::{HashMap, HashSet},
    convert::Infallible,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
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
        unseal_for_node, verify_control_ticket, AuthResponse, ControlInviteKind,
        ControlInviteView, ControlInvitesResponse, ControlSessionView,
        CreateMeshGroupInviteRequest, CreateMeshGroupRequest, CreatePairInviteRequest,
        DeviceCapabilitiesDto, EmailCodeLoginRequest, HubBellEvent, HubInfoResponse,
        MeshGroupInviteView, MeshGroupMemberView, MeshGroupRole, MeshGroupView, NodeAddrResponse,
        NodeSummary, OAuthPollRequest, OAuthStartRequest, OAuthStartResponse, PairInviteMode,
        PatchDeviceRequest, PeerGrantView, PeerRelation, RegisterAccountRequest,
        RegisterDeviceRequest, SendEmailCodeRequest, SendEmailCodeResponse, SignedControlTicket,
        UpdateMeshGroupRequest,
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
        MeshNetworkDiagnostics, MeshNetworkManager, MeshNetworkStatusView, UpdateJumpRuleRequest,
        EXIT_PROBE_INTERVAL_SECS, EXIT_PROBE_TIMEOUT_SECS,
    },
    runtime::{ApprovalDecision, ApprovalRequest, RiskLevel, Runtime, ToolExecutionOutput},
};


pub use control::{
    ControlConsentCheck, ControlConsentError, ControlConsentManager, ControlStreamLeaseGuard,
    InboundControlSessionView, InboundControlStreamGuard, OutboundControlSessionView,
    PendingControlApprovalWaiter, StandaloneControlRegistry, TrustedControlPeer,
};
pub use groups::{
    build_mesh_group_invite_qr, parse_mesh_group_join_input, MESH_GROUP_URI_SCHEME,
};

use control::native_control_handler;
#[cfg(test)]
use rpc::{close_control_stream, read_bounded_response_text, send_control_frame};
#[cfg(test)]
use tun::canonicalize_underlay_bypass_ips;
use tun::ActiveTunHandle;

pub const DEFAULT_HUB_URL: &str = astmora_mesh::DEFAULT_OFFICIAL_HUB_URL;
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

const HUB_URL_METADATA_HOSTS: &[&str] = &["metadata.google.internal", "metadata.goog"];

fn hub_ip_is_forbidden(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_unspecified()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            if v6.is_unspecified() || v6.is_unicast_link_local() || v6.is_multicast() {
                return true;
            }
            match v6.to_ipv4_mapped() {
                Some(mapped) => {
                    mapped.is_unspecified()
                        || mapped.is_link_local()
                        || mapped.is_multicast()
                        || mapped.is_broadcast()
                }
                None => false,
            }
        }
    }
}

/// Validates an untrusted Hub base URL (env override, pairing URI, or API request).
/// Keeps loopback / LAN hubs working (local `HubServer` integration tests, self-hosted hubs)
/// while rejecting wildcard, link-local, multicast/broadcast, and cloud-metadata targets plus
/// userinfo/query/whitespace noise.
pub fn validate_mesh_hub_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Hub 地址不能为空".to_owned());
    }
    if trimmed.chars().count() > 512 {
        return Err("Hub 地址过长（最多 512 个字符）".to_owned());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Hub 地址含空白或控制字符".to_owned());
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
    let host_lc = clean.trim_end_matches('.').to_ascii_lowercase();
    if HUB_URL_METADATA_HOSTS.contains(&host_lc.as_str()) {
        return Err(format!("Hub 地址指向受限元数据主机：{clean}"));
    }
    if let Ok(ip) = clean.parse::<IpAddr>() {
        if hub_ip_is_forbidden(&ip) {
            return Err(format!("Hub 地址指向受限地址：{clean}"));
        }
    }
    Ok(parsed)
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
/// mutual-Ed25519 QUIC tunnel (`MeshPeerContext` present) from a **same-account** device.
/// Strictly rejects cross-account `MeshGroup` peers, `PeerGrant` peers, and non-Mesh callers.
pub fn is_same_account_mesh_peer(extensions: &Extensions) -> Option<MeshPeerContext> {
    let ctx = extensions.get::<MeshPeerContext>()?;
    if ctx.is_same_account {
        Some(ctx.clone())
    } else {
        None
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

/// Relay-only forwarders, port-forward nodes, and embedded Android VPN peers do not host an HTTP
/// workbench server, so peer sync and compute-share discovery must skip them instead of churning
/// failed workbench tunnels every 30s.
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
        Some("mesh-relay-fwd" | "mesh-port-forward" | "relay-only" | "relay")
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

/// Secondary marker injected alongside [`ForwardedWebAccessRequest`] ONLY when the Web Access
/// gateway has verified `web_access::is_trusted_web_control_allowed` (same-origin loopback /
/// private LAN / Astmora Mesh browser session, or a Web Access token-authenticated session, with
/// CSRF, DNS rebinding, and `MeshPeerContext` excluded).
///
/// Strictly loopback-only endpoints (interactive PTY terminal, localhost preview proxy, RDP
/// tunnel, Web Access config mutation, OS network/TUN routing) keep using
/// [`is_true_local_request`] and reject all forwarded Web Access requests regardless of this
/// marker. Control endpoints designed to be usable from trusted Web UI sessions (Mesh pairing,
/// groups, compute share, device pairing) use [`is_local_or_trusted_web_request`].
#[derive(Clone, Debug)]
pub struct TrustedWebAccessControl;

/// Shared security check for strictly loopback-only administrative actions (interactive PTY,
/// localhost preview proxy, RDP tunnel, Web Access gate/session revocation, OS TUN / network
/// routing, local OS app launcher).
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

/// Shared security check for host-management endpoints that accept EITHER a direct local loopback
/// client (CLI / TUI / native desktop) OR a browser session verified by the Web Access gateway's
/// `is_trusted_web_control_allowed` check (see [`TrustedWebAccessControl`]).
///
/// Strictly rejects [`MeshPeerContext`] (remote Mesh tunnels) and any untrusted/unverified
/// [`ForwardedWebAccessRequest`].
pub fn is_local_or_trusted_web_request(extensions: &Extensions) -> bool {
    if is_true_local_request(extensions) {
        return true;
    }
    extensions.get::<MeshPeerContext>().is_none()
        && extensions.get::<ForwardedWebAccessRequest>().is_some()
        && extensions.get::<TrustedWebAccessControl>().is_some()
}

/// L1 Space-plane security check: permits direct local loopback clients, verified Web Access
/// sessions, AND authenticated **same-account** Mesh attach clients (`is_same_account == true`).
///
/// Use this for space-level business & workbench management endpoints so a same-account device
/// attached over Mesh enjoys Local-equivalent capabilities, while keeping L3 host-level mutations
/// (listening ports, Hub unbind, local OS proxy/TUN) locked to [`is_true_local_request`].
pub fn is_local_or_same_account_mesh_or_trusted_web(extensions: &Extensions) -> bool {
    is_local_or_trusted_web_request(extensions) || is_same_account_mesh_peer(extensions).is_some()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MeshPersistedState {
    #[serde(default)]
    pub hub_url: String,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub account_handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_avatar_url: Option<String>,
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
    /// True when `tun_enabled` was turned on automatically as a prerequisite of `tun_exit_enabled`
    /// (rather than explicitly by the user), so turning off `tun_exit_enabled` cleanly tears TUN back down.
    #[serde(default)]
    pub tun_enabled_by_exit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tun_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_mesh_ip: Option<String>,
    /// True when the local device was explicitly renamed while offline/unlogged (or via an
    /// explicit login `device_name`), so the next Hub boot pushes the local name via
    /// `PATCH /api/v1/devices/{self}` instead of letting a stale Hub name overwrite it.
    #[serde(default)]
    pub pending_name_sync: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshRenameDeviceResult {
    pub node_id: String,
    pub name: String,
    pub is_self: bool,
    pub synced_to_hub: bool,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_avatar_url: Option<String>,
    #[serde(default)]
    pub auth_mode: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_domain: Option<String>,
    #[serde(default)]
    pub hubnet: astmora_mesh::HubNetConfig,
    #[serde(default)]
    pub hubnet_allow_inbound: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_remote_url: Option<String>,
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
    mesh_domain: Option<String>,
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

const MAX_EPHEMERAL_TCP_FORWARDS: usize = 64;

struct TimedForwardEntry {
    proxy: astmora_mesh::TcpForwardProxy,
    last_used: Instant,
}

#[derive(Clone)]
pub struct MeshManager {
    inner: Arc<Mutex<MeshInner>>,
    /// Held independently from `inner` so slow Mesh network I/O never blocks `status_view`,
    /// `close_tunnel` or other concurrent in-memory operations. Never nest the two locks.
    node: Arc<tokio::sync::RwLock<Option<Arc<MeshNode>>>>,
    tun: Arc<Mutex<Option<ActiveTunHandle>>>,
    /// Serializes TUN start / stop / Netlink rule refresh operations so concurrent callers can
    /// never race and leave an orphaned TUN or policy rule behind.
    tun_op_lock: Arc<Mutex<()>>,
    /// Serializes Mesh node lifecycle mutations (`start_if_configured`, `connect_anonymous`,
    /// `hub_auth`, `hub_unbind_account`, `hub_logout`, `shutdown`).
    lifecycle_lock: Arc<Mutex<()>>,
    /// Stop signal for the Linux `iroh` UDP bound-port watcher task so re-boots/logouts never leak
    /// duplicate background polling tasks.
    #[cfg(target_os = "linux")]
    udp_watcher_stop: Arc<Mutex<Option<watch::Sender<bool>>>>,
    /// Instance-scoped ephemeral TCP forwarders (e.g. RDP tunnels), capped and torn down on logout/shutdown.
    ephemeral_fwds: Arc<Mutex<HashMap<String, TimedForwardEntry>>>,
    /// Instance-scoped loopback-only TCP forwarders (e.g. managed plugins), capped and torn down on logout/shutdown.
    loopback_fwds: Arc<Mutex<HashMap<String, TimedForwardEntry>>>,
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
    /// Broadcast shutdown signal used to cancel background startup auto-reconnect retries cleanly.
    shutdown_tx: Arc<watch::Sender<bool>>,
    /// Diagnostic counters surfaced via `/api/mesh/network/status`.
    boot_reconnect_attempts: Arc<AtomicU64>,
    network_changes_detected: Arc<AtomicU64>,
    last_network_change_at: Arc<StdMutex<Option<String>>>,
    netlink_reapply_count: Arc<AtomicU64>,
    /// Monotonic counter bumped whenever Hub pushes `HubBellEvent::EntitlementChanged`.
    entitlement_generation: Arc<AtomicU64>,
    /// Async wakeup notified whenever Hub pushes `HubBellEvent::EntitlementChanged`.
    entitlement_notify: Arc<tokio::sync::Notify>,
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

#[cfg(test)]
fn is_ephemeral_home(home: &Path) -> bool {
    home.starts_with(std::env::temp_dir())
        || home.starts_with(Path::new("/tmp"))
        || home
            .components()
            .any(|c| c.as_os_str() == std::ffi::OsStr::new(".fixture"))
}

#[cfg(test)]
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
        let network = Arc::new(MeshNetworkManager::new_with_state_dir(
            store.clone(),
            home.clone(),
        ));
        let initial_mesh_ip = persisted.last_mesh_ip.clone();
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        Self {
            inner: Arc::new(Mutex::new(MeshInner {
                identity,
                persisted,
                status: "disabled".to_owned(),
                relay_url: None,
                mesh_ip: initial_mesh_ip,
                mesh_domain: None,
                tun_last_error: None,
                tun_exit_last_error: None,
                last_error: None,
                tunnels: HashMap::new(),
                capabilities,
            })),
            node: Arc::new(tokio::sync::RwLock::new(None)),
            tun: Arc::new(Mutex::new(None)),
            tun_op_lock: Arc::new(Mutex::new(())),
            lifecycle_lock: Arc::new(Mutex::new(())),
            #[cfg(target_os = "linux")]
            udp_watcher_stop: Arc::new(Mutex::new(None)),
            ephemeral_fwds: Arc::new(Mutex::new(HashMap::new())),
            loopback_fwds: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(target_os = "linux")]
            applied_exit_routing: Arc::new(StdMutex::new(None)),
            exit_suppressed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            shutdown_tx: Arc::new(shutdown_tx),
            boot_reconnect_attempts: Arc::new(AtomicU64::new(0)),
            network_changes_detected: Arc::new(AtomicU64::new(0)),
            last_network_change_at: Arc::new(StdMutex::new(None)),
            netlink_reapply_count: Arc::new(AtomicU64::new(0)),
            entitlement_generation: Arc::new(AtomicU64::new(0)),
            entitlement_notify: Arc::new(tokio::sync::Notify::new()),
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

    async fn active_node(&self) -> Option<Arc<MeshNode>> {
        self.node.read().await.clone()
    }

    /// Returns all currently bound local TCP ports owned by Mesh loopback tunnels and ephemeral
    /// forwarders so local preview proxies can never SSRF into authenticated Mesh tunnels.
    pub async fn active_tunnel_ports(&self) -> Vec<u16> {
        let mut ports = Vec::new();
        {
            let guard = self.inner.lock().await;
            for entry in guard.tunnels.values() {
                if entry.tunnel.is_alive() {
                    ports.push(entry.tunnel.local_addr().port());
                }
            }
        }
        {
            let guard = self.ephemeral_fwds.lock().await;
            for entry in guard.values() {
                if entry.proxy.is_alive() {
                    ports.push(entry.proxy.local_addr().port());
                }
            }
        }
        {
            let guard = self.loopback_fwds.lock().await;
            for entry in guard.values() {
                if entry.proxy.is_alive() {
                    ports.push(entry.proxy.local_addr().port());
                }
            }
        }
        ports.sort_unstable();
        ports.dedup();
        ports
    }


    pub fn entitlement_generation(&self) -> u64 {
        self.entitlement_generation.load(Ordering::Relaxed)
    }

    pub fn bump_entitlement_generation(&self) {
        self.entitlement_generation.fetch_add(1, Ordering::Relaxed);
        self.entitlement_notify.notify_waiters();
    }

    pub fn entitlement_notify(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.entitlement_notify)
    }

    pub async fn node_id(&self) -> String {
        self.inner.lock().await.identity.node_id_str()
    }

    pub async fn device_name(&self) -> String {
        self.inner.lock().await.identity.name.clone()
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
        let hubnet = self.network.hubnet_config();
        let hubnet_allow_inbound = self.network.hubnet_allow_inbound();
        let guard = self.inner.lock().await;
        Self::build_status_view(&guard, tun, hubnet, hubnet_allow_inbound)
    }

    /// Builds the local host owner's verified Astmora SSO identity (used when accessing hosted
    /// apps from Astmora Desktop/Web or from this host's own loopback / `astmora0` IP).
    pub async fn self_sso_identity(&self) -> crate::plugins::AstmoraSsoIdentity {
        let guard = self.inner.lock().await;
        let node_id = guard.identity.node_id_str();
        let device_name = guard.identity.name.clone();
        let user_id = guard
            .persisted
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("local:{node_id}"));
        let handle = guard
            .persisted
            .account_handle
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                crate::plugins::app_gateway::sanitize_device_slug(&device_name)
            });
        let display_name = guard
            .persisted
            .account_display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                if !handle.is_empty() {
                    handle.clone()
                } else {
                    device_name.clone()
                }
            });
        let avatar_url = guard
            .persisted
            .account_avatar_url
            .clone()
            .unwrap_or_default();
        crate::plugins::AstmoraSsoIdentity {
            user_id,
            handle,
            display_name,
            avatar_url,
            node_id,
            device_name,
            relation: "owner".to_owned(),
            role: "admin".to_owned(),
        }
    }

    /// Resolves the cryptographically verified Astmora account identity for an inbound Mesh TCP
    /// peer IPv4 address (`10.123.45.x`) using `MeshTunHandle`'s anti-spoofing peer table and Hub.
    pub async fn lookup_verified_mesh_identity(
        &self,
        peer_ip: Ipv4Addr,
    ) -> Option<crate::plugins::AstmoraSsoIdentity> {
        let self_identity = self.self_sso_identity().await;
        let self_mesh_ip = {
            let tun = self.tun.lock().await;
            tun.as_ref()
                .map(|h| h.tun_handle().self_ip())
        };
        if peer_ip.is_loopback() || self_mesh_ip == Some(peer_ip) {
            return Some(self_identity);
        }

        let (peer_ep, is_personal_mesh) = {
            let tun = self.tun.lock().await;
            tun.as_ref()?.tun_handle().lookup_peer_by_mesh_ip(peer_ip)?
        };
        let peer_node_id = peer_ep.to_string();

        // 1. Check Personal Mesh peer cache (same account & same Mesh groups).
        let cached_peer = self
            .peer_cache
            .read()
            .ok()
            .and_then(|c| {
                c.nodes
                    .iter()
                    .find(|n| n.node_id.eq_ignore_ascii_case(&peer_node_id))
                    .cloned()
            });
        if let Some(peer) = cached_peer {
            let is_same_account = peer.relation == PeerRelation::SelfAccount
                || (!peer.account_id.is_empty() && peer.account_id == self_identity.user_id);
            let relation = if is_same_account {
                "owner".to_owned()
            } else {
                "mesh_group".to_owned()
            };
            let handle = peer
                .account_handle
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    if is_same_account {
                        Some(self_identity.handle.clone())
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| crate::plugins::app_gateway::sanitize_device_slug(&peer.name));
            let display_name = peer
                .account_display_name
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    if is_same_account {
                        Some(self_identity.display_name.clone())
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| handle.clone());
            let avatar_url = peer
                .account_avatar_url
                .clone()
                .or_else(|| {
                    if is_same_account {
                        Some(self_identity.avatar_url.clone())
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            let user_id = if !peer.account_id.is_empty() {
                peer.account_id
            } else {
                format!("node:{peer_node_id}")
            };
            return Some(crate::plugins::AstmoraSsoIdentity {
                user_id,
                handle,
                display_name,
                avatar_url,
                node_id: peer_node_id,
                device_name: peer.name,
                relation,
                role: if is_same_account {
                    "admin".to_owned()
                } else {
                    "member".to_owned()
                },
            });
        }

        // 2. Cross-account HubNet peer: resolve verified node_id -> account profile on Hub.
        if !is_personal_mesh {
            if let Ok(hub) = self.active_hub_client().await {
                if let Ok(resolved) = hub.resolve_hubnet_node_id(&peer_node_id).await {
                    let is_same_account = resolved
                        .account_id
                        .as_deref()
                        .is_some_and(|aid| !aid.is_empty() && aid == self_identity.user_id);
                    let user_id = resolved
                        .account_id
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("node:{peer_node_id}"));
                    let handle = resolved
                        .account_handle
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| {
                            crate::plugins::app_gateway::sanitize_device_slug(&resolved.name)
                        });
                    let display_name = resolved
                        .account_display_name
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| handle.clone());
                    let avatar_url = resolved.account_avatar_url.unwrap_or_default();
                    return Some(crate::plugins::AstmoraSsoIdentity {
                        user_id,
                        handle,
                        display_name,
                        avatar_url,
                        node_id: peer_node_id,
                        device_name: resolved.name,
                        relation: if is_same_account {
                            "owner".to_owned()
                        } else {
                            "hubnet".to_owned()
                        },
                        role: if is_same_account {
                            "admin".to_owned()
                        } else {
                            "member".to_owned()
                        },
                    });
                }
            }
        }
        None
    }


    pub async fn active_hub_client(&self) -> Result<Arc<HubClient>, String> {
        let slot = self.node.read().await;
        let node = slot
            .as_ref()
            .ok_or_else(|| "Mesh 尚未连接，请先登录或注册 Astmora Hub 账号".to_owned())?;
        Ok(node.hub_client().clone())
    }

    pub async fn list_nodes(&self) -> Result<Vec<NodeSummary>, String> {
        let hub = self.active_hub_client().await?;
        let resp = hub
            .list_nodes()
            .await
            .map_err(|e| format!("查询 Mesh 节点列表失败：{e}"))?;
        let self_node_id = self.node_id().await;
        if let Some(self_node) = resp
            .nodes
            .iter()
            .find(|n| n.node_id.eq_ignore_ascii_case(&self_node_id))
        {
            self.sync_self_name_from_hub(&self_node.name).await;
            self.inner.lock().await.mesh_domain = self_node.mesh_domain.clone();
        }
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


    pub fn cached_remote_workbench_nodes(&self) -> Vec<NodeSummary> {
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


    pub fn xfer_dest_dir(&self) -> PathBuf {
        self.home.join("mesh-xfer")
    }

    pub async fn sync_authorizations(&self) -> Result<(), String> {
        let node = self
            .active_node()
            .await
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
        let node = self
            .active_node()
            .await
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

        let node = self
            .active_node()
            .await
            .ok_or_else(|| "Mesh 尚未连接，请先登录 Astmora Hub".to_owned())?;
        let _ = tokio::time::timeout(Duration::from_secs(4), node.sync_authorizations()).await;
        let tunnel = tokio::time::timeout(
            Duration::from_secs(15),
            node.open_workbench_tunnel(peer_id),
        )
        .await
        .map_err(|_| "建立 Mesh 工作台隧道超时（目标主机可能离线或网络受阻）".to_owned())?
        .map_err(|e| format!("建立 Mesh 工作台隧道失败：{e}"))?;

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


pub fn default_home_for_tests(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".astmora-mesh-home")
}

#[cfg(test)]
mod auth_guard_tests {
    use super::*;

    #[test]
    fn local_or_trusted_web_guard_distinguishes_trusted_web_from_untrusted_and_mesh_peers() {
        // Direct loopback client is allowed by both guards.
        let mut loopback = Extensions::new();
        loopback.insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 51234))));
        assert!(is_true_local_request(&loopback));
        assert!(is_local_or_trusted_web_request(&loopback));

        // Raw LAN client hitting the API port directly is rejected by both guards.
        let mut raw_lan = Extensions::new();
        raw_lan.insert(ConnectInfo(SocketAddr::from(([192, 168, 1, 20], 51234))));
        assert!(!is_true_local_request(&raw_lan));
        assert!(!is_local_or_trusted_web_request(&raw_lan));

        // Unverified ForwardedWebAccessRequest (without TrustedWebAccessControl) is rejected by both.
        let mut untrusted_web = Extensions::new();
        untrusted_web.insert(ForwardedWebAccessRequest);
        assert!(!is_true_local_request(&untrusted_web));
        assert!(!is_local_or_trusted_web_request(&untrusted_web));

        // Verified Web Access control session passes `is_local_or_trusted_web_request` while
        // `is_true_local_request` stays strictly false (for terminal/proxy/network/web-access).
        let mut trusted_web = Extensions::new();
        trusted_web.insert(ForwardedWebAccessRequest);
        trusted_web.insert(TrustedWebAccessControl);
        assert!(!is_true_local_request(&trusted_web));
        assert!(is_local_or_trusted_web_request(&trusted_web));

        // MeshPeerContext is always rejected even if TrustedWebAccessControl were somehow present.
        let mut peer = Extensions::new();
        peer.insert(ForwardedWebAccessRequest);
        peer.insert(TrustedWebAccessControl);
        peer.insert(MeshPeerContext {
            remote_node_id: "peer-1".into(),
            account_id: "acct".into(),
            is_same_account: true,
            is_same_mesh_group: true,
            scopes: vec!["workbench".into()],
        });
        assert!(!is_true_local_request(&peer));
        assert!(!is_local_or_trusted_web_request(&peer));
    }

    #[test]
    fn is_non_workbench_peer_filters_relays_port_forwarders_and_embedded_android() {
        let make_node = |extra: std::collections::BTreeMap<String, Value>| NodeSummary {
            node_id: "node-1".to_owned(),
            name: "relay".to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            online: true,
            last_seen_at: String::new(),
            relay_url: None,
            direct_addrs: Vec::new(),
            mesh_ip: None,
            mesh_domain: None,
            capabilities: DeviceCapabilitiesDto {
                extra,
                ..Default::default()
            },
            relation: PeerRelation::SelfAccount,
            scopes: vec![SCOPE_WORKBENCH.to_owned()],
            account_id: String::new(),
            account_handle: None,
            account_display_name: None,
            account_avatar_url: None,
            mesh_group_ids: Vec::new(),
        };

        let mut relay_extra = std::collections::BTreeMap::new();
        relay_extra.insert("node_flavor".to_owned(), json!("mesh-relay-fwd"));
        assert!(is_non_workbench_peer(&make_node(relay_extra)));

        let mut port_fwd_extra = std::collections::BTreeMap::new();
        port_fwd_extra.insert("node_flavor".to_owned(), json!("mesh-port-forward"));
        assert!(is_non_workbench_peer(&make_node(port_fwd_extra)));

        let mut android_extra = std::collections::BTreeMap::new();
        android_extra.insert("embedded_android".to_owned(), json!(true));
        assert!(is_non_workbench_peer(&make_node(android_extra)));

        let mut workbench_extra = std::collections::BTreeMap::new();
        workbench_extra.insert("workspace".to_owned(), json!("/root/workspace"));
        assert!(!is_non_workbench_peer(&make_node(workbench_extra)));
    }
}

