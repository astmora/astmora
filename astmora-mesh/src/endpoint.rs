use std::{
    collections::{HashMap, HashSet},
    future::Future,
    net::{Ipv4Addr, Ipv6Addr, SocketAddrV4, SocketAddrV6},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use base64::Engine as _;
use chrono::Utc;
use iroh::{
    endpoint::{presets, BindOpts, Connection, QuicTransportConfig, VarInt},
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
    net_filter::{OverlayAwarePathSelector, OverlayFilter},
    proto::{DeviceCapabilitiesDto, NodeAddrResponse, UpdateEndpointAddrRequest},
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
const MAX_RELAY_MAP_ENTRIES: usize = 16;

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
    pinned_relay: bool,
    known_relays: Arc<RwLock<HashSet<RelayUrl>>>,
    overlay_filter: Arc<OverlayFilter>,
    force_relay_only: bool,
    workbench_handler: Arc<RwLock<Option<WorkbenchStreamHandler>>>,
    control_handler: Arc<RwLock<Option<ControlStreamHandler>>>,
    forward_handler: Arc<RwLock<Option<ForwardStreamHandler>>>,
    tun_handler: Arc<RwLock<Option<TunConnectionHandler>>>,
    group_voice_handler: Arc<RwLock<Option<GroupVoiceConnectionHandler>>>,
    active_conns: Arc<RwLock<HashMap<EndpointId, Vec<Connection>>>>,
    ticket_control_conns: Arc<RwLock<HashMap<EndpointId, Vec<Connection>>>>,
    fwd_connect_locks: Arc<RwLock<HashMap<EndpointId, Arc<tokio::sync::Mutex<()>>>>>,
    stop_tx: watch::Sender<bool>,
    accept_task: tokio::task::JoinHandle<()>,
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
        let mut relay_url: RelayUrl = relay_url_raw
            .as_str()
            .parse()
            .map_err(|e| MeshError::InvalidRelayUrl(format!("{e}")))?;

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
            if let Some(cert) = matched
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
                let qport = entry.quic_port.filter(|&p| p != 0);
                if let Some(cert) = entry
                    .quic_cert_der_b64
                    .as_deref()
                    .and_then(decode_qad_cert_der)
                {
                    qad_extra_certs.push(cert);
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

        let hub_signing_key: Option<EndpointId> = hub_info_opt
            .as_ref()
            .and_then(|info| info.hub_signing_key.as_deref())
            .and_then(|raw| raw.trim().parse::<EndpointId>().ok());

        let overlay_filter = Arc::new(OverlayFilter::detect().await);
        let fixed_quic_port = config.quic_port.filter(|&p| p > 0);
        let (primary_v4, stun_probe) =
            if !config.force_relay_only && !is_loopback_hub_url(&config.hub_url) {
                let primary_v4 = stun::detect_primary_physical_v4(&overlay_filter).await;
                let bind_ip = primary_v4.unwrap_or(Ipv4Addr::UNSPECIFIED);
                let stun_probe = if fixed_quic_port.is_none() {
                    stun::probe_external_v4(&overlay_filter, bind_ip).await
                } else {
                    None
                };
                (primary_v4, stun_probe)
            } else {
                (None, None)
            };
        let caps_arc = Arc::new(RwLock::new(config.capabilities.clone()));
        let runtime = tokio::runtime::Handle::current();

        #[derive(Clone, Copy)]
        enum IpBindMode {
            FixedPort(Ipv4Addr, u16),
            StunPort,
            PhysicalEphemeral(Ipv4Addr),
            Default,
        }

        let make_builder = |mode: IpBindMode| {
            let lookup = HubAddressLookup::new(
                hub.clone(),
                runtime.clone(),
                relay_url.clone(),
                caps_arc.clone(),
                overlay_filter.clone(),
            );
            let mut bbr3 = Bbr3Config::default();
            // Generous initial window (~76 KB) so cross-border high-BDP links ramp up quickly
            // and BBRv3 sustains throughput under moderate ISP UDP packet loss where Cubic collapses.
            bbr3.initial_window(64 * 1200);
            let mut transport = QuicTransportConfig::builder()
                .congestion_controller_factory(Arc::new(bbr3))
                .keep_alive_interval(Duration::from_secs(5))
                .max_concurrent_bidi_streams(VarInt::from_u32(1024))
                .stream_receive_window(VarInt::from_u32(8 * 1024 * 1024))
                .receive_window(VarInt::from_u32(32 * 1024 * 1024))
                .send_window(32 * 1024 * 1024)
                .datagram_receive_buffer_size(Some(4 * 1024 * 1024))
                .datagram_send_buffer_size(4 * 1024 * 1024)
                .initial_mtu(1200)
                .min_mtu(1200)
                .mtu_discovery_config(None);
            #[cfg(windows)]
            {
                // Windows UDP GSO (`UDP_SEND_MSG_SIZE`) can silently drop or stall multi-packet
                // bursts under third-party WFP/DLP/Hyper-V filter drivers and strict-MTU gateways.
                transport = transport.enable_segmentation_offload(false);
            }
            if let Ok(idle) = Duration::from_secs(60).try_into() {
                transport = transport.max_idle_timeout(Some(idle));
            }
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
                    IpBindMode::FixedPort(ip, port) => Some((ip, port, &[][..])),
                    IpBindMode::StunPort => stun_probe
                        .as_ref()
                        .map(|p| (p.bind_ip, p.local_port, p.external_addrs.as_slice())),
                    IpBindMode::PhysicalEphemeral(ip) => Some((ip, 0, &[][..])),
                    IpBindMode::Default => None,
                };
                if let Some((bind_ip, port, external_addrs)) = v4_target {
                    let v4_bind = SocketAddrV4::new(bind_ip, port);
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

        let endpoint = if let Some(port) = fixed_quic_port.filter(|_| !config.force_relay_only) {
            let bind_ip = primary_v4.unwrap_or(Ipv4Addr::UNSPECIFIED);
            match make_builder(IpBindMode::FixedPort(bind_ip, port)).bind().await {
                Ok(ep) => {
                    info!(
                        bind_ip = %bind_ip,
                        quic_port = port,
                        "astmora-mesh bound fixed UDP QUIC port"
                    );
                    ep
                }
                Err(err) => {
                    warn!(
                        quic_port = port,
                        %err,
                        "binding fixed UDP QUIC port failed (port may be in use); falling back to ephemeral port"
                    );
                    make_builder(IpBindMode::Default)
                        .bind()
                        .await
                        .map_err(|e| MeshError::Bind(format!("{e:#}")))?
                }
            }
        } else if stun_probe.is_some() {
            match make_builder(IpBindMode::StunPort).bind().await {
                Ok(ep) => {
                    if let Some(ref probe) = stun_probe {
                        info!(
                            bind_ip = %probe.bind_ip,
                            local_port = probe.local_port,
                            external_addrs = ?probe.external_addrs,
                            "astmora-mesh bound UDP port with STUN-discovered external IPv4 addresses"
                        );
                    }
                    ep
                }
                Err(err) => {
                    warn!("binding STUN-probed UDP port failed ({err:#}); falling back to ephemeral port");
                    if let Some(ip) = primary_v4 {
                        match make_builder(IpBindMode::PhysicalEphemeral(ip)).bind().await {
                            Ok(ep) => ep,
                            Err(err2) => {
                                warn!("binding primary physical IPv4 {ip} failed ({err2:#}); falling back to default IPv4 bind");
                                make_builder(IpBindMode::Default)
                                    .bind()
                                    .await
                                    .map_err(|e| MeshError::Bind(format!("{e:#}")))?
                            }
                        }
                    } else {
                        make_builder(IpBindMode::Default)
                            .bind()
                            .await
                            .map_err(|e| MeshError::Bind(format!("{e:#}")))?
                    }
                }
            }
        } else if let Some(ip) = primary_v4 {
            match make_builder(IpBindMode::PhysicalEphemeral(ip)).bind().await {
                Ok(ep) => {
                    info!(
                        bind_ip = %ip,
                        "astmora-mesh bound primary physical IPv4 with ephemeral UDP port"
                    );
                    ep
                }
                Err(err) => {
                    warn!("binding primary physical IPv4 {ip} failed ({err:#}); falling back to default IPv4 bind");
                    make_builder(IpBindMode::Default)
                        .bind()
                        .await
                        .map_err(|e| MeshError::Bind(format!("{e:#}")))?
                }
            }
        } else {
            make_builder(IpBindMode::Default)
                .bind()
                .await
                .map_err(|e| MeshError::Bind(format!("{e:#}")))?
        };

        // Give the endpoint a moment to attach to the self-hosted relay (and run QAD if enabled)
        // so its EndpointAddr carries the active home relay URL before publishing to Hub.
        let _ = tokio::time::timeout(Duration::from_secs(5), endpoint.online()).await;

        let addr_now = endpoint.addr();
        let filtered_direct_addrs =
            overlay_filter.filter_socket_addrs(addr_now.ip_addrs().copied());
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
        let active_conns: Arc<RwLock<HashMap<EndpointId, Vec<Connection>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let ticket_control_conns: Arc<RwLock<HashMap<EndpointId, Vec<Connection>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let known_relays = Arc::new(RwLock::new(known_relay_urls));
        let (stop_tx, stop_rx) = watch::channel(false);

        let accept_task = tokio::spawn(run_accept_loop(
            endpoint.clone(),
            hub.clone(),
            authorizer.clone(),
            caps_arc.clone(),
            relay_url.clone(),
            pinned_relay,
            known_relays.clone(),
            overlay_filter.clone(),
            workbench_handler.clone(),
            control_handler.clone(),
            forward_handler.clone(),
            tun_handler.clone(),
            group_voice_handler.clone(),
            active_conns.clone(),
            ticket_control_conns.clone(),
            config.xfer_dest_dir.clone(),
            config.max_xfer_bytes,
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
            pinned_relay,
            known_relays,
            overlay_filter,
            force_relay_only: config.force_relay_only,
            workbench_handler,
            control_handler,
            forward_handler,
            tun_handler,
            group_voice_handler,
            active_conns,
            ticket_control_conns,
            fwd_connect_locks: Arc::new(RwLock::new(HashMap::new())),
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
        self.known_relays
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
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
        sync_relays_from_hub(&self.endpoint, &self.hub, &self.relay_url, &self.known_relays).await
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
        self.track_connection(peer, conn.clone());
        Ok(conn)
    }

    /// Connects a dedicated `/astmora/tun/1` QUIC session to a trusted same-account or
    /// same-Mesh-group peer for optional L3 virtual NIC packet forwarding.
    pub async fn connect_tun(&self, peer: EndpointId) -> Result<Connection, MeshError> {
        self.connect(peer, ALPN_TUN).await
    }

    /// Returns a live pooled `/astmora/fwd/1` QUIC connection to `peer`, establishing one with
    /// per-peer singleflight deduplication so bursts of concurrent Exit/Jump flows (e.g. YouTube
    /// video segments, thumbnails, and DNS queries) multiplex over a single warmed-up BBRv3 P2P
    /// connection instead of spawning dozens of cold handshakes.
    async fn get_or_connect_forward_conn(&self, peer: EndpointId) -> Result<Connection, MeshError> {
        let peer_str = peer.to_string();
        if self.authorizer.authorize(&peer_str, ALPN_FWD).is_none() {
            let _ = self.authorizer.sync_from_hub(&self.hub).await;
            if self.authorizer.authorize(&peer_str, ALPN_FWD).is_none() {
                return Err(MeshError::Unauthorized);
            }
        }

        let find_usable = || -> Option<Connection> {
            let guard = self.active_conns.read().unwrap_or_else(|e| e.into_inner());
            let list = guard.get(&peer)?;
            let direct_other = !self.force_relay_only
                && list.iter().any(|c| {
                    c.close_reason().is_none()
                        && matches!(observe_selected_path(c), PathKind::Direct(_))
                });
            // Prefer an already-Direct ALPN_FWD connection first.
            if let Some(c) = list.iter().rev().find(|c| {
                c.close_reason().is_none()
                    && c.alpn() == ALPN_FWD
                    && matches!(observe_selected_path(c), PathKind::Direct(_))
            }) {
                return Some(c.clone());
            }
            // Otherwise reuse an alive ALPN_FWD connection unless another connection to the same
            // peer is already Direct (meaning this one is stuck on Relay and worth re-dialing).
            if !direct_other {
                return list
                    .iter()
                    .rev()
                    .find(|c| c.close_reason().is_none() && c.alpn() == ALPN_FWD)
                    .cloned();
            }
            None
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

        // Evict any stale Relay-stuck ALPN_FWD connection before establishing a fresh one.
        let stale: Vec<Connection> = {
            let mut guard = self.active_conns.write().unwrap_or_else(|e| e.into_inner());
            if let Some(list) = guard.get_mut(&peer) {
                let mut evicted = Vec::new();
                list.retain(|c| {
                    if c.close_reason().is_some() || c.alpn() == ALPN_FWD {
                        evicted.push(c.clone());
                        false
                    } else {
                        true
                    }
                });
                evicted
            } else {
                Vec::new()
            }
        };
        for old in stale {
            if old.close_reason().is_none() {
                old.close(0u32.into(), b"forward pool refresh");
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
    /// WiFi <-> 5G/Cellular switch or Doze wakeup), evicting stale pooled `/astmora/fwd/1`
    /// connections so new Exit/Jump streams reconnect immediately without waiting for QUIC
    /// idle/open_bi timeouts, and republishing fresh endpoint addresses to Hub.
    pub async fn notify_network_change(&self) {
        self.endpoint.network_change().await;
        let stale_fwd: Vec<Connection> = {
            let mut guard = self.active_conns.write().unwrap_or_else(|e| e.into_inner());
            let mut evicted = Vec::new();
            for conns in guard.values_mut() {
                conns.retain(|c| {
                    if c.close_reason().is_some() || c.alpn() == ALPN_FWD {
                        evicted.push(c.clone());
                        false
                    } else {
                        true
                    }
                });
            }
            evicted
        };
        for conn in stale_fwd {
            if conn.close_reason().is_none() {
                conn.close(0u32.into(), b"network change");
            }
        }
        let _ = self.publish_now().await;
    }

    /// Opens an encrypted P2P TCP port-forwarding bi-stream (`/astmora/fwd/1`) to a trusted
    /// same-account or same-Mesh-group peer, multiplexing over a pooled persistent QUIC session.
    pub async fn open_forward_stream(
        &self,
        peer: EndpointId,
    ) -> Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream), MeshError> {
        let conn = self.get_or_connect_forward_conn(peer).await?;
        match tokio::time::timeout(Duration::from_secs(3), conn.open_bi()).await {
            Ok(Ok(pair)) => return Ok(pair),
            Ok(Err(err)) => {
                debug!(%peer, %err, "pooled ALPN_FWD open_bi failed; evicting stale conn and retrying once");
            }
            Err(_) => {
                warn!(%peer, "pooled ALPN_FWD open_bi timed out; evicting stale conn and retrying once");
            }
        }
        conn.close(0u32.into(), b"forward stream stale");
        let dead_id = conn.stable_id();
        {
            let mut guard = self.active_conns.write().unwrap_or_else(|e| e.into_inner());
            if let Some(list) = guard.get_mut(&peer) {
                list.retain(|c| c.stable_id() != dead_id && c.close_reason().is_none());
            }
        }
        let fresh = self.get_or_connect_forward_conn(peer).await?;
        fresh
            .open_bi()
            .await
            .map_err(|e| MeshError::Stream(e.to_string()))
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
        )
        .await
    }

    /// Refreshes local authorization cache from Hub and immediately kicks any active QUIC
    /// connections whose remote peer is no longer permitted (or all connections if this node
    /// itself has been revoked).
    pub async fn sync_authorizations(&self) -> Result<(), MeshError> {
        sync_authorizations_and_kick(&self.hub, &self.authorizer, &self.active_conns).await
    }

    pub fn disconnect_peer(&self, peer: EndpointId) {
        let conns = self
            .active_conns
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&peer)
            .unwrap_or_default();
        for conn in conns {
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
        for conn in conns {
            conn.close(403u32.into(), b"control session revoked");
        }
    }

    pub async fn connect(&self, peer: EndpointId, alpn: &[u8]) -> Result<Connection, MeshError> {
        let peer_str = peer.to_string();
        if self.authorizer.authorize(&peer_str, alpn).is_none() {
            let _ = self.authorizer.sync_from_hub(&self.hub).await;
            if self.authorizer.authorize(&peer_str, alpn).is_none() {
                return Err(MeshError::Unauthorized);
            }
        }
        let conn = self
            .endpoint
            .connect(peer, alpn)
            .await
            .map_err(|e| MeshError::Connect(format!("{e:#}")))?;
        self.track_connection(peer, conn.clone());
        Ok(conn)
    }

    fn track_connection(&self, peer: EndpointId, conn: Connection) {
        let mut guard = self.active_conns.write().unwrap_or_else(|e| e.into_inner());
        let list = guard.entry(peer).or_default();
        list.retain(|c| c.close_reason().is_none());
        list.push(conn);
    }

    pub async fn ping(&self, peer: EndpointId) -> Result<PingReport, MeshError> {
        let conn = self.connect(peer, ALPN_PING).await?;
        let first = Self::send_ping_once(&conn).await?;

        // When a fresh cross-NAT connection initially establishes over Relay, give iroh's
        // background QUIC NAT traversal (hole-punching) a brief window to promote a direct path,
        // then re-measure once so `astmora mesh ping` reports the true steady-state P2P path/RTT.
        if !self.force_relay_only && matches!(first.path_kind, PathKind::Relay(_)) {
            let deadline = Instant::now() + Duration::from_millis(4000);
            while Instant::now() < deadline {
                if matches!(observe_selected_path(&conn), PathKind::Direct(_)) {
                    if let Ok(upgraded) = Self::send_ping_once(&conn).await {
                        return Ok(upgraded);
                    }
                    break;
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        }

        Ok(first)
    }

    async fn send_ping_once(conn: &Connection) -> Result<PingReport, MeshError> {
        let started = Instant::now();
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| MeshError::Stream(format!("{e:#}")))?;

        let req = PingRequest {
            nonce: Uuid::new_v4().to_string(),
            client_ts_ms: Utc::now().timestamp_millis(),
        };
        let req_bytes = serde_json::to_vec(&req).map_err(|e| MeshError::Stream(e.to_string()))?;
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
                if authorizer.authorize(&peer_str, ALPN_WORKBENCH).is_none() {
                    let _ = authorizer.sync_from_hub(&hub).await;
                    if authorizer.authorize(&peer_str, ALPN_WORKBENCH).is_none() {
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
                    list.push(fresh.clone());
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
        let (send, recv) = conn
            .open_bi()
            .await
            .map_err(|e| MeshError::Stream(format!("{e:#}")))?;
        Ok(xfer::send_file_stream(send, recv, src_path, transfer_id).await?)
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
        if self.authorizer.authorize(&peer_str, ALPN_CONTROL).is_none() {
            let _ = self.authorizer.sync_from_hub(&self.hub).await;
            if self.authorizer.authorize(&peer_str, ALPN_CONTROL).is_none() {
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
                    .find(|c| c.close_reason().is_none() && c.alpn() == ALPN_CONTROL)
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
        if let Some(conn) = existing {
            let stuck_on_relay = !self.force_relay_only
                && peer_has_direct_other
                && matches!(observe_selected_path(&conn), PathKind::Relay(_));
            if !stuck_on_relay {
                match tokio::time::timeout(Duration::from_millis(1500), conn.open_bi()).await {
                    Ok(Ok((send, recv))) => return Ok((send, recv, conn)),
                    Ok(Err(err)) => {
                        debug!(%peer, %err, "cached ALPN_CONTROL open_bi failed; evicting stale conn");
                    }
                    Err(_) => {
                        warn!(%peer, "cached ALPN_CONTROL open_bi timed out; evicting stale conn");
                    }
                }
            } else {
                info!(%peer, "cached ALPN_CONTROL connection stuck on relay while peer is direct; reconnecting");
            }
            conn.close(0u32.into(), b"control stream stale");
            let dead_id = conn.stable_id();
            let mut guard = self.active_conns.write().unwrap_or_else(|e| e.into_inner());
            if let Some(list) = guard.get_mut(&peer) {
                list.retain(|c| c.stable_id() != dead_id && c.close_reason().is_none());
            }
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
        let (send, recv) = conn
            .open_bi()
            .await
            .map_err(|e| MeshError::Stream(format!("{e:#}")))?;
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
                    .find(|c| c.close_reason().is_none() && c.alpn() == ALPN_CONTROL)
                    .cloned()
            })
        };
        if let Some(conn) = existing {
            match tokio::time::timeout(Duration::from_millis(1500), conn.open_bi()).await {
                Ok(Ok((send, recv))) => return Ok((send, recv, conn)),
                _ => {
                    conn.close(0u32.into(), b"direct control stream stale");
                    let dead_id = conn.stable_id();
                    let mut guard = self
                        .ticket_control_conns
                        .write()
                        .unwrap_or_else(|e| e.into_inner());
                    if let Some(list) = guard.get_mut(&peer) {
                        list.retain(|c| c.stable_id() != dead_id && c.close_reason().is_none());
                    }
                }
            }
        }

        let mut transport_addrs: Vec<TransportAddr> = Vec::new();
        if let Ok(relay_url) = target_addr.relay_url.trim().parse::<RelayUrl>() {
            transport_addrs.push(TransportAddr::Relay(relay_url));
        }
        if !self.force_relay_only {
            for ip in self
                .overlay_filter
                .filter_socket_addrs(target_addr.direct_addrs.iter().copied())
            {
                transport_addrs.push(TransportAddr::Ip(ip));
            }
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
            list.retain(|c| c.close_reason().is_none());
            list.push(conn.clone());
        }

        info!(%peer, path = %describe_path(&observe_selected_path(&conn)), "opened direct ticket ALPN_CONTROL stream");
        let (send, recv) = conn
            .open_bi()
            .await
            .map_err(|e| MeshError::Stream(format!("{e:#}")))?;
        Ok((send, recv, conn))
    }

    pub async fn shutdown(self) {
        let _ = self.stop_tx.send(true);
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

const KEEPALIVE_INTERVAL_SECS: u64 = 90;

async fn publish_endpoint_addr(
    endpoint: &Endpoint,
    hub: &HubClient,
    capabilities: &RwLock<DeviceCapabilitiesDto>,
    default_relay: &RelayUrl,
    overlay_filter: &OverlayFilter,
) -> Result<(), MeshError> {
    overlay_filter.refresh().await;
    let addr = endpoint.addr();
    let caps = capabilities
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let req = UpdateEndpointAddrRequest {
        relay_url: addr
            .relay_urls()
            .next()
            .cloned()
            .unwrap_or_else(|| default_relay.clone())
            .to_string(),
        direct_addrs: overlay_filter.filter_socket_addrs(addr.ip_addrs().copied()),
        capabilities: Some(caps),
    };
    hub.publish_addr(&req).await?;
    Ok(())
}

async fn sync_authorizations_and_kick(
    hub: &HubClient,
    authorizer: &MeshAuthorizer,
    active_conns: &RwLock<HashMap<EndpointId, Vec<Connection>>>,
) -> Result<(), MeshError> {
    let sync_res = authorizer.sync_from_hub(hub).await;
    if let Err(HubClientError::Api { status, .. }) = &sync_res {
        if matches!(
            *status,
            reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::UNAUTHORIZED
        ) {
            authorizer.clear();
        }
    }
    let mut to_close: Vec<Connection> = Vec::new();
    {
        let mut guard = active_conns.write().unwrap_or_else(|e| e.into_inner());
        let mut revoked_ids: Vec<EndpointId> = Vec::new();
        for (peer_id, conns) in guard.iter() {
            if !authorizer.is_peer_allowed(&peer_id.to_string()) {
                revoked_ids.push(*peer_id);
                to_close.extend(conns.iter().cloned());
            }
        }
        for peer_id in revoked_ids {
            guard.remove(&peer_id);
        }
    }
    for conn in to_close {
        conn.close(403u32.into(), b"peer revoked");
    }
    sync_res?;
    Ok(())
}

async fn sync_relays_from_hub(
    endpoint: &Endpoint,
    hub: &HubClient,
    primary_relay: &RelayUrl,
    known_relays: &RwLock<HashSet<RelayUrl>>,
) -> Result<usize, MeshError> {
    let resp = hub.list_relays().await?;
    let mut desired: Vec<(RelayUrl, Option<u16>)> = Vec::new();
    let mut desired_set: HashSet<RelayUrl> = HashSet::new();

    // Always retain the Hub's primary built-in relay as the fallback anchor.
    desired_set.insert(primary_relay.clone());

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
        if old_url != primary_relay && !desired_set.contains(old_url) {
            endpoint.remove_relay(old_url).await;
            info!(relay = %old_url, "removed offline Astmora Relay from live RelayMap");
        }
    }

    let count = desired_set.len();
    *known_relays.write().unwrap_or_else(|e| e.into_inner()) = desired_set;
    Ok(count)
}

#[allow(clippy::too_many_arguments)]
async fn run_accept_loop(
    endpoint: Endpoint,
    hub: Arc<HubClient>,
    authorizer: Arc<MeshAuthorizer>,
    capabilities: Arc<RwLock<DeviceCapabilitiesDto>>,
    default_relay: RelayUrl,
    pinned_relay: bool,
    known_relays: Arc<RwLock<HashSet<RelayUrl>>>,
    overlay_filter: Arc<OverlayFilter>,
    workbench_handler: Arc<RwLock<Option<WorkbenchStreamHandler>>>,
    control_handler: Arc<RwLock<Option<ControlStreamHandler>>>,
    forward_handler: Arc<RwLock<Option<ForwardStreamHandler>>>,
    tun_handler: Arc<RwLock<Option<TunConnectionHandler>>>,
    group_voice_handler: Arc<RwLock<Option<GroupVoiceConnectionHandler>>>,
    active_conns: Arc<RwLock<HashMap<EndpointId, Vec<Connection>>>>,
    ticket_control_conns: Arc<RwLock<HashMap<EndpointId, Vec<Connection>>>>,
    xfer_dest_dir: PathBuf,
    max_xfer_bytes: u64,
    mut stop_rx: watch::Receiver<bool>,
) {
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
                if let Err(err) = publish_endpoint_addr(&endpoint, &hub, &capabilities, &default_relay, &overlay_filter).await {
                    debug!(%err, "mesh periodic addr keepalive failed");
                }
                if let Err(err) = sync_authorizations_and_kick(&hub, &authorizer, &active_conns).await {
                    debug!(%err, "mesh periodic auth sync failed");
                }
                if !pinned_relay {
                    if let Err(err) = sync_relays_from_hub(&endpoint, &hub, &default_relay, &known_relays).await {
                        debug!(%err, "mesh periodic relay map sync failed");
                    }
                }
            }
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else {
                    break;
                };
                let hub_c = hub.clone();
                let auth_c = authorizer.clone();
                let wb_c = workbench_handler.clone();
                let ctrl_c = control_handler.clone();
                let fwd_c = forward_handler.clone();
                let tun_c = tun_handler.clone();
                let gvoice_c = group_voice_handler.clone();
                let conns_c = active_conns.clone();
                let ticket_conns_c = ticket_control_conns.clone();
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

                    let mut auth_info = auth_c.authorize(&remote_id.to_string(), &alpn);
                    if auth_info.is_none() {
                        if let Err(err) = auth_c.sync_from_hub(&hub_c).await {
                            warn!("failed to refresh mesh authorizations from hub: {err}");
                        }
                        auth_info = auth_c.authorize(&remote_id.to_string(), &alpn);
                    }
                    let (peer_auth, is_ticket_conn) = match auth_info {
                        Some(info) => (info, false),
                        None if alpn.as_slice() == ALPN_CONTROL => {
                            // Standalone remote-control invite path: allow external peers to open
                            // `/astmora/control/1` ONLY into strict ticket-auth handshake mode.
                            // Non-control ALPNs (`workbench`/`xfer`/`ping`) remain 403-rejected.
                            (
                                PeerAuthInfo {
                                    remote_node_id: remote_id.to_string(),
                                    account_id: String::new(),
                                    is_same_account: false,
                                    is_same_mesh_group: false,
                                    is_control_ticket_pending: true,
                                    is_group_voice_pending: false,
                                    scopes: Vec::new(),
                                },
                                true,
                            )
                        }
                        None if alpn.as_slice() == ALPN_GROUP_VOICE => {
                            // Cross-account group members may dial `/astmora/group-voice/1`
                            // without a direct Mesh peer grant; the group voice handler verifies
                            // active group membership + room_id fail-closed before accepting media.
                            (
                                PeerAuthInfo {
                                    remote_node_id: remote_id.to_string(),
                                    account_id: String::new(),
                                    is_same_account: false,
                                    is_same_mesh_group: false,
                                    is_control_ticket_pending: false,
                                    is_group_voice_pending: true,
                                    scopes: Vec::new(),
                                },
                                false,
                            )
                        }
                        None => {
                            info!(remote = %remote_id, alpn = %String::from_utf8_lossy(&alpn), "rejected unauthorized mesh peer");
                            conn.close(403u32.into(), b"unauthorized");
                            return;
                        }
                    };

                    {
                        let target_map = if is_ticket_conn {
                            &ticket_conns_c
                        } else {
                            &conns_c
                        };
                        let mut guard = target_map.write().unwrap_or_else(|e| e.into_inner());
                        let entry = guard.entry(remote_id).or_default();
                        entry.retain(|c| c.close_reason().is_none());
                        entry.push(conn.clone());
                    }

                    handle_connection(
                        conn,
                        peer_auth,
                        wb_c,
                        ctrl_c,
                        fwd_c,
                        tun_c,
                        gvoice_c,
                        dest_c,
                        max_xfer_bytes,
                    )
                    .await;
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_connection(
    conn: Connection,
    peer_auth: crate::alpn::PeerAuthInfo,
    workbench_handler: Arc<RwLock<Option<WorkbenchStreamHandler>>>,
    control_handler: Arc<RwLock<Option<ControlStreamHandler>>>,
    forward_handler: Arc<RwLock<Option<ForwardStreamHandler>>>,
    tun_handler: Arc<RwLock<Option<TunConnectionHandler>>>,
    group_voice_handler: Arc<RwLock<Option<GroupVoiceConnectionHandler>>>,
    xfer_dest_dir: PathBuf,
    max_xfer_bytes: u64,
) {
    let alpn = conn.alpn().to_vec();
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
    loop {
        let bi_res = if peer_auth.is_control_ticket_pending && !accepted_first {
            match tokio::time::timeout(Duration::from_secs(10), conn.accept_bi()).await {
                Ok(res) => res,
                Err(_) => {
                    conn.close(403u32.into(), b"control auth timeout");
                    break;
                }
            }
        } else {
            conn.accept_bi().await
        };
        let Ok((mut send, mut recv)) = bi_res else {
            break;
        };
        accepted_first = true;
        let auth_clone = peer_auth.clone();
        match alpn.as_slice() {
            ALPN_PING => {
                let conn_clone = conn.clone();
                tokio::spawn(async move {
                    if let Ok(bytes) = recv.read_to_end(16 * 1024).await {
                        if let Ok(req) = serde_json::from_slice::<PingRequest>(&bytes) {
                            let path = describe_path(&observe_selected_path(&conn_clone));
                            let resp = PingResponse {
                                nonce: req.nonce,
                                server_ts_ms: Utc::now().timestamp_millis(),
                                observed_path: path,
                            };
                            if let Ok(out) = serde_json::to_vec(&resp) {
                                let _ = send.write_all(&out).await;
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
                tokio::spawn(async move {
                    if let Err(err) = xfer::accept_file_stream(send, recv, &dest, max_xfer_bytes).await {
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
                    tokio::spawn(async move {
                        h(auth_clone, send, recv).await;
                    });
                } else {
                    let _ = send.reset(503u32.into());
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
