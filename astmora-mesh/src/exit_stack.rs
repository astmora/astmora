//! Unified L3 TUN packet demuxer + `smoltcp` TCP smart-exit stack + anti-pollution Split DNS.
//!
//! Works identically for BOTH:
//! - Non-Root Android `VpnService` (`tun0` raw fd via `start_exit_stack_with_raw_fd`)
//! - Root Linux / Android chroot native TUN (`astmora0` via `start_exit_stack_with_tun` + Netlink policy routing)
//!
//! Packet dispatch on the adopted TUN device:
//! - `10.123.45.0/24` -> forwarded transparently to `MeshTunRouter` (`ALPN_TUN`) via `memory_tun_pair`
//! - UDP port 53     -> Split DNS: `.astmora` local lookup, China domains direct (`223.5.5.5:53`),
//!                      global/blocked domains DNS-over-TCP (`1.1.1.1:53` / `8.8.8.8:53`) via Exit Node
//!                      with TTL cache and `IP -> domain` snooping table
//! - UDP port 443    -> instant ICMP Port Unreachable so browsers fall back to TCP HTTPS/HTTP2 immediately
//! - TCP (non-Mesh)  -> `smoltcp` userspace TCP stack (`any_ip = true`) bridged per-flow to:
//!                      1) remote advertised LAN subnet jump peer (`ForwardPurpose::Jump`)
//!                      2) direct `TcpStream` (LAN / China GeoIP / user bypass rules)
//!                      3) active Mesh Exit Node (`ForwardPurpose::Exit`, e.g. `server-184`)

use std::{
    collections::{HashMap, VecDeque},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, RwLock as StdRwLock,
    },
    time::{Duration, Instant},
};

pub use crate::bypass::is_domestic_cn_domain;
#[cfg(test)]
use crate::dns::{
    accept_domestic_dns_response, build_dns_a_response, build_dns_nxdomain,
    dns_response_cache_ttl, extract_dns_a_records, is_valid_dns_response_for_query,
    parse_dns_question, DNS_CACHE_TTL, DNS_NXDOMAIN_CACHE_TTL,
};
use crate::{
    await_forward_response,
    dns::{build_dns_servfail, cap_dns_udp_response, MeshDnsResolver},
    is_force_exit_domain, memory_tun_pair, open_forward_stream_pipelined_with_conn,
    proto::is_astmora_mesh_ip, EndpointId, ExitProxyRouter, ForwardPurpose, MeshNode,
    MeshTunHandle, MeshTunRouter, TrafficCounters, TunDevice, TunError, TunStatusSnapshot,
    ASTMORA_MESH_TUN_MTU,
};
#[cfg(test)]
use crate::ExitBypassPolicy;
#[cfg(unix)]
use crate::FdTunDevice;
use smoltcp::{
    iface::{Config as IfaceConfig, Interface, SocketHandle, SocketSet},
    phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken},
    socket::tcp::{Socket as TcpSocket, SocketBuffer as TcpSocketBuffer, State as TcpState},
    time::Instant as SmolInstant,
    wire::{HardwareAddress, IpAddress, IpCidr, IpEndpoint, Ipv4Address},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
    sync::{mpsc, watch, Notify},
};
use tracing::{debug, info, warn};

const MAX_TUN_PACKET_BYTES: usize = 4096;
#[cfg(target_os = "android")]
const TCP_SOCK_RX_BUF_SIZE: usize = 64 * 1024;
#[cfg(target_os = "android")]
const TCP_SOCK_TX_BUF_SIZE: usize = 64 * 1024;
#[cfg(not(target_os = "android"))]
const TCP_SOCK_RX_BUF_SIZE: usize = 131072;
#[cfg(not(target_os = "android"))]
const TCP_SOCK_TX_BUF_SIZE: usize = 262144;
const TCP_FLOW_IDLE_TIMEOUT: Duration = Duration::from_secs(180);
const TCP_FLOW_FIN_WAIT2_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CONCURRENT_TCP_FLOWS: usize = 192;
/// A flow is only evicted to make room for a new one once it has outlived its own idle timeout.
///
/// The floor is deliberately the flow's natural lifetime and not something shorter: an SSH
/// session with no keystrokes, a long-poll or a keep-alive connection is "idle" long before it
/// is dead, and resetting it would break a session the user is still using. Flows past this
/// point are reaped by the idle sweeper anyway, so the eviction is only a backstop for the
/// moment between the table filling up and the next sweep.
const TCP_FLOW_EVICT_MIN_IDLE: Duration = TCP_FLOW_IDLE_TIMEOUT;

/// Virtual non-routable DNS server IP (RFC 2544 benchmarking block, adjacent to `smoltcp` virtual
/// gateway `198.18.0.1`) configured on Android `VpnService.Builder.addDnsServer(...)`.
///
/// Using a private virtual IP instead of `1.1.1.1`/`8.8.8.8` prevents Android 9+ default
/// Opportunistic Private DNS (DoT TCP/853) and Android 13+ hardcoded DoH (`kDohProviders`) from
/// silently bypassing `exit_stack`'s Split-DNS resolver.
pub const VIRTUAL_VPN_DNS_IP: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 2);

const MAX_CONCURRENT_UDP_NAT_FLOWS: usize = 128;
const UDP_NAT_IDLE_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Clone, Default)]
pub struct ExitStackOptions {
    /// Optional Linux `SO_MARK` applied to direct bypass TCP/UDP/CN-DNS sockets so Root policy
    /// routing rules (`fwmark != mark`) never loop `astmora-server`'s own direct traffic back into
    /// the TUN interface.
    pub bypass_socket_mark: Option<u32>,
    /// Optional live traffic counters incremented by Exit/Jump TCP flows through the L3 stack.
    pub traffic_counters: Option<Arc<TrafficCounters>>,
    /// Optional shared unified [`MeshDnsResolver`] (reused with the standalone local DNS server so
    /// caches, singleflight, `*.astmora` records, and IP->domain snooping stay in one place).
    /// When `None`, `exit_stack` constructs a dedicated resolver internally.
    pub dns_resolver: Option<Arc<MeshDnsResolver>>,
}

pub struct ExitStackHandle {
    mesh_tun: Arc<MeshTunHandle>,
    dns: Arc<MeshDnsResolver>,
    stop_tx: watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl ExitStackHandle {
    pub fn status(&self) -> TunStatusSnapshot {
        self.mesh_tun.status()
    }

    pub fn tun_handle(&self) -> &Arc<MeshTunHandle> {
        &self.mesh_tun
    }

    /// Clears cached DNS replies and snooped IP->domain mappings (call when bypass/exit rules change).
    pub fn clear_dns_cache(&self) {
        self.dns.clear_cache();
    }

    pub async fn update_peers(&self, entries: &[(EndpointId, Ipv4Addr)]) {
        self.dns.update_peers(entries);
        self.mesh_tun.update_peers(entries).await;
    }

    pub async fn set_hubnet_policy(&self, enabled: bool, allow_inbound: bool) {
        self.mesh_tun.set_hubnet_policy(enabled, allow_inbound).await;
    }

    pub async fn shutdown(mut self) {
        let _ = self.stop_tx.send(true);
        self.mesh_tun.shutdown().await;
        for task in self.tasks.drain(..) {
            task.abort();
            let _ = task.await;
        }
    }
}

#[derive(Clone)]
struct StackShared {
    node: Arc<MeshNode>,
    exit_router: Arc<StdRwLock<ExitProxyRouter>>,
    dns: Arc<MeshDnsResolver>,
    bypass_socket_mark: Option<u32>,
    traffic_counters: Option<Arc<TrafficCounters>>,
}

#[cfg(target_os = "linux")]
fn apply_linux_so_mark(fd: std::os::fd::RawFd, mark: Option<u32>) {
    let effective = mark.unwrap_or(crate::tun::LINUX_EXIT_BYPASS_SOCKET_MARK);
    let val: libc::c_uint = effective;
    unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_MARK,
            (&val as *const libc::c_uint).cast::<libc::c_void>(),
            std::mem::size_of::<libc::c_uint>() as libc::socklen_t,
        );
    }
}

#[cfg(unix)]
fn enable_tcp_keepalive(stream: &TcpStream) {
    use std::os::fd::AsRawFd;
    let enable: libc::c_int = 1;
    unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_KEEPALIVE,
            (&enable as *const libc::c_int).cast::<libc::c_void>(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
    #[cfg(target_os = "linux")]
    unsafe {
        let idle: libc::c_int = 60;
        let intvl: libc::c_int = 15;
        let cnt: libc::c_int = 4;
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_KEEPIDLE,
            (&idle as *const libc::c_int).cast::<libc::c_void>(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_KEEPINTVL,
            (&intvl as *const libc::c_int).cast::<libc::c_void>(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_KEEPCNT,
            (&cnt as *const libc::c_int).cast::<libc::c_void>(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
}

#[cfg(not(unix))]
fn enable_tcp_keepalive(_stream: &TcpStream) {}

async fn wait_watch_true(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|v| *v).await;
}

type IdleClock = Arc<std::sync::Mutex<Instant>>;

fn touch_idle_clock(clock: &std::sync::Mutex<Instant>) {
    if let Ok(mut g) = clock.lock() {
        *g = Instant::now();
    }
}

fn remaining_idle_budget(clock: &std::sync::Mutex<Instant>, idle_timeout: Duration) -> Duration {
    let last = clock.lock().unwrap_or_else(|e| e.into_inner());
    idle_timeout.saturating_sub(Instant::now().saturating_duration_since(*last))
}

async fn await_idle<F, T>(
    clock: &std::sync::Mutex<Instant>,
    idle_timeout: Duration,
    fut: F,
) -> Result<T, ()>
where
    F: std::future::Future<Output = T>,
{
    tokio::pin!(fut);
    loop {
        let budget = remaining_idle_budget(clock, idle_timeout);
        if budget.is_zero() {
            return Err(());
        }
        let deadline = tokio::time::Instant::now() + budget;
        tokio::select! {
            biased;
            res = &mut fut => return Ok(res),
            _ = tokio::time::sleep_until(deadline) => {}
        }
    }
}

async fn connect_direct_tcp(
    target: SocketAddr,
    bypass_mark: Option<u32>,
) -> std::io::Result<TcpStream> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let sock = match target {
            SocketAddr::V4(_) => tokio::net::TcpSocket::new_v4()?,
            SocketAddr::V6(_) => tokio::net::TcpSocket::new_v6()?,
        };
        apply_linux_so_mark(sock.as_raw_fd(), bypass_mark);
        return sock.connect(target).await;
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = bypass_mark;
        TcpStream::connect(target).await
    }
}

async fn bind_direct_udp(bypass_mark: Option<u32>) -> std::io::Result<UdpSocket> {
    let sock = UdpSocket::bind("0.0.0.0:0").await?;
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        apply_linux_so_mark(sock.as_raw_fd(), bypass_mark);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = bypass_mark;
    Ok(sock)
}

/// Adopts an Android `VpnService` raw TUN fd and runs BOTH:
/// 1) `MeshTunRouter` for `10.123.45.0/24` encrypted peer-to-peer L3 traffic
/// 2) `smoltcp` L3 TCP smart-exit stack + anti-pollution Split DNS for general internet traffic
#[cfg(unix)]
pub unsafe fn start_exit_stack_with_raw_fd(
    node: Arc<MeshNode>,
    exit_router: Arc<StdRwLock<ExitProxyRouter>>,
    self_ip: Ipv4Addr,
    raw_fd: std::os::fd::RawFd,
    interface_name: String,
    mtu: u16,
    initial_peers: &[(EndpointId, Ipv4Addr)],
    options: ExitStackOptions,
) -> Result<ExitStackHandle, TunError> {
    use std::os::fd::FromRawFd;

    if raw_fd < 0 {
        return Err(TunError::Other(format!("invalid raw TUN fd: {raw_fd}")));
    }
    let safe_mtu = if mtu >= 576 { mtu } else { ASTMORA_MESH_TUN_MTU };
    let owned = std::os::fd::OwnedFd::from_raw_fd(raw_fd);
    let real_tun = Arc::new(FdTunDevice::from_owned_fd(owned, safe_mtu)?);
    start_exit_stack_with_tun(
        node,
        exit_router,
        real_tun,
        self_ip,
        interface_name,
        safe_mtu,
        initial_peers,
        options,
    )
}

/// Starts the unified L3 Mesh + `smoltcp` smart-exit + anti-pollution Split DNS stack on top of
/// any `TunDevice` (Android `VpnService` raw fd or native Root OS TUN `astmora0`).
pub fn start_exit_stack_with_tun(
    node: Arc<MeshNode>,
    exit_router: Arc<StdRwLock<ExitProxyRouter>>,
    real_tun: Arc<dyn TunDevice>,
    self_ip: Ipv4Addr,
    interface_name: String,
    mtu: u16,
    initial_peers: &[(EndpointId, Ipv4Addr)],
    options: ExitStackOptions,
) -> Result<ExitStackHandle, TunError> {
    let safe_mtu = if mtu >= 576 { mtu } else { ASTMORA_MESH_TUN_MTU };

    let (mesh_side_tun, demux_mesh_side) = memory_tun_pair(safe_mtu);
    let mesh_tun = MeshTunRouter::start(
        Arc::clone(&node),
        Arc::new(mesh_side_tun),
        self_ip,
        interface_name.clone(),
    );
    let demux_mesh_side = Arc::new(demux_mesh_side);

    let bypass_mark = options.bypass_socket_mark;
    let dns = match options.dns_resolver {
        Some(existing) => {
            existing.set_node(Some(Arc::clone(&node)));
            if !initial_peers.is_empty() {
                existing.update_peers(initial_peers);
            }
            existing
        }
        None => {
            let r = Arc::new(MeshDnsResolver::new(Arc::clone(&exit_router), bypass_mark));
            r.set_node(Some(Arc::clone(&node)));
            r.update_peers(initial_peers);
            r
        }
    };
    let shared = StackShared {
        node,
        exit_router,
        dns: Arc::clone(&dns),
        bypass_socket_mark: bypass_mark,
        traffic_counters: options.traffic_counters,
    };

    let (stop_tx, stop_rx) = watch::channel(false);
    let (tun_write_tx, mut tun_write_rx) = mpsc::channel::<Vec<u8>>(4096);
    let (tcp_in_tx, tcp_in_rx) = mpsc::channel::<Vec<u8>>(4096);
    let (udp_nat_tx, udp_nat_rx) = mpsc::channel::<DirectUdpPacket>(512);

    // Task 1: Serialized writer to the real Android `tun0` fd.
    let tun_for_write = Arc::clone(&real_tun);
    let mut stop_w = stop_rx.clone();
    let write_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = stop_w.changed() => {
                    if changed.is_err() || *stop_w.borrow() { break; }
                }
                maybe_pkt = tun_write_rx.recv() => {
                    let Some(pkt) = maybe_pkt else { break; };
                    if let Err(err) = tun_for_write.write_packet(&pkt).await {
                        debug!(error = %err, "real tun0 write_packet error");
                        if matches!(err, TunError::Closed) {
                            break;
                        }
                    }
                }
            }
        }
    });

    // Task 2: Pump outbound packets from `MeshTunRouter` (`10.123.45.0/24`) into `tun0`.
    let mesh_rx = Arc::clone(&demux_mesh_side);
    let tun_tx_mesh = tun_write_tx.clone();
    let mut stop_m = stop_rx.clone();
    let mesh_pump_task = tokio::spawn(async move {
        let mut buf = vec![0u8; (safe_mtu as usize + 64).max(MAX_TUN_PACKET_BYTES)];
        loop {
            tokio::select! {
                changed = stop_m.changed() => {
                    if changed.is_err() || *stop_m.borrow() { break; }
                }
                res = mesh_rx.read_packet(&mut buf) => {
                    match res {
                        Ok(n) if n > 0 => {
                            let _ = tun_tx_mesh.try_send(buf[..n].to_vec());
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
            }
        }
    });

    // Task 3: `smoltcp` userspace TCP stack for non-Mesh IPv4 TCP traffic.
    let shared_tcp = shared.clone();
    let tun_tx_tcp = tun_write_tx.clone();
    let stop_tcp = stop_rx.clone();
    let tcp_task = tokio::spawn(async move {
        run_smoltcp_reactor(shared_tcp, safe_mtu, tcp_in_rx, tun_tx_tcp, stop_tcp).await;
    });

    // Task 3b: Direct UDP NAT relay for bypassed (LAN / China GeoIP) UDP flows (WeChat/games/CN QUIC).
    let tun_tx_udp = tun_write_tx.clone();
    let stop_udp = stop_rx.clone();
    let udp_nat_task = tokio::spawn(async move {
        run_direct_udp_nat(udp_nat_rx, tun_tx_udp, safe_mtu, bypass_mark, stop_udp).await;
    });

    // Task 4: Main reader & demuxer from real Android `tun0` fd.
    let tun_for_read = Arc::clone(&real_tun);
    let mesh_tx = Arc::clone(&demux_mesh_side);
    let shared_rx = shared;
    let tun_tx_rx = tun_write_tx;
    let mut stop_r = stop_rx;
    let stop_dns_template = stop_r.clone();
    let read_task = tokio::spawn(async move {
        let mut buf = vec![0u8; (safe_mtu as usize + 64).max(MAX_TUN_PACKET_BYTES)];
        loop {
            tokio::select! {
                changed = stop_r.changed() => {
                    if changed.is_err() || *stop_r.borrow() { break; }
                }
                res = tun_for_read.read_packet(&mut buf) => {
                    let n = match res {
                        Ok(n) if n >= 20 => n,
                        Ok(_) => continue,
                        Err(err) => {
                            warn!(error = %err, "real tun0 read loop ended");
                            break;
                        }
                    };
                    let pkt = &buf[..n];
                    let version = pkt[0] >> 4;
                    if version == 6 {
                        if n < 40 {
                            continue;
                        }
                        let payload_len = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
                        let v6_end = (40 + payload_len).min(n);
                        let pkt = &pkt[..v6_end];
                        let mut src_bytes = [0u8; 16];
                        let mut dst_bytes = [0u8; 16];
                        src_bytes.copy_from_slice(&pkt[8..24]);
                        dst_bytes.copy_from_slice(&pkt[24..40]);
                        let src_ip6 = Ipv6Addr::from(src_bytes);
                        let dst_ip6 = Ipv6Addr::from(dst_bytes);
                        let next_hdr = pkt[6];
                        // Intercept IPv6 UDP/53 DNS queries (e.g. cellular 5G/4G IPv6-only DNS in
                        // Root transparent mode) through our anti-pollution Split-DNS resolver.
                        if next_hdr == 17 && pkt.len() >= 48 {
                            let src_port = u16::from_be_bytes([pkt[40], pkt[41]]);
                            let dst_port = u16::from_be_bytes([pkt[42], pkt[43]]);
                            let udp_len = u16::from_be_bytes([pkt[44], pkt[45]]) as usize;
                            if udp_len < 8 || 40 + udp_len > pkt.len() {
                                continue;
                            }
                            if dst_port == 53 {
                                let udp_payload = &pkt[48..40 + udp_len];
                                match shared_rx.dns.try_acquire_permit() {
                                    Some(permit) => {
                                        let dns_payload = udp_payload.to_vec();
                                        let shared_c = shared_rx.clone();
                                        let tx_c = tun_tx_rx.clone();
                                        let mut stop_dns = stop_dns_template.clone();
                                        tokio::spawn(async move {
                                            let _permit = permit;
                                            let reply_opt = tokio::select! {
                                                _ = wait_watch_true(&mut stop_dns) => return,
                                                res = shared_c.dns.handle_query(&dns_payload) => res,
                                            };
                                            if let Some(reply_dns) = reply_opt {
                                                let capped = cap_dns_udp_response(
                                                    &dns_payload,
                                                    reply_dns,
                                                    safe_mtu,
                                                    true,
                                                );
                                                let reply_pkt = build_ipv6_udp_packet(
                                                    dst_ip6,
                                                    dst_port,
                                                    src_ip6,
                                                    src_port,
                                                    &capped,
                                                );
                                                let _ = tx_c.try_send(reply_pkt);
                                            }
                                        });
                                    }
                                    None => {
                                        let servfail = build_dns_servfail(udp_payload);
                                        if !servfail.is_empty() {
                                            let _ = tun_tx_rx.try_send(build_ipv6_udp_packet(
                                                dst_ip6,
                                                dst_port,
                                                src_ip6,
                                                src_port,
                                                &servfail,
                                            ));
                                        }
                                    }
                                }
                                continue;
                            }
                        }
                        // Everything else: IPv6 is not carried through the exit, so fail fast with
                        // ICMPv6 Destination Unreachable (port) instead of silently dropping. A
                        // silent drop makes apps hang on a blocked IPv6 path; an immediate
                        // `ECONNREFUSED` makes them fall back to IPv4 through the exit at once.
                        // Never answer ICMPv6 itself (NDP / error loops) or multicast.
                        if next_hdr != 58 && should_fast_fail_ipv6(dst_ip6) {
                            let reply =
                                build_ipv6_icmp_port_unreachable(dst_ip6, src_ip6, pkt, safe_mtu as usize);
                            let _ = tun_tx_rx.try_send(reply);
                        }
                        continue;
                    }
                    // IPv4 handling
                    if version != 4 {
                        continue;
                    }
                    let ihl = ((pkt[0] & 0x0f) as usize) * 4;
                    if ihl < 20 || n < ihl {
                        continue;
                    }
                    let total_len = u16::from_be_bytes([pkt[2], pkt[3]]) as usize;
                    if total_len < ihl || total_len > n {
                        continue;
                    }
                    let pkt = &pkt[..total_len];
                    let proto = pkt[9];
                    let src_ip = Ipv4Addr::new(pkt[12], pkt[13], pkt[14], pkt[15]);
                    let dst_ip = Ipv4Addr::new(pkt[16], pkt[17], pkt[18], pkt[19]);

                    // 1. Astmora Mesh virtual subnet (`10.123.45.0/24`) -> MeshTunRouter
                    if is_astmora_mesh_ip(dst_ip) {
                        let _ = mesh_tx.write_packet(pkt).await;
                        continue;
                    }

                    // Drop non-first IPv4 fragments: L4 headers (TCP/UDP ports) only exist in the
                    // first fragment (`frag_offset == 0`).
                    let frag_offset = u16::from_be_bytes([pkt[6], pkt[7]]) & 0x1fff;
                    if frag_offset != 0 {
                        continue;
                    }

                    // 2. TCP -> smoltcp userspace exit/bypass stack
                    if proto == 6 {
                        let _ = tcp_in_tx.try_send(pkt.to_vec());
                        continue;
                    }

                    // 3. UDP -> DNS (53), Direct NAT for LAN/China bypass, or fast QUIC (443) fallback for exit
                    if proto == 17 && pkt.len() >= ihl + 8 {
                        let src_port = u16::from_be_bytes([pkt[ihl], pkt[ihl + 1]]);
                        let dst_port = u16::from_be_bytes([pkt[ihl + 2], pkt[ihl + 3]]);
                        let udp_len = u16::from_be_bytes([pkt[ihl + 4], pkt[ihl + 5]]) as usize;
                        if udp_len < 8 || ihl + udp_len > pkt.len() {
                            continue;
                        }
                        let udp_payload = &pkt[ihl + 8..ihl + udp_len];
                        if dst_port == 53 {
                            match shared_rx.dns.try_acquire_permit() {
                                Some(permit) => {
                                    let dns_payload = udp_payload.to_vec();
                                    let shared_c = shared_rx.clone();
                                    let tx_c = tun_tx_rx.clone();
                                    let mut stop_dns = stop_dns_template.clone();
                                    tokio::spawn(async move {
                                        let _permit = permit;
                                        let reply_opt = tokio::select! {
                                            _ = wait_watch_true(&mut stop_dns) => return,
                                            res = shared_c.dns.handle_query(&dns_payload) => res,
                                        };
                                        if let Some(reply_dns) = reply_opt {
                                            let capped = cap_dns_udp_response(
                                                &dns_payload,
                                                reply_dns,
                                                safe_mtu,
                                                false,
                                            );
                                            let reply_pkt = build_ipv4_udp_packet(
                                                dst_ip,
                                                dst_port,
                                                src_ip,
                                                src_port,
                                                &capped,
                                            );
                                            let _ = tx_c.try_send(reply_pkt);
                                        }
                                    });
                                }
                                None => {
                                    let servfail = build_dns_servfail(udp_payload);
                                    if !servfail.is_empty() {
                                        let _ = tun_tx_rx.try_send(build_ipv4_udp_packet(
                                            dst_ip,
                                            dst_port,
                                            src_ip,
                                            src_port,
                                            &servfail,
                                        ));
                                    }
                                }
                            }
                        } else if is_remote_advertised_subnet(&shared_rx, dst_ip) {
                            // Remote advertised LAN subnets are reachable only through the
                            // advertising peer, and the forward protocol carries TCP only. Fail fast
                            // with ICMP Port Unreachable so apps fall back to TCP (routed via Jump)
                            // instead of being sent to the local gateway as "LAN bypass".
                            let icmp_pkt = build_icmp_port_unreachable(dst_ip, src_ip, pkt);
                            let _ = tun_tx_rx.try_send(icmp_pkt);
                        } else if should_bypass_udp(&shared_rx, dst_ip) {
                            let payload = udp_payload.to_vec();
                            let _ = udp_nat_tx.try_send(DirectUdpPacket {
                                src_ip,
                                src_port,
                                dst_ip,
                                dst_port,
                                payload,
                            });
                        } else if dst_port == 443 {
                            // Emit ICMP Port Unreachable for overseas/exit UDP 443 so Chrome/YouTube
                            // fall back from HTTP/3 QUIC to TCP HTTPS via Exit Node immediately.
                            let icmp_pkt = build_icmp_port_unreachable(dst_ip, src_ip, pkt);
                            let _ = tun_tx_rx.try_send(icmp_pkt);
                        }
                    }
                }
            }
        }
    });

    info!(
        interface = %interface_name,
        mesh_ip = %self_ip,
        mtu = safe_mtu,
        bypass_mark = ?bypass_mark,
        "started unified L3 Mesh + smoltcp smart-exit stack"
    );

    let mesh_tun = Arc::new(mesh_tun);
    dns.set_tun_handle(Some(Arc::downgrade(&mesh_tun)));

    Ok(ExitStackHandle {
        mesh_tun,
        dns,
        stop_tx,
        tasks: vec![write_task, mesh_pump_task, tcp_task, udp_nat_task, read_task],
    })
}

struct DirectUdpPacket {
    src_ip: Ipv4Addr,
    src_port: u16,
    dst_ip: Ipv4Addr,
    dst_port: u16,
    payload: Vec<u8>,
}

fn should_bypass_udp(shared: &StackShared, dst_ip: Ipv4Addr) -> bool {
    // Multicast / broadcast / unspecified are link-local by definition: they can never be
    // routed through an Exit Node, and dropping them would break local discovery (mDNS,
    // SMB, printer discovery) inside the transparent-exit takeover.
    if dst_ip.is_multicast() || dst_ip.is_broadcast() || dst_ip.is_unspecified() {
        return true;
    }
    let router = shared
        .exit_router
        .read()
        .unwrap_or_else(|e| e.into_inner());
    // No usable exit must not fail-open foreign UDP onto the physical NIC.
    // Domestic / LAN bypass still goes direct; everything else is dropped
    // (UDP/443 additionally gets ICMP port-unreachable so browsers fall back to TCP).
    router.bypass.should_bypass_ipv4(dst_ip)
}

/// True when `dst_ip` belongs to a LAN subnet advertised by a remote mesh peer (SD-WAN / Jump).
fn is_remote_advertised_subnet(shared: &StackShared, dst_ip: Ipv4Addr) -> bool {
    let router = shared
        .exit_router
        .read()
        .unwrap_or_else(|e| e.into_inner());
    if router.local_bypass_beats_remote_subnet(dst_ip) {
        return false;
    }
    router
        .subnet_routes
        .iter()
        .any(|(cidr, _)| cidr.contains(dst_ip))
}

async fn run_direct_udp_nat(
    mut rx: mpsc::Receiver<DirectUdpPacket>,
    tun_write_tx: mpsc::Sender<Vec<u8>>,
    mtu: u16,
    bypass_mark: Option<u32>,
    mut stop_rx: watch::Receiver<bool>,
) {
    type NatKey = (Ipv4Addr, u16, Ipv4Addr, u16);
    struct NatEntry {
        sock: Arc<UdpSocket>,
        connected: bool,
        last_active_ms: Arc<AtomicU64>,
        rx_task: tokio::task::JoinHandle<()>,
    }

    let nat_epoch = Instant::now();
    let idle_limit_ms = UDP_NAT_IDLE_TIMEOUT.as_millis() as u64;
    let max_udp_payload = (mtu as usize).saturating_sub(28);
    let mut table: HashMap<NatKey, NatEntry> = HashMap::new();
    let mut gc = tokio::time::interval(Duration::from_secs(15));
    gc.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() { break; }
            }
            _ = gc.tick() => {
                let now_ms = nat_epoch.elapsed().as_millis() as u64;
                table.retain(|_, entry| {
                    let last = entry.last_active_ms.load(Ordering::Relaxed);
                    let keep = !entry.rx_task.is_finished()
                        && now_ms.saturating_sub(last) <= idle_limit_ms;
                    if !keep {
                        entry.rx_task.abort();
                    }
                    keep
                });
            }
            maybe_pkt = rx.recv() => {
                let Some(pkt) = maybe_pkt else { break; };
                if pkt.dst_ip.is_unspecified() || pkt.dst_ip.octets()[0] == 0 {
                    continue;
                }
                let key = (pkt.src_ip, pkt.src_port, pkt.dst_ip, pkt.dst_port);
                let target = SocketAddr::new(IpAddr::V4(pkt.dst_ip), pkt.dst_port);
                if let Some(entry) = table.get(&key) {
                    if !entry.rx_task.is_finished() {
                        entry
                            .last_active_ms
                            .store(nat_epoch.elapsed().as_millis() as u64, Ordering::Relaxed);
                        if entry.connected {
                            let _ = entry.sock.try_send(&pkt.payload);
                        } else {
                            let _ = entry.sock.try_send_to(&pkt.payload, target);
                        }
                        continue;
                    }
                    if let Some(stale) = table.remove(&key) {
                        stale.rx_task.abort();
                    }
                }
                if table.len() >= MAX_CONCURRENT_UDP_NAT_FLOWS {
                    let dead_key = table
                        .iter()
                        .find(|(_, v)| v.rx_task.is_finished())
                        .map(|(k, _)| *k);
                    let victim = dead_key.or_else(|| {
                        table
                            .iter()
                            .min_by_key(|(_, v)| v.last_active_ms.load(Ordering::Relaxed))
                            .map(|(k, _)| *k)
                    });
                    if let Some(oldest) = victim {
                        if let Some(evicted) = table.remove(&oldest) {
                            evicted.rx_task.abort();
                        }
                    }
                }
                let Ok(sock) = bind_direct_udp(bypass_mark).await else { continue; };
                let is_broadcast = pkt.dst_ip.is_broadcast() || pkt.dst_ip.octets()[3] == 255;
                let is_multicast = pkt.dst_ip.is_multicast();
                let use_unconnected = is_broadcast || is_multicast;
                if use_unconnected {
                    if is_broadcast {
                        let _ = sock.set_broadcast(true);
                    }
                } else if sock.connect(target).await.is_err() {
                    continue;
                }
                let sock = Arc::new(sock);
                if use_unconnected {
                    let _ = sock.send_to(&pkt.payload, target).await;
                } else {
                    let _ = sock.send(&pkt.payload).await;
                }

                let last_active_ms = Arc::new(AtomicU64::new(nat_epoch.elapsed().as_millis() as u64));
                let last_active_r = Arc::clone(&last_active_ms);
                let sock_r = Arc::clone(&sock);
                let tx_r = tun_write_tx.clone();
                let mut stop_r = stop_rx.clone();
                let (src_ip, src_port, dst_ip, dst_port) = key;
                let rx_buf_len = (mtu as usize).max(2048);
                let rx_task = tokio::spawn(async move {
                    let mut buf = vec![0u8; rx_buf_len];
                    loop {
                        if use_unconnected {
                            tokio::select! {
                                changed = stop_r.changed() => {
                                    if changed.is_err() || *stop_r.borrow() { break; }
                                }
                                res = tokio::time::timeout(UDP_NAT_IDLE_TIMEOUT, sock_r.recv_from(&mut buf)) => {
                                    match res {
                                        Ok(Ok((n, peer))) if n > 0 => {
                                            last_active_r.store(nat_epoch.elapsed().as_millis() as u64, Ordering::Relaxed);
                                            if n > max_udp_payload {
                                                debug!(len = n, mtu, "dropping oversized direct UDP NAT reply");
                                                continue;
                                            }
                                            let SocketAddr::V4(peer_v4) = peer else { continue; };
                                            let reply = build_ipv4_udp_packet(
                                                *peer_v4.ip(),
                                                peer_v4.port(),
                                                src_ip,
                                                src_port,
                                                &buf[..n],
                                            );
                                            let _ = tx_r.try_send(reply);
                                        }
                                        Err(_) => {
                                            let now_ms = nat_epoch.elapsed().as_millis() as u64;
                                            if now_ms.saturating_sub(last_active_r.load(Ordering::Relaxed)) >= idle_limit_ms {
                                                break;
                                            }
                                        }
                                        _ => break,
                                    }
                                }
                            }
                        } else {
                            tokio::select! {
                                changed = stop_r.changed() => {
                                    if changed.is_err() || *stop_r.borrow() { break; }
                                }
                                res = tokio::time::timeout(UDP_NAT_IDLE_TIMEOUT, sock_r.recv(&mut buf)) => {
                                    match res {
                                        Ok(Ok(n)) if n > 0 => {
                                            last_active_r.store(nat_epoch.elapsed().as_millis() as u64, Ordering::Relaxed);
                                            if n > max_udp_payload {
                                                debug!(len = n, mtu, "dropping oversized direct UDP NAT reply");
                                                continue;
                                            }
                                            let reply = build_ipv4_udp_packet(
                                                dst_ip,
                                                dst_port,
                                                src_ip,
                                                src_port,
                                                &buf[..n],
                                            );
                                            let _ = tx_r.try_send(reply);
                                        }
                                        Err(_) => {
                                            let now_ms = nat_epoch.elapsed().as_millis() as u64;
                                            if now_ms.saturating_sub(last_active_r.load(Ordering::Relaxed)) >= idle_limit_ms {
                                                break;
                                            }
                                        }
                                        _ => break,
                                    }
                                }
                            }
                        }
                    }
                });
                table.insert(
                    key,
                    NatEntry {
                        sock,
                        connected: !use_unconnected,
                        last_active_ms,
                        rx_task,
                    },
                );
            }
        }
    }

    for (_, entry) in table {
        entry.rx_task.abort();
    }
}

// ============================================================================
// `smoltcp` Virtual IP Device + Per-Flow TCP Smart-Exit Reactor
// ============================================================================

struct VirtualIpDevice {
    mtu: usize,
    rx_queue: VecDeque<Vec<u8>>,
    tx_sink: mpsc::Sender<Vec<u8>>,
}

struct VirtualRxToken(Vec<u8>);

impl RxToken for VirtualRxToken {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        f(&self.0)
    }
}

struct VirtualTxToken(mpsc::Sender<Vec<u8>>);

impl TxToken for VirtualTxToken {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let mut buf = vec![0u8; len];
        let res = f(&mut buf);
        let _ = self.0.try_send(buf);
        res
    }
}

impl Device for VirtualIpDevice {
    type RxToken<'a> = VirtualRxToken where Self: 'a;
    type TxToken<'a> = VirtualTxToken where Self: 'a;

    fn receive(&mut self, _timestamp: SmolInstant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        let pkt = self.rx_queue.pop_front()?;
        Some((VirtualRxToken(pkt), VirtualTxToken(self.tx_sink.clone())))
    }

    fn transmit(&mut self, _timestamp: SmolInstant) -> Option<Self::TxToken<'_>> {
        Some(VirtualTxToken(self.tx_sink.clone()))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = self.mtu;
        caps
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct TcpFlowKey {
    src_ip: Ipv4Addr,
    src_port: u16,
    dst_ip: Ipv4Addr,
    dst_port: u16,
}

enum UpstreamMsg {
    Data(Vec<u8>),
    Eof,
    Abort,
}

struct TcpFlowEntry {
    handle: SocketHandle,
    to_upstream: Option<mpsc::Sender<Vec<u8>>>,
    rx_paused: Arc<AtomicBool>,
    from_upstream: mpsc::Receiver<UpstreamMsg>,
    pending_tx: VecDeque<u8>,
    upstream_eof: bool,
    upstream_abort: bool,
    last_active: Instant,
}

fn smol_now(epoch: Instant) -> SmolInstant {
    SmolInstant::from_micros(epoch.elapsed().as_micros() as i64)
}

async fn run_smoltcp_reactor(
    shared: StackShared,
    mtu: u16,
    mut tcp_in_rx: mpsc::Receiver<Vec<u8>>,
    tun_write_tx: mpsc::Sender<Vec<u8>>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let epoch = Instant::now();
    let mut device = VirtualIpDevice {
        mtu: mtu as usize,
        rx_queue: VecDeque::with_capacity(256),
        tx_sink: tun_write_tx,
    };

    let cfg = IfaceConfig::new(HardwareAddress::Ip);
    let mut iface = Interface::new(cfg, &mut device, smol_now(epoch));
    iface.set_any_ip(true);
    // Use `0.0.0.0/0` on the virtual `Medium::Ip` interface + default route via `198.18.0.1` so
    // `smoltcp` accepts and routes replies back to ANY local source IP (`100.88.0.x`, `192.168.x.x`,
    // `10.x.x.x`, etc.) without ever colliding with a real host IP!
    iface.update_ip_addrs(|addrs| {
        let _ = addrs.push(IpCidr::new(IpAddress::v4(198, 18, 0, 1), 0));
    });
    let _ = iface
        .routes_mut()
        .add_default_ipv4_route(Ipv4Address::new(198, 18, 0, 1));

    let mut sockets = SocketSet::new(vec![]);
    let mut flows: HashMap<TcpFlowKey, TcpFlowEntry> = HashMap::new();
    let wake = Arc::new(Notify::new());
    let stop_relay_template = stop_rx.clone();

    loop {
        let now = smol_now(epoch);
        // Idle zero-wakeup reactor: when no TCP flows exist and smoltcp has no scheduled timer,
        // wait indefinitely on `tcp_in_rx` / `wake` / `stop_rx` instead of polling every 100ms.
        // While active flows exist, honor 0ms immediate flushes without artificial sleep so bursty
        // video/game traffic never stalls, and clamp non-zero timers to 1..250ms.
        let delay_opt = match iface.poll_delay(now, &sockets) {
            Some(d) => {
                let ms = d.total_millis();
                Some(Duration::from_millis(if ms == 0 { 0 } else { ms.clamp(1, 250) }))
            }
            None if !flows.is_empty() => Some(Duration::from_millis(250)),
            None => None,
        };

        tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() { break; }
            }
            maybe_pkt = tcp_in_rx.recv() => {
                let Some(first_pkt) = maybe_pkt else { break; };
                ingest_tcp_packet(
                    &shared,
                    &mut iface,
                    &mut device,
                    &mut sockets,
                    &mut flows,
                    &wake,
                    &stop_relay_template,
                    epoch,
                    first_pkt,
                );
                // Drain any additional queued packets in a batch for high throughput.
                for _ in 0..127 {
                    match tcp_in_rx.try_recv() {
                        Ok(pkt) => {
                            ingest_tcp_packet(
                                &shared,
                                &mut iface,
                                &mut device,
                                &mut sockets,
                                &mut flows,
                                &wake,
                                &stop_relay_template,
                                epoch,
                                pkt,
                            );
                        }
                        Err(_) => break,
                    }
                }
            }
            _ = wake.notified() => {}
            _ = async {
                match delay_opt {
                    Some(dur) => tokio::time::sleep(dur).await,
                    None => std::future::pending::<()>().await,
                }
            } => {}
        }

        // Poll smoltcp state machine, pump all active TCP flows, and emit outbound packets
        // (including any RSTs queued by `sock.abort()`) BEFORE removing aborted sockets.
        let now = smol_now(epoch);
        iface.poll(now, &mut device, &mut sockets);
        let aborted_handles = pump_tcp_flows(&mut sockets, &mut flows);
        iface.poll(smol_now(epoch), &mut device, &mut sockets);
        for handle in aborted_handles {
            sockets.remove(handle);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn ingest_tcp_packet(
    shared: &StackShared,
    iface: &mut Interface,
    device: &mut VirtualIpDevice,
    sockets: &mut SocketSet<'static>,
    flows: &mut HashMap<TcpFlowKey, TcpFlowEntry>,
    wake: &Arc<Notify>,
    stop_rx: &watch::Receiver<bool>,
    epoch: Instant,
    mut pkt: Vec<u8>,
) {
    if pkt.len() < 40 || (pkt[0] >> 4) != 4 {
        return;
    }
    let ihl = ((pkt[0] & 0x0f) as usize) * 4;
    if ihl < 20 || pkt.len() < ihl + 20 {
        return;
    }
    let total_len = u16::from_be_bytes([pkt[2], pkt[3]]) as usize;
    if total_len < ihl + 20 || total_len > pkt.len() {
        return;
    }
    pkt.truncate(total_len);
    let frag_offset = u16::from_be_bytes([pkt[6], pkt[7]]) & 0x1fff;
    if frag_offset != 0 {
        return;
    }
    let src_ip = Ipv4Addr::new(pkt[12], pkt[13], pkt[14], pkt[15]);
    let dst_ip = Ipv4Addr::new(pkt[16], pkt[17], pkt[18], pkt[19]);
    let src_port = u16::from_be_bytes([pkt[ihl], pkt[ihl + 1]]);
    let dst_port = u16::from_be_bytes([pkt[ihl + 2], pkt[ihl + 3]]);
    let tcp_flags = pkt[ihl + 13];
    // Strict pure SYN only: SYN=1, ACK=0, RST=0, FIN=0 (rejects SYN|FIN, SYN|RST, SYN|ACK).
    let is_syn = (tcp_flags & 0x17) == 0x02;

    // Immediately reject non-DNS TCP probes to our virtual VPN DNS IP (`198.18.0.2`, e.g.
    // Android `dnsresolver` Opportunistic Private DNS DoT TCP/853 or DoH TCP/443) with an
    // instant TCP RST so Android marks DoT unavailable in <1ms and uses UDP/53 Split-DNS.
    if dst_ip == VIRTUAL_VPN_DNS_IP && dst_port != 53 {
        if (tcp_flags & 0x04) == 0 {
            let client_seq =
                u32::from_be_bytes([pkt[ihl + 4], pkt[ihl + 5], pkt[ihl + 6], pkt[ihl + 7]]);
            let client_ack =
                u32::from_be_bytes([pkt[ihl + 8], pkt[ihl + 9], pkt[ihl + 10], pkt[ihl + 11]]);
            let tcp_hdr_len = (((pkt[ihl + 12] >> 4) as usize) * 4).max(20);
            let payload_len = pkt.len().saturating_sub(ihl + tcp_hdr_len) as u32;
            let rst = build_ipv4_tcp_rst(
                dst_ip,
                dst_port,
                src_ip,
                src_port,
                client_seq,
                client_ack,
                tcp_flags,
                payload_len,
            );
            let _ = device.tx_sink.try_send(rst);
        }
        return;
    }

    let key = TcpFlowKey {
        src_ip,
        src_port,
        dst_ip,
        dst_port,
    };

    if is_syn && !flows.contains_key(&key) {
        if flows.len() >= MAX_CONCURRENT_TCP_FLOWS
            && !evict_oldest_idle_flow(iface, device, sockets, flows, epoch, TCP_FLOW_EVICT_MIN_IDLE)
        {
            // Every existing flow is still active: refuse this SYN with RST instead of resetting a
            // live connection (an idle-but-open SSH session, long-poll or paused download must
            // survive a burst of new connections).
            if (tcp_flags & 0x04) == 0 {
                let client_seq =
                    u32::from_be_bytes([pkt[ihl + 4], pkt[ihl + 5], pkt[ihl + 6], pkt[ihl + 7]]);
                let client_ack =
                    u32::from_be_bytes([pkt[ihl + 8], pkt[ihl + 9], pkt[ihl + 10], pkt[ihl + 11]]);
                let tcp_hdr_len = (((pkt[ihl + 12] >> 4) as usize) * 4).max(20);
                let payload_len = pkt.len().saturating_sub(ihl + tcp_hdr_len) as u32;
                let rst = build_ipv4_tcp_rst(
                    dst_ip,
                    dst_port,
                    src_ip,
                    src_port,
                    client_seq,
                    client_ack,
                    tcp_flags,
                    payload_len,
                );
                let _ = device.tx_sink.try_send(rst);
            }
            return;
        }
        // Drain any already-queued packets BEFORE adding a new `Listen` socket so an earlier
        // unrelated segment can never bind/hijack this `Listen` socket.
        if !device.rx_queue.is_empty() {
            iface.poll(smol_now(epoch), device, sockets);
        }

        let mut sock = TcpSocket::new(
            TcpSocketBuffer::new(vec![0u8; TCP_SOCK_RX_BUF_SIZE]),
            TcpSocketBuffer::new(vec![0u8; TCP_SOCK_TX_BUF_SIZE]),
        );
        sock.set_nagle_enabled(false);
        // Disable delayed ACK on the local loopback `tun0` interface so Android's TCP stack
        // receives immediate ACKs during TLS handshakes and high-throughput streaming.
        sock.set_ack_delay(None);
        sock.set_timeout(Some(smoltcp::time::Duration::from_secs(60)));
        let local_ep = IpEndpoint::new(IpAddress::Ipv4(Ipv4Address::from(dst_ip)), dst_port);
        if sock.listen(local_ep).is_err() {
            return;
        }
        let handle = sockets.add(sock);

        // Immediately feed this SYN and poll once so smoltcp binds this exact Listen socket
        // before any subsequent concurrent SYN to the same `(dst_ip, dst_port)` arrives.
        device.rx_queue.push_back(pkt);
        iface.poll(smol_now(epoch), device, sockets);

        // If smoltcp rejected the SYN (e.g. bad checksum / malformed options), the socket stayed
        // in `Listen` state. Clean it up immediately so a zombie `Listen` socket can never linger
        // and hijack a future unrelated flow to `(dst_ip, dst_port)`!
        if sockets.get::<TcpSocket>(handle).state() == TcpState::Listen {
            sockets.remove(handle);
            return;
        }

        let (to_upstream_tx, to_upstream_rx) = mpsc::channel::<Vec<u8>>(128);
        let (from_upstream_tx, from_upstream_rx) = mpsc::channel::<UpstreamMsg>(128);
        let rx_paused = Arc::new(AtomicBool::new(false));

        flows.insert(
            key,
            TcpFlowEntry {
                handle,
                to_upstream: Some(to_upstream_tx),
                rx_paused: Arc::clone(&rx_paused),
                from_upstream: from_upstream_rx,
                pending_tx: VecDeque::new(),
                upstream_eof: false,
                upstream_abort: false,
                last_active: Instant::now(),
            },
        );

        let shared_c = shared.clone();
        let wake_c = Arc::clone(wake);
        let stop_c = stop_rx.clone();
        tokio::spawn(async move {
            run_tcp_upstream_relay(
                shared_c,
                dst_ip,
                dst_port,
                to_upstream_rx,
                rx_paused,
                from_upstream_tx,
                wake_c,
                stop_c,
            )
            .await;
        });
        return;
    }

    if let Some(entry) = flows.get_mut(&key) {
        entry.last_active = Instant::now();
    }
    device.rx_queue.push_back(pkt);
}

/// Pumps all active TCP flows and returns handles of sockets that had `sock.abort()` called.
/// The caller MUST run `iface.poll(...)` BEFORE calling `sockets.remove(handle)` on the
/// returned handles so `smoltcp` actually emits the queued `RST` segments to `tx_sink`.
fn pump_tcp_flows(
    sockets: &mut SocketSet<'static>,
    flows: &mut HashMap<TcpFlowKey, TcpFlowEntry>,
) -> Vec<SocketHandle> {
    let now = Instant::now();
    let mut to_remove_immediately = Vec::new();
    let mut to_abort_and_remove = Vec::new();
    let mut scratch = [0u8; 32768];

    for (key, flow) in flows.iter_mut() {
        let sock = sockets.get_mut::<TcpSocket>(flow.handle);

        // 1. Read data received from app -> send to upstream relay task.
        //    CRITICAL: reserve a channel permit BEFORE dequeuing from `smoltcp` so backpressure
        //    shrinks the TCP receive window instead of silently dropping already-ACKed bytes.
        let mut upstream_closed = false;
        while sock.can_recv() {
            let Some(ref tx) = flow.to_upstream else {
                break;
            };
            match tx.try_reserve() {
                Ok(permit) => match sock.recv_slice(&mut scratch) {
                    Ok(n) if n > 0 => {
                        flow.last_active = now;
                        permit.send(scratch[..n].to_vec());
                    }
                    _ => break,
                },
                Err(mpsc::error::TrySendError::Full(())) => {
                    flow.rx_paused.store(true, Ordering::Release);
                    break;
                }
                Err(mpsc::error::TrySendError::Closed(())) => {
                    upstream_closed = true;
                    break;
                }
            }
        }
        if upstream_closed {
            flow.to_upstream = None;
        }
        // Propagate client TCP half-close (FIN) to upstream relay so `send.finish()` / `wr.shutdown()`
        // runs immediately instead of hanging half-close protocols until the 180s idle timeout.
        if flow.to_upstream.is_some()
            && !sock.can_recv()
            && matches!(
                sock.state(),
                TcpState::CloseWait | TcpState::Closing | TcpState::LastAck | TcpState::Closed
            )
        {
            flow.to_upstream = None;
        }

        // 2. First flush any previously buffered `pending_tx` bytes into smoltcp TX buffer.
        while sock.can_send() && !flow.pending_tx.is_empty() {
            let (slice, _) = flow.pending_tx.as_slices();
            if slice.is_empty() {
                flow.pending_tx.make_contiguous();
                continue;
            }
            match sock.send_slice(slice) {
                Ok(n) if n > 0 => {
                    flow.last_active = now;
                    flow.pending_tx.drain(..n);
                }
                _ => break,
            }
        }

        // 3. Stream newly arrived chunks directly from `from_upstream` into smoltcp TX buffer
        //    when space is available, or pre-buffer up to 64 KB / observe early EOF/Abort during SYN.
        while !flow.upstream_eof
            && !flow.upstream_abort
            && ((flow.pending_tx.is_empty() && sock.can_send())
                || flow.pending_tx.len() < 65536)
        {
            match flow.from_upstream.try_recv() {
                Ok(UpstreamMsg::Data(chunk)) => {
                    flow.last_active = now;
                    if chunk.is_empty() {
                        continue;
                    }
                    let mut offset = 0usize;
                    if flow.pending_tx.is_empty() {
                        while offset < chunk.len() && sock.can_send() {
                            match sock.send_slice(&chunk[offset..]) {
                                Ok(n) if n > 0 => offset += n,
                                _ => break,
                            }
                        }
                    }
                    if offset < chunk.len() {
                        flow.pending_tx.extend(&chunk[offset..]);
                    }
                }
                Ok(UpstreamMsg::Eof) => {
                    flow.last_active = now;
                    flow.upstream_eof = true;
                    break;
                }
                Ok(UpstreamMsg::Abort) => {
                    flow.last_active = now;
                    flow.upstream_abort = true;
                    break;
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    flow.upstream_eof = true;
                    break;
                }
            }
        }

        // 4. Half-close / abort / full-close handling.
        if flow.upstream_eof && !flow.upstream_abort && flow.pending_tx.is_empty() {
            if matches!(
                sock.state(),
                TcpState::Established | TcpState::CloseWait | TcpState::SynReceived
            ) {
                sock.close();
            }
        }

        let fin_wait2_stale = sock.state() == TcpState::FinWait2
            && now.duration_since(flow.last_active) > TCP_FLOW_FIN_WAIT2_TIMEOUT;
        let timed_out = now.duration_since(flow.last_active) > TCP_FLOW_IDLE_TIMEOUT;
        if flow.upstream_abort || timed_out || fin_wait2_stale {
            sock.abort();
            to_abort_and_remove.push(*key);
        } else if matches!(sock.state(), TcpState::Closed | TcpState::TimeWait) {
            to_remove_immediately.push(*key);
        }
    }

    for key in to_remove_immediately {
        if let Some(flow) = flows.remove(&key) {
            sockets.remove(flow.handle);
        }
    }
    let mut aborted_handles = Vec::with_capacity(to_abort_and_remove.len());
    for key in to_abort_and_remove {
        if let Some(flow) = flows.remove(&key) {
            aborted_handles.push(flow.handle);
        }
    }
    aborted_handles
}

/// Evicts the least-recently-active flow, but only when it has been idle for at least
/// `min_idle` (i.e. it has outlived its own idle timeout). Returns `false` when no flow
/// qualifies, so the caller can refuse the new SYN instead of resetting a connection that is
/// still alive. Polls `iface` after `sock.abort()` before removing the socket so `smoltcp`
/// emits its `RST`.
fn evict_oldest_idle_flow(
    iface: &mut Interface,
    device: &mut VirtualIpDevice,
    sockets: &mut SocketSet<'static>,
    flows: &mut HashMap<TcpFlowKey, TcpFlowEntry>,
    epoch: Instant,
    min_idle: Duration,
) -> bool {
    let now = Instant::now();
    let victim = flows
        .iter()
        .min_by_key(|(_, entry)| entry.last_active)
        .filter(|(_, entry)| now.saturating_duration_since(entry.last_active) >= min_idle)
        .map(|(key, _)| *key);
    let Some(oldest_key) = victim else {
        return false;
    };
    if let Some(flow) = flows.remove(&oldest_key) {
        sockets.get_mut::<TcpSocket>(flow.handle).abort();
        iface.poll(smol_now(epoch), device, sockets);
        sockets.remove(flow.handle);
    }
    true
}

enum TcpRouteDecision {
    Direct,
    /// Close the flow. Used when transparent exit is up but no exit node is
    /// effective, so foreign traffic must not leak onto the physical NIC.
    Reject,
    MeshPeer {
        peer: EndpointId,
        host: String,
        purpose: ForwardPurpose,
    },
}

fn decide_tcp_route(
    shared: &StackShared,
    dst_ip: Ipv4Addr,
    snooped_domain: Option<&str>,
) -> TcpRouteDecision {
    let router = shared
        .exit_router
        .read()
        .unwrap_or_else(|e| e.into_inner());
    decide_tcp_route_with_router(&router, dst_ip, snooped_domain)
}

fn decide_tcp_route_with_router(
    router: &ExitProxyRouter,
    dst_ip: Ipv4Addr,
    snooped_domain: Option<&str>,
) -> TcpRouteDecision {
    // 1. Remote advertised LAN subnets go via Jump to the advertising peer — unless a more
    //    specific LOCAL bypass rule covers the destination (longest-prefix match), in which
    //    case the local rule wins.
    for (cidr, peer) in &router.subnet_routes {
        if !cidr.contains(dst_ip) {
            continue;
        }
        if router.local_bypass_beats_remote_subnet(dst_ip) {
            break;
        }
        return TcpRouteDecision::MeshPeer {
            peer: *peer,
            host: dst_ip.to_string(),
            purpose: ForwardPurpose::Jump,
        };
    }

    // 2. Domain rules from snooped DNS or TLS SNI. Force-exit names never fall
    //    open onto the physical NIC when the exit node is missing.
    if let Some(dom) = snooped_domain {
        let dom_lc = dom.trim().trim_end_matches('.').to_ascii_lowercase();
        if !dom_lc.is_empty() {
            if is_force_exit_domain(&dom_lc) {
                return match router.exit_peer {
                    Some(peer) => TcpRouteDecision::MeshPeer {
                        peer,
                        host: dom_lc,
                        purpose: ForwardPurpose::Exit,
                    },
                    None => TcpRouteDecision::Reject,
                };
            }
            if router.bypass.matches_excluded_domain(&dom_lc)
                || (router.bypass.bypass_china_ips && is_domestic_cn_domain(&dom_lc))
            {
                return TcpRouteDecision::Direct;
            }
        }
    }

    let Some(exit_peer) = router.exit_peer else {
        // Same policy as the mixed proxy: domestic / LAN bypass stays direct,
        // everything else is rejected instead of leaking out the ISP.
        return if router.bypass.should_bypass_ipv4(dst_ip) {
            TcpRouteDecision::Direct
        } else {
            TcpRouteDecision::Reject
        };
    };

    // 3. IP-based bypass rules (LAN, custom exclude CIDRs, China GeoIP).
    if router.bypass.should_bypass_ipv4(dst_ip) {
        return TcpRouteDecision::Direct;
    }

    let host = snooped_domain
        .filter(|d| !d.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| dst_ip.to_string());

    TcpRouteDecision::MeshPeer {
        peer: exit_peer,
        host,
        purpose: ForwardPurpose::Exit,
    }
}

async fn recv_upstream_chunk(
    rx: &mut mpsc::Receiver<Vec<u8>>,
    rx_paused: &AtomicBool,
    wake: &Notify,
) -> Option<Vec<u8>> {
    let chunk = rx.recv().await;
    if rx_paused.swap(false, Ordering::AcqRel) {
        wake.notify_one();
    }
    chunk
}

/// Handles RFC 1035 DNS-over-TCP (2-byte length-prefixed framing) for ALL non-mesh TCP/53
/// connections (triggered when an answer sets TC=1 truncated or exceeds UDP payload limits).
async fn run_virtual_tcp_dns(
    shared: &StackShared,
    to_upstream_rx: &mut mpsc::Receiver<Vec<u8>>,
    rx_paused: &AtomicBool,
    from_upstream_tx: &mpsc::Sender<UpstreamMsg>,
    wake: &Notify,
    stop_rx: &mut watch::Receiver<bool>,
) {
    let mut buf = Vec::<u8>::new();
    loop {
        let next_chunk = tokio::select! {
            biased;
            _ = wait_watch_true(stop_rx) => return,
            res = tokio::time::timeout(
                Duration::from_secs(5),
                recv_upstream_chunk(to_upstream_rx, rx_paused, wake),
            ) => res,
        };
        let Ok(Some(chunk)) = next_chunk else {
            break;
        };
        buf.extend_from_slice(&chunk);
        while buf.len() >= 2 {
            let msg_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
            if msg_len == 0 || msg_len > 4096 {
                let _ = from_upstream_tx.send(UpstreamMsg::Abort).await;
                wake.notify_one();
                return;
            }
            if buf.len() < 2 + msg_len {
                break;
            }
            let query: Vec<u8> = buf.drain(..2 + msg_len).skip(2).collect();
            let reply_opt = tokio::select! {
                biased;
                _ = wait_watch_true(stop_rx) => return,
                res = async {
                    let Some(_permit) = shared.dns.acquire_permit().await else {
                        return Some(build_dns_servfail(&query));
                    };
                    shared.dns.handle_query(&query).await
                } => res,
            };
            if let Some(reply) = reply_opt {
                if !reply.is_empty() && reply.len() <= u16::MAX as usize {
                    let mut framed = Vec::with_capacity(2 + reply.len());
                    framed.extend_from_slice(&(reply.len() as u16).to_be_bytes());
                    framed.extend_from_slice(&reply);
                    if from_upstream_tx.send(UpstreamMsg::Data(framed)).await.is_err() {
                        wake.notify_one();
                        return;
                    }
                    wake.notify_one();
                }
            }
        }
    }
    let _ = from_upstream_tx.send(UpstreamMsg::Eof).await;
    wake.notify_one();
}

#[allow(clippy::too_many_arguments)]
async fn run_tcp_upstream_relay(
    shared: StackShared,
    dst_ip: Ipv4Addr,
    dst_port: u16,
    mut to_upstream_rx: mpsc::Receiver<Vec<u8>>,
    rx_paused: Arc<AtomicBool>,
    from_upstream_tx: mpsc::Sender<UpstreamMsg>,
    wake: Arc<Notify>,
    mut stop_rx: watch::Receiver<bool>,
) {
    // Intercept ALL non-mesh TCP port 53 connections through our Split-DNS engine so TC=1
    // truncated UDP/53 retries work seamlessly regardless of destination DNS resolver IP.
    if dst_port == 53 && !is_astmora_mesh_ip(dst_ip) {
        run_virtual_tcp_dns(
            &shared,
            &mut to_upstream_rx,
            &rx_paused,
            &from_upstream_tx,
            &wake,
            &mut stop_rx,
        )
        .await;
        return;
    }

    let mut snooped = shared.dns.lookup_snooped_domain(dst_ip);

    // Peek initial client bytes on BOTH port 443 (TLS SNI) and port 80 (HTTP Host:) — ALWAYS,
    // even if `snooped` is already `Some`, so stale shared-CDN IP->domain snooping entries can
    // never misroute an HTTPS or HTTP/80 request AND 0-RTT pipelining works on every connection.
    // Reassemble fragmented post-quantum TLS 1.3 ClientHellos (e.g. Chrome X25519MLKEM768
    // spanning 2 TCP segments at MTU 1380) so SNI is never missed when extension order permutes.
    let mut initial_chunk: Option<Vec<u8>> = None;
    if dst_port == 443 || dst_port == 80 {
        let first_wait = if dst_port == 443 {
            Duration::from_millis(150)
        } else {
            Duration::from_millis(200)
        };
        let first_res = tokio::select! {
            biased;
            _ = wait_watch_true(&mut stop_rx) => return,
            res = tokio::time::timeout(
                first_wait,
                recv_upstream_chunk(&mut to_upstream_rx, &rx_paused, &wake),
            ) => res,
        };
        if let Ok(Some(mut first)) = first_res {
            if dst_port == 443 {
                if first.len() >= 5 && first[0] == 0x16 {
                    let record_len = u16::from_be_bytes([first[3], first[4]]) as usize;
                    let target_len = (5 + record_len).min(4096);
                    let deadline = Instant::now() + Duration::from_millis(60);
                    while first.len() < target_len {
                        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                            break;
                        };
                        let more_res = tokio::select! {
                            biased;
                            _ = wait_watch_true(&mut stop_rx) => return,
                            res = tokio::time::timeout(
                                rem,
                                recv_upstream_chunk(&mut to_upstream_rx, &rx_paused, &wake),
                            ) => res,
                        };
                        match more_res {
                            Ok(Some(more)) => first.extend_from_slice(&more),
                            _ => break,
                        }
                    }
                }
                if let Some(sni) = extract_tls_sni(&first) {
                    snooped = Some(sni);
                }
            } else if dst_port == 80 {
                if let Some(host) = extract_http_host(&first) {
                    snooped = Some(host);
                }
            }
            initial_chunk = Some(first);
        }
    }

    let decision = decide_tcp_route(&shared, dst_ip, snooped.as_deref());

    match decision {
        TcpRouteDecision::Reject => {
            let _ = from_upstream_tx.send(UpstreamMsg::Abort).await;
            wake.notify_one();
        }
        TcpRouteDecision::Direct => {
            let connect_res = tokio::select! {
                biased;
                _ = wait_watch_true(&mut stop_rx) => return,
                res = tokio::time::timeout(
                    Duration::from_secs(10),
                    connect_direct_tcp(
                        SocketAddr::new(IpAddr::V4(dst_ip), dst_port),
                        shared.bypass_socket_mark,
                    ),
                ) => res,
            };
            let Ok(Ok(stream)) = connect_res else {
                let _ = from_upstream_tx.send(UpstreamMsg::Abort).await;
                wake.notify_one();
                return;
            };
            let _ = stream.set_nodelay(true);
            enable_tcp_keepalive(&stream);
            let (mut rd, mut wr) = stream.into_split();
            if let Some(first) = initial_chunk {
                if !matches!(
                    tokio::time::timeout(Duration::from_secs(10), wr.write_all(&first)).await,
                    Ok(Ok(()))
                ) {
                    let _ = from_upstream_tx.send(UpstreamMsg::Abort).await;
                    wake.notify_one();
                    return;
                }
            }
            let clock: IdleClock = Arc::new(std::sync::Mutex::new(Instant::now()));
            let clock_w = Arc::clone(&clock);
            let clock_r = Arc::clone(&clock);
            let wake_w = Arc::clone(&wake);
            let rx_paused_w = Arc::clone(&rx_paused);
            let mut stop_w = stop_rx.clone();
            let mut stop_r = stop_rx;
            let abort_read = Arc::new(Notify::new());
            let abort_read_w = Arc::clone(&abort_read);
            let abort_read_r = Arc::clone(&abort_read);
            let from_tx_closed_w = from_upstream_tx.clone();
            let write_fut = async move {
                let mut aborted = false;
                loop {
                    let next = tokio::select! {
                        biased;
                        _ = wait_watch_true(&mut stop_w) => {
                            aborted = true;
                            break;
                        }
                        _ = from_tx_closed_w.closed() => {
                            aborted = true;
                            break;
                        }
                        res = await_idle(
                            &clock_w,
                            TCP_FLOW_IDLE_TIMEOUT,
                            recv_upstream_chunk(&mut to_upstream_rx, &rx_paused_w, &wake_w),
                        ) => res,
                    };
                    match next {
                        Ok(Some(chunk)) => {
                            let write_res = tokio::select! {
                                biased;
                                _ = wait_watch_true(&mut stop_w) => {
                                    aborted = true;
                                    break;
                                }
                                _ = from_tx_closed_w.closed() => {
                                    aborted = true;
                                    break;
                                }
                                res = await_idle(&clock_w, TCP_FLOW_IDLE_TIMEOUT, wr.write_all(&chunk)) => res,
                            };
                            match write_res {
                                Ok(Ok(())) => touch_idle_clock(&clock_w),
                                _ => {
                                    aborted = true;
                                    break;
                                }
                            }
                        }
                        Ok(None) => break, // clean client FIN: keep reading server reply
                        Err(()) => {
                            aborted = true;
                            break;
                        }
                    }
                }
                let _ = wr.shutdown().await;
                if aborted {
                    abort_read_w.notify_one();
                }
            };
            let wake_r = Arc::clone(&wake);
            let read_fut = async move {
                let mut buf = vec![0u8; 32768];
                let mut clean_eof = false;
                loop {
                    let read_res = tokio::select! {
                        biased;
                        _ = wait_watch_true(&mut stop_r) => break,
                        _ = abort_read_r.notified() => break,
                        _ = from_upstream_tx.closed() => break,
                        res = await_idle(&clock_r, TCP_FLOW_IDLE_TIMEOUT, rd.read(&mut buf)) => res,
                    };
                    match read_res {
                        Ok(Ok(0)) => {
                            clean_eof = true;
                            break;
                        }
                        Ok(Ok(n)) => {
                            touch_idle_clock(&clock_r);
                            if from_upstream_tx
                                .send(UpstreamMsg::Data(buf[..n].to_vec()))
                                .await
                                .is_err()
                            {
                                return;
                            }
                            wake_r.notify_one();
                        }
                        Ok(Err(_)) | Err(()) => break,
                    }
                }
                let msg = if clean_eof {
                    UpstreamMsg::Eof
                } else {
                    UpstreamMsg::Abort
                };
                let _ = from_upstream_tx.send(msg).await;
                wake_r.notify_one();
            };
            tokio::join!(write_fut, read_fut);
        }
        TcpRouteDecision::MeshPeer {
            peer,
            host,
            purpose,
        } => {
            struct ConnCounterGuard(Option<Arc<TrafficCounters>>);
            impl Drop for ConnCounterGuard {
                fn drop(&mut self) {
                    if let Some(ref c) = self.0 {
                        c.active_connections.fetch_sub(1, Ordering::Relaxed);
                    }
                }
            }
            if let Some(ref c) = shared.traffic_counters {
                c.active_connections.fetch_add(1, Ordering::Relaxed);
                c.total_connections.fetch_add(1, Ordering::Relaxed);
            }
            let _conn_guard = ConnCounterGuard(shared.traffic_counters.clone());

            // 0-RTT pipelining: send `ForwardConnectRequest` (plus any sniffed TLS ClientHello)
            // immediately and stream subsequent client bytes concurrently with awaiting the
            // remote `ForwardConnectResponse` — saving a full 170–240ms cross-border RTT on
            // every HTTPS connection!
            let early = initial_chunk.as_deref().unwrap_or(&[]);
            let open_res = tokio::select! {
                biased;
                _ = wait_watch_true(&mut stop_rx) => return,
                res = open_forward_stream_pipelined_with_conn(
                    &shared.node,
                    peer,
                    &host,
                    dst_port,
                    purpose,
                    early,
                ) => res,
            };
            let Ok((mut send, mut recv, pooled_conn)) = open_res else {
                let _ = from_upstream_tx.send(UpstreamMsg::Abort).await;
                wake.notify_one();
                return;
            };
            if let Some(ref c) = shared.traffic_counters {
                if !early.is_empty() {
                    c.bytes_tx.fetch_add(early.len() as u64, Ordering::Relaxed);
                }
            }
            let clock: IdleClock = Arc::new(std::sync::Mutex::new(Instant::now()));
            let clock_w = Arc::clone(&clock);
            let clock_r = Arc::clone(&clock);
            let counters_w = shared.traffic_counters.clone();
            let wake_w = Arc::clone(&wake);
            let rx_paused_w = Arc::clone(&rx_paused);
            let mut stop_w = stop_rx.clone();
            let mut stop_r = stop_rx;
            let from_tx_closed_w = from_upstream_tx.clone();
            let cancel_write = Arc::new(Notify::new());
            let cancel_write_w = Arc::clone(&cancel_write);
            let cancel_write_r = Arc::clone(&cancel_write);
            let write_fut = async move {
                loop {
                    let maybe = tokio::select! {
                        biased;
                        _ = cancel_write_w.notified() => {
                            let _ = send.reset(0u32.into());
                            return;
                        }
                        _ = wait_watch_true(&mut stop_w) => {
                            let _ = send.reset(0u32.into());
                            return;
                        }
                        _ = from_tx_closed_w.closed() => {
                            let _ = send.reset(0u32.into());
                            return;
                        }
                        res = await_idle(
                            &clock_w,
                            TCP_FLOW_IDLE_TIMEOUT,
                            recv_upstream_chunk(&mut to_upstream_rx, &rx_paused_w, &wake_w),
                        ) => res,
                    };
                    let Ok(Some(chunk)) = maybe else {
                        if maybe.is_err() {
                            let _ = send.reset(0u32.into());
                            return;
                        }
                        break;
                    };
                    let write_res = tokio::select! {
                        biased;
                        _ = cancel_write_w.notified() => {
                            let _ = send.reset(0u32.into());
                            return;
                        }
                        _ = wait_watch_true(&mut stop_w) => {
                            let _ = send.reset(0u32.into());
                            return;
                        }
                        _ = from_tx_closed_w.closed() => {
                            let _ = send.reset(0u32.into());
                            return;
                        }
                        res = await_idle(&clock_w, TCP_FLOW_IDLE_TIMEOUT, send.write_all(&chunk)) => res,
                    };
                    match write_res {
                        Ok(Ok(())) => {
                            touch_idle_clock(&clock_w);
                            if let Some(ref c) = counters_w {
                                c.bytes_tx.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                            }
                        }
                        _ => {
                            let _ = send.reset(0u32.into());
                            return;
                        }
                    }
                }
                let _ = send.finish();
            };
            let counters_r = shared.traffic_counters.clone();
            let node_r = Arc::clone(&shared.node);
            let wake_r = Arc::clone(&wake);
            let read_fut = async move {
                let fwd_resp = tokio::select! {
                    biased;
                    _ = wait_watch_true(&mut stop_r) => {
                        cancel_write_r.notify_one();
                        return;
                    }
                    _ = from_upstream_tx.closed() => {
                        cancel_write_r.notify_one();
                        return;
                    }
                    res = await_forward_response(&mut recv) => res,
                };
                if let Err(err) = fwd_resp {
                    if err.contains("超时") {
                        node_r.retire_forward_conn(peer, &pooled_conn);
                    }
                    cancel_write_r.notify_one();
                    let _ = from_upstream_tx.send(UpstreamMsg::Abort).await;
                    wake_r.notify_one();
                    return;
                }
                touch_idle_clock(&clock_r);
                let mut buf = vec![0u8; 32768];
                let mut clean_eof = false;
                loop {
                    let read_res = tokio::select! {
                        biased;
                        _ = wait_watch_true(&mut stop_r) => {
                            cancel_write_r.notify_one();
                            return;
                        }
                        _ = from_upstream_tx.closed() => {
                            cancel_write_r.notify_one();
                            return;
                        }
                        res = await_idle(&clock_r, TCP_FLOW_IDLE_TIMEOUT, recv.read(&mut buf)) => res,
                    };
                    match read_res {
                        Ok(Ok(None)) | Ok(Ok(Some(0))) => {
                            clean_eof = true;
                            break;
                        }
                        Ok(Ok(Some(n))) => {
                            touch_idle_clock(&clock_r);
                            if let Some(ref c) = counters_r {
                                c.bytes_rx.fetch_add(n as u64, Ordering::Relaxed);
                            }
                            if from_upstream_tx
                                .send(UpstreamMsg::Data(buf[..n].to_vec()))
                                .await
                                .is_err()
                            {
                                cancel_write_r.notify_one();
                                return;
                            }
                            wake_r.notify_one();
                        }
                        Ok(Err(_)) | Err(()) => {
                            cancel_write_r.notify_one();
                            break;
                        }
                    }
                }
                let msg = if clean_eof {
                    UpstreamMsg::Eof
                } else {
                    UpstreamMsg::Abort
                };
                let _ = from_upstream_tx.send(msg).await;
                wake_r.notify_one();
            };
            tokio::join!(write_fut, read_fut);
        }
    }
}

// ============================================================================
// Pure-Rust Wire Helpers (TLS SNI, HTTP Host, IPv4/UDP/ICMP Checksums)
// ============================================================================

/// Extracts the `Host:` hostname (without port) from a plaintext HTTP/1.x request if present.
pub fn extract_http_host(data: &[u8]) -> Option<String> {
    let head_len = data.len().min(2048);
    let text = std::str::from_utf8(&data[..head_len]).ok()?;
    let mut lines = text.split("\r\n");
    let first = lines.next()?;
    let looks_http = first.starts_with("GET ")
        || first.starts_with("POST ")
        || first.starts_with("HEAD ")
        || first.starts_with("PUT ")
        || first.starts_with("DELETE ")
        || first.starts_with("PATCH ")
        || first.starts_with("OPTIONS ")
        || first.starts_with("CONNECT ");
    if !looks_http {
        return None;
    }
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("host") {
                let raw = v.trim();
                let host = raw
                    .strip_prefix('[')
                    .and_then(|s| s.split(']').next())
                    .unwrap_or_else(|| raw.split(':').next().unwrap_or(raw))
                    .trim()
                    .trim_end_matches('.')
                    .to_ascii_lowercase();
                if !host.is_empty() && host.parse::<IpAddr>().is_err() {
                    return Some(host);
                }
                return None;
            }
        }
    }
    None
}

/// Extracts the Server Name Indication (SNI) hostname from a TLS ClientHello record if present.
pub fn extract_tls_sni(data: &[u8]) -> Option<String> {
    if data.len() < 43 || data[0] != 0x16 {
        return None;
    }
    let record_len = u16::from_be_bytes([data[3], data[4]]) as usize;
    let end = (5 + record_len).min(data.len());
    let hs = &data[5..end];
    if hs.len() < 38 || hs[0] != 0x01 {
        return None;
    }
    let mut pos = 38usize; // type(1)+len(3)+version(2)+random(32)
    if pos >= hs.len() {
        return None;
    }
    let sid_len = hs[pos] as usize;
    pos += 1 + sid_len;
    if pos + 2 > hs.len() {
        return None;
    }
    let cs_len = u16::from_be_bytes([hs[pos], hs[pos + 1]]) as usize;
    pos += 2 + cs_len;
    if pos >= hs.len() {
        return None;
    }
    let comp_len = hs[pos] as usize;
    pos += 1 + comp_len;
    if pos + 2 > hs.len() {
        return None;
    }
    let ext_total = u16::from_be_bytes([hs[pos], hs[pos + 1]]) as usize;
    pos += 2;
    let ext_end = (pos + ext_total).min(hs.len());
    while pos + 4 <= ext_end {
        let ext_type = u16::from_be_bytes([hs[pos], hs[pos + 1]]);
        let ext_len = u16::from_be_bytes([hs[pos + 2], hs[pos + 3]]) as usize;
        pos += 4;
        if pos + ext_len > ext_end {
            break;
        }
        if ext_type == 0x0000 && ext_len >= 5 {
            let name_type = hs[pos + 2];
            let name_len = u16::from_be_bytes([hs[pos + 3], hs[pos + 4]]) as usize;
            if name_type == 0 && pos + 5 + name_len <= ext_end {
                return std::str::from_utf8(&hs[pos + 5..pos + 5 + name_len])
                    .ok()
                    .map(|s| s.to_ascii_lowercase());
            }
        }
        pos += ext_len;
    }
    None
}

fn internet_checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        sum += u32::from(u16::from_be_bytes([data[i], data[i + 1]]));
        i += 2;
    }
    if i < data.len() {
        sum += u32::from(data[i]) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn build_ipv4_udp_packet(
    src_ip: Ipv4Addr,
    src_port: u16,
    dst_ip: Ipv4Addr,
    dst_port: u16,
    payload: &[u8],
) -> Vec<u8> {
    let udp_len = (8 + payload.len()) as u16;
    let total_len = (20 + udp_len as usize) as u16;
    let mut pkt = vec![0u8; total_len as usize];

    // IPv4 header
    pkt[0] = 0x45;
    pkt[2..4].copy_from_slice(&total_len.to_be_bytes());
    pkt[6] = 0x40; // DF
    pkt[8] = 64; // TTL
    pkt[9] = 17; // UDP
    pkt[12..16].copy_from_slice(&src_ip.octets());
    pkt[16..20].copy_from_slice(&dst_ip.octets());
    let ip_cksum = internet_checksum(&pkt[0..20]);
    pkt[10..12].copy_from_slice(&ip_cksum.to_be_bytes());

    // UDP header
    pkt[20..22].copy_from_slice(&src_port.to_be_bytes());
    pkt[22..24].copy_from_slice(&dst_port.to_be_bytes());
    pkt[24..26].copy_from_slice(&udp_len.to_be_bytes());
    pkt[28..].copy_from_slice(payload);

    // UDP checksum with IPv4 pseudo-header
    let mut sum: u32 = 0;
    for chunk in src_ip.octets().chunks_exact(2) {
        sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
    }
    for chunk in dst_ip.octets().chunks_exact(2) {
        sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
    }
    sum += 17u32;
    sum += u32::from(udp_len);
    let udp_slice = &pkt[20..];
    let mut i = 0;
    while i + 1 < udp_slice.len() {
        sum += u32::from(u16::from_be_bytes([udp_slice[i], udp_slice[i + 1]]));
        i += 2;
    }
    if i < udp_slice.len() {
        sum += u32::from(udp_slice[i]) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    let udp_cksum = !(sum as u16);
    let final_cksum = if udp_cksum == 0 { 0xFFFF } else { udp_cksum };
    pkt[26..28].copy_from_slice(&final_cksum.to_be_bytes());
    pkt
}

fn build_icmp_port_unreachable(src_ip: Ipv4Addr, dst_ip: Ipv4Addr, orig_pkt: &[u8]) -> Vec<u8> {
    let ihl = ((orig_pkt[0] & 0x0f) as usize) * 4;
    let copy_len = (ihl + 8).min(orig_pkt.len());
    let total_len = (20 + 8 + copy_len) as u16;
    let mut pkt = vec![0u8; total_len as usize];

    pkt[0] = 0x45;
    pkt[2..4].copy_from_slice(&total_len.to_be_bytes());
    pkt[8] = 64;
    pkt[9] = 1; // ICMP
    pkt[12..16].copy_from_slice(&src_ip.octets());
    pkt[16..20].copy_from_slice(&dst_ip.octets());
    let ip_cksum = internet_checksum(&pkt[0..20]);
    pkt[10..12].copy_from_slice(&ip_cksum.to_be_bytes());

    pkt[20] = 3; // Destination Unreachable
    pkt[21] = 3; // Port Unreachable
    pkt[28..28 + copy_len].copy_from_slice(&orig_pkt[..copy_len]);
    let icmp_cksum = internet_checksum(&pkt[20..]);
    pkt[22..24].copy_from_slice(&icmp_cksum.to_be_bytes());
    pkt
}

#[allow(clippy::too_many_arguments)]
fn build_ipv4_tcp_rst(
    src_ip: Ipv4Addr,
    src_port: u16,
    dst_ip: Ipv4Addr,
    dst_port: u16,
    peer_seq: u32,
    peer_ack: u32,
    peer_flags: u8,
    peer_payload_len: u32,
) -> Vec<u8> {
    let total_len: u16 = 40;
    let mut pkt = vec![0u8; 40];

    // IPv4 header
    pkt[0] = 0x45;
    pkt[2..4].copy_from_slice(&total_len.to_be_bytes());
    pkt[6] = 0x40; // DF
    pkt[8] = 64; // TTL
    pkt[9] = 6; // TCP
    pkt[12..16].copy_from_slice(&src_ip.octets());
    pkt[16..20].copy_from_slice(&dst_ip.octets());
    let ip_cksum = internet_checksum(&pkt[0..20]);
    pkt[10..12].copy_from_slice(&ip_cksum.to_be_bytes());

    // RFC 793 RST generation: if ACK set, seq=peer_ack & RST; otherwise seq=0, ack=peer_seq+len+syn/fin & RST|ACK.
    let has_ack = (peer_flags & 0x10) != 0;
    let (seq, ack, flags) = if has_ack {
        (peer_ack, 0u32, 0x04u8)
    } else {
        let extra = u32::from((peer_flags & 0x02) != 0) + u32::from((peer_flags & 0x01) != 0);
        (0u32, peer_seq.wrapping_add(peer_payload_len).wrapping_add(extra), 0x14u8)
    };

    pkt[20..22].copy_from_slice(&src_port.to_be_bytes());
    pkt[22..24].copy_from_slice(&dst_port.to_be_bytes());
    pkt[24..28].copy_from_slice(&seq.to_be_bytes());
    pkt[28..32].copy_from_slice(&ack.to_be_bytes());
    pkt[32] = 0x50; // data offset = 5 (20 bytes)
    pkt[33] = flags;

    // TCP checksum with IPv4 pseudo-header
    let mut sum: u32 = 0;
    for chunk in src_ip.octets().chunks_exact(2) {
        sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
    }
    for chunk in dst_ip.octets().chunks_exact(2) {
        sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
    }
    sum += 6u32;
    sum += 20u32;
    for chunk in pkt[20..40].chunks_exact(2) {
        sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    let tcp_cksum = !(sum as u16);
    pkt[36..38].copy_from_slice(&tcp_cksum.to_be_bytes());
    pkt
}

fn build_ipv6_udp_packet(
    src_ip: Ipv6Addr,
    src_port: u16,
    dst_ip: Ipv6Addr,
    dst_port: u16,
    payload: &[u8],
) -> Vec<u8> {
    let udp_len = (8 + payload.len()) as u16;
    let mut pkt = vec![0u8; 40 + udp_len as usize];

    // IPv6 fixed header (40 bytes)
    pkt[0] = 0x60; // version 6
    pkt[4..6].copy_from_slice(&udp_len.to_be_bytes());
    pkt[6] = 17; // Next Header = UDP
    pkt[7] = 64; // Hop Limit
    pkt[8..24].copy_from_slice(&src_ip.octets());
    pkt[24..40].copy_from_slice(&dst_ip.octets());

    // UDP header + payload
    pkt[40..42].copy_from_slice(&src_port.to_be_bytes());
    pkt[42..44].copy_from_slice(&dst_port.to_be_bytes());
    pkt[44..46].copy_from_slice(&udp_len.to_be_bytes());
    pkt[48..].copy_from_slice(payload);

    // Mandatory IPv6 UDP checksum with IPv6 pseudo-header
    let mut sum: u32 = 0;
    for chunk in src_ip.octets().chunks_exact(2) {
        sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
    }
    for chunk in dst_ip.octets().chunks_exact(2) {
        sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
    }
    sum += u32::from(udp_len);
    sum += 17u32;
    let udp_slice = &pkt[40..];
    let mut i = 0;
    while i + 1 < udp_slice.len() {
        sum += u32::from(u16::from_be_bytes([udp_slice[i], udp_slice[i + 1]]));
        i += 2;
    }
    if i < udp_slice.len() {
        sum += u32::from(udp_slice[i]) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    let udp_cksum = !(sum as u16);
    let final_cksum = if udp_cksum == 0 { 0xFFFF } else { udp_cksum };
    pkt[46..48].copy_from_slice(&final_cksum.to_be_bytes());
    pkt
}

/// Global unicast destinations are the only ones worth failing fast for: link-local, multicast,
/// loopback and ULA traffic must never receive a synthesized ICMPv6 error (NDP, mDNS, LAN).
fn is_global_unicast_ipv6(ip: Ipv6Addr) -> bool {
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (ip.segments()[0] & 0xffc0) == 0xfe80
        || (ip.segments()[0] & 0xfe00) == 0xfc00)
}

/// True when an IPv6 destination must be answered with an ICMPv6 error instead of being dropped
/// silently.
///
/// The Exit carries IPv4 only, so an IPv6 socket has to fail fast (`ECONNREFUSED`) rather than
/// hang until its own timeout. ULA (`fc00::/7`) counts as well: the Android VPN route captures
/// it (the kernel's own link-local / multicast exclusions do not apply to a VpnService), and a
/// silently dropped ULA connect leaves the app hanging. Multicast is excluded — answering it
/// would loop the error back into the tunnel — and so are link-local, loopback and unspecified.
fn should_fast_fail_ipv6(dst: Ipv6Addr) -> bool {
    if dst.is_multicast() || dst.is_unspecified() || dst.is_loopback() {
        return false;
    }
    is_global_unicast_ipv6(dst) || (dst.segments()[0] & 0xfe00) == 0xfc00
}

/// ICMPv6 Destination Unreachable / Port Unreachable (type 1, code 4) quoting `orig`. A blocked
/// IPv6 connect then fails immediately (`ECONNREFUSED`) and the app falls back to IPv4 through the
/// exit instead of hanging until its own timeout.
fn build_ipv6_icmp_port_unreachable(
    src_ip: Ipv6Addr,
    dst_ip: Ipv6Addr,
    orig: &[u8],
    mtu: usize,
) -> Vec<u8> {
    // RFC 4443 §2.4(c): an ICMPv6 error message must fit into the minimum IPv6 MTU (1280 B),
    // not into the (larger) TUN MTU — otherwise the error itself would be too big for a real
    // IPv6 link. The quoted part is trimmed accordingly.
    const IPV6_MIN_MTU: usize = 1280;
    let quote_len = orig
        .len()
        .min(mtu.min(IPV6_MIN_MTU).saturating_sub(48));
    let icmp_len = (8 + quote_len) as u16;
    let mut pkt = vec![0u8; 40 + icmp_len as usize];

    // IPv6 fixed header
    pkt[0] = 0x60; // version 6
    pkt[4..6].copy_from_slice(&icmp_len.to_be_bytes());
    pkt[6] = 58; // Next Header = ICMPv6
    pkt[7] = 64; // Hop Limit
    pkt[8..24].copy_from_slice(&src_ip.octets());
    pkt[24..40].copy_from_slice(&dst_ip.octets());

    // ICMPv6 header + quoted original packet
    pkt[40] = 1; // Type: Destination Unreachable
    pkt[41] = 4; // Code: Port Unreachable
    pkt[48..].copy_from_slice(&orig[..quote_len]);

    // Checksum over the IPv6 pseudo-header + ICMPv6 message
    let mut sum: u32 = 0;
    for chunk in src_ip.octets().chunks_exact(2) {
        sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
    }
    for chunk in dst_ip.octets().chunks_exact(2) {
        sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
    }
    sum += u32::from(icmp_len);
    sum += 58u32;
    let icmp_slice = &pkt[40..];
    let mut i = 0;
    while i + 1 < icmp_slice.len() {
        sum += u32::from(u16::from_be_bytes([icmp_slice[i], icmp_slice[i + 1]]));
        i += 2;
    }
    if i < icmp_slice.len() {
        sum += u32::from(icmp_slice[i]) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    let cksum = !(sum as u16);
    pkt[42..44].copy_from_slice(&cksum.to_be_bytes());
    pkt
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_router(with_exit: bool, bypass_lan: bool, bypass_china: bool) -> ExitProxyRouter {
        let mut router = ExitProxyRouter {
            bypass: ExitBypassPolicy::from_lines(bypass_lan, bypass_china, &[]).unwrap(),
            ..ExitProxyRouter::default()
        };
        if with_exit {
            router.exit_peer = Some(crate::SecretKey::from_bytes(&[7u8; 32]).public());
        }
        router
    }

    #[test]
    fn missing_exit_rejects_foreign_tcp_and_keeps_china_direct() {
        let router = test_router(false, true, true);
        let google = Ipv4Addr::new(142, 250, 1, 100);
        let cloudflare = Ipv4Addr::new(1, 1, 1, 1);
        let china_dns = Ipv4Addr::new(223, 5, 5, 5);
        let lan = Ipv4Addr::new(192, 168, 1, 5);

        assert!(matches!(
            decide_tcp_route_with_router(&router, google, Some("www.google.com")),
            TcpRouteDecision::Reject
        ));
        assert!(matches!(
            decide_tcp_route_with_router(&router, cloudflare, None),
            TcpRouteDecision::Reject
        ));
        assert!(matches!(
            decide_tcp_route_with_router(&router, cloudflare, Some("www.baidu.com")),
            TcpRouteDecision::Direct
        ));
        assert!(matches!(
            decide_tcp_route_with_router(&router, china_dns, None),
            TcpRouteDecision::Direct
        ));
        assert!(matches!(
            decide_tcp_route_with_router(&router, lan, None),
            TcpRouteDecision::Direct
        ));
    }

    #[test]
    fn present_exit_sends_google_to_the_exit_node() {
        let router = test_router(true, true, true);
        assert!(matches!(
            decide_tcp_route_with_router(
                &router,
                Ipv4Addr::new(142, 250, 1, 100),
                Some("www.google.com")
            ),
            TcpRouteDecision::MeshPeer { .. }
        ));
    }

    #[test]
    fn dns_question_and_a_response_roundtrip() {
        // Minimal DNS query for www.google.com A IN
        let mut q = vec![
            0x12, 0x34, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        q.extend_from_slice(b"\x03www\x06google\x03com\x00");
        q.extend_from_slice(&[0x00, 0x01, 0x00, 0x01]);

        let (name, qtype) = parse_dns_question(&q).unwrap();
        assert_eq!(name, "www.google.com");
        assert_eq!(qtype, 1);
        assert!(!is_domestic_cn_domain(&name));
        assert!(is_domestic_cn_domain("www.baidu.com"));
        assert!(is_domestic_cn_domain("api.weixin.qq.com"));

        let resp = build_dns_a_response(&q, Ipv4Addr::new(142, 250, 1, 100), 60);
        let ips = extract_dns_a_records(&resp);
        assert_eq!(ips, vec![Ipv4Addr::new(142, 250, 1, 100)]);
    }

    #[test]
    fn http_host_header_extraction() {
        let req = b"GET / HTTP/1.1\r\nHost: www.Google.com:80\r\nUser-Agent: curl\r\n\r\n";
        assert_eq!(extract_http_host(req).as_deref(), Some("www.google.com"));

        let ip_req = b"GET / HTTP/1.1\r\nHost: 1.1.1.1:80\r\n\r\n";
        assert_eq!(extract_http_host(ip_req), None);

        let non_http = b"SSH-2.0-OpenSSH_9.0\r\n";
        assert_eq!(extract_http_host(non_http), None);
    }

    #[test]
    fn dns_servfail_response_keeps_question_and_is_never_cached() {
        let mut q = Vec::new();
        q.extend_from_slice(&[0x12, 0x34]); // tx id
        q.extend_from_slice(&[0x01, 0x00]); // flags
        q.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]); // qd=1, an/ns/ar=0
        q.extend_from_slice(b"\x03www\x06google\x03com\x00");
        q.extend_from_slice(&[0, 1, 0, 1]); // QTYPE A, QCLASS IN
        let resp = build_dns_servfail(&q);
        assert_eq!(&resp[0..2], &[0x12, 0x34]);
        assert_eq!(resp[2] & 0x80, 0x80); // QR
        assert_eq!(resp[3] & 0x0F, 2); // SERVFAIL
        assert_eq!(dns_response_cache_ttl(&resp), None);
    }

    #[test]
    fn ipv6_icmp_port_unreachable_has_valid_checksum() {
        let src: Ipv6Addr = "2409:815b:392c:5b74::1".parse().unwrap();
        let dst: Ipv6Addr = "2409:8057:2000::8".parse().unwrap();
        let orig = vec![0x60u8; 60];
        let pkt = build_ipv6_icmp_port_unreachable(src, dst, &orig, 1380);
        assert_eq!(pkt[0] >> 4, 6);
        assert_eq!(pkt[6], 58); // ICMPv6
        assert_eq!(pkt[40], 1); // Destination Unreachable
        assert_eq!(pkt[41], 4); // Port Unreachable
        assert_eq!(u16::from_be_bytes([pkt[4], pkt[5]]) as usize, pkt.len() - 40);

        // Pseudo-header + ICMPv6 body (checksum field included) must fold to 0xFFFF.
        let mut sum: u32 = 0;
        for chunk in src.octets().chunks_exact(2) {
            sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
        }
        for chunk in dst.octets().chunks_exact(2) {
            sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
        }
        sum += (pkt.len() - 40) as u32;
        sum += 58;
        let body = &pkt[40..];
        let mut i = 0;
        while i + 1 < body.len() {
            sum += u32::from(u16::from_be_bytes([body[i], body[i + 1]]));
            i += 2;
        }
        if i < body.len() {
            sum += u32::from(body[i]) << 8;
        }
        while (sum >> 16) != 0 {
            sum = (sum & 0xFFFF) + (sum >> 16);
        }
        assert_eq!(sum, 0xFFFF);

        // Oversized originals are truncated so the reply never exceeds the TUN MTU.
        let big = vec![0x60u8; 2000];
        let small = build_ipv6_icmp_port_unreachable(src, dst, &big, 1280);
        assert_eq!(small.len(), 1280);
    }

    #[test]
    fn only_global_unicast_ipv6_gets_a_fast_fail() {
        assert!(is_global_unicast_ipv6("2409:8057:2000::8".parse().unwrap()));
        assert!(!is_global_unicast_ipv6("fe80::1".parse().unwrap()));
        assert!(!is_global_unicast_ipv6("ff02::1".parse().unwrap()));
        assert!(!is_global_unicast_ipv6("::1".parse().unwrap()));
        assert!(!is_global_unicast_ipv6("fd00::1".parse().unwrap()));

        // The fast-fail set is wider: global unicast plus ULA (the Android VPN route captures
        // ULA, and a silently dropped connect would hang the app).
        assert!(should_fast_fail_ipv6("2409:8057:2000::8".parse().unwrap()));
        assert!(should_fast_fail_ipv6("fd00::1".parse().unwrap()));
        assert!(should_fast_fail_ipv6("fd00:a57:4d6f:7261::1".parse().unwrap()));
        // Multicast, link-local, loopback and unspecified must never be answered.
        assert!(!should_fast_fail_ipv6("ff02::fb".parse().unwrap()));
        assert!(!should_fast_fail_ipv6("fe80::1".parse().unwrap()));
        assert!(!should_fast_fail_ipv6("::1".parse().unwrap()));
        assert!(!should_fast_fail_ipv6("::".parse().unwrap()));
    }

    #[test]
    fn smoltcp_any_ip_emits_syn_ack_for_external_dst() {
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(16);
        let mut device = VirtualIpDevice {
            mtu: 1380,
            rx_queue: VecDeque::new(),
            tx_sink: tx,
        };
        let cfg = IfaceConfig::new(HardwareAddress::Ip);
        let mut iface = Interface::new(cfg, &mut device, SmolInstant::from_millis(0));
        iface.set_any_ip(true);
        iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::new(IpAddress::v4(198, 18, 0, 1), 0));
        });
        let _ = iface
            .routes_mut()
            .add_default_ipv4_route(Ipv4Address::new(198, 18, 0, 1));

        let mut sockets = SocketSet::new(vec![]);
        let mut sock = TcpSocket::new(
            TcpSocketBuffer::new(vec![0u8; 4096]),
            TcpSocketBuffer::new(vec![0u8; 4096]),
        );
        sock.listen(IpEndpoint::new(IpAddress::v4(1, 1, 1, 1), 443))
            .unwrap();
        sockets.add(sock);

        // Build valid IPv4 + TCP SYN: 10.123.45.2:54321 -> 1.1.1.1:443
        let mut pkt = vec![0u8; 40];
        pkt[0] = 0x45;
        pkt[2..4].copy_from_slice(&40u16.to_be_bytes());
        pkt[8] = 64;
        pkt[9] = 6; // TCP
        pkt[12..16].copy_from_slice(&[10, 123, 45, 2]);
        pkt[16..20].copy_from_slice(&[1, 1, 1, 1]);
        let ip_ck = internet_checksum(&pkt[0..20]);
        pkt[10..12].copy_from_slice(&ip_ck.to_be_bytes());
        pkt[20..22].copy_from_slice(&54321u16.to_be_bytes());
        pkt[22..24].copy_from_slice(&443u16.to_be_bytes());
        pkt[24..28].copy_from_slice(&1000u32.to_be_bytes()); // seq
        pkt[32] = 0x50; // data offset = 5 (20 bytes)
        pkt[33] = 0x02; // SYN
        pkt[34..36].copy_from_slice(&65535u16.to_be_bytes()); // window
        let mut pseudo = Vec::new();
        pseudo.extend_from_slice(&[10, 123, 45, 2, 1, 1, 1, 1, 0, 6, 0, 20]);
        pseudo.extend_from_slice(&pkt[20..40]);
        let tcp_ck = internet_checksum(&pseudo);
        pkt[36..38].copy_from_slice(&tcp_ck.to_be_bytes());

        device.rx_queue.push_back(pkt);
        iface.poll(SmolInstant::from_millis(1), &mut device, &mut sockets);
        let reply = rx.try_recv().expect("smoltcp must emit SYN-ACK");
        assert_eq!(&reply[12..16], &[1, 1, 1, 1]);
        assert_eq!(&reply[16..20], &[10, 123, 45, 2]);
        assert_eq!(reply[33] & 0x12, 0x12); // SYN+ACK
    }

    #[test]
    fn ipv4_udp_packet_checksum_verifies() {
        let pkt = build_ipv4_udp_packet(
            Ipv4Addr::new(1, 1, 1, 1),
            53,
            Ipv4Addr::new(10, 123, 45, 12),
            54321,
            b"hello",
        );
        assert_eq!(pkt.len(), 20 + 8 + 5);
        assert_eq!(internet_checksum(&pkt[0..20]), 0);
    }

    #[test]
    fn ipv4_tcp_rst_for_virtual_dns_dot_probe_is_valid() {
        let rst = build_ipv4_tcp_rst(
            VIRTUAL_VPN_DNS_IP,
            853,
            Ipv4Addr::new(10, 123, 45, 12),
            51234,
            1000,
            0,
            0x02, // SYN
            0,
        );
        assert_eq!(rst.len(), 40);
        assert_eq!(internet_checksum(&rst[0..20]), 0);
        assert_eq!(&rst[12..16], &VIRTUAL_VPN_DNS_IP.octets());
        assert_eq!(&rst[16..20], &[10, 123, 45, 12]);
        assert_eq!(u16::from_be_bytes([rst[20], rst[21]]), 853);
        assert_eq!(u16::from_be_bytes([rst[22], rst[23]]), 51234);
        assert_eq!(u32::from_be_bytes([rst[28], rst[29], rst[30], rst[31]]), 1001);
        assert_eq!(rst[33], 0x14); // RST | ACK
    }

    #[test]
    fn ipv6_udp_packet_builds_with_nonzero_checksum() {
        let src: Ipv6Addr = "2409:8057:2000::8".parse().unwrap();
        let dst: Ipv6Addr = "2409:815b:392c:5b74::1".parse().unwrap();
        let pkt = build_ipv6_udp_packet(src, 53, dst, 49152, b"dns-reply");
        assert_eq!(pkt.len(), 40 + 8 + 9);
        assert_eq!(pkt[0] >> 4, 6);
        assert_eq!(pkt[6], 17);
        assert_ne!(u16::from_be_bytes([pkt[46], pkt[47]]), 0);
    }

    #[test]
    fn dns_response_cache_ttl_skips_servfail_and_refused() {
        let mut noerror = vec![0u8; 12];
        noerror[3] = 0x80; // RCODE=0
        assert_eq!(dns_response_cache_ttl(&noerror), Some(DNS_CACHE_TTL));

        let mut nxdomain = vec![0u8; 12];
        nxdomain[3] = 0x83; // RCODE=3
        assert_eq!(dns_response_cache_ttl(&nxdomain), Some(DNS_NXDOMAIN_CACHE_TTL));

        let mut servfail = vec![0u8; 12];
        servfail[3] = 0x82; // RCODE=2
        assert_eq!(dns_response_cache_ttl(&servfail), None);

        let mut refused = vec![0u8; 12];
        refused[3] = 0x85; // RCODE=5
        assert_eq!(dns_response_cache_ttl(&refused), None);
    }

    #[test]
    fn pump_tcp_flows_preserves_bytes_under_backpressure_and_propagates_fin() {
        fn build_tcp_pkt(
            src: Ipv4Addr,
            sport: u16,
            dst: Ipv4Addr,
            dport: u16,
            seq: u32,
            ack: u32,
            flags: u8,
            payload: &[u8],
        ) -> Vec<u8> {
            let total_len = (40 + payload.len()) as u16;
            let mut pkt = vec![0u8; total_len as usize];
            pkt[0] = 0x45;
            pkt[2..4].copy_from_slice(&total_len.to_be_bytes());
            pkt[8] = 64;
            pkt[9] = 6;
            pkt[12..16].copy_from_slice(&src.octets());
            pkt[16..20].copy_from_slice(&dst.octets());
            let ip_ck = internet_checksum(&pkt[0..20]);
            pkt[10..12].copy_from_slice(&ip_ck.to_be_bytes());
            pkt[20..22].copy_from_slice(&sport.to_be_bytes());
            pkt[22..24].copy_from_slice(&dport.to_be_bytes());
            pkt[24..28].copy_from_slice(&seq.to_be_bytes());
            pkt[28..32].copy_from_slice(&ack.to_be_bytes());
            pkt[32] = 0x50;
            pkt[33] = flags;
            pkt[34..36].copy_from_slice(&65535u16.to_be_bytes());
            pkt[40..].copy_from_slice(payload);
            let mut pseudo = Vec::with_capacity(12 + 20 + payload.len());
            pseudo.extend_from_slice(&src.octets());
            pseudo.extend_from_slice(&dst.octets());
            pseudo.extend_from_slice(&[0, 6]);
            pseudo.extend_from_slice(&((20 + payload.len()) as u16).to_be_bytes());
            pseudo.extend_from_slice(&pkt[20..]);
            let tcp_ck = internet_checksum(&pseudo);
            pkt[36..38].copy_from_slice(&tcp_ck.to_be_bytes());
            pkt
        }

        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(32);
        let mut device = VirtualIpDevice {
            mtu: 1380,
            rx_queue: VecDeque::new(),
            tx_sink: tx,
        };
        let cfg = IfaceConfig::new(HardwareAddress::Ip);
        let mut iface = Interface::new(cfg, &mut device, SmolInstant::from_millis(0));
        iface.set_any_ip(true);
        iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::new(IpAddress::v4(198, 18, 0, 1), 0));
        });
        let _ = iface
            .routes_mut()
            .add_default_ipv4_route(Ipv4Address::new(198, 18, 0, 1));

        let mut sockets = SocketSet::new(vec![]);
        let mut sock = TcpSocket::new(
            TcpSocketBuffer::new(vec![0u8; 4096]),
            TcpSocketBuffer::new(vec![0u8; 4096]),
        );
        sock.set_ack_delay(None);
        sock.listen(IpEndpoint::new(IpAddress::v4(1, 1, 1, 1), 443))
            .unwrap();
        let handle = sockets.add(sock);

        // Channel capacity = 1 so the second chunk hits backpressure.
        let (to_up_tx, mut to_up_rx) = mpsc::channel::<Vec<u8>>(1);
        let (_from_up_tx, from_up_rx) = mpsc::channel::<UpstreamMsg>(4);
        let rx_paused = Arc::new(AtomicBool::new(false));
        let key = TcpFlowKey {
            src_ip: Ipv4Addr::new(10, 123, 45, 2),
            src_port: 50000,
            dst_ip: Ipv4Addr::new(1, 1, 1, 1),
            dst_port: 443,
        };
        let mut flows = HashMap::new();
        flows.insert(
            key,
            TcpFlowEntry {
                handle,
                to_upstream: Some(to_up_tx),
                rx_paused: Arc::clone(&rx_paused),
                from_upstream: from_up_rx,
                pending_tx: VecDeque::new(),
                upstream_eof: false,
                upstream_abort: false,
                last_active: Instant::now(),
            },
        );

        let src = key.src_ip;
        let dst = key.dst_ip;
        // 1. Handshake
        device
            .rx_queue
            .push_back(build_tcp_pkt(src, 50000, dst, 443, 100, 0, 0x02, b""));
        iface.poll(SmolInstant::from_millis(1), &mut device, &mut sockets);
        let syn_ack = rx.try_recv().expect("SYN-ACK");
        let srv_seq = u32::from_be_bytes([syn_ack[24], syn_ack[25], syn_ack[26], syn_ack[27]]);

        // 2. ACK + first payload ("hello-") fills the 1-slot channel
        device.rx_queue.push_back(build_tcp_pkt(
            src,
            50000,
            dst,
            443,
            101,
            srv_seq.wrapping_add(1),
            0x10,
            b"hello-",
        ));
        iface.poll(SmolInstant::from_millis(2), &mut device, &mut sockets);
        pump_tcp_flows(&mut sockets, &mut flows);

        // 3. Second payload ("world") + FIN arrives while channel is FULL -> must NOT be dropped!
        device.rx_queue.push_back(build_tcp_pkt(
            src,
            50000,
            dst,
            443,
            107,
            srv_seq.wrapping_add(1),
            0x11, // FIN | ACK
            b"world",
        ));
        iface.poll(SmolInstant::from_millis(3), &mut device, &mut sockets);
        pump_tcp_flows(&mut sockets, &mut flows);
        assert!(rx_paused.load(Ordering::Acquire));

        // 4. Drain first chunk and pump again -> second chunk arrives intact AND channel closes (FIN).
        let first = to_up_rx.try_recv().expect("first chunk");
        assert_eq!(first, b"hello-");
        pump_tcp_flows(&mut sockets, &mut flows);
        let second = to_up_rx.try_recv().expect("second chunk preserved");
        assert_eq!(second, b"world");
        assert!(matches!(
            to_up_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn upstream_abort_emits_tcp_rst_before_socket_removal() {
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(32);
        let mut device = VirtualIpDevice {
            mtu: 1380,
            rx_queue: VecDeque::new(),
            tx_sink: tx,
        };
        let cfg = IfaceConfig::new(HardwareAddress::Ip);
        let mut iface = Interface::new(cfg, &mut device, SmolInstant::from_millis(0));
        iface.set_any_ip(true);
        iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::new(IpAddress::v4(198, 18, 0, 1), 0));
        });
        let _ = iface
            .routes_mut()
            .add_default_ipv4_route(Ipv4Address::new(198, 18, 0, 1));

        let mut sockets = SocketSet::new(vec![]);
        let mut sock = TcpSocket::new(
            TcpSocketBuffer::new(vec![0u8; 4096]),
            TcpSocketBuffer::new(vec![0u8; 4096]),
        );
        sock.set_ack_delay(None);
        sock.listen(IpEndpoint::new(IpAddress::v4(1, 1, 1, 1), 443))
            .unwrap();
        let handle = sockets.add(sock);

        let (to_up_tx, _to_up_rx) = mpsc::channel::<Vec<u8>>(4);
        let (from_up_tx, from_up_rx) = mpsc::channel::<UpstreamMsg>(4);
        let key = TcpFlowKey {
            src_ip: Ipv4Addr::new(10, 123, 45, 2),
            src_port: 50001,
            dst_ip: Ipv4Addr::new(1, 1, 1, 1),
            dst_port: 443,
        };
        let mut flows = HashMap::new();
        flows.insert(
            key,
            TcpFlowEntry {
                handle,
                to_upstream: Some(to_up_tx),
                rx_paused: Arc::new(AtomicBool::new(false)),
                from_upstream: from_up_rx,
                pending_tx: VecDeque::new(),
                upstream_eof: false,
                upstream_abort: false,
                last_active: Instant::now(),
            },
        );

        // Build valid SYN 10.123.45.2:50001 -> 1.1.1.1:443
        let mut syn = vec![0u8; 40];
        syn[0] = 0x45;
        syn[2..4].copy_from_slice(&40u16.to_be_bytes());
        syn[8] = 64;
        syn[9] = 6;
        syn[12..16].copy_from_slice(&[10, 123, 45, 2]);
        syn[16..20].copy_from_slice(&[1, 1, 1, 1]);
        let ip_ck = internet_checksum(&syn[0..20]);
        syn[10..12].copy_from_slice(&ip_ck.to_be_bytes());
        syn[20..22].copy_from_slice(&50001u16.to_be_bytes());
        syn[22..24].copy_from_slice(&443u16.to_be_bytes());
        syn[24..28].copy_from_slice(&100u32.to_be_bytes());
        syn[32] = 0x50;
        syn[33] = 0x02;
        syn[34..36].copy_from_slice(&65535u16.to_be_bytes());
        let mut pseudo = vec![10, 123, 45, 2, 1, 1, 1, 1, 0, 6, 0, 20];
        pseudo.extend_from_slice(&syn[20..40]);
        let tcp_ck = internet_checksum(&pseudo);
        syn[36..38].copy_from_slice(&tcp_ck.to_be_bytes());

        device.rx_queue.push_back(syn);
        iface.poll(SmolInstant::from_millis(1), &mut device, &mut sockets);
        let _syn_ack = rx.try_recv().expect("SYN-ACK");

        // Trigger UpstreamMsg::Abort -> pump_tcp_flows returns aborted handle so poll emits RST.
        from_up_tx.try_send(UpstreamMsg::Abort).unwrap();
        let aborted = pump_tcp_flows(&mut sockets, &mut flows);
        assert_eq!(aborted.len(), 1);
        assert!(flows.is_empty());
        iface.poll(SmolInstant::from_millis(2), &mut device, &mut sockets);
        for h in aborted {
            sockets.remove(h);
        }
        let rst = rx.try_recv().expect("smoltcp must emit RST on poll before remove");
        assert_ne!(rst[33] & 0x04, 0, "expected TCP RST flag set");
    }

    #[test]
    fn dns_truncation_validation_nxdomain_and_non_a_domestic_acceptance() {
        let mut q = vec![
            0xAB, 0xCD, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        q.extend_from_slice(b"\x04mora\x07astmora\x00");
        q.extend_from_slice(&[0x00, 0x01, 0x00, 0x01]);

        // NXDOMAIN builder preserves tx_id and sets RCODE=3.
        let nx = build_dns_nxdomain(&q);
        assert_eq!(&nx[0..2], &[0xAB, 0xCD]);
        assert_eq!(nx[3] & 0x0F, 3);

        // Response validation requires matching tx_id and QR=1.
        assert!(is_valid_dns_response_for_query(&q, &nx));
        let mut bad_id = nx.clone();
        bad_id[0] ^= 0xFF;
        assert!(!is_valid_dns_response_for_query(&q, &bad_id));
        let mut bad_qr = nx.clone();
        bad_qr[2] &= !0x80;
        assert!(!is_valid_dns_response_for_query(&q, &bad_qr));

        // Oversized UDP DNS response is truncated with TC=1 so resolver retries over TCP/53.
        let mut oversized = nx.clone();
        oversized.resize(1400, 0);
        let capped = cap_dns_udp_response(&q, oversized, 1380, false);
        assert!(capped.len() <= 1232);
        assert_ne!(capped[2] & 0x02, 0, "TC bit must be set");
        assert_eq!(&capped[0..2], &[0xAB, 0xCD]);

        // Non-A (TXT=16) NOERROR domestic reply with zero A records is accepted for explicit_direct.
        let policy = ExitBypassPolicy::default();
        let mut txt_resp = vec![0u8; 12];
        txt_resp[0..2].copy_from_slice(&[0xAB, 0xCD]);
        txt_resp[2] = 0x81;
        txt_resp[3] = 0x80; // NOERROR
        assert!(accept_domestic_dns_response(16, true, &policy, txt_resp.clone()).is_some());
        // Empty A response on non-explicit domain is rejected (forces Exit DNS fallback).
        assert!(accept_domestic_dns_response(1, false, &policy, txt_resp).is_none());
    }
}
