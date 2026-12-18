//! `astmora-mesh`: TUN-less user-space P2P networking SDK for Astmora.
//!
//! Compile with `--no-default-features` for lightweight Ed25519 identity + Hub protocol DTOs only,
//! or default `endpoint` feature for the full `iroh`-backed `MeshNode`, loopback workbench tunnel,
//! and resumable SHA-256 file transfer.

pub mod bypass;
pub mod identity;
pub mod proto;

#[cfg(feature = "endpoint")]
pub mod alpn;
#[cfg(feature = "endpoint")]
pub mod discovery;
#[cfg(feature = "endpoint")]
pub mod endpoint;
#[cfg(feature = "exit-stack")]
pub mod exit_stack;
#[cfg(feature = "endpoint")]
pub mod forward;
#[cfg(feature = "endpoint")]
pub mod hub_client;
#[cfg(feature = "endpoint")]
pub mod net_filter;
#[cfg(feature = "endpoint")]
pub mod stun;
#[cfg(feature = "endpoint")]
pub mod tun;
#[cfg(feature = "endpoint")]
pub mod tunnel;
#[cfg(feature = "endpoint")]
pub mod xfer;

pub use bypass::{
    geoip_cn_ipv4, is_force_exit_domain, is_geoip_cn_ipv4, is_routable_public_ipv4,
    parse_advertise_subnets, ExitBypassPolicy, Ipv4Cidr, MAX_ADVERTISE_SUBNETS, MAX_EXCLUDE_RULES,
};
pub use identity::{compute_machine_id, DeviceKeypair, IdentityError};
pub use iroh_base::{EndpointId, RelayUrl, SecretKey};
pub use proto::{
    is_astmora_mesh_ip, seal_for_node, sign_control_ticket, unseal_for_node, verify_control_ticket,
    AdminCreateMeshGroupRequest, ControlInviteKind, ControlInviteView, ControlInvitesResponse,
    ControlSessionView, ControlSessionsResponse, ControlTicketPayload, MeshGroupInviteView,
    MeshGroupListResponse, MeshGroupMemberView, MeshGroupRole, MeshGroupView, MeshPairUri,
    PairInviteMode, ProtoError, PublishRelayRequest, RedeemControlInviteResponse,
    RelayEndpointView, RelayListResponse, RelayPeerAuthorizeResponse, RelayScope,
    SignedControlTicket, SignedRequestHeaders, ASTMORA_MESH_DEFAULT_TUN_NAME,
    ASTMORA_MESH_TUN_MTU, ASTMORA_MESH_TUN_PREFIX_LEN, ASTMORA_MESH_VIRTUAL_NET_CIDR,
    DEFAULT_HUB_HTTP_PORT, DEFAULT_NODE_QUIC_PORT, DEFAULT_RELAY_PORT, DEFAULT_RELAY_QUIC_PORT,
    HEADER_HUB_KEY, SCOPE_COMPUTE, SCOPE_CONTROL, SCOPE_GROUP, SCOPE_WORKBENCH, SCOPE_XFER,
};

#[cfg(feature = "endpoint")]
pub use alpn::{
    MeshAuthorizer, PeerAuthInfo, ALPN_CONTROL, ALPN_FWD, ALPN_GROUP, ALPN_GROUP_VOICE, ALPN_PING,
    ALPN_TUN, ALPN_WORKBENCH, ALPN_XFER,
};
#[cfg(feature = "endpoint")]
pub use endpoint::{
    observe_connection_path, ControlStreamHandler, ForwardStreamHandler,
    GroupVoiceConnectionHandler, MeshError, MeshNode, MeshNodeConfig, PathKind, PingReport,
    TunConnectionHandler, DEFAULT_MAX_XFER_BYTES,
};
#[cfg(feature = "exit-stack")]
pub use exit_stack::{
    extract_http_host, extract_tls_sni, is_domestic_cn_domain, start_exit_stack_with_tun,
    ExitStackHandle, ExitStackOptions, VIRTUAL_VPN_DNS_IP,
};
#[cfg(all(feature = "exit-stack", unix))]
pub use exit_stack::start_exit_stack_with_raw_fd;
#[cfg(feature = "endpoint")]
pub use forward::{
    await_forward_response, dial_via_mesh_peer, handle_mesh_forward_stream, mesh_forward_handler,
    open_forward_stream_pipelined, probe_forward_target, ExitProxyRouter, ForwardConnectRequest,
    ForwardConnectResponse, ForwardDialFn, ForwardPurpose, ForwardServerPolicy, MixedProxyMode,
    MixedSocksHttpProxy, TcpForwardProxy, TrafficCounters, TrafficSnapshot,
    DEFAULT_EXIT_PROXY_PORT,
};
#[cfg(feature = "endpoint")]
pub use hub_client::{HubClient, HubClientError};
#[cfg(feature = "endpoint")]
pub use net_filter::{is_overlay_interface_name, OverlayAwarePathSelector, OverlayFilter};
#[cfg(all(feature = "endpoint", unix))]
pub use tun::FdTunDevice;
#[cfg(all(feature = "endpoint", target_os = "linux"))]
pub use tun::{
    detect_is_android_linux, has_linux_cap_net_admin, sweep_stale_linux_exit_rules,
    LinuxExitRoutingGuard, LinuxExitRoutingOptions,
};
#[cfg(all(feature = "endpoint", target_os = "windows"))]
pub use tun::{is_windows_elevated, WindowsExitRoutingGuard, WindowsExitRoutingOptions};
#[cfg(feature = "endpoint")]
pub use tun::{
    destroy_persistent_tun, memory_tun_pair, open_system_tun, open_system_tun_async, MemoryTun,
    MeshTunHandle, MeshTunRouter, TunDevice, TunError, TunStatusSnapshot,
    LINUX_EXIT_BYPASS_SOCKET_MARK,
};
#[cfg(feature = "endpoint")]
pub use tunnel::{
    tcp_upstream_handler, LoopbackTunnel, QuicBiIo, TunnelReconnectFn, WorkbenchStreamHandler,
};
#[cfg(feature = "endpoint")]
pub use iroh::endpoint::{Connection, RecvStream, SendStream};
#[cfg(feature = "endpoint")]
pub use url::Url;
#[cfg(feature = "endpoint")]
pub use xfer::{XferComplete, XferError};
