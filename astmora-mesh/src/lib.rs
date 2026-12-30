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
pub mod dns;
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
    geoip_cn_ipv4, is_domestic_cn_domain, is_force_exit_domain, is_geoip_cn_ipv4,
    is_routable_public_ipv4, parse_advertise_subnets, ExitBypassPolicy, Ipv4Cidr,
    DOMESTIC_CN_DOMAIN_SUFFIXES, MAX_ADVERTISE_SUBNETS, MAX_EXCLUDE_RULES,
};
pub use identity::{compute_machine_id, DeviceKeypair, IdentityError};
pub use iroh_base::{EndpointId, RelayUrl, SecretKey};
pub use proto::{
    capabilities_hubnet_allow_inbound, extract_wildcard_device_label, is_astmora_mesh_ip,
    seal_for_node, sign_control_ticket, unseal_for_node, validate_domain_slug,
    validate_domain_target_host, validate_hubnet_domain_suffix, verify_control_ticket,
    AdminCreateMeshGroupRequest, ControlInviteKind, ControlInviteView, ControlInvitesResponse,
    ControlSessionView, ControlSessionsResponse, ControlTicketPayload,
    ControlWebRtcSignalRequest, CreateDomainRouteRequest, DomainRouteListResponse,
    DomainRouteResolveResponse, DomainRouteTargetKind, DomainRouteView, HubMarketAppView,
    HubMarketAppsResponse, HubNetConfig, HubNetResolveResponse, HubStorePackagePermissions,
    HubStorePackageView, HubStorePackagesResponse, MeshGroupInviteView,
    MeshGroupListResponse, MeshGroupMemberView, MeshGroupRole, MeshGroupView, MeshPairUri,
    PairInviteMode, ProtoError, PublishRelayRequest, RedeemControlInviteResponse,
    RelayEndpointView, RelayListResponse, RelayPeerAuthorizeResponse, RelayScope,
    ReviewHubMarketAppRequest, ReviewHubStorePackageRequest, SetDeviceMeshDomainRequest,
    SignedControlTicket, SignedRequestHeaders, SubmitHubMarketAppRequest,
    UpdateDomainRouteRequest, UploadHubStorePackageMeta, ASTMORA_MESH_DEFAULT_TUN_NAME,
    ASTMORA_MESH_TUN_MTU, ASTMORA_MESH_TUN_PREFIX_LEN, ASTMORA_MESH_VIRTUAL_NET_CIDR,
    DEFAULT_HUBNET_DOMAIN_SUFFIX, DEFAULT_HUB_HTTP_PORT, DEFAULT_NODE_QUIC_PORT,
    DEFAULT_OFFICIAL_HUB_URL, DEFAULT_PERSONAL_MESH_DOMAIN_SUFFIX, DEFAULT_PUBLIC_DOMAIN_BASE,
    DEFAULT_RELAY_PORT, DEFAULT_RELAY_QUIC_PORT, FORBIDDEN_HUBNET_SUFFIXES, HEADER_HUB_KEY,
    HEADER_PACKAGE_META, RESERVED_DOMAIN_SLUGS,
    SCOPE_COMPUTE, SCOPE_CONTROL, SCOPE_GROUP, SCOPE_WORKBENCH, SCOPE_XFER,
};

#[cfg(feature = "endpoint")]
pub use alpn::{
    MeshAuthorizer, PeerAuthInfo, ALPN_CONTROL, ALPN_FWD, ALPN_GROUP, ALPN_GROUP_VOICE, ALPN_PING,
    ALPN_TUN, ALPN_WORKBENCH, ALPN_XFER,
};
#[cfg(feature = "endpoint")]
pub use dns::{DnsStatsSnapshot, MeshDnsResolver, MeshDnsServer, DEFAULT_DNS_PORT};
#[cfg(feature = "endpoint")]
pub use endpoint::{
    observe_connection_path, ControlStreamHandler, ForwardPoolSnapshot, ForwardStreamHandler,
    GroupVoiceConnectionHandler, MeshError, MeshNode, MeshNodeConfig, PathKind, PingReport,
    TunConnectionHandler, CACHED_PING_IO_TIMEOUT, DEFAULT_MAX_XFER_BYTES, FRESH_PING_IO_TIMEOUT,
    QUIC_KEEP_ALIVE_INTERVAL, QUIC_MAX_IDLE_TIMEOUT,
};
#[cfg(feature = "exit-stack")]
pub use exit_stack::{
    extract_http_host, extract_tls_sni, start_exit_stack_with_tun, ExitStackHandle,
    ExitStackOptions, VIRTUAL_VPN_DNS_IP,
};
#[cfg(all(feature = "exit-stack", unix))]
pub use exit_stack::start_exit_stack_with_raw_fd;
#[cfg(feature = "endpoint")]
pub use forward::{
    await_forward_response, dial_via_mesh_peer, handle_mesh_forward_stream, mesh_forward_handler,
    open_forward_stream_pipelined, open_forward_stream_pipelined_with_conn, probe_forward_target,
    ExitProxyRouter, ForwardConnectRequest, ForwardConnectResponse, ForwardDialFn,
    ForwardDialWithRetireFn, ForwardPurpose, ForwardRetireFn, ForwardServerPolicy, MixedProxyMode,
    MixedSocksHttpProxy, TcpForwardProxy, TrafficCounters, TrafficSnapshot,
    DEFAULT_EXIT_PROXY_PORT, EXIT_DIAL_BUDGET, EXIT_DNS_TIMEOUT, FWD_HEADER_TIMEOUT,
    FWD_RESPONSE_TIMEOUT,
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
