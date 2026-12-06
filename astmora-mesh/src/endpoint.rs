use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use chrono::Utc;
use iroh::{
    endpoint::{presets, Connection},
    Endpoint, RelayMap, RelayMode, RelayUrl, TransportAddr,
};
use iroh_base::EndpointId;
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
    alpn::{MeshAuthorizer, ALPN_PING, ALPN_WORKBENCH, ALPN_XFER},
    discovery::HubAddressLookup,
    hub_client::{HubClient, HubClientError},
    identity::DeviceKeypair,
    proto::{DeviceCapabilitiesDto, UpdateEndpointAddrRequest},
    tunnel::{LoopbackTunnel, WorkbenchStreamHandler},
    xfer::{self, XferComplete, XferError},
};

pub const DEFAULT_MAX_XFER_BYTES: u64 = 128 * 1024 * 1024;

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
    authorizer: Arc<MeshAuthorizer>,
    capabilities: Arc<RwLock<DeviceCapabilitiesDto>>,
    relay_url: RelayUrl,
    workbench_handler: Arc<RwLock<Option<WorkbenchStreamHandler>>>,
    active_conns: Arc<RwLock<HashMap<EndpointId, Vec<Connection>>>>,
    stop_tx: watch::Sender<bool>,
    accept_task: tokio::task::JoinHandle<()>,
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

        let relay_url_raw = match config.relay_url {
            Some(u) => u,
            None => {
                let info = hub.hub_info().await?;
                Url::parse(&info.relay_url)
                    .map_err(|e| MeshError::InvalidRelayUrl(e.to_string()))?
            }
        };
        let relay_url: RelayUrl = relay_url_raw
            .as_str()
            .parse()
            .map_err(|e| MeshError::InvalidRelayUrl(format!("{e}")))?;
        let relay_map = RelayMap::from_iter([relay_url.clone()]);

        let caps_arc = Arc::new(RwLock::new(config.capabilities.clone()));
        let runtime = tokio::runtime::Handle::current();
        let lookup = HubAddressLookup::new(
            hub.clone(),
            runtime,
            relay_url.clone(),
            caps_arc.clone(),
        );

        let mut builder = Endpoint::builder(presets::Minimal)
            .secret_key(config.identity.secret_key.clone())
            .relay_mode(RelayMode::Custom(relay_map))
            .address_lookup(lookup)
            .alpns(vec![
                ALPN_PING.to_vec(),
                ALPN_WORKBENCH.to_vec(),
                ALPN_XFER.to_vec(),
            ]);

        if config.force_relay_only {
            builder = builder.clear_ip_transports();
        }

        let endpoint = builder
            .bind()
            .await
            .map_err(|e| MeshError::Bind(format!("{e:#}")))?;

        // Give the endpoint a moment to attach to the self-hosted relay so its EndpointAddr
        // carries the active home relay URL before publishing to Hub.
        let _ = tokio::time::timeout(Duration::from_secs(5), endpoint.online()).await;

        let addr_now = endpoint.addr();
        let initial_publish = UpdateEndpointAddrRequest {
            relay_url: addr_now
                .relay_urls()
                .next()
                .cloned()
                .unwrap_or_else(|| relay_url.clone())
                .to_string(),
            direct_addrs: addr_now.ip_addrs().copied().collect(),
            capabilities: Some(config.capabilities.clone()),
        };
        if let Err(err) = hub.publish_addr(&initial_publish).await {
            debug!("initial addr publish skipped or failed (node may not be registered yet): {err}");
        }

        let authorizer = Arc::new(MeshAuthorizer::new(endpoint.id().to_string()));
        let _ = authorizer.sync_from_hub(&hub).await;

        let workbench_handler: Arc<RwLock<Option<WorkbenchStreamHandler>>> =
            Arc::new(RwLock::new(None));
        let active_conns: Arc<RwLock<HashMap<EndpointId, Vec<Connection>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let (stop_tx, stop_rx) = watch::channel(false);

        let accept_task = tokio::spawn(run_accept_loop(
            endpoint.clone(),
            hub.clone(),
            authorizer.clone(),
            caps_arc.clone(),
            relay_url.clone(),
            workbench_handler.clone(),
            active_conns.clone(),
            config.xfer_dest_dir.clone(),
            config.max_xfer_bytes,
            stop_rx.clone(),
        ));
        let _ = stop_rx.borrow();

        Ok(Self {
            endpoint,
            hub,
            authorizer,
            capabilities: caps_arc,
            relay_url,
            workbench_handler,
            active_conns,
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

    pub fn hub_client(&self) -> &Arc<HubClient> {
        &self.hub
    }

    pub fn raw_endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn set_workbench_handler(&self, handler: Option<WorkbenchStreamHandler>) {
        *self
            .workbench_handler
            .write()
            .unwrap_or_else(|e| e.into_inner()) = handler;
    }

    pub async fn publish_now(&self) -> Result<(), MeshError> {
        publish_endpoint_addr(&self.endpoint, &self.hub, &self.capabilities, &self.relay_url).await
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
        let started = Instant::now();
        let conn = self.connect(peer, ALPN_PING).await?;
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
        let path_kind = observe_selected_path(&conn);
        Ok(PingReport {
            rtt_ms,
            path_kind,
            server_observed_path: resp.observed_path,
        })
    }

    pub async fn open_workbench_tunnel(&self, peer: EndpointId) -> Result<LoopbackTunnel, MeshError> {
        let conn = self.connect(peer, ALPN_WORKBENCH).await?;
        Ok(LoopbackTunnel::start(conn).await?)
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

    pub async fn shutdown(self) {
        let _ = self.stop_tx.send(true);
        self.endpoint.close().await;
        let _ = self.accept_task.await;
    }
}

fn observe_selected_path(conn: &Connection) -> PathKind {
    let paths = conn.paths();
    let selected = paths
        .iter()
        .find(|p| p.is_selected())
        .or_else(|| paths.iter().next());
    match selected {
        Some(path) => match path.remote_addr() {
            TransportAddr::Ip(addr) => PathKind::Direct(addr.to_string()),
            TransportAddr::Relay(url) => PathKind::Relay(url.to_string()),
            other => PathKind::Unknown.tap_label(format!("{other:?}")),
        },
        None => PathKind::Unknown,
    }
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
) -> Result<(), MeshError> {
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
        direct_addrs: addr.ip_addrs().copied().collect(),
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

#[allow(clippy::too_many_arguments)]
async fn run_accept_loop(
    endpoint: Endpoint,
    hub: Arc<HubClient>,
    authorizer: Arc<MeshAuthorizer>,
    capabilities: Arc<RwLock<DeviceCapabilitiesDto>>,
    default_relay: RelayUrl,
    workbench_handler: Arc<RwLock<Option<WorkbenchStreamHandler>>>,
    active_conns: Arc<RwLock<HashMap<EndpointId, Vec<Connection>>>>,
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
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
            }
            _ = keepalive.tick() => {
                if let Err(err) = publish_endpoint_addr(&endpoint, &hub, &capabilities, &default_relay).await {
                    debug!(%err, "mesh periodic addr keepalive failed");
                }
                if let Err(err) = sync_authorizations_and_kick(&hub, &authorizer, &active_conns).await {
                    debug!(%err, "mesh periodic auth sync failed");
                }
            }
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else {
                    break;
                };
                let hub_c = hub.clone();
                let auth_c = authorizer.clone();
                let wb_c = workbench_handler.clone();
                let conns_c = active_conns.clone();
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
                    let Some(peer_auth) = auth_info else {
                        info!(remote = %remote_id, alpn = %String::from_utf8_lossy(&alpn), "rejected unauthorized mesh peer");
                        conn.close(403u32.into(), b"unauthorized");
                        return;
                    };

                    {
                        let mut guard = conns_c.write().unwrap_or_else(|e| e.into_inner());
                        let entry = guard.entry(remote_id).or_default();
                        entry.retain(|c| c.close_reason().is_none());
                        entry.push(conn.clone());
                    }

                    handle_connection(conn, peer_auth, wb_c, dest_c, max_xfer_bytes).await;
                });
            }
        }
    }
}

async fn handle_connection(
    conn: Connection,
    peer_auth: crate::alpn::PeerAuthInfo,
    workbench_handler: Arc<RwLock<Option<WorkbenchStreamHandler>>>,
    xfer_dest_dir: PathBuf,
    max_xfer_bytes: u64,
) {
    let alpn = conn.alpn().to_vec();
    loop {
        let Ok((mut send, mut recv)) = conn.accept_bi().await else {
            break;
        };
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
            _ => {
                let _ = send.reset(404u32.into());
            }
        }
    }
}
