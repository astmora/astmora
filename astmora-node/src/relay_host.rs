use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use astmora_mesh::{
    HubClient, MeshAuthorizer, PublishRelayRequest, RelayScope, RelayUrl, Url,
    DEFAULT_RELAY_PORT,
};
use base64::{engine::general_purpose::STANDARD as B64_STD, Engine as _};
use iroh_relay::server::{
    Access, AccessControl, ClientRateLimit, ClientRequest, QuicConfig, RelayConfig, RelayUrls,
    Server, ServerConfig,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::{
    sync::watch,
    task::JoinHandle,
    time::{interval, MissedTickBehavior},
};
use tracing::{debug, info, warn};

const RELAY_HEARTBEAT_SECS: u64 = 90;
const GLOBAL_ACL_ALLOW_TTL: Duration = Duration::from_secs(60);
const GLOBAL_ACL_DENY_TTL: Duration = Duration::from_secs(30);
const GLOBAL_ACL_ERROR_TTL: Duration = Duration::from_secs(5);
const GLOBAL_ACL_CACHE_MAX: usize = 4096;
const GLOBAL_ACL_RATE_WINDOW: Duration = Duration::from_secs(10);
const GLOBAL_ACL_MAX_LOOKUPS_PER_WINDOW: usize = 60;
const GROUP_ACL_RESYNC_DEBOUNCE: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub struct NodeRelayConfig {
    /// TCP bind address for HTTP/WS Upgrade Relay (default `0.0.0.0:16881`).
    pub bind_addr: SocketAddr,
    /// Publicly reachable URL advertised to peers (e.g. `http://<public-ip>:16881` or `https://relay.example.com`).
    pub public_url: Option<Url>,
    /// Optional explicit UDP bind address for QAD (QUIC Address Discovery).
    /// When `None` and `!disable_quic`, defaults to `(bind_addr.ip(), bind_addr.port() + 1)` -> `16882`.
    pub quic_bind_addr: Option<SocketAddr>,
    /// Disable QAD UDP listener (defaults to `false`, i.e. QAD enabled on UDP 16882).
    pub disable_quic: bool,
    /// `Group`: allow only same-account + same-Mesh-group peers.
    /// `Global`: Hub-wide edge relay (requires `--hub-key`).
    pub scope: RelayScope,
    /// Optional human-readable region tag (e.g. `cn-sz`, `hk`, `us-west`).
    pub region: String,
}

impl Default for NodeRelayConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([0, 0, 0, 0], DEFAULT_RELAY_PORT)),
            public_url: None,
            quic_bind_addr: None,
            disable_quic: false,
            scope: RelayScope::Group,
            region: String::new(),
        }
    }
}

/// Zero-SQLite `iroh-relay` `AccessControl` implementation for `astmora-node`:
/// - `Group` scope: permits only self + peers authorized in `MeshAuthorizer` (same account or
///   same active Mesh group, synced from Hub with debounced on-demand refresh on cache miss).
/// - `Global` scope: permits all active non-revoked Hub devices, verified against Hub
///   `GET /api/v1/relays/authorize/{node_id}` with a short in-memory TTL cache.
#[derive(Clone)]
struct NodeRelayAccessControl {
    local_node_id: String,
    scope: RelayScope,
    authorizer: Arc<MeshAuthorizer>,
    hub: Arc<HubClient>,
    last_group_resync: Arc<Mutex<Option<Instant>>>,
    /// `peer_id -> (allowed, expires_at)`
    global_cache: Arc<Mutex<HashMap<String, (bool, Instant)>>>,
    /// Singleflight map for in-flight Hub lookups so concurrent connects for the same
    /// unknown `peer_id` only trigger one Hub HTTP request.
    global_inflight: Arc<Mutex<HashMap<String, watch::Receiver<Option<bool>>>>>,
    /// Sliding window timestamps of recent Hub lookups to prevent unknown-key flood amplification.
    global_lookup_window: Arc<Mutex<VecDeque<Instant>>>,
}

struct InflightGuard {
    map: Arc<Mutex<HashMap<String, watch::Receiver<Option<bool>>>>>,
    peer_id: String,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&self.peer_id);
    }
}

impl std::fmt::Debug for NodeRelayAccessControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeRelayAccessControl")
            .field("local_node_id", &self.local_node_id)
            .field("scope", &self.scope)
            .finish()
    }
}

impl NodeRelayAccessControl {
    fn check_global_cache(&self, peer_id: &str, now: Instant) -> Option<bool> {
        let guard = self
            .global_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let &(allowed, expires_at) = guard.get(peer_id)?;
        if now < expires_at {
            Some(allowed)
        } else {
            None
        }
    }

    fn insert_global_cache(&self, peer_id: String, allowed: bool, ttl: Duration) {
        let now = Instant::now();
        let mut guard = self
            .global_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.len() >= GLOBAL_ACL_CACHE_MAX && !guard.contains_key(&peer_id) {
            guard.retain(|_, &mut (_, exp)| exp > now);
            if guard.len() >= GLOBAL_ACL_CACHE_MAX {
                // Evict the entry expiring soonest so the cache stays strictly bounded.
                if let Some(oldest_key) = guard
                    .iter()
                    .min_by_key(|(_, &(_, exp))| exp)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest_key);
                }
            }
        }
        guard.insert(peer_id, (allowed, now + ttl));
    }

    fn try_consume_lookup_budget(&self, now: Instant) -> bool {
        let mut window = self
            .global_lookup_window
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        while let Some(&front) = window.front() {
            if now.duration_since(front) >= GLOBAL_ACL_RATE_WINDOW {
                window.pop_front();
            } else {
                break;
            }
        }
        if window.len() >= GLOBAL_ACL_MAX_LOOKUPS_PER_WINDOW {
            return false;
        }
        window.push_back(now);
        true
    }
}

impl AccessControl for NodeRelayAccessControl {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        let peer_id = request.endpoint_id().to_string();
        if peer_id == self.local_node_id {
            return Access::Allow;
        }

        match self.scope {
            RelayScope::Group => {
                // SECURITY: Only admit trusted Mesh peers (same account or same Mesh group),
                // NOT public chat-group strangers (`GroupPeer`).
                if self.authorizer.is_trusted_mesh_peer(&peer_id) {
                    return Access::Allow;
                }
                let should_resync = {
                    let mut guard = self
                        .last_group_resync
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let now = Instant::now();
                    match *guard {
                        Some(prev) if now.duration_since(prev) < GROUP_ACL_RESYNC_DEBOUNCE => false,
                        _ => {
                            *guard = Some(now);
                            true
                        }
                    }
                };
                if should_resync {
                    let _ = self.authorizer.sync_from_hub(&self.hub).await;
                    if self.authorizer.is_trusted_mesh_peer(&peer_id) {
                        return Access::Allow;
                    }
                }
                debug!(%peer_id, "denied unauthorized peer on group-scoped astmora-node relay");
                Access::Deny {
                    reason: Some(
                        "peer is not in the same account or Mesh group as this private relay"
                            .into(),
                    ),
                }
            }
            RelayScope::Global => {
                let now = Instant::now();
                if let Some(allowed) = self.check_global_cache(&peer_id, now) {
                    return if allowed {
                        Access::Allow
                    } else {
                        Access::Deny {
                            reason: Some("device is not registered or has been revoked".into()),
                        }
                    };
                }

                // Singleflight deduplication for concurrent lookups of the same peer_id.
                let waiter_rx = {
                    let mut inflight = self
                        .global_inflight
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if let Some(existing) = inflight.get(&peer_id) {
                        Ok(existing.clone())
                    } else {
                        let (tx, rx) = watch::channel(None);
                        inflight.insert(peer_id.clone(), rx);
                        Err(tx)
                    }
                };

                let leader_tx = match waiter_rx {
                    Ok(mut rx) => {
                        let res = tokio::time::timeout(
                            Duration::from_secs(10),
                            rx.wait_for(|v| v.is_some()),
                        )
                        .await;
                        return match res {
                            Ok(Ok(val)) if *val == Some(true) => Access::Allow,
                            _ => Access::Deny {
                                reason: Some("device is not registered or has been revoked".into()),
                            },
                        };
                    }
                    Err(tx) => tx,
                };
                let _inflight_guard = InflightGuard {
                    map: Arc::clone(&self.global_inflight),
                    peer_id: peer_id.clone(),
                };

                if !self.try_consume_lookup_budget(Instant::now()) {
                    let _ = leader_tx.send(Some(false));
                    warn!(%peer_id, "global relay ACL lookup rate-limited");
                    return Access::Deny {
                        reason: Some("relay authorization rate limit exceeded".into()),
                    };
                }

                match self.hub.check_relay_peer_active(&peer_id).await {
                    Ok(active) => {
                        let ttl = if active {
                            GLOBAL_ACL_ALLOW_TTL
                        } else {
                            GLOBAL_ACL_DENY_TTL
                        };
                        self.insert_global_cache(peer_id.clone(), active, ttl);
                        let _ = leader_tx.send(Some(active));
                        if active {
                            Access::Allow
                        } else {
                            Access::Deny {
                                reason: Some(
                                    "device is not registered or has been revoked".into(),
                                ),
                            }
                        }
                    }
                    Err(err) => {
                        warn!(%peer_id, %err, "hub relay peer auth check failed");
                        self.insert_global_cache(peer_id.clone(), false, GLOBAL_ACL_ERROR_TTL);
                        let _ = leader_tx.send(Some(false));
                        Access::Deny {
                            reason: Some("relay authorization lookup failed".into()),
                        }
                    }
                }
            }
        }
    }
}

pub struct RunningNodeRelay {
    server: Server,
    bound_addr: SocketAddr,
    public_url: RelayUrl,
    quic_addr: Option<SocketAddr>,
    quic_cert_der_b64: Option<String>,
    scope: RelayScope,
    hub: Arc<HubClient>,
    stop_tx: watch::Sender<bool>,
    heartbeat_task: JoinHandle<()>,
}

impl RunningNodeRelay {
    pub async fn start(
        cfg: NodeRelayConfig,
        local_node_id: String,
        cert_dir: &Path,
        authorizer: Arc<MeshAuthorizer>,
        hub: Arc<HubClient>,
    ) -> Result<Self, String> {
        let std_listener = std::net::TcpListener::bind(cfg.bind_addr)
            .map_err(|e| format!("bind astmora-node relay at {}: {e}", cfg.bind_addr))?;
        let bound_addr = std_listener
            .local_addr()
            .map_err(|e| format!("read relay listener local_addr: {e}"))?;

        let advertise_raw = match cfg.public_url {
            Some(u) => u.as_str().trim_end_matches('/').to_owned(),
            None => format!("http://{bound_addr}"),
        };
        let public_url: RelayUrl = advertise_raw
            .parse()
            .map_err(|e| format!("invalid relay public url '{advertise_raw}': {e}"))?;

        let acl = NodeRelayAccessControl {
            local_node_id,
            scope: cfg.scope,
            authorizer,
            hub: Arc::clone(&hub),
            last_group_resync: Arc::new(Mutex::new(None)),
            global_cache: Arc::new(Mutex::new(HashMap::new())),
            global_inflight: Arc::new(Mutex::new(HashMap::new())),
            global_lookup_window: Arc::new(Mutex::new(VecDeque::new())),
        };

        let mut relay_cfg = RelayConfig::from_http_listener(std_listener)
            .map_err(|e| format!("configure relay http listener: {e}"))?;
        relay_cfg.access = Arc::new(acl);
        relay_cfg.key_cache_capacity = Some(4096);
        let mut client_rx = ClientRateLimit::new(
            NonZeroU32::new(50 * 1024 * 1024).expect("non-zero relay rate limit"),
        );
        client_rx.max_burst_bytes = NonZeroU32::new(10 * 1024 * 1024);
        relay_cfg.limits.client_rx = Some(client_rx);
        relay_cfg.relay_urls = Some(
            RelayUrls::new([public_url.clone()])
                .map_err(|e| format!("invalid relay url list: {e}"))?,
        );

        let mut server_cfg = ServerConfig::default();
        server_cfg.relay = Some(relay_cfg);

        let quic_bind_addr = if cfg.disable_quic {
            None
        } else {
            Some(cfg.quic_bind_addr.unwrap_or_else(|| {
                let port = if cfg.bind_addr.port() == 0 {
                    0
                } else {
                    cfg.bind_addr.port().saturating_add(1)
                };
                SocketAddr::new(cfg.bind_addr.ip(), port)
            }))
        };

        let quic_cert_der_b64 = if let Some(qbind) = quic_bind_addr {
            let (cert_b64, tls_cfg) = load_or_generate_qad_tls(&public_url, qbind, cert_dir)?;
            let mut qcfg = QuicConfig::new(qbind);
            qcfg.server_config = Some(tls_cfg);
            server_cfg.quic = Some(qcfg);
            Some(cert_b64)
        } else {
            None
        };

        let server = Server::spawn(server_cfg)
            .await
            .map_err(|e| format!("spawn embedded astmora-node relay failed: {e}"))?;
        let actual_addr = server.http_addr().unwrap_or(bound_addr);
        let actual_quic_addr = server.quic_addr();
        let effective_cert = actual_quic_addr.and(quic_cert_der_b64);

        let pub_req = PublishRelayRequest {
            relay_url: public_url.to_string(),
            quic_port: actual_quic_addr.map(|a| a.port()),
            quic_cert_der_b64: effective_cert.clone(),
            scope: cfg.scope,
            region: cfg.region,
        };

        // Publish immediately so Hub validates Global Hub-key requirement & notifies peers right away.
        hub.publish_self_relay(&pub_req)
            .await
            .map_err(|e| format!("register astmora-node relay with Hub failed: {e}"))?;

        info!(
            relay_bind = %actual_addr,
            relay_public = %public_url,
            relay_quic = ?actual_quic_addr,
            scope = cfg.scope.as_str(),
            "astmora-node embedded hole-punching & relay server online"
        );

        let (stop_tx, mut stop_rx) = watch::channel(false);
        let hub_hb = Arc::clone(&hub);
        let heartbeat_task = tokio::spawn(async move {
            let mut tick = interval(Duration::from_secs(RELAY_HEARTBEAT_SECS));
            tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
            tick.tick().await;
            loop {
                tokio::select! {
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = tick.tick() => {
                        if let Err(err) = hub_hb.publish_self_relay(&pub_req).await {
                            warn!(%err, "failed to renew astmora-node relay heartbeat on Hub");
                        }
                    }
                }
            }
        });

        Ok(Self {
            server,
            bound_addr: actual_addr,
            public_url,
            quic_addr: actual_quic_addr,
            quic_cert_der_b64: effective_cert,
            scope: cfg.scope,
            hub,
            stop_tx,
            heartbeat_task,
        })
    }

    pub fn bound_addr(&self) -> SocketAddr {
        self.bound_addr
    }

    pub fn public_url(&self) -> &RelayUrl {
        &self.public_url
    }

    pub fn quic_addr(&self) -> Option<SocketAddr> {
        self.quic_addr
    }

    pub fn quic_cert_der_b64(&self) -> Option<&str> {
        self.quic_cert_der_b64.as_deref()
    }

    pub fn scope(&self) -> RelayScope {
        self.scope
    }

    pub async fn shutdown(self) {
        let _ = self.stop_tx.send(true);
        self.heartbeat_task.abort();
        let _ = self.heartbeat_task.await;
        let _ = self.hub.delete_self_relay().await;
        let _ = self.server.shutdown().await;
    }
}

fn collect_qad_sans(public_url: &RelayUrl, quic_bind_addr: SocketAddr) -> Vec<String> {
    let mut sans = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    if let Some(host) = public_url.host() {
        let h = match host {
            url::Host::Domain(d) => d.to_owned(),
            url::Host::Ipv4(v4) => v4.to_string(),
            url::Host::Ipv6(v6) => v6.to_string(),
        };
        if !h.is_empty() && !sans.iter().any(|s| s == &h) {
            sans.push(h);
        }
    }
    if !quic_bind_addr.ip().is_unspecified() {
        let ip_s = quic_bind_addr.ip().to_string();
        if !sans.iter().any(|s| s == &ip_s) {
            sans.push(ip_s);
        }
    }
    sans.sort();
    sans
}

fn build_rustls_server_config(
    cert_der: Vec<u8>,
    key_pkcs8_der: Vec<u8>,
) -> Result<rustls::ServerConfig, String> {
    let certs = vec![CertificateDer::from(cert_der)];
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key_pkcs8_der));
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("QAD TLS protocol versions: {e}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("QAD TLS single cert: {e}"))
}

fn load_or_generate_qad_tls(
    public_url: &RelayUrl,
    quic_bind_addr: SocketAddr,
    cert_dir: &Path,
) -> Result<(String, rustls::ServerConfig), String> {
    let sans = collect_qad_sans(public_url, quic_bind_addr);
    let sans_marker = sans.join(",");

    let cert_path: PathBuf = cert_dir.join("qad-tls-cert.der");
    let key_path: PathBuf = cert_dir.join("qad-tls-key.der");
    let sans_path: PathBuf = cert_dir.join("qad-tls-sans.txt");

    if let (Ok(saved_sans), Ok(cert_der), Ok(key_der)) = (
        std::fs::read_to_string(&sans_path),
        std::fs::read(&cert_path),
        std::fs::read(&key_path),
    ) {
        if saved_sans.trim() == sans_marker {
            if let Ok(cfg) = build_rustls_server_config(cert_der.clone(), key_der) {
                return Ok((B64_STD.encode(&cert_der), cfg));
            }
        }
    }

    let generated = rcgen::generate_simple_self_signed(sans)
        .map_err(|e| format!("generate QAD TLS cert failed: {e}"))?;
    let cert_der = generated.cert.der().to_vec();
    let key_der = generated.signing_key.serialize_der();
    let cfg = build_rustls_server_config(cert_der.clone(), key_der.clone())?;

    if std::fs::create_dir_all(cert_dir).is_ok() {
        let _ = std::fs::write(&cert_path, &cert_der);
        let _ = write_secret_file(&key_path, &key_der);
        let _ = std::fs::write(&sans_path, &sans_marker);
    }

    Ok((B64_STD.encode(&cert_der), cfg))
}

fn write_secret_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}
