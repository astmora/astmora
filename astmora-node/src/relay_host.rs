use std::{
    collections::HashMap,
    net::SocketAddr,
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
    Access, AccessControl, ClientRequest, QuicConfig, RelayConfig, RelayUrls, Server, ServerConfig,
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
const GLOBAL_ACL_DENY_TTL: Duration = Duration::from_secs(10);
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
    global_cache: Arc<Mutex<HashMap<String, (bool, Instant)>>>,
}

impl std::fmt::Debug for NodeRelayAccessControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeRelayAccessControl")
            .field("local_node_id", &self.local_node_id)
            .field("scope", &self.scope)
            .finish()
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
                if self.authorizer.is_peer_allowed(&peer_id) {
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
                    if self.authorizer.is_peer_allowed(&peer_id) {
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
                {
                    let guard = self
                        .global_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if let Some(&(allowed, checked_at)) = guard.get(&peer_id) {
                        let ttl = if allowed {
                            GLOBAL_ACL_ALLOW_TTL
                        } else {
                            GLOBAL_ACL_DENY_TTL
                        };
                        if now.duration_since(checked_at) < ttl {
                            return if allowed {
                                Access::Allow
                            } else {
                                Access::Deny {
                                    reason: Some(
                                        "device is not registered or has been revoked".into(),
                                    ),
                                }
                            };
                        }
                    }
                }
                match self.hub.check_relay_peer_active(&peer_id).await {
                    Ok(active) => {
                        let mut guard = self
                            .global_cache
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        if guard.len() > 4096 {
                            guard.retain(|_, &mut (allow, ts)| {
                                let ttl = if allow {
                                    GLOBAL_ACL_ALLOW_TTL
                                } else {
                                    GLOBAL_ACL_DENY_TTL
                                };
                                now.duration_since(ts) < ttl
                            });
                        }
                        guard.insert(peer_id.clone(), (active, now));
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
        };

        let mut relay_cfg = RelayConfig::from_http_listener(std_listener)
            .map_err(|e| format!("configure relay http listener: {e}"))?;
        relay_cfg.access = Arc::new(acl);
        relay_cfg.key_cache_capacity = Some(4096);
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
        let _ = std::fs::write(&key_path, &key_der);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600));
        }
        let _ = std::fs::write(&sans_path, &sans_marker);
    }

    Ok((B64_STD.encode(&cert_der), cfg))
}
