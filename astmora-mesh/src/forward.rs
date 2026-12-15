//! Encrypted P2P TCP port forwarding, dedicated Jump-Host SOCKS5/HTTP proxy, and MoraLink-style
//! Exit Node / Subnet Router mixed proxy running over `ALPN_FWD = "/astmora/fwd/1"`.
//!
//! Zero-root, zero-TUN, cross-platform (Linux / Windows / macOS).

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex, RwLock,
};
use std::time::{Duration, Instant};

use iroh::endpoint::{RecvStream, SendStream};
use iroh_base::EndpointId;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::alpn::PeerAuthInfo;
use crate::bypass::{is_routable_public_ipv4, ExitBypassPolicy, Ipv4Cidr};
use crate::endpoint::{ForwardStreamHandler, MeshNode};

/// Decoupled dialer opening an `/astmora/fwd/1` bi-stream to a target Mesh peer.
/// Using a callback lets proxies survive underlying `MeshNode` restarts without rebinding local ports.
pub type ForwardDialFn = Arc<
    dyn Fn(
            EndpointId,
        ) -> Pin<Box<dyn Future<Output = Result<(SendStream, RecvStream), String>> + Send>>
        + Send
        + Sync,
>;

const MAX_FWD_HEADER_BYTES: usize = 4096;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const TCP_DIAL_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);
const EXIT_DNS_CACHE_TTL: Duration = Duration::from_secs(60);
const EXIT_DNS_CACHE_MAX_ENTRIES: usize = 2048;

/// Lightweight in-process DNS cache for `handle_mesh_forward_stream` so static-musl Exit Nodes
/// (where musl `getaddrinfo` does zero caching) avoid repeated external DNS round-trips on
/// high-frequency hosts such as YouTube / Google CDN domains.
async fn resolve_forward_target_addrs(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }

    static CACHE: std::sync::OnceLock<RwLock<HashMap<String, (Vec<IpAddr>, Instant)>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    let key = host.to_ascii_lowercase();

    if let Ok(guard) = cache.read() {
        if let Some((ips, exp)) = guard.get(&key) {
            if Instant::now() < *exp && !ips.is_empty() {
                return Ok(ips.iter().map(|&ip| SocketAddr::new(ip, port)).collect());
            }
        }
    }

    let addrs: Vec<SocketAddr> = match tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio::net::lookup_host((host, port)),
    )
    .await
    {
        Ok(Ok(iter)) => iter.collect(),
        Ok(Err(err)) => return Err(format!("远端域名解析失败 ({host}): {err}")),
        Err(_) => return Err(format!("远端域名解析超时 ({host})")),
    };

    if !addrs.is_empty() {
        let mut ips: Vec<IpAddr> = Vec::with_capacity(addrs.len());
        for sa in &addrs {
            if !ips.contains(&sa.ip()) {
                ips.push(sa.ip());
            }
        }
        ips.sort_by_key(|ip| if ip.is_ipv4() { 0 } else { 1 });
        if let Ok(mut guard) = cache.write() {
            if guard.len() >= EXIT_DNS_CACHE_MAX_ENTRIES {
                let now = Instant::now();
                guard.retain(|_, (_, exp)| *exp > now);
                if guard.len() >= EXIT_DNS_CACHE_MAX_ENTRIES {
                    guard.clear();
                }
            }
            guard.insert(key, (ips, Instant::now() + EXIT_DNS_CACHE_TTL));
        }
    }
    Ok(addrs)
}

/// Default starting port for Astmora's local TUN-less Exit Proxy (`10890..=10899`),
/// chosen to never collide with MoraLink's `10808..=10818`.
pub const DEFAULT_EXIT_PROXY_PORT: u16 = 10890;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardPurpose {
    /// Trusted peer accessing jump-host localhost / LAN / arbitrary host:port.
    #[default]
    Jump,
    /// Trusted peer routing internet traffic through an advertised Exit Node.
    Exit,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ForwardConnectRequest {
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub purpose: ForwardPurpose,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ForwardConnectResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Host-side policy governing incoming `/astmora/fwd/1` streams.
#[derive(Clone, Debug)]
pub struct ForwardServerPolicy {
    /// Whether this node accepts `ForwardPurpose::Exit` internet exit traffic from trusted peers.
    pub advertise_exit: bool,
    /// Whether this node allows trusted same-account/same-group peers to use it as a LAN jump host.
    pub allow_jump_lan: bool,
    /// Advertised LAN subnets (explicitly permitted even for Exit-mode clients).
    pub advertise_routes: Vec<Ipv4Cidr>,
}

impl Default for ForwardServerPolicy {
    fn default() -> Self {
        Self {
            advertise_exit: false,
            allow_jump_lan: true,
            advertise_routes: Vec::new(),
        }
    }
}

/// Live atomic traffic & connection counters shared by proxies and port forwards.
#[derive(Default)]
pub struct TrafficCounters {
    pub active_connections: AtomicU64,
    pub total_connections: AtomicU64,
    pub bytes_tx: AtomicU64,
    pub bytes_rx: AtomicU64,
    last_error: Mutex<Option<String>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrafficSnapshot {
    pub active_connections: u64,
    pub total_connections: u64,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

impl TrafficCounters {
    pub fn snapshot(&self) -> TrafficSnapshot {
        TrafficSnapshot {
            active_connections: self.active_connections.load(Ordering::Relaxed),
            total_connections: self.total_connections.load(Ordering::Relaxed),
            bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
            bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
            last_error: self.last_error.lock().ok().and_then(|g| g.clone()),
        }
    }

    pub fn record_error(&self, msg: impl Into<String>) {
        if let Ok(mut g) = self.last_error.lock() {
            *g = Some(msg.into());
        }
    }

    pub fn clear_error(&self) {
        if let Ok(mut g) = self.last_error.lock() {
            *g = None;
        }
    }
}

struct ActiveConnGuard(Arc<TrafficCounters>);
impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        self.0.active_connections.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn write_json_frame<T: Serialize>(send: &mut SendStream, val: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec(val).map_err(|e| format!("encode forward header: {e}"))?;
    if bytes.len() > MAX_FWD_HEADER_BYTES {
        return Err("forward header too large".to_owned());
    }
    let mut framed = Vec::with_capacity(4 + bytes.len());
    framed.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    framed.extend_from_slice(&bytes);
    send.write_all(&framed)
        .await
        .map_err(|e| format!("write forward header: {e}"))?;
    Ok(())
}

async fn read_json_frame_with_first_byte<T: for<'de> Deserialize<'de>>(
    recv: &mut RecvStream,
    first_byte: Option<u8>,
) -> Result<T, String> {
    let mut len_buf = [0u8; 4];
    match first_byte {
        Some(b) => {
            len_buf[0] = b;
            recv.read_exact(&mut len_buf[1..])
                .await
                .map_err(|e| format!("read forward header len: {e}"))?;
        }
        None => {
            recv.read_exact(&mut len_buf)
                .await
                .map_err(|e| format!("read forward header len: {e}"))?;
        }
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FWD_HEADER_BYTES {
        return Err(format!("invalid forward header length: {len}"));
    }
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body)
        .await
        .map_err(|e| format!("read forward header body: {e}"))?;
    serde_json::from_slice(&body).map_err(|e| format!("decode forward header: {e}"))
}

async fn read_json_frame<T: for<'de> Deserialize<'de>>(recv: &mut RecvStream) -> Result<T, String> {
    read_json_frame_with_first_byte(recv, None).await
}

async fn bridge_counted(
    tcp: TcpStream,
    mut quic_send: SendStream,
    mut quic_recv: RecvStream,
    counters: Arc<TrafficCounters>,
) {
    let _ = tcp.set_nodelay(true);
    counters.active_connections.fetch_add(1, Ordering::Relaxed);
    counters.total_connections.fetch_add(1, Ordering::Relaxed);
    let _guard = ActiveConnGuard(Arc::clone(&counters));

    let (mut tcp_read, mut tcp_write) = tcp.into_split();
    let c_tx = Arc::clone(&counters);
    let c_rx = Arc::clone(&counters);

    let to_peer = async {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match tcp_read.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if quic_send.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    c_tx.bytes_tx.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err(_) => break,
            }
        }
        let _ = quic_send.finish();
    };

    let from_peer = async {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match quic_recv.read(&mut buf).await {
                Ok(Some(0)) | Ok(None) => break,
                Ok(Some(n)) => {
                    if tcp_write.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    c_rx.bytes_rx.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err(_) => break,
            }
        }
        let _ = tcp_write.shutdown().await;
    };

    let _ = tokio::join!(to_peer, from_peer);
}

async fn bridge_direct_tcp(
    client: TcpStream,
    upstream: TcpStream,
    counters: Arc<TrafficCounters>,
) {
    let _ = client.set_nodelay(true);
    let _ = upstream.set_nodelay(true);
    counters.active_connections.fetch_add(1, Ordering::Relaxed);
    counters.total_connections.fetch_add(1, Ordering::Relaxed);
    let _guard = ActiveConnGuard(Arc::clone(&counters));

    let (mut cr, mut cw) = client.into_split();
    let (mut ur, mut uw) = upstream.into_split();
    let c_tx = Arc::clone(&counters);
    let c_rx = Arc::clone(&counters);

    let a = async {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            match cr.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if uw.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    c_tx.bytes_tx.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err(_) => break,
            }
        }
        let _ = uw.shutdown().await;
    };
    let b = async {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            match ur.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if cw.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    c_rx.bytes_rx.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err(_) => break,
            }
        }
        let _ = cw.shutdown().await;
    };
    let _ = tokio::join!(a, b);
}

fn validate_target_host(host: &str) -> Result<String, String> {
    let clean = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    if clean.is_empty() || clean.len() > 255 {
        return Err("目标地址不能为空且长度不能超过 255".to_owned());
    }
    if clean.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("目标地址包含非法空白或控制字符".to_owned());
    }
    Ok(clean.to_owned())
}

fn is_exit_ssrf_blocked(ip: IpAddr, advertised: &[Ipv4Cidr]) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            if is_routable_public_ipv4(v4) {
                return false;
            }
            if advertised.iter().any(|c| c.contains(v4)) {
                return false;
            }
            // Block loopback / link-local / metadata / private targets on public Exit requests
            // unless explicitly advertised as an SD-WAN subnet.
            true
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_exit_ssrf_blocked(IpAddr::V4(v4), advertised);
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// Builds the host-side `/astmora/fwd/1` QUIC bi-stream handler enforced by `ForwardServerPolicy`.
pub fn mesh_forward_handler(
    policy: Arc<RwLock<ForwardServerPolicy>>,
    inbound_counters: Arc<TrafficCounters>,
) -> ForwardStreamHandler {
    Arc::new(move |peer_auth, send, recv| {
        let policy = Arc::clone(&policy);
        let counters = Arc::clone(&inbound_counters);
        Box::pin(async move {
            handle_mesh_forward_stream(peer_auth, send, recv, policy, counters, None).await;
        })
    })
}

/// Handles a single `/astmora/fwd/1` framed Exit/Jump stream, optionally continuing after a
/// single already-peeked leading byte (`first_byte`) for protocol multiplexing.
pub async fn handle_mesh_forward_stream(
    peer_auth: PeerAuthInfo,
    mut send: SendStream,
    mut recv: RecvStream,
    policy: Arc<RwLock<ForwardServerPolicy>>,
    counters: Arc<TrafficCounters>,
    first_byte: Option<u8>,
) {
    if !peer_auth.is_trusted_mesh() {
        let _ = write_json_frame(
            &mut send,
            &ForwardConnectResponse {
                ok: false,
                resolved_addr: None,
                error: Some("仅允许同账号或同组网可信设备使用跳板/出口转发".to_owned()),
            },
        )
        .await;
        let _ = send.finish();
        return;
    }

    let req = match read_json_frame_with_first_byte::<ForwardConnectRequest>(&mut recv, first_byte)
        .await
    {
        Ok(r) => r,
        Err(err) => {
            let _ = write_json_frame(
                &mut send,
                &ForwardConnectResponse {
                    ok: false,
                    resolved_addr: None,
                    error: Some(err),
                },
            )
            .await;
            let _ = send.finish();
            return;
        }
    };

            let host = match validate_target_host(&req.host) {
                Ok(h) => h,
                Err(err) => {
                    let _ = write_json_frame(
                        &mut send,
                        &ForwardConnectResponse {
                            ok: false,
                            resolved_addr: None,
                            error: Some(err),
                        },
                    )
                    .await;
                    let _ = send.finish();
                    return;
                }
            };
            if req.port == 0 {
                let _ = write_json_frame(
                    &mut send,
                    &ForwardConnectResponse {
                        ok: false,
                        resolved_addr: None,
                        error: Some("目标端口无效（不能为 0）".to_owned()),
                    },
                )
                .await;
                let _ = send.finish();
                return;
            }

            let pol = policy.read().unwrap_or_else(|e| e.into_inner()).clone();
            match req.purpose {
                ForwardPurpose::Exit => {
                    if !pol.advertise_exit {
                        let _ = write_json_frame(
                            &mut send,
                            &ForwardConnectResponse {
                                ok: false,
                                resolved_addr: None,
                                error: Some(
                                    "目标节点尚未开启「作为出口节点（Exit Server）」".to_owned(),
                                ),
                            },
                        )
                        .await;
                        let _ = send.finish();
                        return;
                    }
                }
                ForwardPurpose::Jump => {
                    if !pol.allow_jump_lan {
                        let _ = write_json_frame(
                            &mut send,
                            &ForwardConnectResponse {
                                ok: false,
                                resolved_addr: None,
                                error: Some("目标节点已关闭内网跳板转发".to_owned()),
                            },
                        )
                        .await;
                        let _ = send.finish();
                        return;
                    }
                }
            }

            // Resolve DNS on the jump/exit node (with 60s in-process cache for musl Exit Nodes)
            // so internal hostnames work and overseas domains avoid client-side DNS poisoning.
            let addrs: Vec<SocketAddr> = match resolve_forward_target_addrs(&host, req.port).await {
                Ok(list) => list,
                Err(err) => {
                    let _ = write_json_frame(
                        &mut send,
                        &ForwardConnectResponse {
                            ok: false,
                            resolved_addr: None,
                            error: Some(err),
                        },
                    )
                    .await;
                    let _ = send.finish();
                    return;
                }
            };

            if addrs.is_empty() {
                let _ = write_json_frame(
                    &mut send,
                    &ForwardConnectResponse {
                        ok: false,
                        resolved_addr: None,
                        error: Some(format!("未解析到有效目标地址 ({host})")),
                    },
                )
                .await;
                let _ = send.finish();
                return;
            }

            if req.purpose == ForwardPurpose::Exit
                && addrs
                    .iter()
                    .all(|sa| is_exit_ssrf_blocked(sa.ip(), &pol.advertise_routes))
            {
                let _ = write_json_frame(
                    &mut send,
                    &ForwardConnectResponse {
                        ok: false,
                        resolved_addr: None,
                        error: Some("出口模式拒绝访问目标节点本机回环或未宣告的私网地址".to_owned()),
                    },
                )
                .await;
                let _ = send.finish();
                return;
            }

            // Prefer IPv4 addresses first for reliable LAN/internet dialing, filtered by SSRF check.
            let mut ordered = addrs;
            ordered.sort_by_key(|sa| if sa.is_ipv4() { 0 } else { 1 });

            let mut connected: Option<(TcpStream, SocketAddr)> = None;
            let mut last_err = String::new();
            for addr in ordered {
                if req.purpose == ForwardPurpose::Exit
                    && is_exit_ssrf_blocked(addr.ip(), &pol.advertise_routes)
                {
                    continue;
                }
                match tokio::time::timeout(TCP_DIAL_ATTEMPT_TIMEOUT, TcpStream::connect(addr)).await {
                    Ok(Ok(stream)) => {
                        connected = Some((stream, addr));
                        break;
                    }
                    Ok(Err(err)) => {
                        last_err = err.to_string();
                    }
                    Err(_) => {
                        last_err = "连接超时".to_owned();
                    }
                }
            }

            let Some((upstream, peer_addr)) = connected else {
                let _ = write_json_frame(
                    &mut send,
                    &ForwardConnectResponse {
                        ok: false,
                        resolved_addr: None,
                        error: Some(format!("远端连接 {host}:{} 失败：{last_err}", req.port)),
                    },
                )
                .await;
                let _ = send.finish();
                return;
            };

            if write_json_frame(
                &mut send,
                &ForwardConnectResponse {
                    ok: true,
                    resolved_addr: Some(peer_addr.to_string()),
                    error: None,
                },
            )
            .await
            .is_err()
            {
                return;
            }

            debug!(
                remote_peer = %peer_auth.remote_node_id,
                purpose = ?req.purpose,
                target = %format!("{host}:{}", req.port),
                resolved = %peer_addr,
                "accepted /astmora/fwd/1 stream"
            );
            bridge_counted(upstream, send, recv, counters).await;
}

/// Opens a `/astmora/fwd/1` stream and sends the connect header (plus optional early payload such
/// as a DNS query or TLS ClientHello) in a single write WITHOUT waiting a round-trip for the
/// remote connect response. Callers MUST still validate the response with [`await_forward_response`]
/// before reading upstream payload bytes from `RecvStream`.
pub async fn open_forward_stream_pipelined(
    node: &MeshNode,
    peer: EndpointId,
    host: &str,
    port: u16,
    purpose: ForwardPurpose,
    early_data: &[u8],
) -> Result<(SendStream, RecvStream), String> {
    let clean_host = validate_target_host(host)?;
    let (mut send, recv) = node
        .open_forward_stream(peer)
        .await
        .map_err(|e| format!("连接跳板节点失败：{e}"))?;
    let header_bytes = serde_json::to_vec(&ForwardConnectRequest {
        host: clean_host,
        port,
        purpose,
    })
    .map_err(|e| format!("encode forward header: {e}"))?;
    if header_bytes.len() > MAX_FWD_HEADER_BYTES {
        return Err("forward header too large".to_owned());
    }
    let mut framed = Vec::with_capacity(4 + header_bytes.len() + early_data.len());
    framed.extend_from_slice(&(header_bytes.len() as u32).to_be_bytes());
    framed.extend_from_slice(&header_bytes);
    if !early_data.is_empty() {
        framed.extend_from_slice(early_data);
    }
    send.write_all(&framed)
        .await
        .map_err(|e| format!("write forward header: {e}"))?;
    Ok((send, recv))
}

/// Reads and validates the `ForwardConnectResponse` header for a stream opened via
/// [`open_forward_stream_pipelined`].
pub async fn await_forward_response(recv: &mut RecvStream) -> Result<Option<String>, String> {
    let resp = tokio::time::timeout(
        CONNECT_TIMEOUT + Duration::from_secs(2),
        read_json_frame::<ForwardConnectResponse>(recv),
    )
    .await
    .map_err(|_| "等待跳板节点连接应答超时".to_owned())??;
    if !resp.ok {
        return Err(resp.error.unwrap_or_else(|| "跳板节点拒绝转发".to_owned()));
    }
    Ok(resp.resolved_addr)
}

/// Dials a target `(host, port)` through a trusted Mesh jump/exit node over `/astmora/fwd/1`.
pub async fn dial_via_mesh_peer(
    node: &MeshNode,
    peer: EndpointId,
    host: &str,
    port: u16,
    purpose: ForwardPurpose,
) -> Result<(SendStream, RecvStream, Option<String>), String> {
    let (send, mut recv) = open_forward_stream_pipelined(node, peer, host, port, purpose, &[]).await?;
    let resolved = await_forward_response(&mut recv).await?;
    Ok((send, recv, resolved))
}

async fn dial_via_fn(
    dial: &ForwardDialFn,
    peer: EndpointId,
    host: &str,
    port: u16,
    purpose: ForwardPurpose,
) -> Result<(SendStream, RecvStream, Option<String>), String> {
    let clean_host = validate_target_host(host)?;
    let (mut send, mut recv) = (dial)(peer).await?;
    write_json_frame(
        &mut send,
        &ForwardConnectRequest {
            host: clean_host,
            port,
            purpose,
        },
    )
    .await?;
    let resp = tokio::time::timeout(
        CONNECT_TIMEOUT + Duration::from_secs(2),
        read_json_frame::<ForwardConnectResponse>(&mut recv),
    )
    .await
    .map_err(|_| "等待跳板节点连接应答超时".to_owned())??;
    if !resp.ok {
        return Err(resp.error.unwrap_or_else(|| "跳板节点拒绝转发".to_owned()));
    }
    Ok((send, recv, resp.resolved_addr))
}

/// Probes reachability + RTT (ms) to `(host, port)` via a trusted Mesh jump/exit node.
pub async fn probe_forward_target(
    node: &MeshNode,
    peer: EndpointId,
    host: &str,
    port: u16,
    purpose: ForwardPurpose,
) -> Result<(u64, Option<String>), String> {
    let started = Instant::now();
    let (mut send, _recv, resolved) = dial_via_mesh_peer(node, peer, host, port, purpose).await?;
    let rtt_ms = started.elapsed().as_millis() as u64;
    let _ = send.finish();
    Ok((rtt_ms, resolved))
}

// ═══════════════════════════════════════════════════════════════════════════
// Client-side Static TCP Port Forward (`local_bind:local_port -> peer -> remote_host:remote_port`)
// ═══════════════════════════════════════════════════════════════════════════

pub struct TcpForwardProxy {
    local_addr: SocketAddr,
    counters: Arc<TrafficCounters>,
    stop_tx: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl TcpForwardProxy {
    pub async fn start(
        dial: ForwardDialFn,
        jump_peer: EndpointId,
        bind_addr: &str,
        remote_host: String,
        remote_port: u16,
    ) -> Result<Self, String> {
        let remote_host = validate_target_host(&remote_host)?;
        if remote_port == 0 {
            return Err("远端目标端口不能为 0".to_owned());
        }
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|e| format!("监听本地地址 {bind_addr} 失败：{e}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("读取本地监听地址失败：{e}"))?;
        let counters = Arc::new(TrafficCounters::default());
        let counters_loop = Arc::clone(&counters);
        let (stop_tx, mut stop_rx) = watch::channel(false);

        info!(
            %local_addr,
            %jump_peer,
            target = %format!("{remote_host}:{remote_port}"),
            "started Mesh TCP jump port forward"
        );

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    // `wait_for` only resolves once the stop flag is actually set (or the sender
                    // is dropped). Unlike `changed()` + `borrow()`, it can never complete
                    // spuriously, so this branch cannot spin the accept loop.
                    _ = stop_rx.wait_for(|v| *v) => {
                        break;
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((tcp, _)) => {
                                let dial_c = Arc::clone(&dial);
                                let host_c = remote_host.clone();
                                let counters_c = Arc::clone(&counters_loop);
                                tokio::spawn(async move {
                                    match dial_via_fn(
                                        &dial_c,
                                        jump_peer,
                                        &host_c,
                                        remote_port,
                                        ForwardPurpose::Jump,
                                    )
                                    .await
                                    {
                                        Ok((send, recv, _)) => {
                                            counters_c.clear_error();
                                            bridge_counted(tcp, send, recv, counters_c).await;
                                        }
                                        Err(err) => {
                                            counters_c.record_error(err.clone());
                                            debug!("TCP jump forward dial failed: {err}");
                                        }
                                    }
                                });
                            }
                            Err(err) => {
                                counters_loop.record_error(format!("accept 失败：{err}"));
                                warn!("TCP jump forward accept failed: {err}");
                                break;
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            counters,
            stop_tx,
            task: Some(task),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn snapshot(&self) -> TrafficSnapshot {
        self.counters.snapshot()
    }

    pub fn is_alive(&self) -> bool {
        self.task.as_ref().is_some_and(|t| !t.is_finished())
    }

    pub async fn shutdown(mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for TcpForwardProxy {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Client-side Mixed SOCKS5 (RFC 1928) + HTTP CONNECT / HTTP Proxy
// ═══════════════════════════════════════════════════════════════════════════

/// Hot-reconfigurable routing table for the global Smart Exit & Subnet Proxy.
#[derive(Clone, Debug, Default)]
pub struct ExitProxyRouter {
    /// Active effective Exit Node for public internet traffic (None = exit disabled).
    pub exit_peer: Option<EndpointId>,
    /// Named Mesh peers (`node_name_lc -> EndpointId`), enabling `<name>.astmora:<port>` access.
    pub peer_names: HashMap<String, EndpointId>,
    /// Remote advertised LAN subnets sorted longest-prefix-first (`192.168.2.0/24 -> peer`).
    pub subnet_routes: Vec<(Ipv4Cidr, EndpointId)>,
    /// Split-routing bypass policy (LAN, geoip:cn, custom CIDRs & domain suffixes).
    pub bypass: ExitBypassPolicy,
}

impl ExitProxyRouter {
    pub fn set_subnet_routes(&mut self, mut routes: Vec<(Ipv4Cidr, EndpointId)>) {
        routes.sort_by(|a, b| {
            b.0.prefix_len
                .cmp(&a.0.prefix_len)
                .then_with(|| a.0.network.cmp(&b.0.network))
        });
        routes.dedup_by(|a, b| a.0 == b.0);
        self.subnet_routes = routes;
    }
}

#[derive(Clone)]
pub enum MixedProxyMode {
    /// Dedicated node jump proxy: EVERY destination goes through `peer` using `ForwardPurpose::Jump`
    /// (ideal for accessing `peer`'s local LAN & internal hostnames regardless of global exit settings).
    DirectJump { peer: EndpointId },
    /// MoraLink-style smart exit + remote subnet router proxy with hot-swappable `ExitProxyRouter`.
    SmartExit {
        router: Arc<RwLock<ExitProxyRouter>>,
    },
}

enum ProxyRouteDecision {
    MeshPeer {
        peer: EndpointId,
        host: String,
        port: u16,
        purpose: ForwardPurpose,
    },
    Direct {
        host: String,
        port: u16,
    },
    Rejected(String),
}

async fn resolve_proxy_route(
    mode: &MixedProxyMode,
    host: &str,
    port: u16,
) -> ProxyRouteDecision {
    let trimmed = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    if trimmed.is_empty() || port == 0 {
        return ProxyRouteDecision::Rejected("无效的目标地址或端口".to_owned());
    }

    match mode {
        MixedProxyMode::DirectJump { peer } => ProxyRouteDecision::MeshPeer {
            peer: *peer,
            host: trimmed.to_owned(),
            port,
            purpose: ForwardPurpose::Jump,
        },
        MixedProxyMode::SmartExit { router } => {
            let snap = router.read().unwrap_or_else(|e| e.into_inner()).clone();

            // 1. Named Mesh peer (`<name>.astmora` or exact peer name)
            let lower = trimmed.to_ascii_lowercase();
            let canonical = lower.strip_suffix(".astmora").unwrap_or(&lower);
            if let Some(&peer) = snap.peer_names.get(canonical) {
                return ProxyRouteDecision::MeshPeer {
                    peer,
                    host: "127.0.0.1".to_owned(),
                    port,
                    purpose: ForwardPurpose::Jump,
                };
            }

            // 2. Remote advertised SD-WAN LAN subnet (takes precedence over local LAN bypass!)
            if let Ok(ip) = trimmed.parse::<Ipv4Addr>() {
                for &(cidr, peer) in &snap.subnet_routes {
                    if cidr.contains(ip) {
                        return ProxyRouteDecision::MeshPeer {
                            peer,
                            host: ip.to_string(),
                            port,
                            purpose: ForwardPurpose::Jump,
                        };
                    }
                }
            }

            // 3. No active exit node? Only mesh peers / remote subnets were eligible; fall back
            //    to local direct only if LAN bypass matches, otherwise reject cleanly.
            let Some(exit_peer) = snap.exit_peer else {
                if snap.bypass.should_bypass_host(trimmed, port).await {
                    return ProxyRouteDecision::Direct {
                        host: trimmed.to_owned(),
                        port,
                    };
                }
                return ProxyRouteDecision::Rejected(
                    "当前无可用的在线出口节点（请先在任一节点开启「作为出口节点」）".to_owned(),
                );
            };

            // 4. Smart bypass policy (local LAN, geoip:cn, custom CIDR & domain suffix)
            if snap.bypass.should_bypass_host(trimmed, port).await {
                return ProxyRouteDecision::Direct {
                    host: trimmed.to_owned(),
                    port,
                };
            }

            // 5. Route through active Exit Node (remote DNS resolution on Exit Node)
            ProxyRouteDecision::MeshPeer {
                peer: exit_peer,
                host: trimmed.to_owned(),
                port,
                purpose: ForwardPurpose::Exit,
            }
        }
    }
}

pub struct MixedSocksHttpProxy {
    local_addr: SocketAddr,
    counters: Arc<TrafficCounters>,
    stop_tx: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl MixedSocksHttpProxy {
    pub async fn start(
        dial: ForwardDialFn,
        bind_addr: &str,
        mode: MixedProxyMode,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|e| format!("监听代理地址 {bind_addr} 失败：{e}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("读取代理监听地址失败：{e}"))?;
        let counters = Arc::new(TrafficCounters::default());
        let counters_loop = Arc::clone(&counters);
        let (stop_tx, mut stop_rx) = watch::channel(false);

        info!(%local_addr, "started mixed SOCKS5 + HTTP Mesh proxy");

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    // `wait_for` only resolves once the stop flag is actually set (or the sender
                    // is dropped). Unlike `changed()` + `borrow()`, it can never complete
                    // spuriously, so this branch cannot spin the accept loop.
                    _ = stop_rx.wait_for(|v| *v) => {
                        break;
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((tcp, _)) => {
                                let dial_c = Arc::clone(&dial);
                                let mode_c = mode.clone();
                                let counters_c = Arc::clone(&counters_loop);
                                tokio::spawn(async move {
                                    handle_mixed_client(tcp, dial_c, mode_c, counters_c).await;
                                });
                            }
                            Err(err) => {
                                counters_loop.record_error(format!("proxy accept 失败：{err}"));
                                warn!("mixed proxy accept failed: {err}");
                                break;
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            counters,
            stop_tx,
            task: Some(task),
        })
    }

    /// Tries binding `bind_host:preferred_port`, or if `preferred_port == 0` / fallback range enabled,
    /// scans `DEFAULT_EXIT_PROXY_PORT..=DEFAULT_EXIT_PROXY_PORT + 9` to avoid conflicts.
    pub async fn start_with_fallback_ports(
        dial: ForwardDialFn,
        bind_host: &str,
        preferred_port: u16,
        mode: MixedProxyMode,
    ) -> Result<Self, String> {
        if preferred_port != 0 {
            if let Ok(p) =
                Self::start(Arc::clone(&dial), &format!("{bind_host}:{preferred_port}"), mode.clone())
                    .await
            {
                return Ok(p);
            }
        }
        let start_port = if preferred_port == 0 {
            DEFAULT_EXIT_PROXY_PORT
        } else {
            preferred_port.saturating_add(1)
        };
        for offset in 0..10u16 {
            let port = start_port.saturating_add(offset);
            if port == 0 {
                continue;
            }
            if let Ok(p) =
                Self::start(Arc::clone(&dial), &format!("{bind_host}:{port}"), mode.clone()).await
            {
                return Ok(p);
            }
        }
        Self::start(dial, &format!("{bind_host}:0"), mode).await
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn snapshot(&self) -> TrafficSnapshot {
        self.counters.snapshot()
    }

    pub fn is_alive(&self) -> bool {
        self.task.as_ref().is_some_and(|t| !t.is_finished())
    }

    pub async fn shutdown(mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for MixedSocksHttpProxy {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn handle_mixed_client(
    tcp: TcpStream,
    dial: ForwardDialFn,
    mode: MixedProxyMode,
    counters: Arc<TrafficCounters>,
) {
    let _ = tcp.set_nodelay(true);
    let mut peek = [0u8; 1];
    match tokio::time::timeout(Duration::from_secs(10), tcp.peek(&mut peek)).await {
        Ok(Ok(1)) => {}
        _ => return,
    }
    if peek[0] == 0x05 {
        handle_socks5_client(tcp, dial, mode, counters).await;
    } else {
        handle_http_client(tcp, dial, mode, counters).await;
    }
}

async fn send_socks5_reply(tcp: &mut TcpStream, code: u8) {
    let reply = [0x05, code, 0x00, 0x01, 0, 0, 0, 0, 0, 0];
    let _ = tcp.write_all(&reply).await;
}

async fn handle_socks5_client(
    mut tcp: TcpStream,
    dial: ForwardDialFn,
    mode: MixedProxyMode,
    counters: Arc<TrafficCounters>,
) {
    // 1. Greeting: VER(1) | NMETHODS(1) | METHODS(N)
    let mut hdr = [0u8; 2];
    if tcp.read_exact(&mut hdr).await.is_err() || hdr[0] != 0x05 {
        return;
    }
    let nmethods = usize::from(hdr[1]);
    let mut methods = vec![0u8; nmethods];
    if nmethods > 0 && tcp.read_exact(&mut methods).await.is_err() {
        return;
    }
    if !methods.contains(&0x00) {
        let _ = tcp.write_all(&[0x05, 0xFF]).await;
        return;
    }
    if tcp.write_all(&[0x05, 0x00]).await.is_err() {
        return;
    }

    // 2. Request: VER(1) | CMD(1) | RSV(1) | ATYP(1) | DST.ADDR | DST.PORT(2)
    let mut req_hdr = [0u8; 4];
    if tcp.read_exact(&mut req_hdr).await.is_err() || req_hdr[0] != 0x05 {
        return;
    }
    if req_hdr[1] != 0x01 {
        // Only CONNECT (0x01) is supported
        send_socks5_reply(&mut tcp, 0x07).await;
        return;
    }
    let host = match req_hdr[3] {
        0x01 => {
            let mut oct = [0u8; 4];
            if tcp.read_exact(&mut oct).await.is_err() {
                return;
            }
            Ipv4Addr::from(oct).to_string()
        }
        0x03 => {
            let mut len_b = [0u8; 1];
            if tcp.read_exact(&mut len_b).await.is_err() {
                return;
            }
            let mut dom = vec![0u8; usize::from(len_b[0])];
            if tcp.read_exact(&mut dom).await.is_err() {
                return;
            }
            match String::from_utf8(dom) {
                Ok(s) => s,
                Err(_) => {
                    send_socks5_reply(&mut tcp, 0x08).await;
                    return;
                }
            }
        }
        0x04 => {
            let mut oct = [0u8; 16];
            if tcp.read_exact(&mut oct).await.is_err() {
                return;
            }
            Ipv6Addr::from(oct).to_string()
        }
        _ => {
            send_socks5_reply(&mut tcp, 0x08).await;
            return;
        }
    };
    let mut port_b = [0u8; 2];
    if tcp.read_exact(&mut port_b).await.is_err() {
        return;
    }
    let port = u16::from_be_bytes(port_b);

    match resolve_proxy_route(&mode, &host, port).await {
        ProxyRouteDecision::MeshPeer {
            peer,
            host: target_host,
            port: target_port,
            purpose,
        } => match dial_via_fn(&dial, peer, &target_host, target_port, purpose).await {
            Ok((send, recv, _)) => {
                counters.clear_error();
                send_socks5_reply(&mut tcp, 0x00).await;
                bridge_counted(tcp, send, recv, counters).await;
            }
            Err(err) => {
                counters.record_error(err);
                send_socks5_reply(&mut tcp, 0x05).await;
            }
        },
        ProxyRouteDecision::Direct {
            host: target_host,
            port: target_port,
        } => match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((target_host.as_str(), target_port))).await {
            Ok(Ok(upstream)) => {
                send_socks5_reply(&mut tcp, 0x00).await;
                bridge_direct_tcp(tcp, upstream, counters).await;
            }
            _ => {
                send_socks5_reply(&mut tcp, 0x05).await;
            }
        },
        ProxyRouteDecision::Rejected(reason) => {
            counters.record_error(reason);
            send_socks5_reply(&mut tcp, 0x02).await;
        }
    }
}

fn parse_host_port(authority: &str, default_port: u16) -> Option<(String, u16)> {
    let trimmed = authority.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (ip_part, after) = rest.split_once(']')?;
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>().ok()?
        } else {
            default_port
        };
        return Some((ip_part.to_owned(), port));
    }
    if let Some((h, p)) = trimmed.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return Some((h.to_owned(), port));
        }
    }
    Some((trimmed.to_owned(), default_port))
}

async fn handle_http_client(
    tcp: TcpStream,
    dial: ForwardDialFn,
    mode: MixedProxyMode,
    counters: Arc<TrafficCounters>,
) {
    let mut reader = BufReader::new(tcp);
    let mut request_line = String::new();
    match tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut request_line)).await {
        Ok(Ok(n)) if n > 0 => {}
        _ => return,
    }
    let parts: Vec<&str> = request_line.trim().split_whitespace().collect();
    if parts.len() < 3 {
        return;
    }
    let method = parts[0];
    let target = parts[1];
    let version = parts[2];

    // Read headers until blank line (cap at 32 KB)
    let mut headers: Vec<String> = Vec::new();
    let mut total_bytes = request_line.len();
    loop {
        let mut line = String::new();
        match tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line)).await {
            Ok(Ok(0)) | Err(_) | Ok(Err(_)) => return,
            Ok(Ok(n)) => {
                total_bytes += n;
                if total_bytes > 32 * 1024 {
                    return;
                }
                if line == "\r\n" || line == "\n" {
                    break;
                }
                headers.push(line);
            }
        }
    }

    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = parse_host_port(target, 443) else {
            let mut tcp = reader.into_inner();
            let _ = tcp.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
            return;
        };
        let mut tcp = reader.into_inner();
        match resolve_proxy_route(&mode, &host, port).await {
            ProxyRouteDecision::MeshPeer {
                peer,
                host: target_host,
                port: target_port,
                purpose,
            } => match dial_via_fn(&dial, peer, &target_host, target_port, purpose).await {
                Ok((send, recv, _)) => {
                    counters.clear_error();
                    if tcp
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .await
                        .is_err()
                    {
                        return;
                    }
                    bridge_counted(tcp, send, recv, counters).await;
                }
                Err(err) => {
                    counters.record_error(err.clone());
                    let body = format!("HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n{err}");
                    let _ = tcp.write_all(body.as_bytes()).await;
                }
            },
            ProxyRouteDecision::Direct {
                host: target_host,
                port: target_port,
            } => match tokio::time::timeout(
                CONNECT_TIMEOUT,
                TcpStream::connect((target_host.as_str(), target_port)),
            )
            .await
            {
                Ok(Ok(upstream)) => {
                    if tcp
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .await
                        .is_err()
                    {
                        return;
                    }
                    bridge_direct_tcp(tcp, upstream, counters).await;
                }
                _ => {
                    let _ = tcp.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                }
            },
            ProxyRouteDecision::Rejected(reason) => {
                counters.record_error(reason.clone());
                let body = format!("HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n{reason}");
                let _ = tcp.write_all(body.as_bytes()).await;
            }
        }
        return;
    }

    // Plain HTTP proxy request: `GET http://host:port/path HTTP/1.1`
    let (host, port, origin_path) = if let Ok(parsed) = url::Url::parse(target) {
        let Some(h) = parsed.host_str() else {
            let mut tcp = reader.into_inner();
            let _ = tcp.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
            return;
        };
        let p = parsed.port_or_known_default().unwrap_or(80);
        let mut path = parsed.path().to_owned();
        if path.is_empty() {
            path.push('/');
        }
        if let Some(q) = parsed.query() {
            path.push('?');
            path.push_str(q);
        }
        (h.to_owned(), p, path)
    } else {
        // Relative URI with Host header
        let host_hdr = headers
            .iter()
            .find_map(|h| {
                let (k, v) = h.split_once(':')?;
                k.trim().eq_ignore_ascii_case("host").then(|| v.trim())
            })
            .unwrap_or("");
        let Some((h, p)) = parse_host_port(host_hdr, 80) else {
            let mut tcp = reader.into_inner();
            let _ = tcp.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
            return;
        };
        (h, p, target.to_owned())
    };

    // Reconstruct origin-form HTTP request + any buffered body prefix.
    let mut forwarded = Vec::with_capacity(total_bytes + 64);
    forwarded.extend_from_slice(format!("{method} {origin_path} {version}\r\n").as_bytes());
    let mut has_host = false;
    for h in &headers {
        if let Some((k, _)) = h.split_once(':') {
            let kl = k.trim();
            if kl.eq_ignore_ascii_case("proxy-connection")
                || kl.eq_ignore_ascii_case("proxy-authorization")
            {
                continue;
            }
            if kl.eq_ignore_ascii_case("host") {
                has_host = true;
            }
        }
        forwarded.extend_from_slice(h.as_bytes());
    }
    if !has_host {
        let host_line = if port == 80 {
            format!("Host: {host}\r\n")
        } else {
            format!("Host: {host}:{port}\r\n")
        };
        forwarded.extend_from_slice(host_line.as_bytes());
    }
    forwarded.extend_from_slice(b"\r\n");
    let buffered_tail = reader.buffer().to_vec();
    forwarded.extend_from_slice(&buffered_tail);
    let mut tcp = reader.into_inner();

    match resolve_proxy_route(&mode, &host, port).await {
        ProxyRouteDecision::MeshPeer {
            peer,
            host: target_host,
            port: target_port,
            purpose,
        } => match dial_via_fn(&dial, peer, &target_host, target_port, purpose).await {
            Ok((mut send, recv, _)) => {
                counters.clear_error();
                if send.write_all(&forwarded).await.is_err() {
                    return;
                }
                counters
                    .bytes_tx
                    .fetch_add(forwarded.len() as u64, Ordering::Relaxed);
                bridge_counted(tcp, send, recv, counters).await;
            }
            Err(err) => {
                counters.record_error(err.clone());
                let body = format!("HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n{err}");
                let _ = tcp.write_all(body.as_bytes()).await;
            }
        },
        ProxyRouteDecision::Direct {
            host: target_host,
            port: target_port,
        } => match tokio::time::timeout(
            CONNECT_TIMEOUT,
            TcpStream::connect((target_host.as_str(), target_port)),
        )
        .await
        {
            Ok(Ok(mut upstream)) => {
                if upstream.write_all(&forwarded).await.is_err() {
                    return;
                }
                counters
                    .bytes_tx
                    .fetch_add(forwarded.len() as u64, Ordering::Relaxed);
                bridge_direct_tcp(tcp, upstream, counters).await;
            }
            _ => {
                let _ = tcp.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
            }
        },
        ProxyRouteDecision::Rejected(reason) => {
            counters.record_error(reason.clone());
            let body = format!("HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n{reason}");
            let _ = tcp.write_all(body.as_bytes()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_port_parsing_handles_ipv4_ipv6_and_domains() {
        assert_eq!(
            parse_host_port("192.168.2.10:3389", 80),
            Some(("192.168.2.10".to_owned(), 3389))
        );
        assert_eq!(
            parse_host_port("example.com", 443),
            Some(("example.com".to_owned(), 443))
        );
        assert_eq!(
            parse_host_port("[::1]:8080", 80),
            Some(("::1".to_owned(), 8080))
        );
        assert_eq!(
            parse_host_port("[2001:db8::1]", 443),
            Some(("2001:db8::1".to_owned(), 443))
        );
    }

    #[test]
    fn exit_ssrf_guard_blocks_loopback_but_allows_advertised_lan() {
        let advertised = vec!["192.168.2.0/24".parse::<Ipv4Cidr>().unwrap()];
        assert!(is_exit_ssrf_blocked("127.0.0.1".parse().unwrap(), &advertised));
        assert!(is_exit_ssrf_blocked("192.168.31.1".parse().unwrap(), &advertised));
        assert!(!is_exit_ssrf_blocked("192.168.2.50".parse().unwrap(), &advertised));
        assert!(!is_exit_ssrf_blocked("1.1.1.1".parse().unwrap(), &advertised));
    }

    #[tokio::test]
    async fn smart_exit_routing_prioritizes_remote_subnets_and_bypasses_cn() {
        let peer_a = crate::identity::DeviceKeypair::generate("peer-a").node_id();
        let peer_exit = crate::identity::DeviceKeypair::generate("peer-exit").node_id();
        let mut r = ExitProxyRouter {
            exit_peer: Some(peer_exit),
            bypass: ExitBypassPolicy::default(),
            ..Default::default()
        };
        r.peer_names.insert("desktop-a".to_owned(), peer_a);
        r.set_subnet_routes(vec![("192.168.2.0/24".parse().unwrap(), peer_a)]);
        let mode = MixedProxyMode::SmartExit {
            router: Arc::new(RwLock::new(r)),
        };

        // 1. Named Mesh peer routes via Jump
        match resolve_proxy_route(&mode, "desktop-a.astmora", 3389).await {
            ProxyRouteDecision::MeshPeer { peer, host, port, purpose } => {
                assert_eq!(peer, peer_a);
                assert_eq!(host, "127.0.0.1");
                assert_eq!(port, 3389);
                assert_eq!(purpose, ForwardPurpose::Jump);
            }
            _ => panic!("expected MeshPeer for named peer"),
        }

        // 2. Remote advertised LAN subnet overrides local LAN bypass!
        match resolve_proxy_route(&mode, "192.168.2.50", 22).await {
            ProxyRouteDecision::MeshPeer { peer, host, port, purpose } => {
                assert_eq!(peer, peer_a);
                assert_eq!(host, "192.168.2.50");
                assert_eq!(port, 22);
                assert_eq!(purpose, ForwardPurpose::Jump);
            }
            _ => panic!("expected MeshPeer for advertised remote subnet"),
        }

        // 3. Unadvertised local LAN bypasses directly
        assert!(matches!(
            resolve_proxy_route(&mode, "192.168.31.104", 8000).await,
            ProxyRouteDecision::Direct { .. }
        ));

        // 4. Mainland China IP bypasses directly
        assert!(matches!(
            resolve_proxy_route(&mode, "223.5.5.5", 443).await,
            ProxyRouteDecision::Direct { .. }
        ));

        // 5. Overseas IP & force-exit domain route via Exit Node
        match resolve_proxy_route(&mode, "github.com", 443).await {
            ProxyRouteDecision::MeshPeer { peer, host, purpose, .. } => {
                assert_eq!(peer, peer_exit);
                assert_eq!(host, "github.com");
                assert_eq!(purpose, ForwardPurpose::Exit);
            }
            _ => panic!("expected Exit MeshPeer for github.com"),
        }
    }

    #[tokio::test]
    async fn dropping_proxies_without_shutdown_terminates_accept_loop_and_releases_port() {
        let peer = crate::identity::DeviceKeypair::generate("drop-test").node_id();
        let dial: ForwardDialFn = Arc::new(|_peer| {
            Box::pin(async { Err::<(SendStream, RecvStream), String>("unused".to_owned()) })
        });

        let tcp_proxy = TcpForwardProxy::start(
            Arc::clone(&dial),
            peer,
            "127.0.0.1:0",
            "127.0.0.1".to_owned(),
            9,
        )
        .await
        .expect("start tcp proxy");
        let tcp_addr = tcp_proxy.local_addr();
        drop(tcp_proxy);

        // Give tokio a moment to run the aborted task destructor and drop the TcpListener.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let rebound_tcp = TcpListener::bind(tcp_addr)
            .await
            .expect("dropping TcpForwardProxy must terminate accept loop and free port");
        drop(rebound_tcp);

        let mixed_proxy = MixedSocksHttpProxy::start(
            dial,
            "127.0.0.1:0",
            MixedProxyMode::DirectJump { peer },
        )
        .await
        .expect("start mixed proxy");
        let mixed_addr = mixed_proxy.local_addr();
        drop(mixed_proxy);

        tokio::time::sleep(Duration::from_millis(50)).await;
        let rebound_mixed = TcpListener::bind(mixed_addr)
            .await
            .expect("dropping MixedSocksHttpProxy must terminate accept loop and free port");
        drop(rebound_mixed);
    }
}
