use std::{
    collections::{HashMap, HashSet},
    future::Future,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, RwLock,
    },
    time::{Duration, Instant},
};

use base64::Engine as _;
use chrono::Utc;
use iroh::{
    endpoint::{presets, BindOpts, Connection, MtuDiscoveryConfig, QuicTransportConfig, VarInt},
    Endpoint, RelayConfig, RelayMap, RelayMode, RelayUrl, TransportAddr,
};
use iroh_base::{EndpointAddr, EndpointId};
use iroh_relay::{tls::CaTlsConfig, RelayQuicConfig};
use noq_proto::congestion::Bbr3Config;
use rustls_pki_types::CertificateDer;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::{
    sync::watch,
    time::{interval, MissedTickBehavior},
};
use tracing::{debug, info, warn};
use url::Url;
use uuid::Uuid;

use crate::{
    alpn::{
        MeshAuthorizer, PeerAuthInfo, ALPN_CONTROL, ALPN_FWD, ALPN_GROUP_VOICE, ALPN_PING,
        ALPN_TUN, ALPN_WORKBENCH, ALPN_XFER,
    },
    discovery::HubAddressLookup,
    hub_client::{HubClient, HubClientError},
    identity::DeviceKeypair,
    net_filter::{filter_publish_addrs, publish_addr_allowlist_from_env, OverlayAwarePathSelector, OverlayFilter},
    proto::{DeviceCapabilitiesDto, NodeAddrResponse, RelayScope, UpdateEndpointAddrRequest},
    stun,
    tunnel::{LoopbackTunnel, TunnelReconnectFn, WorkbenchStreamHandler},
    xfer::{self, XferComplete, XferError},
};

pub type ControlStreamHandler = WorkbenchStreamHandler;
pub type ForwardStreamHandler = WorkbenchStreamHandler;
pub type TunConnectionHandler = Arc<
    dyn Fn(PeerAuthInfo, Connection) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync,
>;
pub type GroupVoiceConnectionHandler = Arc<
    dyn Fn(PeerAuthInfo, Connection) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync,
>;

pub const DEFAULT_MAX_XFER_BYTES: u64 = 128 * 1024 * 1024;
/// QUIC keepalive cadence on every Mesh peer connection (desktop/server default).
pub const QUIC_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(5);
/// QUIC idle timeout. Paired with `QUIC_KEEP_ALIVE_INTERVAL` (5s), 30s gives 6 keepalive
/// intervals of loss tolerance while cutting silent NAT black-hole detection in half vs 60s.
pub const QUIC_MAX_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Mobile QUIC keepalive cadence on Android / Android-chroot hosts. Keep 5s / 30s by default so
/// Wi-Fi/cellular NAT mappings do not prematurely expire and silent NAT black-holes recover within
/// 30s instead of stalling for 60s; callers may still override via `ASTMORA_MESH_KEEPALIVE_SECS`.
pub const MOBILE_QUIC_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(5);
pub const MOBILE_QUIC_MAX_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

fn is_mobile_power_profile() -> bool {
    #[cfg(target_os = "android")]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        crate::tun::detect_is_android_linux()
    }
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    {
        false
    }
}

fn effective_quic_keepalive_and_idle() -> (Duration, Duration) {
    if let Ok(raw) = std::env::var("ASTMORA_MESH_KEEPALIVE_SECS") {
        if let Ok(secs) = raw.trim().parse::<u64>() {
            let ka = secs.clamp(5, 60);
            let idle = (ka.saturating_mul(4)).max(30);
            return (Duration::from_secs(ka), Duration::from_secs(idle));
        }
    }
    if is_mobile_power_profile() {
        (MOBILE_QUIC_KEEP_ALIVE_INTERVAL, MOBILE_QUIC_MAX_IDLE_TIMEOUT)
    } else {
        (QUIC_KEEP_ALIVE_INTERVAL, QUIC_MAX_IDLE_TIMEOUT)
    }
}
const MAX_RELAY_MAP_ENTRIES: usize = 16;
const RETIRED_CONN_MAX_AGE: Duration = Duration::from_secs(60);
const RETIRED_CONNS_MAX_PER_PEER: usize = 8;
const ACCEPT_AUTH_SYNC_COOLDOWN: Duration = Duration::from_secs(3);
const MAX_PENDING_TICKET_CONTROL_CONNS: usize = 64;
const PING_IO_TIMEOUT: Duration = Duration::from_secs(10);
/// Tighter timeout for probing an already-cached `ALPN_PING` connection so a silently black-holed
/// NAT mapping is evicted and re-dialed well within the 8s exit health probe deadline.
pub const CACHED_PING_IO_TIMEOUT: Duration = Duration::from_secs(3);
pub const FRESH_PING_IO_TIMEOUT: Duration = Duration::from_secs(5);
const PING_DIRECT_UPGRADE_WAIT: Duration = Duration::from_millis(2500);
const OPEN_BI_TIMEOUT: Duration = Duration::from_secs(10);
const TICKET_CONTROL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Diagnostic snapshot of the currently reusable outbound `/astmora/fwd/1` connection for a peer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardPoolSnapshot {
    pub path: String,
    pub age_secs: u64,
}

#[derive(Debug, Error)]
pub enum MeshError {
    #[error("hub client error: {0}")]
    Hub(#[from] HubClientError),
    #[error("invalid relay url: {0}")]
    InvalidRelayUrl(String),
    #[error("endpoint bind failed: {0}")]
    Bind(String),
    #[error("peer connection failed: {0}")]
    Connect(String),
    #[error("stream error: {0}")]
    Stream(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("transfer error: {0}")]
    Xfer(#[from] XferError),
    #[error("peer unauthorized or disconnected")]
    Unauthorized,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PathKind {
    Direct(String),
    Relay(String),
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PingRequest {
    pub nonce: String,
    pub client_ts_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PingResponse {
    pub nonce: String,
    pub server_ts_ms: i64,
    pub observed_path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PingReport {
    pub rtt_ms: u64,
    pub path_kind: PathKind,
    pub server_observed_path: String,
}

#[derive(Clone, Debug)]
pub struct MeshNodeConfig {
    pub hub_url: Url,
    pub relay_url: Option<Url>,
    /// Optional fixed local UDP port for direct P2P QUIC transport (e.g. `16880` on a Linux server
    /// with strict firewall rules). Falls back to STUN/ephemeral port if occupied locally.
    pub quic_port: Option<u16>,
    pub identity: DeviceKeypair,
    pub capabilities: DeviceCapabilitiesDto,
    pub force_relay_only: bool,
    pub max_xfer_bytes: u64,
    pub xfer_dest_dir: PathBuf,
    /// When set, only these local IP addresses are announced to the Hub as direct transport
    /// paths; every other discovered address is withheld. `None` announces them all.
    ///
    /// Defaults to [`publish_addr_allowlist_from_env`] (i.e. `ASTMORA_MESH_PUBLISH_ADDRS`).
    /// See [`crate::net_filter::filter_publish_addrs`] for why a node may need this.
    pub publish_addr_allowlist: Option<Vec<IpAddr>>,
}

impl MeshNodeConfig {
    pub fn new(hub_url: Url, identity: DeviceKeypair, xfer_dest_dir: PathBuf) -> Self {
        Self {
            hub_url,
            relay_url: None,
            quic_port: None,
            identity,
            capabilities: DeviceCapabilitiesDto::default(),
            force_relay_only: false,
            max_xfer_bytes: DEFAULT_MAX_XFER_BYTES,
            xfer_dest_dir,
            publish_addr_allowlist: publish_addr_allowlist_from_env(),
        }
    }
}

pub struct MeshNode {
    endpoint: Endpoint,
    hub: Arc<HubClient>,
    hub_signing_key: Option<EndpointId>,
    authorizer: Arc<MeshAuthorizer>,
    capabilities: Arc<RwLock<DeviceCapabilitiesDto>>,
    relay_url: RelayUrl,
    /// Immutable Hub built-in primary relay used as the fallback anchor in `sync_relays_from_hub`
    /// even when RTT probing selected a lower-latency edge relay as `relay_url`.
    hub_primary_relay: RelayUrl,
    pinned_relay: bool,
    known_relays: Arc<RwLock<HashSet<RelayUrl>>>,
    relay_sync_lock: Arc<tokio::sync::Mutex<()>>,
    overlay_filter: Arc<OverlayFilter>,
    force_relay_only: bool,
    /// Boot-time STUN reflexive addresses registered on `endpoint`; cleared on network change
    /// so stale ISP NAT addresses are never advertised after a Wi-Fi / 5G / DHCP transition.
    boot_stun_external_addrs: Arc<RwLock<Vec<SocketAddr>>>,
    /// Addresses this node is allowed to announce to the Hub (see `MeshNodeConfig`).
    publish_addr_allowlist: Option<Arc<Vec<IpAddr>>>,
    workbench_handler: Arc<RwLock<Option<WorkbenchStreamHandler>>>,
    control_handler: Arc<RwLock<Option<ControlStreamHandler>>>,
    forward_handler: Arc<RwLock<Option<ForwardStreamHandler>>>,
    tun_handler: Arc<RwLock<Option<TunConnectionHandler>>>,
    group_voice_handler: Arc<RwLock<Option<GroupVoiceConnectionHandler>>>,
    active_conns: Arc<RwLock<HashMap<EndpointId, Vec<PooledConn>>>>,
    /// Connections that were dropped from the reusable pool but are still alive: they may still
    /// be multiplexing live Exit/control flows, so they are never force-closed on retirement.
    ///
    /// They are tracked here instead of being forgotten so a peer revocation or privilege
    /// downgrade can still close them, and bounded by age (60s) and count (8/peer).
    retired_conns: Arc<RwLock<HashMap<EndpointId, Vec<RetiredConn>>>>,
    ticket_control_conns: Arc<RwLock<HashMap<EndpointId, Vec<TicketControlConn>>>>,
    /// Dedicated tracking map for pending/unlisted cross-account `ALPN_GROUP_VOICE` calls and
    /// `connect_group_voice` sessions so 90s Mesh auth sync never kills live voice calls.
    group_voice_conns: Arc<RwLock<HashMap<EndpointId, Vec<Connection>>>>,
    fwd_connect_locks: Arc<RwLock<HashMap<EndpointId, Arc<tokio::sync::Mutex<()>>>>>,
    fwd_conns_retired: Arc<AtomicU64>,
    stop_tx: watch::Sender<bool>,
    accept_task: tokio::task::JoinHandle<()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnDirection {
    Inbound,
    Outbound,
}

/// A pooled QUIC connection together with its establishment time, direction, and (for inbound
/// connections) the authorization snapshot captured at accept time.
#[derive(Clone)]
struct PooledConn {
    conn: Connection,
    /// When the connection was established (dialed by this node, or accepted from the peer).
    born: Instant,
    direction: ConnDirection,
    captured_auth: Option<PeerAuthInfo>,
}

impl PooledConn {
    fn new_outbound(conn: Connection) -> Self {
        Self {
            conn,
            born: Instant::now(),
            direction: ConnDirection::Outbound,
            captured_auth: None,
        }
    }

    fn new_inbound(conn: Connection, auth: PeerAuthInfo) -> Self {
        Self {
            conn,
            born: Instant::now(),
            direction: ConnDirection::Inbound,
            captured_auth: Some(auth),
        }
    }

    fn is_outbound(&self) -> bool {
        self.direction == ConnDirection::Outbound
    }

    /// Age of this connection.
    fn age(&self) -> Duration {
        self.born.elapsed()
    }
}

impl std::ops::Deref for PooledConn {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.conn
    }
}

#[derive(Clone)]
struct RetiredConn {
    conn: Connection,
    retired_at: Instant,
    direction: ConnDirection,
    captured_auth: Option<PeerAuthInfo>,
}

#[derive(Clone)]
struct TicketControlConn {
    conn: Connection,
    direction: ConnDirection,
}

fn decode_qad_cert_der(raw: &str) -> Option<CertificateDer<'static>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(trimmed))
        .ok()
        .map(CertificateDer::from)
}

fn is_loopback_hub_url(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(v4)) => v4.is_loopback(),
        Some(url::Host::Ipv6(v6)) => v6.is_loopback(),
        None => false,
    }
}

impl MeshNode {
    pub async fn start(config: MeshNodeConfig) -> Result<Self, MeshError> {
        Self::start_with_session(config, None).await
    }

    pub async fn start_with_session(
        config: MeshNodeConfig,
        session_token: Option<String>,
    ) -> Result<Self, MeshError> {
        let hub = Arc::new(HubClient::new(
            config.hub_url.clone(),
            config.identity.secret_key.clone(),
        )?);
        if session_token.is_some() {
            hub.set_session_token(session_token);
        }

        let pinned_relay = config.relay_url.is_some();
        let hub_info_opt = match &config.relay_url {
            Some(_) => hub.hub_info().await.ok(),
            None => Some(hub.hub_info().await?),
        };
        let relay_url_raw = match config.relay_url {
            Some(u) => u,
            None => {
                let info = hub_info_opt
                    .as_ref()
                    .expect("hub_info fetched when relay_url is None");
                Url::parse(&info.relay_url)
                    .map_err(|e| MeshError::InvalidRelayUrl(e.to_string()))?
            }
        };
        let hub_primary_relay: RelayUrl = relay_url_raw
            .as_str()
            .parse()
            .map_err(|e| MeshError::InvalidRelayUrl(format!("{e}")))?;
        let mut relay_url = hub_primary_relay.clone();

        let mut relay_configs: Vec<RelayConfig> = Vec::new();
        let mut known_relay_urls: HashSet<RelayUrl> = HashSet::new();
        let mut qad_extra_certs: Vec<CertificateDer<'static>> = Vec::new();

        // Fetch full visible relay list (Hub built-in + Global edge relays + shared Mesh group relays).
        let discovered_relays = hub.list_relays().await.ok().map(|r| r.relays).unwrap_or_default();

        if pinned_relay {
            let matched = discovered_relays.iter().find(|r| {
                r.relay_url
                    .parse::<RelayUrl>()
                    .is_ok_and(|u| u == relay_url)
            });
            let qport = matched
                .filter(|r| r.scope == RelayScope::Global || relay_url.scheme() == "https")
                .and_then(|r| r.quic_port)
                .or_else(|| {
                    hub_info_opt.as_ref().and_then(|info| {
                        info.relay_url
                            .parse::<RelayUrl>()
                            .ok()
                            .filter(|u| u == &relay_url)
                            .and(info.relay_quic_port)
                    })
                })
                .filter(|&port| port != 0);
            // Only trust QAD certs from the Hub itself or Hub-vetted Global relays — never
            // add peer-contributed `RelayScope::Group` certs to the global CA trust store.
            if let Some(cert) = matched
                .filter(|r| r.scope == RelayScope::Global)
                .and_then(|r| r.quic_cert_der_b64.as_deref())
                .and_then(decode_qad_cert_der)
                .or_else(|| {
                    hub_info_opt
                        .as_ref()
                        .and_then(|info| info.relay_quic_cert_der_b64.as_deref())
                        .and_then(decode_qad_cert_der)
                })
            {
                qad_extra_certs.push(cert);
            }
            relay_configs.push(RelayConfig::new(
                relay_url.clone(),
                qport.map(RelayQuicConfig::new),
            ));
            known_relay_urls.insert(relay_url.clone());
        } else {
            // 1. Primary Hub built-in relay first.
            let primary_qport = hub_info_opt
                .as_ref()
                .and_then(|info| info.relay_quic_port)
                .filter(|&port| port != 0);
            if let Some(cert) = hub_info_opt
                .as_ref()
                .and_then(|info| info.relay_quic_cert_der_b64.as_deref())
                .and_then(decode_qad_cert_der)
            {
                qad_extra_certs.push(cert);
            }
            relay_configs.push(RelayConfig::new(
                relay_url.clone(),
                primary_qport.map(RelayQuicConfig::new),
            ));
            known_relay_urls.insert(relay_url.clone());

            // 2. Append all visible peer-contributed & global relays (capped at MAX_RELAY_MAP_ENTRIES).
            let hub_extra = hub_info_opt
                .as_ref()
                .map(|i| i.extra_relays.as_slice())
                .unwrap_or(&[]);
            for entry in discovered_relays.iter().chain(hub_extra.iter()) {
                if relay_configs.len() >= MAX_RELAY_MAP_ENTRIES {
                    break;
                }
                let Ok(url) = entry.relay_url.parse::<RelayUrl>() else {
                    continue;
                };
                if !known_relay_urls.insert(url.clone()) {
                    continue;
                }
                // Never insert peer-contributed `RelayScope::Group` QAD certificates into the
                // global `CaTlsConfig` root store.
                let qport = if entry.scope == RelayScope::Global || url.scheme() == "https" {
                    entry.quic_port.filter(|&p| p != 0)
                } else {
                    None
                };
                if entry.scope == RelayScope::Global {
                    if let Some(cert) = entry
                        .quic_cert_der_b64
                        .as_deref()
                        .and_then(decode_qad_cert_der)
                    {
                        qad_extra_certs.push(cert);
                    }
                }
                relay_configs.push(RelayConfig::new(url, qport.map(RelayQuicConfig::new)));
            }

            // 3. Concurrently probe candidate relays (400ms cap) and sort lowest-RTT first so
            // nodes automatically attach to the physically nearest low-latency relay (e.g. 10ms
            // regional relay instead of a 160ms+ overseas Hub default relay).
            if relay_configs.len() > 1 {
                let mut probed: Vec<(Duration, usize, RelayConfig)> =
                    Vec::with_capacity(relay_configs.len());
                let mut handles = Vec::with_capacity(relay_configs.len());
                for (idx, cfg) in relay_configs.into_iter().enumerate() {
                    let probe_url = cfg.url.to_string();
                    handles.push(tokio::spawn(async move {
                        let rtt = probe_relay_tcp_rtt(&probe_url).await;
                        (rtt, idx, cfg)
                    }));
                }
                for h in handles {
                    if let Ok(item) = h.await {
                        probed.push(item);
                    }
                }
                probed.sort_by_key(|(rtt, idx, _)| (*rtt, *idx));
                if let Some((best_rtt, _, best_cfg)) = probed.first() {
                    if *best_rtt < Duration::from_secs(10) {
                        if best_cfg.url != relay_url {
                            info!(
                                from = %relay_url,
                                to = %best_cfg.url,
                                rtt_ms = best_rtt.as_millis() as u64,
                                "selected lowest-RTT Mesh relay"
                            );
                            relay_url = best_cfg.url.clone();
                        }
                    }
                }
                relay_configs = probed.into_iter().map(|(_, _, c)| c).collect();
            }
        }

        let relay_map = RelayMap::from_iter(relay_configs);

        // The visible relay set is shared with the address lookup: a Hub address answer may only
        // name a relay from this set, so a compromised or buggy Hub cannot point a lookup at an
        // arbitrary third-party relay.
        let known_relays = Arc::new(RwLock::new(known_relay_urls));

        let hub_signing_key: Option<EndpointId> = hub_info_opt
            .as_ref()
            .and_then(|info| info.hub_signing_key.as_deref())
            .and_then(|raw| raw.trim().parse::<EndpointId>().ok());

        let overlay_filter = Arc::new(OverlayFilter::detect().await);
        let fixed_quic_port = config.quic_port.filter(|&p| p > 0);
        let stun_probe = if !config.force_relay_only
            && !is_loopback_hub_url(&config.hub_url)
            && fixed_quic_port.is_none()
        {
            // Use `detect_primary_physical_v4` only for selecting the STUN probe socket interface;
            // the iroh endpoint itself binds `0.0.0.0:<port>` so it survives DHCP / Wi-Fi / 5G
            // IP transitions while preserving the exact same local UDP port.
            let primary_v4 = stun::detect_primary_physical_v4(&overlay_filter).await;
            let probe_bind_ip = primary_v4.unwrap_or(Ipv4Addr::UNSPECIFIED);
            stun::probe_external_v4(&overlay_filter, probe_bind_ip).await
        } else {
            None
        };
        let caps_arc = Arc::new(RwLock::new(config.capabilities.clone()));
        let runtime = tokio::runtime::Handle::current();

        #[derive(Clone, Copy)]
        enum IpBindMode {
            FixedPort(u16),
            StunPort,
            Default,
        }

        let make_builder = |mode: IpBindMode| {
            let lookup = HubAddressLookup::new(
                hub.clone(),
                runtime.clone(),
                relay_url.clone(),
                caps_arc.clone(),
                overlay_filter.clone(),
                known_relays.clone(),
            )
            .with_publish_allowlist(config.publish_addr_allowlist.clone());
            let mut bbr3 = Bbr3Config::default();
            // Very generous initial window (~461 KB) so cross-border high-BDP links sustain
            // throughput under 3-10% international UDP packet loss where a ~76 KB window starves
            // the pipe between loss events (BDP at 160ms RTT ~ 26 KB per Mbit/s).
            bbr3.initial_window(384 * 1200);
            // Path MTU discovery searches up to the Ethernet-sized upper bound.
            let mut mtu_discovery = MtuDiscoveryConfig::default();
            mtu_discovery.upper_bound(QUIC_PATH_MTU_MAX);
            let (keep_alive, max_idle) = effective_quic_keepalive_and_idle();
            let mut transport = QuicTransportConfig::builder()
                .congestion_controller_factory(Arc::new(bbr3))
                .keep_alive_interval(keep_alive)
                .max_concurrent_bidi_streams(VarInt::from_u32(1024))
                .stream_receive_window(VarInt::from_u32(8 * 1024 * 1024))
                .receive_window(VarInt::from_u32(32 * 1024 * 1024))
                .send_window(32 * 1024 * 1024)
                .datagram_receive_buffer_size(Some(4 * 1024 * 1024))
                .datagram_send_buffer_size(4 * 1024 * 1024)
                .initial_mtu(QUIC_PATH_MTU_FLOOR)
                .min_mtu(QUIC_PATH_MTU_FLOOR)
                // Path MTU discovery (RFC 8899) keeps the QUIC path MTU in sync with the real
                // network instead of pinning it at the 1200-byte floor. The mesh TUN advertises
                // `ASTMORA_MESH_TUN_MTU` (1380), which only fits into a single QUIC datagram
                // once the path MTU has grown to ~1420 bytes; without discovery every full-MSS
                // TCP segment (1201..1380 bytes) had to fall back to the framed uni-stream,
                // which serializes all packets of a peer behind QUIC loss recovery.
                // `initial_mtu`/`min_mtu` stay at the 1200-byte guaranteed floor, so a path that
                // cannot carry more keeps working exactly as before.
                .mtu_discovery_config(Some(mtu_discovery));
            #[cfg(windows)]
            {
                // Windows UDP GSO (`UDP_SEND_MSG_SIZE`) can silently drop or stall multi-packet
                // bursts under third-party WFP/DLP/Hyper-V filter drivers and strict-MTU gateways.
                transport = transport.enable_segmentation_offload(false);
            }
            if let Ok(idle) = max_idle.try_into() {
                transport = transport.max_idle_timeout(Some(idle));
            }
            debug!(
                mtu_floor = QUIC_PATH_MTU_FLOOR,
                mtu_max = QUIC_PATH_MTU_MAX,
                datagram_payload_floor = max_datagram_payload(QUIC_PATH_MTU_FLOOR),
                datagram_payload_max = max_datagram_payload(QUIC_PATH_MTU_MAX),
                tun_mtu = crate::proto::ASTMORA_MESH_TUN_MTU,
                "mesh QUIC transport MTU configuration"
            );
            let mut builder = Endpoint::builder(presets::Minimal)
                .secret_key(config.identity.secret_key.clone())
                .transport_config(transport.build())
                .relay_mode(RelayMode::Custom(relay_map.clone()))
                .address_lookup(lookup)
                .path_selector(Arc::new(OverlayAwarePathSelector::new(
                    overlay_filter.clone(),
                )))
                .alpns(vec![
                    ALPN_PING.to_vec(),
                    ALPN_WORKBENCH.to_vec(),
                    ALPN_XFER.to_vec(),
                    ALPN_GROUP_VOICE.to_vec(),
                    ALPN_CONTROL.to_vec(),
                    ALPN_FWD.to_vec(),
                    ALPN_TUN.to_vec(),
                ]);

            if !qad_extra_certs.is_empty() {
                builder = builder
                    .ca_tls_config(CaTlsConfig::embedded().with_extra_roots(qad_extra_certs.clone()));
            }

            if config.force_relay_only {
                builder = builder.clear_ip_transports();
            } else {
                let v4_target = match mode {
                    IpBindMode::FixedPort(port) => Some((port, &[][..])),
                    IpBindMode::StunPort => stun_probe
                        .as_ref()
                        .map(|p| (p.local_port, p.external_addrs.as_slice())),
                    IpBindMode::Default => None,
                };
                if let Some((port, external_addrs)) = v4_target {
                    let v4_bind = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port);
                    let v6_bind = SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0);
                    let v4_opts = BindOpts::default()
                        .set_prefix_len(0)
                        .set_is_default_route(true);
                    builder = builder
                        .clear_ip_transports()
                        .bind_addr_with_opts(v4_bind, v4_opts)
                        .expect("valid IPv4 bind address with /0 default route")
                        .bind_addr_with_opts(
                            v6_bind,
                            BindOpts::default().set_is_required(false),
                        )
                        .expect("valid IPv6 unspecified bind address");
                    for ext in external_addrs {
                        builder = builder.external_addr(*ext);
                    }
                }
            }
            builder
        };

        let (endpoint, applied_stun_addrs) =
            if let Some(port) = fixed_quic_port.filter(|_| !config.force_relay_only) {
                match make_builder(IpBindMode::FixedPort(port)).bind().await {
                    Ok(ep) => {
                        info!(
                            bind_ip = %Ipv4Addr::UNSPECIFIED,
                            quic_port = port,
                            "astmora-mesh bound fixed UDP QUIC port"
                        );
                        (ep, Vec::new())
                    }
                    Err(err) => {
                        warn!(
                            quic_port = port,
                            %err,
                            "binding fixed UDP QUIC port failed (port may be in use); falling back to ephemeral port"
                        );
                        let ep = make_builder(IpBindMode::Default)
                            .bind()
                            .await
                            .map_err(|e| MeshError::Bind(format!("{e:#}")))?;
                        (ep, Vec::new())
                    }
                }
            } else if stun_probe.is_some() {
                match make_builder(IpBindMode::StunPort).bind().await {
                    Ok(ep) => {
                        let applied = if let Some(ref probe) = stun_probe {
                            info!(
                                bind_ip = %Ipv4Addr::UNSPECIFIED,
                                probe_bind_ip = %probe.bind_ip,
                                local_port = probe.local_port,
                                external_addrs = ?probe.external_addrs,
                                "astmora-mesh bound UDP port with STUN-discovered external IPv4 addresses"
                            );
                            probe.external_addrs.clone()
                        } else {
                            Vec::new()
                        };
                        (ep, applied)
                    }
                    Err(err) => {
                        warn!("binding STUN-probed UDP port failed ({err:#}); falling back to ephemeral port");
                        let ep = make_builder(IpBindMode::Default)
                            .bind()
                            .await
                            .map_err(|e| MeshError::Bind(format!("{e:#}")))?;
                        (ep, Vec::new())
                    }
                }
            } else {
                let ep = make_builder(IpBindMode::Default)
                    .bind()
                    .await
                    .map_err(|e| MeshError::Bind(format!("{e:#}")))?;
                (ep, Vec::new())
            };

        // Give the endpoint a moment to attach to the self-hosted relay (and run QAD if enabled)
        // so its EndpointAddr carries the active home relay URL before publishing to Hub.
        let _ = tokio::time::timeout(Duration::from_secs(5), endpoint.online()).await;

        let addr_now = endpoint.addr();
        let publish_addr_allowlist = config.publish_addr_allowlist.clone().map(Arc::new);
        let mut initial_addrs = overlay_filter.filter_socket_addrs(addr_now.ip_addrs().copied());
        if !is_loopback_hub_url(hub.hub_url()) {
            initial_addrs.retain(|sa| !sa.ip().to_canonical().is_loopback());
        }
        let filtered_direct_addrs = filter_publish_addrs(
            initial_addrs,
            publish_addr_allowlist.as_deref().map(|v| v.as_slice()),
        );
        let initial_publish = UpdateEndpointAddrRequest {
            relay_url: addr_now
                .relay_urls()
                .next()
                .cloned()
                .unwrap_or_else(|| relay_url.clone())
                .to_string(),
            direct_addrs: filtered_direct_addrs,
            capabilities: Some(config.capabilities.clone()),
        };
        if let Err(err) = hub.publish_addr(&initial_publish).await {
            debug!("initial addr publish skipped or failed (node may not be registered yet): {err}");
        }

        let authorizer = Arc::new(MeshAuthorizer::new(endpoint.id().to_string()));
        let _ = authorizer.sync_from_hub(&hub).await;

        let workbench_handler: Arc<RwLock<Option<WorkbenchStreamHandler>>> =
            Arc::new(RwLock::new(None));
        let control_handler: Arc<RwLock<Option<ControlStreamHandler>>> =
            Arc::new(RwLock::new(None));
        let forward_handler: Arc<RwLock<Option<ForwardStreamHandler>>> =
            Arc::new(RwLock::new(None));
        let tun_handler: Arc<RwLock<Option<TunConnectionHandler>>> =
            Arc::new(RwLock::new(None));
        let group_voice_handler: Arc<RwLock<Option<GroupVoiceConnectionHandler>>> =
            Arc::new(RwLock::new(None));
        let active_conns: Arc<RwLock<HashMap<EndpointId, Vec<PooledConn>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let retired_conns: Arc<RwLock<HashMap<EndpointId, Vec<RetiredConn>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let ticket_control_conns: Arc<RwLock<HashMap<EndpointId, Vec<TicketControlConn>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let group_voice_conns: Arc<RwLock<HashMap<EndpointId, Vec<Connection>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let fwd_connect_locks: Arc<RwLock<HashMap<EndpointId, Arc<tokio::sync::Mutex<()>>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let relay_sync_lock = Arc::new(tokio::sync::Mutex::new(()));
        let boot_stun_external_addrs = Arc::new(RwLock::new(applied_stun_addrs));
        let (stop_tx, stop_rx) = watch::channel(false);

        let accept_task = tokio::spawn(run_accept_loop(
            endpoint.clone(),
            hub.clone(),
            authorizer.clone(),
            caps_arc.clone(),
            relay_url.clone(),
            hub_primary_relay.clone(),
            pinned_relay,
            known_relays.clone(),
            relay_sync_lock.clone(),
            overlay_filter.clone(),
            workbench_handler.clone(),
            control_handler.clone(),
            forward_handler.clone(),
            tun_handler.clone(),
            group_voice_handler.clone(),
            active_conns.clone(),
            retired_conns.clone(),
            ticket_control_conns.clone(),
            group_voice_conns.clone(),
            fwd_connect_locks.clone(),
            config.xfer_dest_dir.clone(),
            config.max_xfer_bytes,
            publish_addr_allowlist.clone(),
            stop_rx.clone(),
        ));
        let _ = stop_rx.borrow();

        Ok(Self {
            endpoint,
            hub,
            hub_signing_key,
            authorizer,
            capabilities: caps_arc,
            relay_url,
            hub_primary_relay,
            pinned_relay,
            known_relays,
            relay_sync_lock,
            overlay_filter,
            force_relay_only: config.force_relay_only,
            boot_stun_external_addrs,
            publish_addr_allowlist,
            workbench_handler,
            control_handler,
            forward_handler,
            tun_handler,
            group_voice_handler,
            active_conns,
            retired_conns,
            ticket_control_conns,
            group_voice_conns,
            fwd_connect_locks,
            fwd_conns_retired: Arc::new(AtomicU64::new(0)),
            stop_tx,
            accept_task,
        })
    }

    pub fn node_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    pub fn relay_url(&self) -> &RelayUrl {
        &self.relay_url
    }

    pub fn overlay_filter(&self) -> &Arc<OverlayFilter> {
        &self.overlay_filter
    }

    pub fn hub_client(&self) -> &Arc<HubClient> {
        &self.hub
    }

    pub fn hub_signing_key(&self) -> Option<EndpointId> {
        self.hub_signing_key
    }

    pub fn raw_endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn authorizer(&self) -> &Arc<MeshAuthorizer> {
        &self.authorizer
    }

    pub fn is_peer_authorized(&self, remote_node_id: &str) -> bool {
        self.authorizer.is_peer_allowed(remote_node_id)
    }

    pub fn active_relay_urls(&self) -> Vec<RelayUrl> {
        let mut urls: Vec<RelayUrl> = self
            .known_relays
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        urls.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        urls
    }

    /// Refreshes the endpoint's live `RelayMap` from Hub (`GET /api/v1/relays`) so newly online
    /// peer-contributed or global edge relays are picked up for latency-based auto-selection and
    /// offline relays are cleanly removed.
    pub async fn sync_relays(&self) -> Result<usize, MeshError> {
        if self.pinned_relay {
            return Ok(self
                .known_relays
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .len());
        }
        sync_relays_from_hub(
            &self.endpoint,
            &self.hub,
            &self.hub_primary_relay,
            &self.known_relays,
            &self.relay_sync_lock,
        )
        .await
    }

    pub fn set_workbench_handler(&self, handler: Option<WorkbenchStreamHandler>) {
        *self
            .workbench_handler
            .write()
            .unwrap_or_else(|e| e.into_inner()) = handler;
    }

    pub fn set_control_handler(&self, handler: Option<ControlStreamHandler>) {
        *self
            .control_handler
            .write()
            .unwrap_or_else(|e| e.into_inner()) = handler;
    }

    pub fn set_forward_handler(&self, handler: Option<ForwardStreamHandler>) {
        *self
            .forward_handler
            .write()
            .unwrap_or_else(|e| e.into_inner()) = handler;
    }

    pub fn set_tun_handler(&self, handler: Option<TunConnectionHandler>) {
        *self
            .tun_handler
            .write()
            .unwrap_or_else(|e| e.into_inner()) = handler;
    }

    pub fn set_group_voice_handler(&self, handler: Option<GroupVoiceConnectionHandler>) {
        *self
            .group_voice_handler
            .write()
            .unwrap_or_else(|e| e.into_inner()) = handler;
    }

    /// Connects a dedicated `/astmora/group-voice/1` QUIC session (datagrams + control bi-stream)
    /// to another group member's Mesh node. Cross-account group members without a pre-existing
    /// Mesh peer grant are still dialed directly and verified fail-closed against active group
    /// membership on the callee's handshake handler.
    pub async fn connect_group_voice(&self, peer: EndpointId) -> Result<Connection, MeshError> {
        let conn = self
            .endpoint
            .connect(peer, ALPN_GROUP_VOICE)
            .await
            .map_err(|e| MeshError::Connect(format!("{e:#}")))?;
        {
            let mut guard = self
                .group_voice_conns
                .write()
                .unwrap_or_else(|e| e.into_inner());
            let list = guard.entry(peer).or_default();
            list.retain(|c| c.close_reason().is_none());
            list.push(conn.clone());
        }
        Ok(conn)
    }

    /// Connects a dedicated `/astmora/tun/1` QUIC session to a trusted same-account or
    /// same-Mesh-group peer for optional L3 virtual NIC packet forwarding.
    pub async fn connect_tun(&self, peer: EndpointId) -> Result<Connection, MeshError> {
        self.connect(peer, ALPN_TUN).await
    }

    /// Connects a dedicated `/astmora/tun/1` QUIC session to a HubNet peer verified on-demand
    /// by [`crate::tun::MeshTunRouter`]. Does NOT insert into `active_conns` so periodic Personal
    /// Mesh authorization syncs never terminate active HubNet L3 TUN sessions.
    pub async fn connect_hubnet_tun(&self, peer: EndpointId) -> Result<Connection, MeshError> {
        self.endpoint
            .connect(peer, ALPN_TUN)
            .await
            .map_err(|e| MeshError::Connect(format!("{e:#}")))
    }

    /// Drops `conn` from the pooled connection list WITHOUT closing it: it may still be
    /// multiplexing live Exit or control flows, and quinn keeps a connection alive until its last
    /// stream (and last handle) is dropped, closing it implicitly at that point.
    ///
    /// The handle is parked in `retired_conns` instead of being forgotten, so a later peer
    /// revocation or privilege downgrade can still close the connection.
    fn retire_pooled_conn(&self, peer: EndpointId, conn: &Connection) {
        let dead_id = conn.stable_id();
        let mut retired: Option<PooledConn> = None;
        {
            let mut guard = self.active_conns.write().unwrap_or_else(|e| e.into_inner());
            if let Some(list) = guard.get_mut(&peer) {
                list.retain(|c| {
                    let keep = c.stable_id() != dead_id && c.close_reason().is_none();
                    if !keep && c.stable_id() == dead_id {
                        retired = Some(c.clone());
                    }
                    keep
                });
                if list.is_empty() {
                    guard.remove(&peer);
                }
            }
        }
        if let Some(pooled) = retired {
            self.park_retired_conn(peer, pooled);
        }
    }

    /// Parks a retired-but-alive connection so it stays tracked (and therefore revocable)
    /// without being handed out for new flows. Expired (> 60s) or excess (> 8/peer) retired
    /// connections are closed and dropped.
    fn park_retired_conn(&self, peer: EndpointId, pooled: PooledConn) {
        if pooled.conn.close_reason().is_some() {
            return;
        }
        let expired_to_close = {
            let mut guard = self.retired_conns.write().unwrap_or_else(|e| e.into_inner());
            let list = guard.entry(peer).or_default();
            if !list
                .iter()
                .any(|c| c.conn.stable_id() == pooled.conn.stable_id())
            {
                if pooled.conn.alpn() == ALPN_FWD && pooled.is_outbound() {
                    self.fwd_conns_retired.fetch_add(1, Ordering::Relaxed);
                }
                list.push(RetiredConn {
                    conn: pooled.conn,
                    retired_at: Instant::now(),
                    direction: pooled.direction,
                    captured_auth: pooled.captured_auth,
                });
            }
            prune_retired_conns(&mut guard, Instant::now())
        };
        for conn in expired_to_close {
            if conn.close_reason().is_none() {
                conn.close(0u32.into(), b"retired conn expired");
            }
        }
    }

    /// Returns a live pooled `/astmora/fwd/1` QUIC connection to `peer`, establishing one with
    /// per-peer singleflight deduplication so bursts of concurrent Exit/Jump flows (e.g. YouTube
    /// video segments, thumbnails, and DNS queries) multiplex over a single warmed-up BBRv3 P2P
    /// connection instead of spawning dozens of cold handshakes.
    async fn get_or_connect_forward_conn(&self, peer: EndpointId) -> Result<Connection, MeshError> {
        let peer_str = peer.to_string();
        if self.authorizer.authorize_outbound(&peer_str, ALPN_FWD).is_none() {
            let _ = self.authorizer.sync_from_hub(&self.hub).await;
            if self.authorizer.authorize_outbound(&peer_str, ALPN_FWD).is_none() {
                return Err(MeshError::Unauthorized);
            }
        }

        let find_usable = || -> Option<Connection> {
            let guard = self.active_conns.read().unwrap_or_else(|e| e.into_inner());
            let list = guard.get(&peer)?;
            // Every entry carries its OWN age and direction: outbound `open_bi()` strictly reuses
            // outbound connections and never hijacks an inbound peer connection.
            let entries: Vec<FwdPoolEntry> = list
                .iter()
                .map(|c| FwdPoolEntry {
                    is_fwd: c.alpn() == ALPN_FWD,
                    is_outbound: c.is_outbound(),
                    alive: c.close_reason().is_none(),
                    direct: c.close_reason().is_none()
                        && matches!(observe_selected_path(c), PathKind::Direct(_)),
                    age: c.age(),
                })
                .collect();
            match select_fwd_pool(&entries, self.force_relay_only) {
                FwdPoolChoice::Reuse(idx) => Some(list[idx].conn.clone()),
                FwdPoolChoice::Redial => None,
            }
        };

        if let Some(conn) = find_usable() {
            return Ok(conn);
        }

        // Singleflight per peer so concurrent flows share one handshake.
        let lock = {
            let mut locks = self
                .fwd_connect_locks
                .write()
                .unwrap_or_else(|e| e.into_inner());
            locks
                .entry(peer)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let _guard = lock.lock().await;

        if let Some(conn) = find_usable() {
            return Ok(conn);
        }

        // Retire stale outbound pooled ALPN_FWD connections before establishing a fresh one.
        // Retired connections are only dropped from the pool and NEVER force-closed immediately:
        // they may still be multiplexing live Exit flows. They are parked in `retired_conns` so a
        // peer revocation or age limit can still close them.
        {
            let mut retired: Vec<PooledConn> = Vec::new();
            {
                let mut guard = self.active_conns.write().unwrap_or_else(|e| e.into_inner());
                if let Some(list) = guard.get_mut(&peer) {
                    list.retain(|c| {
                        let keep = !should_retire_from_fwd_pool(
                            c.alpn(),
                            c.is_outbound(),
                            c.close_reason().is_some(),
                        );
                        if !keep && c.close_reason().is_none() {
                            retired.push(c.clone());
                        }
                        keep
                    });
                    if list.is_empty() {
                        guard.remove(&peer);
                    }
                }
            }
            for pooled in retired {
                self.park_retired_conn(peer, pooled);
            }
        }

        let conn = self.connect(peer, ALPN_FWD).await?;
        if !self.force_relay_only && matches!(observe_selected_path(&conn), PathKind::Relay(_)) {
            let deadline = Instant::now() + Duration::from_millis(350);
            while Instant::now() < deadline {
                if matches!(observe_selected_path(&conn), PathKind::Direct(_)) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
        info!(
            %peer,
            path = %describe_path(&observe_selected_path(&conn)),
            "established pooled ALPN_FWD connection"
        );
        Ok(conn)
    }

    /// Pre-warms the pooled `/astmora/fwd/1` QUIC connection to `peer` (e.g. active Exit Node)
    /// so the very first DNS query and TCP connection open at 0-RTT over Direct UDP.
    pub async fn warm_forward_connection(&self, peer: EndpointId) -> Result<PathKind, MeshError> {
        let conn = self.get_or_connect_forward_conn(peer).await?;
        Ok(observe_selected_path(&conn))
    }

    /// Notifies the underlying `iroh` endpoint of a physical network transition (e.g. Android
    /// WiFi <-> 5G/Cellular switch or Doze wakeup), clearing stale boot-time STUN external
    /// addresses, evicting stale pooled `/astmora/fwd/1` connections so new Exit/Jump streams
    /// reconnect immediately, and scheduling a delayed address republish to Hub.
    pub async fn notify_network_change(&self) {
        let stale_ext_addrs: Vec<SocketAddr> = {
            let mut guard = self
                .boot_stun_external_addrs
                .write()
                .unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        for addr in &stale_ext_addrs {
            let removed = self.endpoint.remove_external_addr(addr).await;
            debug!(
                %addr,
                removed,
                "removed boot-time STUN external addr before network_change"
            );
        }
        self.endpoint.network_change().await;
        let stale_fwd: Vec<Connection> = {
            let mut guard = self.active_conns.write().unwrap_or_else(|e| e.into_inner());
            let mut evicted = Vec::new();
            for conns in guard.values_mut() {
                conns.retain(|c| {
                    if c.close_reason().is_some() || c.alpn() == ALPN_FWD {
                        evicted.push(c.conn.clone());
                        false
                    } else {
                        true
                    }
                });
            }
            guard.retain(|_, conns| !conns.is_empty());
            evicted
        };
        for conn in stale_fwd {
            if conn.close_reason().is_none() {
                conn.close(0u32.into(), b"network change");
            }
        }
        // Delay republishing slightly (300ms) so iroh's network rebind & QAD observe post-transition
        // addresses instead of publishing stale pre-transition ones.
        let endpoint = self.endpoint.clone();
        let hub = self.hub.clone();
        let capabilities = self.capabilities.clone();
        let relay_url = self.relay_url.clone();
        let overlay_filter = self.overlay_filter.clone();
        let publish_addr_allowlist = self.publish_addr_allowlist.clone();
        let mut stop_rx = self.stop_tx.subscribe();
        tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(300)) => {}
                _ = stop_rx.changed() => return,
            }
            if *stop_rx.borrow() {
                return;
            }
            if let Err(err) = publish_endpoint_addr(
                &endpoint,
                &hub,
                &capabilities,
                &relay_url,
                &overlay_filter,
                publish_addr_allowlist.as_deref().map(|v| v.as_slice()),
            )
            .await
            {
                debug!(%err, "delayed post-network-change addr publish failed");
            }
        });
    }

    /// Opens an encrypted P2P TCP port-forwarding bi-stream (`/astmora/fwd/1`) to a trusted
    /// same-account or same-Mesh-group peer, multiplexing over a pooled persistent QUIC session.
    pub async fn open_forward_stream(
        &self,
        peer: EndpointId,
    ) -> Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream), MeshError> {
        let (send, recv, _) = self.open_forward_stream_with_conn(peer).await?;
        Ok((send, recv))
    }

    /// Same as [`Self::open_forward_stream`], also returning the underlying pooled `Connection`
    /// so callers can retire that exact connection via [`Self::retire_forward_conn`] if the peer
    /// stops answering on it (e.g. a silent UDP NAT drop before QUIC's 60s idle timeout fires).
    pub async fn open_forward_stream_with_conn(
        &self,
        peer: EndpointId,
    ) -> Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream, Connection), MeshError> {
        let conn = self.get_or_connect_forward_conn(peer).await?;
        match tokio::time::timeout(FWD_OPEN_BI_TIMEOUT, conn.open_bi()).await {
            Ok(Ok((send, recv))) => return Ok((send, recv, conn)),
            Ok(Err(err)) => {
                debug!(%peer, %err, "pooled ALPN_FWD open_bi failed; retiring conn and retrying once");
            }
            Err(_) => {
                warn!(%peer, "pooled ALPN_FWD open_bi timed out; retiring conn and retrying once");
            }
        }
        // Retire instead of closing: other Exit flows may still be multiplexed on this connection.
        self.retire_pooled_conn(peer, &conn);
        let fresh = self.get_or_connect_forward_conn(peer).await?;
        match tokio::time::timeout(FWD_OPEN_BI_TIMEOUT, fresh.open_bi()).await {
            Ok(Ok((send, recv))) => Ok((send, recv, fresh)),
            Ok(Err(err)) => Err(MeshError::Stream(err.to_string())),
            Err(_) => Err(MeshError::Stream(format!(
                "open_bi timed out after {:?}",
                FWD_OPEN_BI_TIMEOUT
            ))),
        }
    }

    /// Total number of outbound pooled `/astmora/fwd/1` connections retired by this node
    /// (due to open_bi/response timeout, relay-to-direct redial, or health-probe failures).
    pub fn fwd_conns_retired_total(&self) -> u64 {
        self.fwd_conns_retired.load(Ordering::Relaxed)
    }

    /// Inspects the currently reusable outbound `/astmora/fwd/1` connection to `peer`, if any,
    /// returning its selected path (`direct:...` / `relay:...`) and age in seconds.
    pub fn inspect_forward_pool(&self, peer: EndpointId) -> Option<ForwardPoolSnapshot> {
        let guard = self.active_conns.read().unwrap_or_else(|e| e.into_inner());
        let list = guard.get(&peer)?;
        let entries: Vec<FwdPoolEntry> = list
            .iter()
            .map(|c| FwdPoolEntry {
                is_fwd: c.alpn() == ALPN_FWD,
                is_outbound: c.is_outbound(),
                alive: c.close_reason().is_none(),
                direct: c.close_reason().is_none()
                    && matches!(observe_selected_path(c), PathKind::Direct(_)),
                age: c.age(),
            })
            .collect();
        match select_fwd_pool(&entries, self.force_relay_only) {
            FwdPoolChoice::Reuse(idx) => {
                let conn = &list[idx];
                Some(ForwardPoolSnapshot {
                    path: describe_path(&observe_selected_path(conn)),
                    age_secs: conn.age().as_secs(),
                })
            }
            FwdPoolChoice::Redial => None,
        }
    }

    /// Non-destructively retires one pooled `/astmora/fwd/1` connection so future streams dial a
    /// fresh QUIC session while any healthy in-flight streams on `conn` continue undisturbed.
    pub fn retire_forward_conn(&self, peer: EndpointId, conn: &Connection) {
        self.retire_pooled_conn(peer, conn);
    }

    /// Non-destructively retires all outbound pooled `/astmora/fwd/1` connections to `peer`
    /// (e.g. when a health probe or forward handshake detects that the peer path went silent).
    pub fn retire_forward_conns_for_peer(&self, peer: EndpointId) {
        let mut retired: Vec<PooledConn> = Vec::new();
        {
            let mut guard = self.active_conns.write().unwrap_or_else(|e| e.into_inner());
            if let Some(list) = guard.get_mut(&peer) {
                list.retain(|c| {
                    let keep = !should_retire_from_fwd_pool(
                        c.alpn(),
                        c.is_outbound(),
                        c.close_reason().is_some(),
                    );
                    if !keep && c.close_reason().is_none() {
                        retired.push(c.clone());
                    }
                    keep
                });
                if list.is_empty() {
                    guard.remove(&peer);
                }
            }
        }
        for pooled in retired {
            self.park_retired_conn(peer, pooled);
        }
    }

    pub fn set_capabilities(&self, caps: DeviceCapabilitiesDto) {
        *self
            .capabilities
            .write()
            .unwrap_or_else(|e| e.into_inner()) = caps;
    }

    pub async fn publish_now(&self) -> Result<(), MeshError> {
        publish_endpoint_addr(
            &self.endpoint,
            &self.hub,
            &self.capabilities,
            &self.relay_url,
            &self.overlay_filter,
            self.publish_addr_allowlist.as_deref().map(|v| v.as_slice()),
        )
        .await
    }

    /// Refreshes local authorization cache from Hub and immediately kicks any active QUIC
    /// connections whose remote peer is no longer permitted or has been downgraded (or all
    /// connections if this node itself has been revoked).
    pub async fn sync_authorizations(&self) -> Result<(), MeshError> {
        sync_authorizations_and_kick(
            &self.hub,
            &self.authorizer,
            &self.active_conns,
            &self.retired_conns,
            &self.ticket_control_conns,
            &self.group_voice_conns,
            &self.fwd_connect_locks,
        )
        .await
    }

    pub fn disconnect_peer(&self, peer: EndpointId) {
        let conns = self
            .active_conns
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&peer)
            .unwrap_or_default();
        // Retired connections belong to the peer as well and must not outlive the disconnect.
        let retired = self
            .retired_conns
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&peer)
            .unwrap_or_default();
        let gvoice = self
            .group_voice_conns
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&peer)
            .unwrap_or_default();
        for conn in conns
            .into_iter()
            .map(|c| c.conn)
            .chain(retired.into_iter().map(|r| r.conn))
            .chain(gvoice)
        {
            conn.close(403u32.into(), b"disconnected");
        }
    }

    /// Closes standalone ticket-authenticated `/astmora/control/1` connections to/from `peer`
    /// (used when a host manually disconnects a session or rotates its permanent invite code).
    pub fn disconnect_ticket_peer(&self, peer: EndpointId) {
        let conns = self
            .ticket_control_conns
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&peer)
            .unwrap_or_default();
        for entry in conns {
            entry.conn.close(403u32.into(), b"control session revoked");
        }
    }

    pub async fn connect(&self, peer: EndpointId, alpn: &[u8]) -> Result<Connection, MeshError> {
        let peer_str = peer.to_string();
        if self.authorizer.authorize_outbound(&peer_str, alpn).is_none() {
            let _ = self.authorizer.sync_from_hub(&self.hub).await;
            if self.authorizer.authorize_outbound(&peer_str, alpn).is_none() {
                return Err(MeshError::Unauthorized);
            }
        }
        let conn = self
            .endpoint
            .connect(peer, alpn)
            .await
            .map_err(|e| MeshError::Connect(format!("{e:#}")))?;
        self.track_outbound_connection(peer, conn.clone());
        Ok(conn)
    }

    fn track_outbound_connection(&self, peer: EndpointId, conn: Connection) {
        let mut guard = self.active_conns.write().unwrap_or_else(|e| e.into_inner());
        let list = guard.entry(peer).or_default();
        list.retain(|c| c.close_reason().is_none());
        list.push(PooledConn::new_outbound(conn));
    }

    pub async fn ping(&self, peer: EndpointId) -> Result<PingReport, MeshError> {
        let peer_str = peer.to_string();
        let existing = if self
            .authorizer
            .authorize_outbound(&peer_str, ALPN_PING)
            .is_some()
        {
            let guard = self.active_conns.read().unwrap_or_else(|e| e.into_inner());
            guard.get(&peer).and_then(|list| {
                list.iter()
                    .rev()
                    .find(|c| {
                        c.is_outbound()
                            && c.close_reason().is_none()
                            && c.alpn() == ALPN_PING
                    })
                    .map(|c| c.conn.clone())
            })
        } else {
            None
        };

        let (conn, first) = if let Some(cached) = existing {
            match Self::send_ping_once_with_timeout(&cached, CACHED_PING_IO_TIMEOUT).await {
                Ok(report) => (cached, report),
                Err(_) => {
                    let dead_id = cached.stable_id();
                    cached.close(0u32.into(), b"ping conn stale");
                    {
                        let mut guard = self.active_conns.write().unwrap_or_else(|e| e.into_inner());
                        if let Some(list) = guard.get_mut(&peer) {
                            list.retain(|c| c.stable_id() != dead_id && c.close_reason().is_none());
                            if list.is_empty() {
                                guard.remove(&peer);
                            }
                        }
                    }
                    let fresh = self.connect(peer, ALPN_PING).await?;
                    let report = Self::send_ping_once_with_timeout(&fresh, FRESH_PING_IO_TIMEOUT).await?;
                    (fresh, report)
                }
            }
        } else {
            let fresh = self.connect(peer, ALPN_PING).await?;
            let report = Self::send_ping_once_with_timeout(&fresh, FRESH_PING_IO_TIMEOUT).await?;
            (fresh, report)
        };

        // When a fresh cross-NAT connection initially establishes over Relay, give iroh's
        // background QUIC NAT traversal (hole-punching) a brief window to promote a direct path,
        // then re-measure once so `astmora mesh ping` reports the true steady-state P2P path/RTT.
        if !self.force_relay_only && matches!(first.path_kind, PathKind::Relay(_)) {
            let deadline = Instant::now() + PING_DIRECT_UPGRADE_WAIT;
            while Instant::now() < deadline {
                if matches!(observe_selected_path(&conn), PathKind::Direct(_)) {
                    if let Ok(upgraded) =
                        Self::send_ping_once_with_timeout(&conn, CACHED_PING_IO_TIMEOUT).await
                    {
                        return Ok(upgraded);
                    }
                    break;
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        }

        Ok(first)
    }

    async fn send_ping_once_with_timeout(
        conn: &Connection,
        io_timeout: Duration,
    ) -> Result<PingReport, MeshError> {
        tokio::time::timeout(io_timeout, async {
            let started = Instant::now();
            let (mut send, mut recv) = conn
                .open_bi()
                .await
                .map_err(|e| MeshError::Stream(format!("{e:#}")))?;

            let req = PingRequest {
                nonce: Uuid::new_v4().to_string(),
                client_ts_ms: Utc::now().timestamp_millis(),
            };
            let req_bytes =
                serde_json::to_vec(&req).map_err(|e| MeshError::Stream(e.to_string()))?;
            send.write_all(&req_bytes)
                .await
                .map_err(|e| MeshError::Stream(e.to_string()))?;
            send.finish().map_err(|e| MeshError::Stream(e.to_string()))?;

            let resp_bytes = recv
                .read_to_end(16 * 1024)
                .await
                .map_err(|e| MeshError::Stream(e.to_string()))?;
            let resp: PingResponse = serde_json::from_slice(&resp_bytes)
                .map_err(|e| MeshError::Stream(format!("invalid ping response: {e}")))?;

            let rtt_ms = started.elapsed().as_millis() as u64;
            let path_kind = observe_selected_path(conn);
            Ok(PingReport {
                rtt_ms,
                path_kind,
                server_observed_path: resp.observed_path,
            })
        })
        .await
        .map_err(|_| MeshError::Stream(format!("ping timed out after {io_timeout:?}")))?
    }

    pub async fn open_workbench_tunnel(&self, peer: EndpointId) -> Result<LoopbackTunnel, MeshError> {
        let conn = self.connect(peer, ALPN_WORKBENCH).await?;
        let endpoint = self.endpoint.clone();
        let authorizer = self.authorizer.clone();
        let hub = self.hub.clone();
        let active_conns = self.active_conns.clone();
        let reconnect: TunnelReconnectFn = Arc::new(move || {
            let endpoint = endpoint.clone();
            let authorizer = authorizer.clone();
            let hub = hub.clone();
            let active_conns = active_conns.clone();
            Box::pin(async move {
                let peer_str = peer.to_string();
                if authorizer
                    .authorize_outbound(&peer_str, ALPN_WORKBENCH)
                    .is_none()
                {
                    let _ = authorizer.sync_from_hub(&hub).await;
                    if authorizer
                        .authorize_outbound(&peer_str, ALPN_WORKBENCH)
                        .is_none()
                    {
                        return Err("peer not authorized for workbench tunnel".to_owned());
                    }
                }
                let fresh = endpoint
                    .connect(peer, ALPN_WORKBENCH)
                    .await
                    .map_err(|e| format!("{e:#}"))?;
                {
                    let mut guard = active_conns.write().unwrap_or_else(|e| e.into_inner());
                    let list = guard.entry(peer).or_default();
                    list.retain(|c| c.close_reason().is_none());
                    list.push(PooledConn::new_outbound(fresh.clone()));
                }
                Ok(fresh)
            })
        });
        Ok(LoopbackTunnel::start_with_reconnect(conn, Some(reconnect)).await?)
    }

    pub async fn send_file(
        &self,
        peer: EndpointId,
        src_path: &Path,
        transfer_id: &str,
    ) -> Result<XferComplete, MeshError> {
        let conn = self.connect(peer, ALPN_XFER).await?;
        let res = match tokio::time::timeout(OPEN_BI_TIMEOUT, conn.open_bi()).await {
            Ok(Ok((send, recv))) => xfer::send_file_stream(send, recv, src_path, transfer_id)
                .await
                .map_err(MeshError::from),
            Ok(Err(e)) => Err(MeshError::Stream(format!("{e:#}"))),
            Err(_) => Err(MeshError::Stream(format!(
                "xfer open_bi timed out after {OPEN_BI_TIMEOUT:?}"
            ))),
        };
        // Never leak ephemeral `ALPN_XFER` connections indefinitely with 5s keepalives.
        let conn_id = conn.stable_id();
        conn.close(0u32.into(), b"xfer done");
        {
            let mut guard = self.active_conns.write().unwrap_or_else(|e| e.into_inner());
            if let Some(list) = guard.get_mut(&peer) {
                list.retain(|c| c.stable_id() != conn_id && c.close_reason().is_none());
                if list.is_empty() {
                    guard.remove(&peer);
                }
            }
        }
        res
    }

    /// Opens a bidirectional QUIC stream on `/astmora/control/1` to `peer`, reusing an
    /// existing live control connection when available so rapid RPCs and input events
    /// avoid repeated QUIC handshakes.
    pub async fn open_control_stream(
        &self,
        peer: EndpointId,
    ) -> Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream), MeshError> {
        let (send, recv, _) = self.open_control_stream_with_conn(peer).await?;
        Ok((send, recv))
    }

    /// Opens a bidirectional QUIC stream on `/astmora/control/1` to `peer` and also returns
    /// the underlying `Connection` for live path (Direct vs Relay) and QUIC RTT inspection.
    pub async fn open_control_stream_with_conn(
        &self,
        peer: EndpointId,
    ) -> Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream, Connection), MeshError> {
        let peer_str = peer.to_string();
        if self
            .authorizer
            .authorize_outbound(&peer_str, ALPN_CONTROL)
            .is_none()
        {
            let _ = self.authorizer.sync_from_hub(&self.hub).await;
            if self
                .authorizer
                .authorize_outbound(&peer_str, ALPN_CONTROL)
                .is_none()
            {
                return Err(MeshError::Unauthorized);
            }
        }
        let (existing, peer_has_direct_other) = {
            let guard = self.active_conns.read().unwrap_or_else(|e| e.into_inner());
            let list = guard.get(&peer);
            let existing = list.and_then(|conns| {
                conns
                    .iter()
                    .rev()
                    .find(|c| {
                        c.is_outbound()
                            && c.close_reason().is_none()
                            && c.alpn() == ALPN_CONTROL
                    })
                    .cloned()
            });
            let direct_other = list.is_some_and(|conns| {
                conns.iter().any(|c| {
                    c.close_reason().is_none()
                        && matches!(observe_selected_path(c), PathKind::Direct(_))
                })
            });
            (existing, direct_other)
        };
        if let Some(pooled) = existing {
            let stuck_on_relay = !self.force_relay_only
                && peer_has_direct_other
                && pooled.age() >= FWD_REDIAL_MIN_AGE
                && matches!(observe_selected_path(&pooled), PathKind::Relay(_));
            if !stuck_on_relay {
                match tokio::time::timeout(Duration::from_millis(1500), pooled.open_bi()).await {
                    Ok(Ok((send, recv))) => return Ok((send, recv, pooled.conn)),
                    Ok(Err(err)) => {
                        debug!(%peer, %err, "cached ALPN_CONTROL open_bi failed; retiring conn");
                    }
                    Err(_) => {
                        warn!(%peer, "cached ALPN_CONTROL open_bi timed out; retiring conn");
                    }
                }
            } else {
                info!(%peer, "cached ALPN_CONTROL connection stuck on relay while peer is direct; retiring and reconnecting");
            }
            // Retire instead of force-closing so an in-flight control video stream is not aborted.
            self.retire_pooled_conn(peer, &pooled.conn);
        }
        let conn = self.connect(peer, ALPN_CONTROL).await?;
        // If a brand-new control connection initially connects via Relay while direct P2P is
        // allowed, give iroh a brief 350ms head-start for NAT punch so live video streams start
        // on the low-latency direct path instead of stalling on Relay.
        if !self.force_relay_only && matches!(observe_selected_path(&conn), PathKind::Relay(_)) {
            let deadline = Instant::now() + Duration::from_millis(350);
            while Instant::now() < deadline {
                if matches!(observe_selected_path(&conn), PathKind::Direct(_)) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(35)).await;
            }
        }
        info!(%peer, path = %describe_path(&observe_selected_path(&conn)), "opened ALPN_CONTROL stream");
        let (send, recv) = match tokio::time::timeout(OPEN_BI_TIMEOUT, conn.open_bi()).await {
            Ok(Ok(pair)) => pair,
            Ok(Err(e)) => return Err(MeshError::Stream(format!("{e:#}"))),
            Err(_) => {
                return Err(MeshError::Stream(format!(
                    "control open_bi timed out after {OPEN_BI_TIMEOUT:?}"
                )))
            }
        };
        Ok((send, recv, conn))
    }

    /// Opens a standalone `/astmora/control/1` QUIC bi-stream directly to an explicit
    /// `NodeAddrResponse` returned by invite redemption, WITHOUT querying Mesh discovery or
    /// adding the target host into `MeshAuthorizer` / `/api/v1/nodes`.
    pub async fn open_control_stream_direct(
        &self,
        target_addr: &NodeAddrResponse,
    ) -> Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream), MeshError> {
        let (send, recv, _) = self.open_control_stream_direct_with_conn(target_addr).await?;
        Ok((send, recv))
    }

    /// Opens a standalone `/astmora/control/1` QUIC bi-stream directly to an explicit
    /// `NodeAddrResponse` and also returns the underlying `Connection` for live path/RTT inspection.
    pub async fn open_control_stream_direct_with_conn(
        &self,
        target_addr: &NodeAddrResponse,
    ) -> Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream, Connection), MeshError> {
        let peer: EndpointId = target_addr
            .node_id
            .trim()
            .parse()
            .map_err(|e| MeshError::Connect(format!("invalid target node_id: {e}")))?;

        let existing = {
            let guard = self
                .ticket_control_conns
                .read()
                .unwrap_or_else(|e| e.into_inner());
            guard.get(&peer).and_then(|list| {
                list.iter()
                    .rev()
                    .find(|c| {
                        c.direction == ConnDirection::Outbound
                            && c.conn.close_reason().is_none()
                            && c.conn.alpn() == ALPN_CONTROL
                    })
                    .map(|c| c.conn.clone())
            })
        };
        if let Some(conn) = existing {
            match tokio::time::timeout(Duration::from_millis(1500), conn.open_bi()).await {
                Ok(Ok((send, recv))) => return Ok((send, recv, conn)),
                _ => {
                    let dead_id = conn.stable_id();
                    conn.close(0u32.into(), b"direct control stream stale");
                    let mut guard = self
                        .ticket_control_conns
                        .write()
                        .unwrap_or_else(|e| e.into_inner());
                    if let Some(list) = guard.get_mut(&peer) {
                        list.retain(|c| {
                            c.conn.stable_id() != dead_id && c.conn.close_reason().is_none()
                        });
                        if list.is_empty() {
                            guard.remove(&peer);
                        }
                    }
                }
            }
        }

        let mut transport_addrs: Vec<TransportAddr> = Vec::new();
        let raw_relay = target_addr.relay_url.trim();
        if !raw_relay.is_empty() {
            if let Ok(relay_url) = raw_relay.parse::<RelayUrl>() {
                let known = self
                    .known_relays
                    .read()
                    .unwrap_or_else(|e| e.into_inner());
                let relay_allowed = known.is_empty()
                    || relay_url.signature_canonical().is_some_and(|canon| {
                        known
                            .iter()
                            .filter_map(|k| k.signature_canonical())
                            .any(|k| k == canon)
                    });
                if relay_allowed {
                    transport_addrs.push(TransportAddr::Relay(relay_url));
                } else {
                    warn!(
                        %peer,
                        relay = %raw_relay,
                        "ignoring direct control target relay outside known_relays"
                    );
                }
            }
        }
        if !self.force_relay_only {
            for ip in self
                .overlay_filter
                .filter_socket_addrs(target_addr.direct_addrs.iter().copied())
            {
                transport_addrs.push(TransportAddr::Ip(ip));
            }
        }
        if transport_addrs.is_empty() {
            return Err(MeshError::Connect(format!(
                "no usable transport address for direct control target {peer}"
            )));
        }
        let endpoint_addr = EndpointAddr::from_parts(peer, transport_addrs);
        let conn = self
            .endpoint
            .connect(endpoint_addr, ALPN_CONTROL)
            .await
            .map_err(|e| MeshError::Connect(format!("{e:#}")))?;

        if !self.force_relay_only && matches!(observe_selected_path(&conn), PathKind::Relay(_)) {
            let deadline = Instant::now() + Duration::from_millis(350);
            while Instant::now() < deadline {
                if matches!(observe_selected_path(&conn), PathKind::Direct(_)) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(35)).await;
            }
        }

        {
            let mut guard = self
                .ticket_control_conns
                .write()
                .unwrap_or_else(|e| e.into_inner());
            let list = guard.entry(peer).or_default();
            list.retain(|c| c.conn.close_reason().is_none());
            list.push(TicketControlConn {
                conn: conn.clone(),
                direction: ConnDirection::Outbound,
            });
        }

        info!(%peer, path = %describe_path(&observe_selected_path(&conn)), "opened direct ticket ALPN_CONTROL stream");
        let (send, recv) = match tokio::time::timeout(OPEN_BI_TIMEOUT, conn.open_bi()).await {
            Ok(Ok(pair)) => pair,
            Ok(Err(e)) => return Err(MeshError::Stream(format!("{e:#}"))),
            Err(_) => {
                return Err(MeshError::Stream(format!(
                    "direct control open_bi timed out after {OPEN_BI_TIMEOUT:?}"
                )))
            }
        };
        Ok((send, recv, conn))
    }

    pub async fn shutdown(self) {
        let _ = self.stop_tx.send(true);
        {
            let mut gvoice = self
                .group_voice_conns
                .write()
                .unwrap_or_else(|e| e.into_inner());
            for conns in gvoice.values() {
                for conn in conns {
                    conn.close(0u32.into(), b"node shutdown");
                }
            }
            gvoice.clear();
        }
        self.endpoint.close().await;
        let _ = self.accept_task.await;
    }
}

pub fn observe_connection_path(conn: &Connection) -> (PathKind, Option<u32>) {
    let paths = conn.paths();
    let selected = paths
        .iter()
        .find(|p| p.is_selected())
        .or_else(|| paths.iter().next());
    match selected {
        Some(path) => {
            let kind = match path.remote_addr() {
                TransportAddr::Ip(addr) => PathKind::Direct(addr.to_string()),
                TransportAddr::Relay(url) => PathKind::Relay(url.to_string()),
                other => PathKind::Unknown.tap_label(format!("{other:?}")),
            };
            let rtt_ms = Some(path.rtt().as_millis().min(u32::MAX as u128) as u32);
            (kind, rtt_ms)
        }
        None => (PathKind::Unknown, None),
    }
}

fn observe_selected_path(conn: &Connection) -> PathKind {
    observe_connection_path(conn).0
}

trait UnknownLabelExt {
    fn tap_label(self, _label: String) -> Self;
}
impl UnknownLabelExt for PathKind {
    fn tap_label(self, _label: String) -> Self {
        self
    }
}

fn describe_path(kind: &PathKind) -> String {
    match kind {
        PathKind::Direct(addr) => format!("direct:{addr}"),
        PathKind::Relay(url) => format!("relay:{url}"),
        PathKind::Unknown => "unknown".into(),
    }
}

/// How long a pooled ALPN_FWD connection is reused before being re-dialed when another
/// connection to the same peer is already Direct but this one is still stuck on Relay.
const FWD_REDIAL_MIN_AGE: Duration = Duration::from_secs(5);
/// Deadline for a single `open_bi()` on a pooled ALPN_FWD connection.
const FWD_OPEN_BI_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FwdPoolDecision {
    /// Hand out an already-Direct ALPN_FWD connection.
    UseDirect,
    /// Hand out the newest alive ALPN_FWD connection as-is.
    ReuseNewest,
    /// Retire pooled ALPN_FWD connections and dial a fresh one.
    Redial,
}

/// Pure pool decision for `get_or_connect_forward_conn`.
///
/// * `direct_other`: another connection to the same peer (ping/control/workbench/xfer/inbound)
///   is already on a Direct path.
/// * `has_direct_fwd`: an alive ALPN_FWD connection is itself on a Direct path.
/// * `newest_fwd_age`: age of the newest alive ALPN_FWD connection, `None` when none exists.
///   An unknown age is passed as `Duration::MAX` (treated as stale).
fn decide_fwd_pool_action(
    direct_other: bool,
    has_direct_fwd: bool,
    newest_fwd_age: Option<Duration>,
) -> FwdPoolDecision {
    if has_direct_fwd {
        return FwdPoolDecision::UseDirect;
    }
    let Some(age) = newest_fwd_age else {
        return FwdPoolDecision::Redial;
    };
    // Without a Direct path elsewhere there is nothing better to dial for, and a connection
    // dialed moments ago may still be mid hole-punching, so re-dialing per stream would only
    // churn the pool.
    if !direct_other || age < FWD_REDIAL_MIN_AGE {
        FwdPoolDecision::ReuseNewest
    } else {
        FwdPoolDecision::Redial
    }
}

/// The QUIC path MTU floor: every IP path is guaranteed to carry a 1200-byte UDP payload
/// (RFC 9000), so this is the safe starting and minimum MTU.
const QUIC_PATH_MTU_FLOOR: u16 = 1200;
/// The upper bound of the path MTU discovery: an Ethernet MTU of 1500 minus the IPv6 and UDP
/// headers, i.e. the largest UDP payload a direct path can typically carry.
const QUIC_PATH_MTU_MAX: u16 = 1452;

/// Bytes a QUIC 1-RTT packet spends outside the DATAGRAM payload: the short header, the packet
/// number, the AEAD tag and the DATAGRAM frame bound. Mirrors quinn-proto's accounting
/// (`path_mtu - predict_1rtt_overhead() - Datagram::SIZE_BOUND`).
const QUIC_DATAGRAM_OVERHEAD: usize = 1 /* flags */ + 4 /* packet number */ + 16 /* AEAD tag */ + 17 /* DATAGRAM frame */;

/// The largest IP packet that still fits into a single QUIC datagram on a path with `path_mtu`.
///
/// Packets above this budget cannot ride the datagram fast path and are framed onto the
/// per-peer uni-stream instead.
fn max_datagram_payload(path_mtu: u16) -> usize {
    (path_mtu as usize).saturating_sub(QUIC_DATAGRAM_OVERHEAD)
}

/// Pool-maintenance eviction predicate: `true` means "drop the pool's handle". Retired
/// connections are never force-closed, because they may still carry live streams.
/// Only outbound `ALPN_FWD` connections (plus already-closed entries) are retired by outbound
/// pool maintenance; inbound peer connections are left untouched.
fn should_retire_from_fwd_pool(alpn: &[u8], is_outbound: bool, already_closed: bool) -> bool {
    already_closed || (alpn == ALPN_FWD && is_outbound)
}

/// One pooled connection, reduced to what the pool decision needs.
#[derive(Debug, Clone, Copy)]
struct FwdPoolEntry {
    /// The connection speaks `ALPN_FWD`.
    is_fwd: bool,
    /// The connection was dialed outbound by this node (never reuse an inbound peer connection).
    is_outbound: bool,
    /// The connection is still open.
    alive: bool,
    /// The connection currently runs on a Direct path.
    direct: bool,
    /// Age of THIS connection.
    age: Duration,
}

/// Which pooled connection to reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FwdPoolChoice {
    /// Reuse the pooled connection at this index.
    Reuse(usize),
    /// Dial a fresh connection.
    Redial,
}

/// Pure pool selection for one peer.
///
/// Only outbound `ALPN_FWD` connections are eligible for reuse (inbound connections accepted from
/// the peer are never hijacked for outbound `open_bi()` calls). Every entry carries its own age.
fn select_fwd_pool(conns: &[FwdPoolEntry], force_relay_only: bool) -> FwdPoolChoice {
    // Prefer an already-Direct outbound ALPN_FWD connection.
    if let Some(idx) = conns
        .iter()
        .enumerate()
        .rev()
        .find(|(_, e)| e.alive && e.is_fwd && e.is_outbound && e.direct)
        .map(|(i, _)| i)
    {
        return FwdPoolChoice::Reuse(idx);
    }
    // Otherwise the newest alive outbound ALPN_FWD connection, judged by its own age.
    let Some((idx, entry)) = conns
        .iter()
        .enumerate()
        .rev()
        .find(|(_, e)| e.alive && e.is_fwd && e.is_outbound)
    else {
        return FwdPoolChoice::Redial;
    };
    let direct_other = !force_relay_only && conns.iter().any(|e| e.alive && e.direct);
    match decide_fwd_pool_action(direct_other, false, Some(entry.age)) {
        FwdPoolDecision::UseDirect | FwdPoolDecision::ReuseNewest => FwdPoolChoice::Reuse(idx),
        FwdPoolDecision::Redial => FwdPoolChoice::Redial,
    }
}

const KEEPALIVE_INTERVAL_SECS: u64 = 90;

async fn publish_endpoint_addr(
    endpoint: &Endpoint,
    hub: &HubClient,
    capabilities: &RwLock<DeviceCapabilitiesDto>,
    default_relay: &RelayUrl,
    overlay_filter: &OverlayFilter,
    publish_addr_allowlist: Option<&[IpAddr]>,
) -> Result<(), MeshError> {
    overlay_filter.refresh().await;
    let addr = endpoint.addr();
    let caps = capabilities
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut filtered_addrs = overlay_filter.filter_socket_addrs(addr.ip_addrs().copied());
    if !is_loopback_hub_url(hub.hub_url()) {
        filtered_addrs.retain(|sa| !sa.ip().to_canonical().is_loopback());
    }
    let direct_addrs = filter_publish_addrs(filtered_addrs, publish_addr_allowlist);
    if publish_addr_allowlist.is_some() && direct_addrs.is_empty() {
        warn!(
            "publish address allowlist matched none of the discovered addresses; announcing relay-only"
        );
    }
    let req = UpdateEndpointAddrRequest {
        relay_url: addr
            .relay_urls()
            .next()
            .cloned()
            .unwrap_or_else(|| default_relay.clone())
            .to_string(),
        direct_addrs,
        capabilities: Some(caps),
    };
    hub.publish_addr(&req).await?;
    Ok(())
}

/// How a failed Hub authorization sync must be handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthSyncFailure {
    /// Hub explicitly stated this device has been revoked: drop every cached peer entry.
    ExplicitRevocation,
    /// Ambiguous failure (401 clock skew / Hub restart / key rotation / rate limit / transport):
    /// keep the last-known-good table and do not kick any peer.
    KeepLastKnownGood,
}

/// Classifies a failed `MeshAuthorizer::sync_from_hub`.
///
/// `astmora-hub` answers `403 "device has been revoked"` only for an explicitly revoked device
/// (`authenticate_device_signature`); every other 401/403 on `/api/v1/nodes` and
/// `/api/v1/peers/grants` is an authentication/transport failure that says nothing about peers.
fn classify_auth_sync_error(err: &HubClientError) -> AuthSyncFailure {
    match err {
        HubClientError::Api { status, message }
            if *status == reqwest::StatusCode::FORBIDDEN
                && message.to_ascii_lowercase().contains("revoked") =>
        {
            AuthSyncFailure::ExplicitRevocation
        }
        _ => AuthSyncFailure::KeepLastKnownGood,
    }
}

/// Checks whether a tracked connection remains permitted under the current directional
/// `MeshAuthorizer` tables without having suffered a privilege downgrade.
fn is_conn_still_authorized(
    authorizer: &MeshAuthorizer,
    peer_str: &str,
    alpn: &[u8],
    direction: ConnDirection,
    captured_auth: Option<&PeerAuthInfo>,
) -> bool {
    match direction {
        ConnDirection::Inbound => match authorizer.authorize(peer_str, alpn) {
            Some(fresh) => match captured_auth {
                Some(prev) => !fresh.is_downgraded_from(prev),
                None => true,
            },
            None => false,
        },
        ConnDirection::Outbound => authorizer.authorize_outbound(peer_str, alpn).is_some(),
    }
}

/// Prunes closed, expired (> `RETIRED_CONN_MAX_AGE`), or excess (> `RETIRED_CONNS_MAX_PER_PEER`)
/// retired connections, returning expired/excess live handles for the caller to close outside locks.
fn prune_retired_conns(
    retired: &mut HashMap<EndpointId, Vec<RetiredConn>>,
    now: Instant,
) -> Vec<Connection> {
    let mut to_close = Vec::new();
    for list in retired.values_mut() {
        list.retain(|entry| {
            if entry.conn.close_reason().is_some() {
                return false;
            }
            if now.saturating_duration_since(entry.retired_at) >= RETIRED_CONN_MAX_AGE {
                to_close.push(entry.conn.clone());
                return false;
            }
            true
        });
        if list.len() > RETIRED_CONNS_MAX_PER_PEER {
            let excess = list.len() - RETIRED_CONNS_MAX_PER_PEER;
            for entry in list.drain(..excess) {
                if entry.conn.close_reason().is_none() {
                    to_close.push(entry.conn);
                }
            }
        }
    }
    retired.retain(|_, list| !list.is_empty());
    to_close
}

/// Removes every connection in `active` and `retired` that is no longer authorized (per-ALPN,
/// per-direction, and privilege-downgrade aware) and returns them so the caller can close them.
fn collect_revoked_conns(
    is_conn_allowed: impl Fn(&EndpointId, &[u8], ConnDirection, Option<&PeerAuthInfo>) -> bool,
    active: &mut HashMap<EndpointId, Vec<PooledConn>>,
    retired: &mut HashMap<EndpointId, Vec<RetiredConn>>,
) -> Vec<Connection> {
    let mut to_close: Vec<Connection> = Vec::new();

    for (peer_id, conns) in active.iter_mut() {
        conns.retain(|c| {
            if c.close_reason().is_some() {
                return false;
            }
            if is_conn_allowed(peer_id, c.alpn(), c.direction, c.captured_auth.as_ref()) {
                true
            } else {
                to_close.push(c.conn.clone());
                false
            }
        });
    }
    active.retain(|_, conns| !conns.is_empty());

    for (peer_id, conns) in retired.iter_mut() {
        conns.retain(|c| {
            if c.conn.close_reason().is_some() {
                return false;
            }
            if is_conn_allowed(
                peer_id,
                c.conn.alpn(),
                c.direction,
                c.captured_auth.as_ref(),
            ) {
                true
            } else {
                to_close.push(c.conn.clone());
                false
            }
        });
    }
    retired.retain(|_, conns| !conns.is_empty());
    to_close
}

#[allow(clippy::too_many_arguments)]
async fn sync_authorizations_and_kick(
    hub: &HubClient,
    authorizer: &MeshAuthorizer,
    active_conns: &RwLock<HashMap<EndpointId, Vec<PooledConn>>>,
    retired_conns: &RwLock<HashMap<EndpointId, Vec<RetiredConn>>>,
    ticket_control_conns: &RwLock<HashMap<EndpointId, Vec<TicketControlConn>>>,
    group_voice_conns: &RwLock<HashMap<EndpointId, Vec<Connection>>>,
    fwd_connect_locks: &RwLock<HashMap<EndpointId, Arc<tokio::sync::Mutex<()>>>>,
) -> Result<(), MeshError> {
    let sync_res = authorizer.sync_from_hub(hub).await;
    // A successful sync already replaced the table with Hub truth, so peers missing from it are
    // explicit revocations. A failed sync leaves the last-known-good table untouched.
    let (sync_err, explicit_revocation) = match sync_res {
        Ok(()) => (None, false),
        Err(err) => match classify_auth_sync_error(&err) {
            AuthSyncFailure::ExplicitRevocation => {
                warn!("hub reported this device as revoked; clearing cached mesh authorizations");
                authorizer.clear();
                (Some(err), true)
            }
            AuthSyncFailure::KeepLastKnownGood => {
                warn!(
                    %err,
                    "hub authorization sync failed without an explicit revocation; keeping last-known-good peer table (stale) and skipping peer kicks"
                );
                return Err(err.into());
            }
        },
    };
    let (mut revoked_to_close, expired_retired) = {
        let mut active = active_conns.write().unwrap_or_else(|e| e.into_inner());
        let mut retired = retired_conns.write().unwrap_or_else(|e| e.into_inner());
        let revoked = collect_revoked_conns(
            |peer_id, alpn, direction, captured_auth| {
                is_conn_still_authorized(
                    authorizer,
                    &peer_id.to_string(),
                    alpn,
                    direction,
                    captured_auth,
                )
            },
            &mut active,
            &mut retired,
        );
        let expired = prune_retired_conns(&mut retired, Instant::now());
        (revoked, expired)
    };
    if explicit_revocation {
        {
            let mut tickets = ticket_control_conns
                .write()
                .unwrap_or_else(|e| e.into_inner());
            for list in tickets.values() {
                revoked_to_close.extend(list.iter().map(|c| c.conn.clone()));
            }
            tickets.clear();
        }
        {
            let mut gvoice = group_voice_conns
                .write()
                .unwrap_or_else(|e| e.into_inner());
            for list in gvoice.values() {
                revoked_to_close.extend(list.iter().cloned());
            }
            gvoice.clear();
        }
    } else {
        // Prune closed connections and empty peer entries from ticket_control_conns and
        // group_voice_conns without touching live cross-account voice calls or ticket sessions.
        {
            let mut tickets = ticket_control_conns
                .write()
                .unwrap_or_else(|e| e.into_inner());
            for list in tickets.values_mut() {
                list.retain(|c| c.conn.close_reason().is_none());
            }
            tickets.retain(|_, list| !list.is_empty());
        }
        {
            let mut gvoice = group_voice_conns
                .write()
                .unwrap_or_else(|e| e.into_inner());
            for list in gvoice.values_mut() {
                list.retain(|c| c.close_reason().is_none());
            }
            gvoice.retain(|_, list| !list.is_empty());
        }
    }
    // Evict idle per-peer forward connect locks so long-running nodes never leak lock entries.
    {
        let mut locks = fwd_connect_locks
            .write()
            .unwrap_or_else(|e| e.into_inner());
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
    }

    for conn in revoked_to_close {
        conn.close(403u32.into(), b"peer revoked");
    }
    for conn in expired_retired {
        if conn.close_reason().is_none() {
            conn.close(0u32.into(), b"retired conn expired");
        }
    }
    if let Some(err) = sync_err {
        return Err(err.into());
    }
    Ok(())
}

async fn sync_relays_from_hub(
    endpoint: &Endpoint,
    hub: &HubClient,
    hub_primary_relay: &RelayUrl,
    known_relays: &RwLock<HashSet<RelayUrl>>,
    sync_lock: &tokio::sync::Mutex<()>,
) -> Result<usize, MeshError> {
    let _guard = sync_lock.lock().await;
    let resp = hub.list_relays().await?;
    let mut desired: Vec<(RelayUrl, Option<u16>)> = Vec::new();
    let mut desired_set: HashSet<RelayUrl> = HashSet::new();

    // Always retain the Hub's immutable primary built-in relay as the fallback anchor.
    desired_set.insert(hub_primary_relay.clone());

    for entry in resp.relays {
        if desired_set.len() >= MAX_RELAY_MAP_ENTRIES {
            break;
        }
        let Ok(url) = entry.relay_url.parse::<RelayUrl>() else {
            continue;
        };
        if desired_set.insert(url.clone()) {
            desired.push((url, entry.quic_port.filter(|&p| p != 0)));
        }
    }

    let previous: HashSet<RelayUrl> = known_relays
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    for (url, qport) in desired {
        if !previous.contains(&url) {
            // Dynamic peer relays added after boot may carry a self-signed QAD cert not yet in
            // the endpoint's boot-time CaTlsConfig; keep TCP Relay immediately usable and attach
            // QAD port only if it is already trusted or standard HTTPS.
            let qcfg = if url.scheme() == "https" {
                qport.map(RelayQuicConfig::new)
            } else {
                None
            };
            let cfg = Arc::new(RelayConfig::new(url.clone(), qcfg));
            endpoint.insert_relay(url.clone(), cfg).await;
            info!(relay = %url, "inserted newly discovered Astmora Relay into live RelayMap");
        }
    }

    for old_url in &previous {
        if old_url != hub_primary_relay && !desired_set.contains(old_url) {
            endpoint.remove_relay(old_url).await;
            info!(relay = %old_url, "removed offline Astmora Relay from live RelayMap");
        }
    }

    let count = desired_set.len();
    if desired_set != previous {
        *known_relays.write().unwrap_or_else(|e| e.into_inner()) = desired_set;
    }
    Ok(count)
}

#[allow(clippy::too_many_arguments)]
async fn run_accept_loop(
    endpoint: Endpoint,
    hub: Arc<HubClient>,
    authorizer: Arc<MeshAuthorizer>,
    capabilities: Arc<RwLock<DeviceCapabilitiesDto>>,
    default_relay: RelayUrl,
    hub_primary_relay: RelayUrl,
    pinned_relay: bool,
    known_relays: Arc<RwLock<HashSet<RelayUrl>>>,
    relay_sync_lock: Arc<tokio::sync::Mutex<()>>,
    overlay_filter: Arc<OverlayFilter>,
    workbench_handler: Arc<RwLock<Option<WorkbenchStreamHandler>>>,
    control_handler: Arc<RwLock<Option<ControlStreamHandler>>>,
    forward_handler: Arc<RwLock<Option<ForwardStreamHandler>>>,
    tun_handler: Arc<RwLock<Option<TunConnectionHandler>>>,
    group_voice_handler: Arc<RwLock<Option<GroupVoiceConnectionHandler>>>,
    active_conns: Arc<RwLock<HashMap<EndpointId, Vec<PooledConn>>>>,
    retired_conns: Arc<RwLock<HashMap<EndpointId, Vec<RetiredConn>>>>,
    ticket_control_conns: Arc<RwLock<HashMap<EndpointId, Vec<TicketControlConn>>>>,
    group_voice_conns: Arc<RwLock<HashMap<EndpointId, Vec<Connection>>>>,
    fwd_connect_locks: Arc<RwLock<HashMap<EndpointId, Arc<tokio::sync::Mutex<()>>>>>,
    xfer_dest_dir: PathBuf,
    max_xfer_bytes: u64,
    publish_addr_allowlist: Option<Arc<Vec<IpAddr>>>,
    mut stop_rx: watch::Receiver<bool>,
) {
    // Hub keepalive (publish + auth sync + relay map sync) runs in its own task: every Hub call
    // can block for up to 15 s, and running them inline stalled `endpoint.accept()` for most of
    // each 90 s tick, delaying inbound Exit flows from peers. One task with sequential awaits
    // keeps runs ordered and non-overlapping.
    let keepalive_task = tokio::spawn({
        let endpoint = endpoint.clone();
        let hub = hub.clone();
        let authorizer = authorizer.clone();
        let capabilities = capabilities.clone();
        let default_relay = default_relay.clone();
        let hub_primary_relay = hub_primary_relay.clone();
        let known_relays = known_relays.clone();
        let relay_sync_lock = relay_sync_lock.clone();
        let overlay_filter = overlay_filter.clone();
        let publish_addr_allowlist = publish_addr_allowlist.clone();
        let active_conns = active_conns.clone();
        let ticket_control_conns = ticket_control_conns.clone();
        let group_voice_conns = group_voice_conns.clone();
        let fwd_connect_locks = fwd_connect_locks.clone();
        let mut stop_rx = stop_rx.clone();
        async move {
            let mut keepalive = interval(Duration::from_secs(KEEPALIVE_INTERVAL_SECS));
            keepalive.set_missed_tick_behavior(MissedTickBehavior::Delay);
            // Initial publish already happened during `MeshNode::start_with_session`;
            // consume the immediate first tick so the next heartbeat fires at +90s.
            keepalive.tick().await;

            loop {
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = keepalive.tick() => {
                        if let Err(err) = publish_endpoint_addr(&endpoint, &hub, &capabilities, &default_relay, &overlay_filter, publish_addr_allowlist.as_deref().map(|v| v.as_slice())).await {
                            debug!(%err, "mesh periodic addr keepalive failed");
                        }
                        if let Err(err) = sync_authorizations_and_kick(
                            &hub,
                            &authorizer,
                            &active_conns,
                            &retired_conns,
                            &ticket_control_conns,
                            &group_voice_conns,
                            &fwd_connect_locks,
                        )
                        .await
                        {
                            debug!(%err, "mesh periodic auth sync failed");
                        }
                        if !pinned_relay {
                            if let Err(err) = sync_relays_from_hub(
                                &endpoint,
                                &hub,
                                &hub_primary_relay,
                                &known_relays,
                                &relay_sync_lock,
                            )
                            .await
                            {
                                debug!(%err, "mesh periodic relay map sync failed");
                            }
                        }
                    }
                }
            }
        }
    });

    // Singleflight + 3s cooldown guarding on-demand Hub auth syncs so unauthenticated floods
    // cannot amplify into unbounded Hub HTTP traffic.
    let last_auth_sync: Arc<tokio::sync::Mutex<Option<Instant>>> =
        Arc::new(tokio::sync::Mutex::new(None));

    loop {
        tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    break;
                }
            }
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else {
                    break;
                };
                let hub_c = hub.clone();
                let auth_c = authorizer.clone();
                let last_auth_sync_c = last_auth_sync.clone();
                let wb_c = workbench_handler.clone();
                let ctrl_c = control_handler.clone();
                let fwd_c = forward_handler.clone();
                let tun_c = tun_handler.clone();
                let gvoice_c = group_voice_handler.clone();
                let conns_c = active_conns.clone();
                let ticket_conns_c = ticket_control_conns.clone();
                let gvoice_conns_c = group_voice_conns.clone();
                let dest_c = xfer_dest_dir.clone();

                tokio::spawn(async move {
                    let conn = match incoming.await {
                        Ok(c) => c,
                        Err(err) => {
                            debug!("incoming QUIC handshake failed: {err}");
                            return;
                        }
                    };
                    let remote_id = conn.remote_id();
                    let alpn = conn.alpn().to_vec();

                    // Reject `ALPN_CONTROL` / `ALPN_TUN` immediately if their handlers are disabled,
                    // before touching Hub or allocating pending slots.
                    if alpn.as_slice() == ALPN_CONTROL {
                        let has_ctrl = ctrl_c.read().unwrap_or_else(|e| e.into_inner()).is_some();
                        if !has_ctrl {
                            debug!(remote = %remote_id, "rejected incoming ALPN_CONTROL: control disabled");
                            conn.close(503u32.into(), b"control disabled");
                            return;
                        }
                    }
                    if alpn.as_slice() == ALPN_TUN {
                        let has_tun = tun_c.read().unwrap_or_else(|e| e.into_inner()).is_some();
                        if !has_tun {
                            debug!(remote = %remote_id, "rejected incoming ALPN_TUN: tun disabled");
                            conn.close(503u32.into(), b"tun disabled");
                            return;
                        }
                    }

                    let remote_id_str = remote_id.to_string();
                    let mut auth_info = auth_c.authorize(&remote_id_str, &alpn);
                    if auth_info.is_none() {
                        let mut sync_guard = last_auth_sync_c.lock().await;
                        auth_info = auth_c.authorize(&remote_id_str, &alpn);
                        if auth_info.is_none() {
                            let cooldown_elapsed = sync_guard
                                .as_ref()
                                .is_none_or(|t| t.elapsed() >= ACCEPT_AUTH_SYNC_COOLDOWN);
                            if cooldown_elapsed {
                                if let Err(err) = auth_c.sync_from_hub(&hub_c).await {
                                    warn!("failed to refresh mesh authorizations from hub: {err}");
                                }
                                *sync_guard = Some(Instant::now());
                                auth_info = auth_c.authorize(&remote_id_str, &alpn);
                            }
                        }
                    }
                    let (peer_auth, is_ticket_conn, is_gvoice_pending, is_hubnet_pending) = match auth_info {
                        Some(info) => (info, false, false, false),
                        None if alpn.as_slice() == ALPN_CONTROL => {
                            // Standalone remote-control invite path: allow external peers to open
                            // `/astmora/control/1` ONLY into strict ticket-auth handshake mode.
                            // Non-control ALPNs (`workbench`/`xfer`/`ping`) remain 403-rejected.
                            (
                                PeerAuthInfo {
                                    remote_node_id: remote_id_str.clone(),
                                    account_id: String::new(),
                                    is_same_account: false,
                                    is_same_mesh_group: false,
                                    is_control_ticket_pending: true,
                                    is_group_voice_pending: false,
                                    is_hubnet_pending: false,
                                    scopes: Vec::new(),
                                },
                                true,
                                false,
                                false,
                            )
                        }
                        None if alpn.as_slice() == ALPN_GROUP_VOICE => {
                            // Cross-account group members may dial `/astmora/group-voice/1`
                            // without a direct Mesh peer grant; the group voice handler verifies
                            // active group membership + room_id fail-closed before accepting media.
                            (
                                PeerAuthInfo {
                                    remote_node_id: remote_id_str.clone(),
                                    account_id: String::new(),
                                    is_same_account: false,
                                    is_same_mesh_group: false,
                                    is_control_ticket_pending: false,
                                    is_group_voice_pending: true,
                                    is_hubnet_pending: false,
                                    scopes: Vec::new(),
                                },
                                false,
                                true,
                                false,
                            )
                        }
                        None if alpn.as_slice() == ALPN_TUN => {
                            // Cross-account HubNet peer dialing `/astmora/tun/1`: handed off to
                            // `MeshTunRouter`, which enforces HubNet policy (inbound gate + Hub
                            // official `mesh_ip` anti-spoofing) fail-closed. Never opens any
                            // higher-layer ALPN (Workbench/Control/Forward/Xfer).
                            (
                                PeerAuthInfo {
                                    remote_node_id: remote_id_str.clone(),
                                    account_id: String::new(),
                                    is_same_account: false,
                                    is_same_mesh_group: false,
                                    is_control_ticket_pending: false,
                                    is_group_voice_pending: false,
                                    is_hubnet_pending: true,
                                    scopes: Vec::new(),
                                },
                                false,
                                false,
                                true,
                            )
                        }
                        None => {
                            info!(remote = %remote_id, alpn = %String::from_utf8_lossy(&alpn), "rejected unauthorized mesh peer");
                            conn.close(403u32.into(), b"unauthorized");
                            return;
                        }
                    };

                    if is_ticket_conn {
                        let mut guard = ticket_conns_c.write().unwrap_or_else(|e| e.into_inner());
                        for list in guard.values_mut() {
                            list.retain(|c| c.conn.close_reason().is_none());
                        }
                        guard.retain(|_, list| !list.is_empty());
                        let total_inbound: usize = guard
                            .values()
                            .map(|list| {
                                list.iter()
                                    .filter(|c| c.direction == ConnDirection::Inbound)
                                    .count()
                            })
                            .sum();
                        if total_inbound >= MAX_PENDING_TICKET_CONTROL_CONNS {
                            drop(guard);
                            warn!(
                                remote = %remote_id,
                                cap = MAX_PENDING_TICKET_CONTROL_CONNS,
                                "rejected incoming ticket-pending ALPN_CONTROL: pending connection cap reached"
                            );
                            conn.close(503u32.into(), b"too many pending control connections");
                            return;
                        }
                        guard.entry(remote_id).or_default().push(TicketControlConn {
                            conn: conn.clone(),
                            direction: ConnDirection::Inbound,
                        });
                    } else if is_gvoice_pending {
                        let mut guard = gvoice_conns_c.write().unwrap_or_else(|e| e.into_inner());
                        let entry = guard.entry(remote_id).or_default();
                        entry.retain(|c| c.close_reason().is_none());
                        entry.push(conn.clone());
                    } else if is_hubnet_pending {
                        // Managed exclusively by `MeshTunRouter` (TTL + policy revocation);
                        // intentionally excluded from `active_conns` so Personal Mesh auth syncs
                        // never kill live HubNet L3 tunnels.
                    } else {
                        let mut guard = conns_c.write().unwrap_or_else(|e| e.into_inner());
                        let entry = guard.entry(remote_id).or_default();
                        entry.retain(|c| c.close_reason().is_none());
                        entry.push(PooledConn::new_inbound(conn.clone(), peer_auth.clone()));
                    }

                    let conn_id = conn.stable_id();
                    handle_connection(
                        conn,
                        peer_auth,
                        auth_c,
                        wb_c,
                        ctrl_c,
                        fwd_c,
                        tun_c,
                        gvoice_c,
                        dest_c,
                        max_xfer_bytes,
                    )
                    .await;

                    if is_ticket_conn {
                        let mut guard = ticket_conns_c.write().unwrap_or_else(|e| e.into_inner());
                        if let Some(list) = guard.get_mut(&remote_id) {
                            list.retain(|c| {
                                c.conn.stable_id() != conn_id && c.conn.close_reason().is_none()
                            });
                            if list.is_empty() {
                                guard.remove(&remote_id);
                            }
                        }
                    } else if is_gvoice_pending {
                        let mut guard = gvoice_conns_c.write().unwrap_or_else(|e| e.into_inner());
                        if let Some(list) = guard.get_mut(&remote_id) {
                            list.retain(|c| c.stable_id() != conn_id && c.close_reason().is_none());
                            if list.is_empty() {
                                guard.remove(&remote_id);
                            }
                        }
                    } else if is_hubnet_pending {
                        // Lifecycle owned by `MeshTunRouter`.
                    } else {
                        let mut guard = conns_c.write().unwrap_or_else(|e| e.into_inner());
                        if let Some(list) = guard.get_mut(&remote_id) {
                            list.retain(|c| c.stable_id() != conn_id && c.close_reason().is_none());
                            if list.is_empty() {
                                guard.remove(&remote_id);
                            }
                        }
                    }
                });
            }
        }
    }

    keepalive_task.abort();
}

struct ActiveStreamGuard {
    counter: Arc<AtomicUsize>,
}

impl ActiveStreamGuard {
    fn new(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self { counter }
    }
}

impl Drop for ActiveStreamGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_connection(
    conn: Connection,
    peer_auth: crate::alpn::PeerAuthInfo,
    authorizer: Arc<MeshAuthorizer>,
    workbench_handler: Arc<RwLock<Option<WorkbenchStreamHandler>>>,
    control_handler: Arc<RwLock<Option<ControlStreamHandler>>>,
    forward_handler: Arc<RwLock<Option<ForwardStreamHandler>>>,
    tun_handler: Arc<RwLock<Option<TunConnectionHandler>>>,
    group_voice_handler: Arc<RwLock<Option<GroupVoiceConnectionHandler>>>,
    xfer_dest_dir: PathBuf,
    max_xfer_bytes: u64,
) {
    let alpn = conn.alpn().to_vec();
    let remote_id_str = conn.remote_id().to_string();
    if alpn.as_slice() == ALPN_TUN {
        let handler = tun_handler
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(h) = handler {
            h(peer_auth, conn).await;
        } else {
            conn.close(503u32.into(), b"tun disabled");
        }
        return;
    }
    if alpn.as_slice() == ALPN_GROUP_VOICE {
        let handler = group_voice_handler
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(h) = handler {
            h(peer_auth, conn).await;
        } else {
            conn.close(503u32.into(), b"group voice disabled");
        }
        return;
    }
    let mut accepted_first = false;
    let active_ticket_streams = Arc::new(AtomicUsize::new(0));
    loop {
        let bi_res = if peer_auth.is_control_ticket_pending && !accepted_first {
            match tokio::time::timeout(Duration::from_secs(10), conn.accept_bi()).await {
                Ok(res) => res,
                Err(_) => {
                    conn.close(403u32.into(), b"control auth timeout");
                    break;
                }
            }
        } else if peer_auth.is_control_ticket_pending {
            match tokio::time::timeout(TICKET_CONTROL_IDLE_TIMEOUT, conn.accept_bi()).await {
                Ok(res) => res,
                Err(_) => {
                    if active_ticket_streams.load(Ordering::Acquire) == 0 {
                        conn.close(0u32.into(), b"control idle timeout");
                        break;
                    }
                    continue;
                }
            }
        } else {
            conn.accept_bi().await
        };
        let Ok((mut send, mut recv)) = bi_res else {
            break;
        };
        accepted_first = true;

        // Re-verify per-ALPN authorization and check for privilege downgrades on every newly
        // accepted stream so mid-connection scope removals or group departures take effect
        // immediately rather than reusing stale connection-open privileges.
        let auth_clone =
            if !peer_auth.is_control_ticket_pending && !peer_auth.is_group_voice_pending {
                match authorizer.authorize(&remote_id_str, &alpn) {
                    Some(fresh) if !fresh.is_downgraded_from(&peer_auth) => fresh,
                    _ => {
                        info!(
                            remote = %remote_id_str,
                            alpn = %String::from_utf8_lossy(&alpn),
                            "closing connection on bi-stream accept due to revoked or downgraded peer auth"
                        );
                        let _ = send.reset(403u32.into());
                        conn.close(403u32.into(), b"peer auth revoked");
                        break;
                    }
                }
            } else {
                peer_auth.clone()
            };

        match alpn.as_slice() {
            ALPN_PING => {
                let conn_clone = conn.clone();
                tokio::spawn(async move {
                    if let Ok(Ok(bytes)) =
                        tokio::time::timeout(PING_IO_TIMEOUT, recv.read_to_end(16 * 1024)).await
                    {
                        if let Ok(req) = serde_json::from_slice::<PingRequest>(&bytes) {
                            let path = describe_path(&observe_selected_path(&conn_clone));
                            let resp = PingResponse {
                                nonce: req.nonce,
                                server_ts_ms: Utc::now().timestamp_millis(),
                                observed_path: path,
                            };
                            if let Ok(out) = serde_json::to_vec(&resp) {
                                let _ = tokio::time::timeout(PING_IO_TIMEOUT, send.write_all(&out))
                                    .await;
                            }
                        }
                    }
                    let _ = send.finish();
                });
            }
            ALPN_WORKBENCH => {
                let handler = workbench_handler
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(h) = handler {
                    tokio::spawn(async move {
                        h(auth_clone, send, recv).await;
                    });
                } else {
                    let _ = send.reset(503u32.into());
                }
            }
            ALPN_XFER => {
                let dest = xfer_dest_dir.clone();
                let peer_id = remote_id_str.clone();
                tokio::spawn(async move {
                    if let Err(err) =
                        xfer::accept_file_stream_for_peer(send, recv, &dest, max_xfer_bytes, &peer_id)
                            .await
                    {
                        debug!("incoming xfer stream failed: {err}");
                    }
                });
            }
            ALPN_CONTROL => {
                let handler = control_handler
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(h) = handler {
                    let stream_guard = ActiveStreamGuard::new(active_ticket_streams.clone());
                    tokio::spawn(async move {
                        let _guard = stream_guard;
                        h(auth_clone, send, recv).await;
                    });
                } else {
                    let _ = send.reset(503u32.into());
                    conn.close(503u32.into(), b"control disabled");
                    break;
                }
            }
            ALPN_FWD => {
                let handler = forward_handler
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(h) = handler {
                    tokio::spawn(async move {
                        h(auth_clone, send, recv).await;
                    });
                } else {
                    let _ = send.reset(503u32.into());
                }
            }
            _ => {
                let _ = send.reset(404u32.into());
            }
        }
    }
}

async fn probe_relay_tcp_rtt(raw_url: &str) -> Duration {
    let Ok(parsed) = Url::parse(raw_url) else {
        return Duration::from_secs(60);
    };
    let Some(host) = parsed.host_str() else {
        return Duration::from_secs(60);
    };
    let port = parsed.port_or_known_default().unwrap_or(443);
    let started = Instant::now();
    match tokio::time::timeout(
        Duration::from_millis(450),
        tokio::net::TcpStream::connect((host, port)),
    )
    .await
    {
        Ok(Ok(_stream)) => started.elapsed(),
        _ => Duration::from_secs(60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::proto::ASTMORA_MESH_TUN_MTU;

    #[test]
    fn mesh_tun_mtu_fits_into_one_datagram_once_the_path_mtu_is_discovered() {
        // With the 1200-byte floor only ~1160 bytes fit into a single QUIC datagram, so a
        // full-MSS TUN packet has to use the framed uni-stream fallback.
        assert!(max_datagram_payload(QUIC_PATH_MTU_FLOOR) < ASTMORA_MESH_TUN_MTU as usize);
        // After the path MTU discovery the path carries up to 1452 bytes, and the whole TUN MTU
        // fits into a single datagram again.
        assert!(max_datagram_payload(QUIC_PATH_MTU_MAX) >= ASTMORA_MESH_TUN_MTU as usize);
        // The floor must never drop below the size the TUN needs for a minimal packet.
        assert!(max_datagram_payload(QUIC_PATH_MTU_FLOOR) >= 576);
    }

    #[test]
    fn direct_fwd_connection_is_preferred_over_redial() {
        assert_eq!(
            decide_fwd_pool_action(true, true, Some(Duration::from_secs(600))),
            FwdPoolDecision::UseDirect
        );
        assert_eq!(
            decide_fwd_pool_action(false, true, Some(Duration::from_secs(1))),
            FwdPoolDecision::UseDirect
        );
    }

    #[test]
    fn pooled_fwd_connection_is_reused_when_no_direct_path_exists_elsewhere() {
        // No other connection to this peer is Direct, so re-dialing cannot upgrade anything.
        assert_eq!(
            decide_fwd_pool_action(false, false, Some(Duration::from_secs(600))),
            FwdPoolDecision::ReuseNewest
        );
    }

    #[test]
    fn fresh_relay_stuck_fwd_connection_is_reused_instead_of_redialed_per_stream() {
        // Another connection is Direct but this pooled one was dialed moments ago: reuse it so a
        // 20-flow page load does not tear down and re-dial on every stream.
        assert_eq!(
            decide_fwd_pool_action(true, false, Some(Duration::from_millis(500))),
            FwdPoolDecision::ReuseNewest
        );
        assert_eq!(
            decide_fwd_pool_action(
                true,
                false,
                Some(FWD_REDIAL_MIN_AGE - Duration::from_millis(1))
            ),
            FwdPoolDecision::ReuseNewest
        );
    }

    #[test]
    fn stale_relay_stuck_fwd_connection_is_redialed() {
        assert_eq!(
            decide_fwd_pool_action(true, false, Some(FWD_REDIAL_MIN_AGE)),
            FwdPoolDecision::Redial
        );
        assert_eq!(
            decide_fwd_pool_action(true, false, Some(Duration::from_secs(42))),
            FwdPoolDecision::Redial
        );
        // Unknown age (pooled connection this node never dialed) is treated as stale.
        assert_eq!(
            decide_fwd_pool_action(true, false, Some(Duration::MAX)),
            FwdPoolDecision::Redial
        );
    }

    #[test]
    fn missing_pooled_fwd_connection_is_redialed() {
        assert_eq!(
            decide_fwd_pool_action(true, false, None),
            FwdPoolDecision::Redial
        );
        assert_eq!(
            decide_fwd_pool_action(false, false, None),
            FwdPoolDecision::Redial
        );
    }

    fn fwd_entry(
        is_fwd: bool,
        is_outbound: bool,
        alive: bool,
        direct: bool,
        age: Duration,
    ) -> FwdPoolEntry {
        FwdPoolEntry {
            is_fwd,
            is_outbound,
            alive,
            direct,
            age,
        }
    }

    #[test]
    fn pool_selection_uses_the_age_of_the_evaluated_connection() {
        // The peer holds an old outbound ALPN_FWD connection (index 0) and a FRESH outbound one
        // (index 1). Another connection to the peer is Direct. The fresh outbound connection must
        // be reused.
        let conns = vec![
            fwd_entry(true, true, true, false, Duration::from_secs(600)),
            fwd_entry(true, true, true, false, Duration::from_millis(200)),
            fwd_entry(false, false, true, true, Duration::from_secs(600)),
        ];
        assert_eq!(select_fwd_pool(&conns, false), FwdPoolChoice::Reuse(1));

        // Without the fresh outbound connection the old one IS stale and must be re-dialed.
        let stale_only = vec![
            fwd_entry(true, true, true, false, Duration::from_secs(600)),
            fwd_entry(false, false, true, true, Duration::from_secs(600)),
        ];
        assert_eq!(select_fwd_pool(&stale_only, false), FwdPoolChoice::Redial);
    }

    #[test]
    fn pool_selection_never_reuses_inbound_fwd_connection_for_outbound() {
        // Even a fresh, Direct INBOUND ALPN_FWD connection must NEVER be selected for outbound
        // `open_bi()` calls: hijacking an inbound peer connection causes protocol confusion.
        let inbound_only = vec![fwd_entry(true, false, true, true, Duration::from_millis(50))];
        assert_eq!(
            select_fwd_pool(&inbound_only, false),
            FwdPoolChoice::Redial
        );

        // When both an outbound (relay) and an inbound (direct) ALPN_FWD exist, only the outbound
        // entry may be chosen (or redialed once stale).
        let mixed_fresh_outbound = vec![
            fwd_entry(true, true, true, false, Duration::from_millis(200)),
            fwd_entry(true, false, true, true, Duration::from_millis(50)),
        ];
        assert_eq!(
            select_fwd_pool(&mixed_fresh_outbound, false),
            FwdPoolChoice::Reuse(0)
        );
    }

    #[test]
    fn pool_selection_prefers_a_direct_fwd_connection_and_skips_dead_ones() {
        let conns = vec![
            fwd_entry(true, true, false, true, Duration::from_secs(1)), // closed
            fwd_entry(true, true, true, true, Duration::from_secs(1)),
            fwd_entry(true, true, true, false, Duration::from_secs(1)),
        ];
        assert_eq!(select_fwd_pool(&conns, false), FwdPoolChoice::Reuse(1));

        // No outbound ALPN_FWD connection at all -> re-dial.
        let only_other = vec![fwd_entry(false, true, true, true, Duration::from_secs(1))];
        assert_eq!(select_fwd_pool(&only_other, false), FwdPoolChoice::Redial);
    }

    #[test]
    fn pool_selection_keeps_a_relay_stuck_connection_when_nothing_else_is_direct() {
        let conns = vec![fwd_entry(true, true, true, false, Duration::from_secs(600))];
        assert_eq!(select_fwd_pool(&conns, false), FwdPoolChoice::Reuse(0));
        // `force_relay_only` means "no direct path exists", so re-dialing cannot help either.
        assert_eq!(select_fwd_pool(&conns, true), FwdPoolChoice::Reuse(0));
    }

    #[test]
    fn revocation_clears_pooled_and_retired_connections() {
        // Verify per-ALPN, per-direction, and privilege-downgrade authorization checks as well as
        // empty-entry cleanup in `collect_revoked_conns`.
        let revoked = crate::identity::DeviceKeypair::generate("peer-revoked").node_id();
        let mut active: HashMap<EndpointId, Vec<PooledConn>> = HashMap::new();
        let mut retired: HashMap<EndpointId, Vec<RetiredConn>> = HashMap::new();
        active.insert(revoked, Vec::new());
        retired.insert(revoked, Vec::new());

        let to_close = collect_revoked_conns(
            |peer_id, _, _, _| *peer_id != revoked,
            &mut active,
            &mut retired,
        );
        assert!(to_close.is_empty(), "no live connection handles in this test");
        assert!(!active.contains_key(&revoked));
        assert!(!retired.contains_key(&revoked));

        // Per-ALPN & downgrade checks via `is_conn_still_authorized`:
        let auth = MeshAuthorizer::new("local_node");
        auth.apply_hub_snapshot(
            Vec::new(),
            vec![crate::proto::PeerGrantView {
                id: "g1".into(),
                owner_node_id: "local_node".into(),
                owner_account_id: "acc_local".into(),
                peer_node_id: "grantee".into(),
                peer_account_id: "acc_grantee".into(),
                scopes: vec![crate::proto::SCOPE_XFER.into()],
                mode: crate::proto::PairInviteMode::PeerGrant,
                created_at: String::new(),
                revoked_at: None,
            }],
        );
        let initial_wb_and_xfer = PeerAuthInfo {
            remote_node_id: "grantee".into(),
            account_id: "acc_grantee".into(),
            is_same_account: false,
            is_same_mesh_group: false,
            is_control_ticket_pending: false,
            is_group_voice_pending: false,
            is_hubnet_pending: false,
            scopes: vec![
                crate::proto::SCOPE_WORKBENCH.into(),
                crate::proto::SCOPE_XFER.into(),
            ],
        };
        let initial_xfer_only = PeerAuthInfo {
            scopes: vec![crate::proto::SCOPE_XFER.into()],
            ..initial_wb_and_xfer.clone()
        };
        // ALPN_WORKBENCH revoked -> rejected.
        assert!(!is_conn_still_authorized(
            &auth,
            "grantee",
            ALPN_WORKBENCH,
            ConnDirection::Inbound,
            Some(&initial_wb_and_xfer),
        ));
        // Even on ALPN_XFER, a connection originally captured with workbench+xfer is downgraded -> rejected.
        assert!(!is_conn_still_authorized(
            &auth,
            "grantee",
            ALPN_XFER,
            ConnDirection::Inbound,
            Some(&initial_wb_and_xfer),
        ));
        // An inbound ALPN_XFER connection originally captured with xfer-only stays authorized.
        assert!(is_conn_still_authorized(
            &auth,
            "grantee",
            ALPN_XFER,
            ConnDirection::Inbound,
            Some(&initial_xfer_only),
        ));
        // Outbound to grantee is NOT authorized by an inbound grant.
        assert!(!is_conn_still_authorized(
            &auth,
            "grantee",
            ALPN_XFER,
            ConnDirection::Outbound,
            None,
        ));
    }

    #[test]
    fn fwd_pool_maintenance_retires_only_outbound_fwd_and_already_closed_connections() {
        // Pool maintenance drops the handle (quinn closes implicitly once the last stream ends);
        // it must never force-close a connection that may still carry live Exit flows, and must
        // not retire an inbound peer ALPN_FWD connection.
        assert!(should_retire_from_fwd_pool(ALPN_FWD, true, false));
        assert!(should_retire_from_fwd_pool(ALPN_FWD, true, true));
        assert!(!should_retire_from_fwd_pool(ALPN_FWD, false, false));
        assert!(should_retire_from_fwd_pool(ALPN_FWD, false, true));
        assert!(should_retire_from_fwd_pool(ALPN_PING, true, true));
        assert!(!should_retire_from_fwd_pool(ALPN_PING, true, false));
        assert!(!should_retire_from_fwd_pool(ALPN_CONTROL, true, false));
        assert!(!should_retire_from_fwd_pool(ALPN_WORKBENCH, true, false));
    }

    #[test]
    fn ambiguous_hub_auth_failures_keep_last_known_good_table() {
        let cases = [
            HubClientError::Api {
                status: reqwest::StatusCode::UNAUTHORIZED,
                message: "request timestamp outside allowed ±60s window".into(),
            },
            HubClientError::Api {
                status: reqwest::StatusCode::UNAUTHORIZED,
                message: "replayed request nonce".into(),
            },
            HubClientError::Api {
                status: reqwest::StatusCode::FORBIDDEN,
                message: "rate limit exceeded".into(),
            },
            HubClientError::Api {
                status: reqwest::StatusCode::TOO_MANY_REQUESTS,
                message: "too many requests".into(),
            },
            HubClientError::InvalidUrl("bad hub url".into()),
        ];
        for err in &cases {
            assert_eq!(
                classify_auth_sync_error(err),
                AuthSyncFailure::KeepLastKnownGood,
                "must not clear the authorizer for {err}"
            );
        }
    }

    #[test]
    fn explicit_hub_revocation_clears_authorizer() {
        let err = HubClientError::Api {
            status: reqwest::StatusCode::FORBIDDEN,
            message: "device has been revoked".into(),
        };
        assert_eq!(
            classify_auth_sync_error(&err),
            AuthSyncFailure::ExplicitRevocation
        );

        // Only 403 + an explicit revocation message counts; a 401 mentioning revocation does not.
        let unauthorized = HubClientError::Api {
            status: reqwest::StatusCode::UNAUTHORIZED,
            message: "device has been revoked".into(),
        };
        assert_eq!(
            classify_auth_sync_error(&unauthorized),
            AuthSyncFailure::KeepLastKnownGood
        );
    }

    #[test]
    fn timeout_budgets_prevent_stale_ping_and_idle_inversions() {
        assert!(
            CACHED_PING_IO_TIMEOUT < FRESH_PING_IO_TIMEOUT,
            "cached ping must fail faster than fresh ping so stale NAT mappings are evicted promptly"
        );
        assert!(
            CACHED_PING_IO_TIMEOUT + FRESH_PING_IO_TIMEOUT <= Duration::from_secs(8),
            "cached evict + fresh ping must fit inside the 8s exit health probe timeout"
        );
        assert!(
            QUIC_KEEP_ALIVE_INTERVAL * 4 <= QUIC_MAX_IDLE_TIMEOUT,
            "idle timeout must tolerate multiple lost keepalives"
        );
        assert!(
            QUIC_MAX_IDLE_TIMEOUT <= Duration::from_secs(30),
            "idle timeout should detect silent NAT black-holes within 30s"
        );
    }
}
