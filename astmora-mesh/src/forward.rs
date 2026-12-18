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

use futures::stream::{FuturesUnordered, StreamExt};
use iroh::endpoint::{RecvStream, SendStream, StoppedError, VarInt};
use iroh_base::EndpointId;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::alpn::PeerAuthInfo;
use crate::bypass::{
    domain_matches_suffix, is_force_exit_domain, is_local_domain, is_routable_public_ipv4,
    ExitBypassPolicy, Ipv4Cidr,
};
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
/// Total exit-side budget for connecting to the resolved target addresses. Deliberately shorter
/// than the client-side wait (`CONNECT_TIMEOUT + 2s`) so the exit node never keeps dialing — and
/// holding tasks/sockets — after the client already gave up.
const EXIT_DIAL_BUDGET: Duration = Duration::from_secs(8);
/// Happy-eyeballs stagger between consecutive address attempts.
const EXIT_DIAL_STAGGER: Duration = Duration::from_millis(250);
/// Deadline for reading / writing the small `/astmora/fwd/1` JSON header frames.
const FWD_HEADER_TIMEOUT: Duration = Duration::from_secs(12);
/// A bridged flow is torn down after this long without a single byte moving in either direction,
/// so a flow abandoned after a NAT drop cannot pin its upstream socket forever.
const BRIDGE_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
/// Process-wide cap on concurrently served inbound `/astmora/fwd/1` streams.
const MAX_CONCURRENT_EXIT_STREAMS: usize = 512;
/// Per-line cap for HTTP proxy request / header lines (the aggregate 32 KB cap still applies).
const MAX_HTTP_LINE_BYTES: usize = 8 * 1024;
const EXIT_DNS_CACHE_TTL: Duration = Duration::from_secs(60);
const EXIT_DNS_CACHE_MAX_ENTRIES: usize = 2048;

/// Global admission control for inbound `/astmora/fwd/1` streams. It is process-wide because QUIC
/// only bounds streams per connection, not per handler instance.
fn exit_stream_limiter() -> &'static Arc<Semaphore> {
    static LIMITER: std::sync::OnceLock<Arc<Semaphore>> = std::sync::OnceLock::new();
    LIMITER.get_or_init(|| Arc::new(Semaphore::new(MAX_CONCURRENT_EXIT_STREAMS)))
}

/// Non-blocking admission: rejects immediately instead of queueing once the cap is reached.
fn try_acquire_stream_slot(limiter: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, String> {
    Arc::clone(limiter).try_acquire_owned().map_err(|_| {
        format!("出口节点并发转发流已达上限（{MAX_CONCURRENT_EXIT_STREAMS}），请稍后重试")
    })
}

/// Wraps a header-frame future in the `/astmora/fwd/1` header deadline so a peer that opens a
/// stream and never sends its request header cannot pin a task forever.
async fn with_header_deadline<F, T>(fut: F, deadline: Duration) -> Result<T, String>
where
    F: Future<Output = Result<T, String>> + Send,
    T: Send,
{
    tokio::time::timeout(deadline, fut)
        .await
        .map_err(|_| "读取转发请求头超时".to_owned())?
}

pub(crate) const ACCEPT_RETRY_BACKOFF_MIN: Duration = Duration::from_millis(20);
pub(crate) const ACCEPT_RETRY_BACKOFF_MAX: Duration = Duration::from_millis(500);

/// Classifies a `TcpListener::accept` error.
///
/// Transient hiccups — descriptor exhaustion (EMFILE/ENFILE), buffer/memory pressure
/// (ENOBUFS/ENOMEM), a client that aborted before we accepted (ECONNABORTED), EINTR/EAGAIN,
/// EPROTO and ETIMEDOUT — must never kill a long-lived accept loop; everything else (EBADF,
/// EINVAL, listener gone) is fatal.
pub(crate) fn is_transient_accept_error(err: &std::io::Error) -> bool {
    use std::io::ErrorKind as K;
    if matches!(
        err.kind(),
        K::ConnectionAborted | K::ConnectionReset | K::Interrupted | K::WouldBlock | K::TimedOut
    ) {
        return true;
    }
    #[cfg(unix)]
    if let Some(code) = err.raw_os_error() {
        return matches!(
            code,
            libc::EMFILE
                | libc::ENFILE
                | libc::ENOBUFS
                | libc::ENOMEM
                | libc::ECONNABORTED
                | libc::EINTR
                | libc::EAGAIN
                | libc::EPROTO
                | libc::ETIMEDOUT
        );
    }
    #[cfg(windows)]
    if let Some(code) = err.raw_os_error() {
        // WSAEMFILE / WSAENOBUFS / WSAECONNABORTED / WSAECONNRESET / WSAETIMEDOUT / WSAEINTR
        return matches!(code, 10024 | 10055 | 10053 | 10054 | 10060 | 10004);
    }
    false
}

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
    Jump,
    /// Trusted peer routing internet traffic through an advertised Exit Node.
    ///
    /// This is the `#[default]` so a client that omits `purpose` on the wire fails closed through
    /// `ForwardServerPolicy::advertise_exit` (SSRF-guarded) instead of silently inheriting the far
    /// less restricted Jump semantics.
    #[default]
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
    // A ≤4 KB header frame must never block indefinitely on a dead / stalled peer.
    tokio::time::timeout(FWD_HEADER_TIMEOUT, send.write_all(&framed))
        .await
        .map_err(|_| "write forward header: timeout".to_owned())?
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

/// Shared "last byte moved in either direction" clock used by [`bridge_counted`].
type ActivityClock = Arc<Mutex<Instant>>;

/// Remaining idle budget for the next read/write, derived from the shared activity clock.
fn idle_budget(clock: &Mutex<Instant>, idle_timeout: Duration) -> Duration {
    let last = clock.lock().unwrap_or_else(|e| e.into_inner());
    idle_timeout.saturating_sub(Instant::now().saturating_duration_since(*last))
}

fn touch_activity(clock: &Mutex<Instant>) {
    if let Ok(mut last) = clock.lock() {
        *last = Instant::now();
    }
}

/// Waits for `fut` while the shared activity clock keeps being refreshed by either leg.
///
/// The budget is re-evaluated on every wake-up instead of being sampled once: a one-shot
/// `tokio::time::timeout` arms a fixed deadline, so a long one-way transfer (a download
/// where the client sends nothing) was torn down after `idle_timeout` even though the
/// opposite leg was busy the whole time. Here the deadline is recomputed from the shared
/// clock on every round, so the flow only dies when *neither* direction moved for the
/// whole idle window.
///
/// Returns `Err(())` when the connection is idle in both directions for `idle_timeout`.
async fn await_idle<F, T>(clock: &Mutex<Instant>, idle_timeout: Duration, fut: F) -> Result<T, ()>
where
    F: std::future::Future<Output = T>,
{
    tokio::pin!(fut);
    loop {
        let budget = idle_budget(clock, idle_timeout);
        if budget.is_zero() {
            return Err(());
        }
        let deadline = tokio::time::Instant::now() + budget;
        tokio::select! {
            biased;
            res = &mut fut => return Ok(res),
            _ = tokio::time::sleep_until(deadline) => {
                // This round's budget expired. Re-read the shared clock on the next
                // iteration: if the other leg moved traffic meanwhile the budget is
                // positive again and we keep waiting instead of closing the flow.
            }
        }
    }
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
    let clock: ActivityClock = Arc::new(Mutex::new(Instant::now()));
    let clock_tx = Arc::clone(&clock);
    let clock_rx = Arc::clone(&clock);

    let to_peer = async {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let read = await_idle(
                &clock_tx,
                BRIDGE_IDLE_TIMEOUT,
                tcp_read.read(&mut buf),
            )
            .await;
            match read {
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => {
                    match await_idle(
                        &clock_tx,
                        BRIDGE_IDLE_TIMEOUT,
                        quic_send.write_all(&buf[..n]),
                    )
                    .await
                    {
                        Ok(Ok(())) => {
                            c_tx.bytes_tx.fetch_add(n as u64, Ordering::Relaxed);
                            touch_activity(&clock_tx);
                        }
                        // Write error or idle stall: tear the flow down.
                        _ => break,
                    }
                }
                Ok(Err(_)) => break,
                // No traffic in either direction for BRIDGE_IDLE_TIMEOUT: close both sides.
                Err(()) => break,
            }
        }
        let _ = quic_send.finish();
    };

    let from_peer = async {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let read = await_idle(
                &clock_rx,
                BRIDGE_IDLE_TIMEOUT,
                quic_recv.read(&mut buf),
            )
            .await;
            match read {
                Ok(Ok(Some(0))) | Ok(Ok(None)) => break,
                Ok(Ok(Some(n))) => {
                    match await_idle(
                        &clock_rx,
                        BRIDGE_IDLE_TIMEOUT,
                        tcp_write.write_all(&buf[..n]),
                    )
                    .await
                    {
                        Ok(Ok(())) => {
                            c_rx.bytes_rx.fetch_add(n as u64, Ordering::Relaxed);
                            touch_activity(&clock_rx);
                        }
                        _ => break,
                    }
                }
                Ok(Err(_)) => break,
                Err(()) => break,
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
            let seg = v6.segments();
            // IPv4-compatible `::/96` (e.g. `::127.0.0.1`) — low 32 bits are an IPv4 target.
            let ipv4_compatible =
                seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0;
            // NAT64 well-known prefix `64:ff9b::/96` (e.g. `64:ff9b::7f00:1` = 127.0.0.1).
            let nat64 = seg[0] == 0x0064
                && seg[1] == 0xff9b
                && seg[2] == 0
                && seg[3] == 0
                && seg[4] == 0
                && seg[5] == 0;
            // 6to4 `2002::/16` embeds an IPv4 address in bits 16..48 (e.g. `2002:7f00:1::`).
            let six_to_four = seg[0] == 0x2002;
            // Teredo `2001::/32`.
            let teredo = seg[0] == 0x2001 && seg[1] == 0x0000;
            // Deprecated site-local `fec0::/10`.
            let site_local = (seg[0] & 0xffc0) == 0xfec0;

            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00
                || (seg[0] & 0xffc0) == 0xfe80
                || site_local
                || ipv4_compatible
                || nat64
                || six_to_four
                || teredo
        }
    }
}

/// Races `addrs` happy-eyeballs style — attempt `i` starts after `i * EXIT_DIAL_STAGGER` — and bounds
/// the whole race by `budget`. The first successful connect wins and cancels the remaining attempts,
/// so a blackholed leading A record can no longer stall the exit node for
/// `addrs.len() * TCP_DIAL_ATTEMPT_TIMEOUT` while the client has already given up.
///
/// `connect` is injectable so tests can simulate a blackholed address deterministically.
async fn dial_addrs_with<C, F>(
    addrs: &[SocketAddr],
    budget: Duration,
    connect: C,
) -> Result<(TcpStream, SocketAddr), String>
where
    C: Fn(SocketAddr) -> F + Send + Sync,
    F: Future<Output = std::io::Result<TcpStream>> + Send,
{
    let mut attempts = FuturesUnordered::new();
    for (idx, &addr) in addrs.iter().enumerate() {
        let delay = EXIT_DIAL_STAGGER * idx as u32;
        let connect = &connect;
        attempts.push(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let res = tokio::time::timeout(TCP_DIAL_ATTEMPT_TIMEOUT, connect(addr)).await;
            (addr, res)
        });
    }

    let mut last_err = "没有可用的目标地址".to_owned();
    let raced = async {
        while let Some((addr, res)) = attempts.next().await {
            match res {
                Ok(Ok(stream)) => return Ok((stream, addr)),
                Ok(Err(err)) => last_err = err.to_string(),
                Err(_) => last_err = "连接超时".to_owned(),
            }
        }
        Err(last_err)
    };

    match tokio::time::timeout(budget, raced).await {
        Ok(res) => res,
        Err(_) => Err("远端连接总预算超时".to_owned()),
    }
}

/// Production entry point: races real `TcpStream::connect` attempts under `budget`.
async fn dial_addrs_happy_eyeballs(
    addrs: &[SocketAddr],
    budget: Duration,
) -> Result<(TcpStream, SocketAddr), String> {
    dial_addrs_with(addrs, budget, |addr: SocketAddr| TcpStream::connect(addr)).await
}

fn describe_send_stopped(res: Result<Option<VarInt>, StoppedError>) -> String {
    match res {
        Ok(Some(code)) => format!("客户端已停止读取转发流（错误码 {code}）"),
        Ok(None) => "转发流发送侧已结束".to_owned(),
        Err(err) => format!("QUIC 连接已关闭：{err}"),
    }
}

/// Resolves only when the peer has genuinely abandoned the `/astmora/fwd/1` stream: STOP_SENDING on
/// our send half, or RESET_STREAM / connection loss on our receive half. A clean half-close (the
/// client `finish()`ing its send half after pipelining early payload) is NOT abandonment, so the
/// watch falls back to the send half instead of aborting the dial.
async fn wait_client_gone(send: &SendStream, recv: &mut RecvStream) -> String {
    let mut watch_recv = true;
    loop {
        if !watch_recv {
            return describe_send_stopped(send.stopped().await);
        }
        tokio::select! {
            stopped = send.stopped() => return describe_send_stopped(stopped),
            reset = recv.received_reset() => match reset {
                Ok(Some(code)) => return format!("客户端已重置转发流（错误码 {code}）"),
                Ok(None) => watch_recv = false,
                Err(err) => return format!("QUIC 连接已关闭：{err}"),
            },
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
    // Global admission control first: once the node already serves MAX_CONCURRENT_EXIT_STREAMS
    // flows, reject immediately instead of spawning unbounded work per accepted bi-stream.
    let _slot = match try_acquire_stream_slot(exit_stream_limiter()) {
        Ok(slot) => slot,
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

    let req = match with_header_deadline(
        read_json_frame_with_first_byte::<ForwardConnectRequest>(&mut recv, first_byte),
        FWD_HEADER_TIMEOUT,
    )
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
            // Abort immediately if the client already abandoned the stream.
            let addrs: Vec<SocketAddr> = tokio::select! {
                resolved = resolve_forward_target_addrs(&host, req.port) => match resolved {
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
                },
                gone = wait_client_gone(&send, &mut recv) => {
                    debug!(
                        remote_peer = %peer_auth.remote_node_id,
                        reason = %gone,
                        "client abandoned /astmora/fwd/1 stream during remote DNS resolution"
                    );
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
            if req.purpose == ForwardPurpose::Exit {
                ordered.retain(|sa| !is_exit_ssrf_blocked(sa.ip(), &pol.advertise_routes));
            }

            // Race the remaining addresses under a total budget that is shorter than the client's
            // own wait, and stop immediately once the client abandons the stream.
            let dial_res = tokio::select! {
                res = dial_addrs_happy_eyeballs(&ordered, EXIT_DIAL_BUDGET) => res,
                gone = wait_client_gone(&send, &mut recv) => {
                    debug!(
                        remote_peer = %peer_auth.remote_node_id,
                        reason = %gone,
                        "client abandoned /astmora/fwd/1 stream while dialing upstream"
                    );
                    return;
                }
            };

            let (upstream, peer_addr) = match dial_res {
                Ok(pair) => pair,
                Err(last_err) => {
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
                }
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
            let mut backoff = ACCEPT_RETRY_BACKOFF_MIN;
            loop {
                // `wait_for` only resolves once the stop flag is actually set (or the sender is
                // dropped). Unlike `changed()` + `borrow()`, it can never complete spuriously, so
                // this branch cannot spin the accept loop. The match runs outside the `select!`
                // because awaiting inside a branch would hold the (non-`Send`) select output
                // across an await point.
                let accepted = tokio::select! {
                    _ = stop_rx.wait_for(|v| *v) => break,
                    accepted = listener.accept() => accepted,
                };
                match accepted {
                    Ok((tcp, _)) => {
                        backoff = ACCEPT_RETRY_BACKOFF_MIN;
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
                        if !is_transient_accept_error(&err) {
                            counters_loop.record_error(format!("accept 失败：{err}"));
                            warn!("TCP jump forward accept failed: {err}");
                            break;
                        }
                        counters_loop.record_error(format!("accept 失败（稍后重试）：{err}"));
                        warn!("TCP jump forward accept failed (transient, retrying): {err}");
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(ACCEPT_RETRY_BACKOFF_MAX);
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
    /// True when the LOCAL bypass policy is more specific than the remote advertised subnet
    /// that covers `ip`.
    ///
    /// The longer prefix wins, exactly like in a routing table: a remote peer advertising
    /// `192.168.0.0/16` must not hijack a locally excluded `192.168.1.0/24`, and a locally
    /// excluded `/24` must not be swallowed by a remote `/16`.
    pub fn local_bypass_beats_remote_subnet(&self, ip: Ipv4Addr) -> bool {
        let remote_prefix = self
            .subnet_routes
            .iter()
            .filter(|(cidr, _)| cidr.contains(ip))
            .map(|(cidr, _)| cidr.prefix_len)
            .max();
        let Some(remote_prefix) = remote_prefix else {
            return false;
        };
        let Some(local_prefix) = self.bypass.local_bypass_prefix_len(ip) else {
            return false;
        };
        local_prefix > remote_prefix
    }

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

/// Well-known domestic China domain suffixes routed Direct when `bypass_china_ips` is enabled.
/// Mirrors `exit_stack::DOMESTIC_CN_DOMAIN_SUFFIXES`, which is only reachable under the
/// non-default `exit-stack` feature; this module is compiled with default features.
const DOMESTIC_CN_DOMAIN_SUFFIXES: &[&str] = &[
    ".cn",
    "qq.com",
    "wechat.com",
    "weixin.com",
    "gtimg.com",
    "qpic.cn",
    "baidu.com",
    "bdstatic.com",
    "bcebos.com",
    "taobao.com",
    "tmall.com",
    "alicdn.com",
    "alipay.com",
    "alibaba.com",
    "aliyun.com",
    "jd.com",
    "360buyimg.com",
    "bilibili.com",
    "hdslb.com",
    "douyin.com",
    "bytedance.com",
    "toutiao.com",
    "zhihu.com",
    "meituan.com",
    "dianping.com",
    "xiaomi.com",
    "mi.com",
    "miui.com",
    "163.com",
    "126.com",
    "netease.com",
    "weibo.com",
    "sina.com",
    "pinduoduo.com",
    "ctrip.com",
    "amap.com",
    "dingtalk.com",
    "feishu.cn",
    "wps.cn",
    "csdn.net",
    "gitee.com",
    "huawei.com",
    "oppo.com",
    "vivo.com",
];

/// Pure-string domestic-China domain check (no DNS lookup).
fn is_domestic_cn_domain(domain_lc: &str) -> bool {
    let clean = domain_lc.trim().trim_end_matches('.');
    if clean.is_empty() {
        return false;
    }
    DOMESTIC_CN_DOMAIN_SUFFIXES.iter().any(|suffix| {
        if let Some(tld) = suffix.strip_prefix('.') {
            clean == tld || clean.ends_with(suffix)
        } else {
            clean == *suffix || clean.ends_with(&format!(".{suffix}"))
        }
    })
}

/// Pure (lookup-free) routing class for a mixed-proxy target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProxyTargetClass {
    /// Excluded / domestic-CN / local-LAN domain, or an IP literal matching the bypass policy.
    /// Only these targets are ever resolved by the local resolver (at connect time).
    Direct,
    /// Force-exit domain: must traverse the Exit Node, never fall back to Direct.
    ForceExit,
    /// Everything else: traverse the Exit Node and resolve the hostname remotely.
    ViaExit,
}

/// Classifies `trimmed` using DOMAIN and IP-literal rules only.
///
/// This deliberately performs **no local name resolution**: resolving every hostname through the
/// local ISP resolver would both leak the hostname outside the tunnel and let a poisoned answer
/// inside a China/LAN range push the connection onto Direct.
fn classify_proxy_target(bypass: &ExitBypassPolicy, trimmed: &str) -> ProxyTargetClass {
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => {
                if bypass.should_bypass_ipv4(v4) {
                    ProxyTargetClass::Direct
                } else {
                    ProxyTargetClass::ViaExit
                }
            }
            IpAddr::V6(v6) => {
                if let Some(v4) = v6.to_ipv4_mapped() {
                    if bypass.should_bypass_ipv4(v4) {
                        ProxyTargetClass::Direct
                    } else {
                        ProxyTargetClass::ViaExit
                    }
                } else if should_bypass_ipv6_literal(bypass, v6) {
                    ProxyTargetClass::Direct
                } else {
                    ProxyTargetClass::ViaExit
                }
            }
        };
    }

    let lower = trimmed.to_ascii_lowercase();
    // Same precedence as `ExitBypassPolicy::should_bypass_host`, minus the DNS lookup: the
    // anti-poisoning force-exit list wins over the user's exclude rules (a poisoned local
    // answer must not be able to pull these names onto Direct), then the domestic-CN suffix list.
    if bypass.bypass_lan && is_local_domain(&lower) {
        return ProxyTargetClass::Direct;
    }
    if is_force_exit_domain(&lower) {
        return ProxyTargetClass::ForceExit;
    }
    if domain_matches_suffix(&lower, &bypass.exclude_domains) {
        return ProxyTargetClass::Direct;
    }
    if bypass.bypass_china_ips && is_domestic_cn_domain(&lower) {
        return ProxyTargetClass::Direct;
    }
    ProxyTargetClass::ViaExit
}

/// Pure IPv6-literal bypass rule (mirrors the IPv6 branch of `ExitBypassPolicy::should_bypass_host`).
fn should_bypass_ipv6_literal(bypass: &ExitBypassPolicy, v6: Ipv6Addr) -> bool {
    bypass.bypass_lan
        && (v6.is_loopback()
            || v6.is_unspecified()
            || v6.is_multicast()
            || (v6.segments()[0] & 0xfe00) == 0xfc00
            || (v6.segments()[0] & 0xffc0) == 0xfe80)
}

/// Decides how the mixed proxy reaches `(host, port)`.
///
/// Intentionally a plain `fn`: it cannot `await`, so it structurally cannot resolve `host` locally.
/// Local DNS only ever happens later, inside the `Direct` connect itself.
fn resolve_proxy_route(mode: &MixedProxyMode, host: &str, port: u16) -> ProxyRouteDecision {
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

            // 2. Remote advertised SD-WAN LAN subnet (takes precedence over local LAN bypass,
            //    unless a more specific local rule wins the longest-prefix comparison).
            if let Ok(ip) = trimmed.parse::<Ipv4Addr>() {
                if !snap.local_bypass_beats_remote_subnet(ip) {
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
            }

            // 3. Domain / IP-literal rules only — never a local lookup for hostnames.
            match classify_proxy_target(&snap.bypass, trimmed) {
                ProxyTargetClass::Direct => ProxyRouteDecision::Direct {
                    host: trimmed.to_owned(),
                    port,
                },
                ProxyTargetClass::ForceExit | ProxyTargetClass::ViaExit => {
                    // 4. Fail closed when no exit node is online: force-exit domains and unknown
                    //    hostnames are rejected instead of leaking out the local ISP.
                    let Some(exit_peer) = snap.exit_peer else {
                        return ProxyRouteDecision::Rejected(
                            "当前无可用的在线出口节点（请先在任一节点开启「作为出口节点」）".to_owned(),
                        );
                    };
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
            let mut backoff = ACCEPT_RETRY_BACKOFF_MIN;
            loop {
                // See `TcpForwardProxy::start`: keep the `match` outside the `select!` so the
                // (non-`Send`) select output is never held across an await point.
                let accepted = tokio::select! {
                    _ = stop_rx.wait_for(|v| *v) => break,
                    accepted = listener.accept() => accepted,
                };
                match accepted {
                    Ok((tcp, _)) => {
                        backoff = ACCEPT_RETRY_BACKOFF_MIN;
                        let dial_c = Arc::clone(&dial);
                        let mode_c = mode.clone();
                        let counters_c = Arc::clone(&counters_loop);
                        tokio::spawn(async move {
                            handle_mixed_client(tcp, dial_c, mode_c, counters_c).await;
                        });
                    }
                    Err(err) => {
                        if !is_transient_accept_error(&err) {
                            counters_loop.record_error(format!("proxy accept 失败：{err}"));
                            warn!("mixed proxy accept failed: {err}");
                            break;
                        }
                        counters_loop.record_error(format!("proxy accept 失败（稍后重试）：{err}"));
                        warn!("mixed proxy accept failed (transient, retrying): {err}");
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(ACCEPT_RETRY_BACKOFF_MAX);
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

    match resolve_proxy_route(&mode, &host, port) {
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

/// Reads a single `\n`-terminated line while pulling at most `limit` bytes out of `reader`, so a
/// hostile or broken client cannot force an unbounded allocation before the aggregate header cap
/// is checked. Bytes already buffered inside `reader` beyond the limit stay available to the caller.
async fn read_bounded_line<R>(reader: &mut R, limit: usize, out: &mut String) -> std::io::Result<usize>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let mut limited = reader.take(limit as u64);
    limited.read_line(out).await
}

async fn handle_http_client(
    tcp: TcpStream,
    dial: ForwardDialFn,
    mode: MixedProxyMode,
    counters: Arc<TrafficCounters>,
) {
    let mut reader = BufReader::new(tcp);
    let mut request_line = String::new();
    let request_line_read = read_bounded_line(&mut reader, MAX_HTTP_LINE_BYTES, &mut request_line);
    match tokio::time::timeout(Duration::from_secs(10), request_line_read).await {
        Ok(Ok(n)) if n > 0 => {}
        _ => return,
    }
    // The bounded read stopped at the cap without seeing a newline: the request line is oversized.
    if request_line.len() >= MAX_HTTP_LINE_BYTES && !request_line.ends_with('\n') {
        return;
    }
    let parts: Vec<&str> = request_line.trim().split_whitespace().collect();
    if parts.len() < 3 {
        return;
    }
    let method = parts[0];
    let target = parts[1];
    let version = parts[2];

    // Read headers until blank line (per-line cap + aggregate cap at 32 KB)
    let mut headers: Vec<String> = Vec::new();
    let mut total_bytes = request_line.len();
    loop {
        let mut line = String::new();
        let header_read = read_bounded_line(&mut reader, MAX_HTTP_LINE_BYTES, &mut line);
        match tokio::time::timeout(Duration::from_secs(10), header_read).await {
            Ok(Ok(0)) | Err(_) | Ok(Err(_)) => return,
            Ok(Ok(n)) => {
                total_bytes += n;
                if total_bytes > 32 * 1024 {
                    return;
                }
                if line.len() >= MAX_HTTP_LINE_BYTES && !line.ends_with('\n') {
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
        match resolve_proxy_route(&mode, &host, port) {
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

    match resolve_proxy_route(&mode, &host, port) {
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

    #[test]
    fn local_bypass_beats_a_broader_remote_subnet() {
        // Longest-prefix match: a remote peer advertising 192.168.0.0/16 must not hijack a
        // locally excluded 192.168.1.0/24, but a broader local rule must not win either.
        let peer_a = crate::identity::DeviceKeypair::generate("peer-lpm").node_id();
        let mut r = ExitProxyRouter {
            exit_peer: None,
            bypass: ExitBypassPolicy::from_lines(
                true,
                true,
                &["IP-CIDR,192.168.1.0/24,DIRECT".to_owned()],
            )
            .unwrap(),
            ..Default::default()
        };
        r.set_subnet_routes(vec![("192.168.0.0/16".parse().unwrap(), peer_a)]);

        // The locally excluded /24 wins over the remote /16.
        assert!(r.local_bypass_beats_remote_subnet("192.168.1.10".parse().unwrap()));
        // ...but the rest of the remote /16 is still routed to the peer.
        assert!(!r.local_bypass_beats_remote_subnet("192.168.2.10".parse().unwrap()));
        // A destination outside the remote subnet is never "beaten".
        assert!(!r.local_bypass_beats_remote_subnet("10.0.0.5".parse().unwrap()));
    }

    #[test]
    fn smart_exit_routing_prioritizes_remote_subnets_and_bypasses_cn() {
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
        match resolve_proxy_route(&mode, "desktop-a.astmora", 3389) {
            ProxyRouteDecision::MeshPeer { peer, host, port, purpose } => {
                assert_eq!(peer, peer_a);
                assert_eq!(host, "127.0.0.1");
                assert_eq!(port, 3389);
                assert_eq!(purpose, ForwardPurpose::Jump);
            }
            _ => panic!("expected MeshPeer for named peer"),
        }

        // 2. Remote advertised LAN subnet overrides local LAN bypass!
        match resolve_proxy_route(&mode, "192.168.2.50", 22) {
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
            resolve_proxy_route(&mode, "192.168.31.104", 8000),
            ProxyRouteDecision::Direct { .. }
        ));

        // 4. Mainland China IP bypasses directly
        assert!(matches!(
            resolve_proxy_route(&mode, "223.5.5.5", 443),
            ProxyRouteDecision::Direct { .. }
        ));

        // 5. Overseas IP & force-exit domain route via Exit Node
        match resolve_proxy_route(&mode, "github.com", 443) {
            ProxyRouteDecision::MeshPeer { peer, host, purpose, .. } => {
                assert_eq!(peer, peer_exit);
                assert_eq!(host, "github.com");
                assert_eq!(purpose, ForwardPurpose::Exit);
            }
            _ => panic!("expected Exit MeshPeer for github.com"),
        }
    }

    #[test]
    fn proxy_routing_decides_by_domain_rules_without_local_resolution() {        // Compile-time proof that the decision path cannot resolve anything locally: an `async fn`
        // cannot coerce to a plain `fn` pointer, so `resolve_proxy_route` is not a future and
        // therefore cannot `await` `lookup_host` / `should_bypass_host`.
        let _sync_fn: fn(&MixedProxyMode, &str, u16) -> ProxyRouteDecision = resolve_proxy_route;

        let peer_exit = crate::identity::DeviceKeypair::generate("peer-exit").node_id();
        let mut r = ExitProxyRouter {
            exit_peer: Some(peer_exit),
            bypass: ExitBypassPolicy::from_lines(
                true,
                true,
                &["DOMAIN-SUFFIX,corp.example.com,DIRECT".to_owned()],
            )
            .unwrap(),
            ..Default::default()
        };
        r.peer_names.clear();
        let mode = MixedProxyMode::SmartExit {
            router: Arc::new(RwLock::new(r)),
        };

        // Unknown hostname: Exit, decided purely from the name (no local lookup that a poisoned
        // answer inside a China/LAN range could flip to Direct).
        for host in ["some-unknown-host.example", "poison-check.invalid", "cdn.example.net"] {
            match resolve_proxy_route(&mode, host, 443) {
                ProxyRouteDecision::MeshPeer { peer, host: h, purpose, .. } => {
                    assert_eq!(peer, peer_exit, "{host} must traverse the Exit Node");
                    assert_eq!(h, host);
                    assert_eq!(purpose, ForwardPurpose::Exit);
                }
                _ => panic!("expected Exit MeshPeer for {host}"),
            }
        }

        // Force-exit domain stays on Exit even though it is not a CN domain.
        assert!(matches!(
            resolve_proxy_route(&mode, "api.github.com", 443),
            ProxyRouteDecision::MeshPeer { purpose: ForwardPurpose::Exit, .. }
        ));

        // Explicitly excluded domain suffix → Direct (resolved locally only at connect time).
        assert!(matches!(
            resolve_proxy_route(&mode, "git.corp.example.com", 443),
            ProxyRouteDecision::Direct { .. }
        ));
        // Domestic China domain suffixes → Direct.
        for host in ["www.baidu.com", "api.weixin.qq.com", "www.example.cn"] {
            assert!(
                matches!(resolve_proxy_route(&mode, host, 443), ProxyRouteDecision::Direct { .. }),
                "{host} must be Direct"
            );
        }

        // Pure-string local-LAN names keep bypassing (no lookup involved).
        for host in ["localhost", "nas.local", "printer"] {
            assert!(
                matches!(resolve_proxy_route(&mode, host, 8080), ProxyRouteDecision::Direct { .. }),
                "{host} must be Direct"
            );
        }

        // IP literals keep using the existing IP rules.
        assert!(matches!(
            resolve_proxy_route(&mode, "223.5.5.5", 443),
            ProxyRouteDecision::Direct { .. }
        ));
        assert!(matches!(
            resolve_proxy_route(&mode, "8.8.8.8", 443),
            ProxyRouteDecision::MeshPeer { purpose: ForwardPurpose::Exit, .. }
        ));
    }

    #[test]
    fn force_exit_domains_win_over_the_users_exclude_rules() {
        // The anti-poisoning list must not be overridable by a user "DIRECT" rule: a poisoned
        // local DNS answer would otherwise be able to pull these names onto Direct.
        let peer_exit = crate::identity::DeviceKeypair::generate("peer-exit-precedence").node_id();
        let r = ExitProxyRouter {
            exit_peer: Some(peer_exit),
            bypass: ExitBypassPolicy::from_lines(
                true,
                true,
                &[
                    "DOMAIN-SUFFIX,github.com,DIRECT".to_owned(),
                    "DOMAIN-SUFFIX,corp.example.com,DIRECT".to_owned(),
                ],
            )
            .unwrap(),
            ..Default::default()
        };
        let mode = MixedProxyMode::SmartExit {
            router: Arc::new(RwLock::new(r)),
        };

        // A user exclude rule for a force-exit domain must not pull it onto Direct.
        for host in ["github.com", "api.github.com", "chatgpt.com"] {
            assert!(
                matches!(
                    resolve_proxy_route(&mode, host, 443),
                    ProxyRouteDecision::MeshPeer { purpose: ForwardPurpose::Exit, .. }
                ),
                "{host} must stay on the Exit Node"
            );
        }

        // A domain that is not force-exit still honours the user's exclude rule.
        assert!(matches!(
            resolve_proxy_route(&mode, "git.corp.example.com", 443),
            ProxyRouteDecision::Direct { .. }
        ));
    }

    #[test]
    fn proxy_routing_fails_closed_without_exit_node() {
        let r = ExitProxyRouter {
            exit_peer: None,
            bypass: ExitBypassPolicy::default(),
            ..Default::default()
        };
        let mode = MixedProxyMode::SmartExit {
            router: Arc::new(RwLock::new(r)),
        };

        // No exit node: unknown hostnames and force-exit domains are rejected, never Direct.
        assert!(matches!(
            resolve_proxy_route(&mode, "some-unknown-host.example", 443),
            ProxyRouteDecision::Rejected(_)
        ));
        assert!(matches!(
            resolve_proxy_route(&mode, "api.github.com", 443),
            ProxyRouteDecision::Rejected(_)
        ));
        // ... while pure-string Direct rules keep working.
        assert!(matches!(
            resolve_proxy_route(&mode, "www.baidu.com", 443),
            ProxyRouteDecision::Direct { .. }
        ));
        assert!(matches!(
            resolve_proxy_route(&mode, "192.168.31.104", 8000),
            ProxyRouteDecision::Direct { .. }
        ));
    }

    #[test]
    fn forward_purpose_defaults_to_exit_and_keeps_explicit_values() {
        // A client that omits `purpose` must fail closed through `advertise_exit`, not inherit Jump.
        let omitted: ForwardConnectRequest =
            serde_json::from_str(r#"{"host":"example.com","port":443}"#).unwrap();
        assert_eq!(omitted.purpose, ForwardPurpose::Exit);
        assert_eq!(ForwardPurpose::default(), ForwardPurpose::Exit);

        let explicit_jump: ForwardConnectRequest =
            serde_json::from_str(r#"{"host":"127.0.0.1","port":22,"purpose":"jump"}"#).unwrap();
        assert_eq!(explicit_jump.purpose, ForwardPurpose::Jump);
        let explicit_exit: ForwardConnectRequest =
            serde_json::from_str(r#"{"host":"example.com","port":443,"purpose":"exit"}"#).unwrap();
        assert_eq!(explicit_exit.purpose, ForwardPurpose::Exit);
    }

    #[test]
    fn exit_ssrf_guard_blocks_ipv6_transition_and_legacy_ranges() {
        let advertised: Vec<Ipv4Cidr> = Vec::new();
        let blocked = [
            "::1",                 // loopback
            "::",                  // unspecified
            "ff02::1",             // multicast
            "fd00::1",             // ULA fc00::/7
            "fe80::1",             // link-local fe80::/10
            "fec0::1",             // site-local fec0::/10
            "::127.0.0.1",         // IPv4-compatible ::/96
            "::ffff:127.0.0.1",    // IPv4-mapped
            "64:ff9b::7f00:1",     // NAT64 embedding 127.0.0.1
            "2002:7f00:1::",       // 6to4 embedding 127.0.0.1
            "2001:0:4136:e378::1", // Teredo 2001::/32
        ];
        for ip in blocked {
            let parsed: IpAddr = ip.parse().unwrap_or_else(|_| panic!("parse {ip}"));
            assert!(is_exit_ssrf_blocked(parsed, &advertised), "{ip} must be blocked");
        }

        let allowed = ["2606:4700:4700::1111", "2400:3200::1"];
        for ip in allowed {
            let parsed: IpAddr = ip.parse().unwrap();
            assert!(!is_exit_ssrf_blocked(parsed, &advertised), "{ip} must be allowed");
        }
    }

    #[test]
    fn transient_accept_errors_are_classified() {
        use std::io::{Error, ErrorKind};
        for kind in [
            ErrorKind::ConnectionAborted,
            ErrorKind::ConnectionReset,
            ErrorKind::Interrupted,
            ErrorKind::WouldBlock,
            ErrorKind::TimedOut,
        ] {
            assert!(
                is_transient_accept_error(&Error::from(kind)),
                "{kind:?} must be transient"
            );
        }
        for kind in [ErrorKind::InvalidInput, ErrorKind::PermissionDenied] {
            assert!(
                !is_transient_accept_error(&Error::from(kind)),
                "{kind:?} must be fatal"
            );
        }
        #[cfg(unix)]
        {
            for code in [libc::EMFILE, libc::ENFILE, libc::ENOBUFS, libc::ENOMEM, libc::ECONNABORTED] {
                assert!(
                    is_transient_accept_error(&Error::from_raw_os_error(code)),
                    "errno {code} must be transient"
                );
            }
            for code in [libc::EBADF, libc::EINVAL] {
                assert!(
                    !is_transient_accept_error(&Error::from_raw_os_error(code)),
                    "errno {code} must be fatal"
                );
            }
        }
    }

    #[test]
    fn exit_stream_slot_rejects_when_limiter_is_full() {
        let limiter = Arc::new(Semaphore::new(1));
        let first = try_acquire_stream_slot(&limiter).expect("first slot must be granted");
        let err = try_acquire_stream_slot(&limiter).expect_err("second slot must be rejected");
        assert!(err.contains("上限"), "unexpected rejection message: {err}");
        drop(first);
        assert!(try_acquire_stream_slot(&limiter).is_ok());
        assert_eq!(MAX_CONCURRENT_EXIT_STREAMS, 512);
        assert!(exit_stream_limiter().available_permits() <= MAX_CONCURRENT_EXIT_STREAMS);
    }

    #[tokio::test]
    async fn exit_header_read_is_bounded_by_a_deadline() {
        let pending_header = std::future::pending::<Result<ForwardConnectRequest, String>>();
        let err = with_header_deadline(pending_header, Duration::from_millis(50))
            .await
            .expect_err("a header that never arrives must time out");
        assert!(err.contains("超时"), "unexpected error: {err}");

        let ok = with_header_deadline(
            std::future::ready(Ok::<_, String>(ForwardConnectRequest {
                host: "example.com".to_owned(),
                port: 443,
                purpose: ForwardPurpose::Exit,
            })),
            Duration::from_secs(1),
        )
        .await
        .expect("an immediately ready header must pass");
        assert_eq!(ok.host, "example.com");
    }

    #[test]
    fn bridge_idle_clock_expires_budget_without_traffic() {
        let clock = Mutex::new(Instant::now() - Duration::from_secs(5));
        assert!(idle_budget(&clock, Duration::from_secs(1)).is_zero());
        touch_activity(&clock);
        let budget = idle_budget(&clock, BRIDGE_IDLE_TIMEOUT);
        assert!(
            budget <= BRIDGE_IDLE_TIMEOUT
                && budget > BRIDGE_IDLE_TIMEOUT - Duration::from_secs(1),
            "unexpected fresh budget: {budget:?}"
        );
    }

    #[tokio::test]
    async fn await_idle_is_extended_by_traffic_in_the_opposite_direction() {
        // Regression: a one-shot `timeout(budget, ..)` armed its deadline once, so a download
        // whose client side stayed silent was torn down after the idle window even though
        // the other leg was busy the whole time. The wait must be re-armed from the shared
        // activity clock instead.
        let clock: ActivityClock = Arc::new(Mutex::new(Instant::now()));
        let clock_bg = Arc::clone(&clock);
        let pump = tokio::spawn(async move {
            for _ in 0..10 {
                tokio::time::sleep(Duration::from_millis(30)).await;
                touch_activity(&clock_bg);
            }
        });

        let started = Instant::now();
        let res = await_idle(
            &clock,
            Duration::from_millis(100),
            std::future::pending::<()>(),
        )
        .await;
        let elapsed = started.elapsed();
        pump.abort();

        assert!(res.is_err(), "a pending future must eventually time out");
        assert!(
            elapsed >= Duration::from_millis(300),
            "the wait must survive while the opposite leg keeps moving traffic, got {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn await_idle_returns_as_soon_as_the_future_completes() {
        let clock: ActivityClock = Arc::new(Mutex::new(Instant::now()));
        let res = await_idle(&clock, BRIDGE_IDLE_TIMEOUT, async { 7u32 }).await;
        assert_eq!(res, Ok(7));
    }

    #[tokio::test]
    async fn exit_dial_happy_eyeballs_skips_blackholed_address() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let blackhole = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), port);
        let good = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);

        // Deterministic blackhole: the first address never answers, the second connects normally.
        let connect = move |addr: SocketAddr| async move {
            if addr == blackhole {
                std::future::pending::<()>().await;
            }
            TcpStream::connect(addr).await
        };

        let started = Instant::now();
        let (stream, addr) = dial_addrs_with(&[blackhole, good], Duration::from_secs(4), connect)
            .await
            .expect("fallback address must connect");
        let elapsed = started.elapsed();
        assert_eq!(addr, good);
        // Sequential dialing would have burned the full 5 s attempt timeout on the blackhole.
        assert!(
            elapsed < Duration::from_secs(2),
            "fallback took too long: {elapsed:?}"
        );
        drop(stream);

        // The production wrapper (real connects) still works for a reachable address.
        let (stream, addr) = dial_addrs_happy_eyeballs(&[good], Duration::from_secs(4))
            .await
            .expect("reachable address must connect");
        assert_eq!(addr, good);
        drop(stream);
        drop(listener);
    }

    #[tokio::test]
    async fn exit_dial_budget_bounds_total_time() {
        let blackholed = [
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 80),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 2)), 80),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1)), 80),
        ];
        // Every address blackholes: only the total budget can end the race.
        let connect = |_addr: SocketAddr| async move {
            std::future::pending::<std::io::Result<TcpStream>>().await
        };

        let started = Instant::now();
        let res = dial_addrs_with(&blackholed, Duration::from_millis(600), connect).await;
        let elapsed = started.elapsed();
        assert!(res.is_err(), "blackholed addresses must not connect");
        assert!(
            elapsed < Duration::from_millis(1500),
            "dial budget not enforced: {elapsed:?}"
        );
        assert_eq!(EXIT_DIAL_BUDGET, Duration::from_secs(8));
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
