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
        atomic::{AtomicBool, Ordering},
        Arc, RwLock as StdRwLock,
    },
    time::{Duration, Instant},
};

use crate::{
    await_forward_response, bypass::domain_matches_suffix, is_force_exit_domain, memory_tun_pair,
    open_forward_stream_pipelined, proto::is_astmora_mesh_ip, EndpointId, ExitBypassPolicy,
    ExitProxyRouter, ForwardPurpose, MeshNode, MeshTunHandle, MeshTunRouter, TrafficCounters,
    TunDevice, TunError, TunStatusSnapshot, ASTMORA_MESH_TUN_MTU,
};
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
    sync::{mpsc, watch, Notify, Semaphore},
};
use tracing::{debug, info, warn};

const DNS_CACHE_MAX_ENTRIES: usize = 2048;
const DNS_CACHE_TTL: Duration = Duration::from_secs(300);
const DNS_NXDOMAIN_CACHE_TTL: Duration = Duration::from_secs(30);
const DNS_SNOOP_MAX_ENTRIES: usize = 4096;
const TCP_SOCK_RX_BUF_SIZE: usize = 131072;
const TCP_SOCK_TX_BUF_SIZE: usize = 262144;
const TCP_FLOW_IDLE_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_CONCURRENT_DNS_TASKS: usize = 64;
/// Concurrent DNS-over-exit queries. Capped separately from the overall DNS permits so a dead or
/// slow exit node can never starve domestic (`223.5.5.5`) resolution.
const MAX_CONCURRENT_EXIT_DNS_TASKS: usize = 24;
/// Outer deadline for one whole DNS query. Without it a single unreachable exit pins a permit for
/// up to ~40 s (2 servers x 4 x 5 s stages) and the whole device loses DNS.
const DNS_QUERY_DEADLINE: Duration = Duration::from_secs(6);
/// Bounded wait for a DNS permit; on saturation the caller answers SERVFAIL instead of dropping.
const DNS_PERMIT_WAIT: Duration = Duration::from_millis(250);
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

const DIRECT_CN_DNS_PRIMARY: &str = "223.5.5.5:53";
const DIRECT_CN_DNS_FALLBACK: &str = "119.29.29.29:53";
const EXIT_TCP_DNS_PRIMARY: &str = "1.1.1.1";
const EXIT_TCP_DNS_FALLBACK: &str = "8.8.8.8";
const MAX_CONCURRENT_UDP_NAT_FLOWS: usize = 128;
const UDP_NAT_IDLE_TIMEOUT: Duration = Duration::from_secs(45);

/// Well-known domestic China domain suffixes that resolve faster and avoid overseas CDN detours
/// when `bypass_china_ips` is enabled.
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

#[derive(Clone, Default)]
pub struct ExitStackOptions {
    /// Optional Linux `SO_MARK` applied to direct bypass TCP/UDP/CN-DNS sockets so Root policy
    /// routing rules (`fwmark != mark`) never loop `astmora-server`'s own direct traffic back into
    /// the TUN interface.
    pub bypass_socket_mark: Option<u32>,
    /// Optional live traffic counters incremented by Exit/Jump TCP flows through the L3 stack.
    pub traffic_counters: Option<Arc<TrafficCounters>>,
}

pub struct ExitStackHandle {
    mesh_tun: MeshTunHandle,
    peer_ips: Arc<StdRwLock<HashMap<EndpointId, Ipv4Addr>>>,
    dns_state: Arc<StdRwLock<DnsState>>,
    stop_tx: watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl ExitStackHandle {
    pub fn status(&self) -> TunStatusSnapshot {
        self.mesh_tun.status()
    }

    /// Clears cached DNS replies and snooped IP->domain mappings (call when bypass/exit rules change).
    pub fn clear_dns_cache(&self) {
        if let Ok(mut st) = self.dns_state.write() {
            st.cache.clear();
            st.ip_to_domain.clear();
        }
    }

    pub async fn update_peers(&self, entries: &[(EndpointId, Ipv4Addr)]) {
        if let Ok(mut map) = self.peer_ips.write() {
            map.clear();
            for &(ep, ip) in entries {
                map.insert(ep, ip);
            }
        }
        self.mesh_tun.update_peers(entries).await;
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

struct DnsCacheEntry {
    response: Vec<u8>,
    expires_at: Instant,
}

#[derive(Default)]
struct DnsState {
    cache: HashMap<(String, u16), DnsCacheEntry>,
    ip_to_domain: HashMap<Ipv4Addr, (String, Instant)>,
}

impl DnsState {
    fn get_cached(&self, key: &(String, u16)) -> Option<Vec<u8>> {
        let entry = self.cache.get(key)?;
        if Instant::now() < entry.expires_at {
            Some(entry.response.clone())
        } else {
            None
        }
    }

    fn put_cached_with_ttl(&mut self, key: (String, u16), response: Vec<u8>, ttl: Duration) {
        if self.cache.len() >= DNS_CACHE_MAX_ENTRIES {
            let now = Instant::now();
            self.cache.retain(|_, v| v.expires_at > now);
            if self.cache.len() >= DNS_CACHE_MAX_ENTRIES {
                self.cache.clear();
            }
        }
        self.cache.insert(
            key,
            DnsCacheEntry {
                response,
                expires_at: Instant::now() + ttl,
            },
        );
    }

    fn record_ip_domain(&mut self, ip: Ipv4Addr, domain: &str) {
        if self.ip_to_domain.len() >= DNS_SNOOP_MAX_ENTRIES {
            let now = Instant::now();
            self.ip_to_domain
                .retain(|_, (_, exp)| *exp > now);
            if self.ip_to_domain.len() >= DNS_SNOOP_MAX_ENTRIES {
                self.ip_to_domain.clear();
            }
        }
        self.ip_to_domain.insert(
            ip,
            (domain.to_owned(), Instant::now() + Duration::from_secs(600)),
        );
    }

    fn lookup_domain(&self, ip: Ipv4Addr) -> Option<String> {
        let (dom, exp) = self.ip_to_domain.get(&ip)?;
        if Instant::now() < *exp {
            Some(dom.clone())
        } else {
            None
        }
    }
}

#[derive(Clone)]
struct StackShared {
    node: Arc<MeshNode>,
    exit_router: Arc<StdRwLock<ExitProxyRouter>>,
    dns_state: Arc<StdRwLock<DnsState>>,
    inflight_dns: Arc<std::sync::Mutex<HashMap<(String, u16), Arc<Notify>>>>,
    peer_ips: Arc<StdRwLock<HashMap<EndpointId, Ipv4Addr>>>,
    dns_sem: Arc<Semaphore>,
    dns_exit_sem: Arc<Semaphore>,
    bypass_socket_mark: Option<u32>,
    traffic_counters: Option<Arc<TrafficCounters>>,
}

#[cfg(target_os = "linux")]
fn apply_linux_so_mark(fd: std::os::fd::RawFd, mark: Option<u32>) {
    if let Some(m) = mark {
        let val: libc::c_uint = m;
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
}

async fn connect_direct_tcp(
    target: SocketAddr,
    bypass_mark: Option<u32>,
) -> std::io::Result<TcpStream> {
    #[cfg(target_os = "linux")]
    if bypass_mark.is_some() {
        let sock = tokio::net::TcpSocket::new_v4()?;
        use std::os::fd::AsRawFd;
        apply_linux_so_mark(sock.as_raw_fd(), bypass_mark);
        return sock.connect(target).await;
    }
    let _ = bypass_mark;
    TcpStream::connect(target).await
}

async fn bind_direct_udp(bypass_mark: Option<u32>) -> std::io::Result<UdpSocket> {
    let sock = UdpSocket::bind("0.0.0.0:0").await?;
    #[cfg(target_os = "linux")]
    if bypass_mark.is_some() {
        use std::os::fd::AsRawFd;
        apply_linux_so_mark(sock.as_raw_fd(), bypass_mark);
    }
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

    let peer_ip_map: HashMap<EndpointId, Ipv4Addr> = initial_peers.iter().copied().collect();
    let peer_ips = Arc::new(StdRwLock::new(peer_ip_map));
    let dns_state = Arc::new(StdRwLock::new(DnsState::default()));
    let bypass_mark = options.bypass_socket_mark;
    let shared = StackShared {
        node,
        exit_router,
        dns_state: Arc::clone(&dns_state),
        inflight_dns: Arc::new(std::sync::Mutex::new(HashMap::new())),
        peer_ips: Arc::clone(&peer_ips),
        dns_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_DNS_TASKS)),
        dns_exit_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_EXIT_DNS_TASKS)),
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
        let mut buf = vec![0u8; safe_mtu as usize + 64];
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
        run_direct_udp_nat(udp_nat_rx, tun_tx_udp, bypass_mark, stop_udp).await;
    });

    // Task 4: Main reader & demuxer from real Android `tun0` fd.
    let tun_for_read = Arc::clone(&real_tun);
    let mesh_tx = Arc::clone(&demux_mesh_side);
    let shared_rx = shared;
    let tun_tx_rx = tun_write_tx;
    let mut stop_r = stop_rx;
    let read_task = tokio::spawn(async move {
        let mut buf = vec![0u8; safe_mtu as usize + 64];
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
                        let mut src_bytes = [0u8; 16];
                        let mut dst_bytes = [0u8; 16];
                        src_bytes.copy_from_slice(&pkt[8..24]);
                        dst_bytes.copy_from_slice(&pkt[24..40]);
                        let src_ip6 = Ipv6Addr::from(src_bytes);
                        let dst_ip6 = Ipv6Addr::from(dst_bytes);
                        let next_hdr = pkt[6];
                        // Intercept IPv6 UDP/53 DNS queries (e.g. cellular 5G/4G IPv6-only DNS in
                        // Root transparent mode) through our anti-pollution Split-DNS resolver.
                        if next_hdr == 17 && n >= 48 {
                            let src_port = u16::from_be_bytes([pkt[40], pkt[41]]);
                            let dst_port = u16::from_be_bytes([pkt[42], pkt[43]]);
                            if dst_port == 53 {
                                let dns_payload = pkt[48..].to_vec();
                                let shared_c = shared_rx.clone();
                                let tx_c = tun_tx_rx.clone();
                                tokio::spawn(async move {
                                    let Some(_permit) = acquire_dns_permit(&shared_c).await else {
                                        let _ = tx_c.try_send(build_ipv6_udp_packet(
                                            dst_ip6,
                                            dst_port,
                                            src_ip6,
                                            src_port,
                                            &build_dns_servfail(&dns_payload),
                                        ));
                                        return;
                                    };
                                    if let Some(reply_dns) =
                                        handle_dns_query(&shared_c, &dns_payload).await
                                    {
                                        let reply_pkt = build_ipv6_udp_packet(
                                            dst_ip6,
                                            dst_port,
                                            src_ip6,
                                            src_port,
                                            &reply_dns,
                                        );
                                        let _ = tx_c.try_send(reply_pkt);
                                    }
                                });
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
                    let proto = pkt[9];
                    let src_ip = Ipv4Addr::new(pkt[12], pkt[13], pkt[14], pkt[15]);
                    let dst_ip = Ipv4Addr::new(pkt[16], pkt[17], pkt[18], pkt[19]);

                    // 1. Astmora Mesh virtual subnet (`10.123.45.0/24`) -> MeshTunRouter
                    if is_astmora_mesh_ip(dst_ip) {
                        let _ = mesh_tx.write_packet(pkt).await;
                        continue;
                    }

                    // 2. TCP -> smoltcp userspace exit/bypass stack
                    if proto == 6 {
                        let _ = tcp_in_tx.try_send(pkt.to_vec());
                        continue;
                    }

                    // 3. UDP -> DNS (53), Direct NAT for LAN/China bypass, or fast QUIC (443) fallback for exit
                    if proto == 17 && n >= ihl + 8 {
                        let src_port = u16::from_be_bytes([pkt[ihl], pkt[ihl + 1]]);
                        let dst_port = u16::from_be_bytes([pkt[ihl + 2], pkt[ihl + 3]]);
                        if dst_port == 53 {
                            let dns_payload = pkt[ihl + 8..].to_vec();
                            let shared_c = shared_rx.clone();
                            let tx_c = tun_tx_rx.clone();
                            tokio::spawn(async move {
                                let Some(_permit) = acquire_dns_permit(&shared_c).await else {
                                    let _ = tx_c.try_send(build_ipv4_udp_packet(
                                        dst_ip,
                                        dst_port,
                                        src_ip,
                                        src_port,
                                        &build_dns_servfail(&dns_payload),
                                    ));
                                    return;
                                };
                                if let Some(reply_dns) =
                                    handle_dns_query(&shared_c, &dns_payload).await
                                {
                                    let reply_pkt = build_ipv4_udp_packet(
                                        dst_ip,
                                        dst_port,
                                        src_ip,
                                        src_port,
                                        &reply_dns,
                                    );
                                    let _ = tx_c.try_send(reply_pkt);
                                }
                            });
                        } else if is_remote_advertised_subnet(&shared_rx, dst_ip) {
                            // Remote advertised LAN subnets are reachable only through the
                            // advertising peer, and the forward protocol carries TCP only. Fail fast
                            // with ICMP Port Unreachable so apps fall back to TCP (routed via Jump)
                            // instead of being sent to the local gateway as "LAN bypass".
                            let icmp_pkt = build_icmp_port_unreachable(dst_ip, src_ip, pkt);
                            let _ = tun_tx_rx.try_send(icmp_pkt);
                        } else if should_bypass_udp(&shared_rx, dst_ip) {
                            let payload = pkt[ihl + 8..].to_vec();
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

    Ok(ExitStackHandle {
        mesh_tun,
        peer_ips,
        dns_state,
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

/// Bounded wait for one of the overall DNS permits. Saturation is reported to the caller, which
/// answers SERVFAIL (fail fast) instead of silently dropping the query and costing the client a
/// full 5 s resolver timeout.
async fn acquire_dns_permit(shared: &StackShared) -> Option<tokio::sync::SemaphorePermit<'_>> {
    match tokio::time::timeout(DNS_PERMIT_WAIT, shared.dns_sem.acquire()).await {
        Ok(Ok(permit)) => Some(permit),
        _ => None,
    }
}

async fn run_direct_udp_nat(
    mut rx: mpsc::Receiver<DirectUdpPacket>,
    tun_write_tx: mpsc::Sender<Vec<u8>>,
    bypass_mark: Option<u32>,
    mut stop_rx: watch::Receiver<bool>,
) {
    type NatKey = (Ipv4Addr, u16, Ipv4Addr, u16);
    struct NatEntry {
        sock: Arc<UdpSocket>,
        last_active: Instant,
        rx_task: tokio::task::JoinHandle<()>,
    }

    let mut table: HashMap<NatKey, NatEntry> = HashMap::new();
    let mut gc = tokio::time::interval(Duration::from_secs(15));
    gc.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() { break; }
            }
            _ = gc.tick() => {
                let now = Instant::now();
                table.retain(|_, entry| {
                    let keep = now.duration_since(entry.last_active) <= UDP_NAT_IDLE_TIMEOUT;
                    if !keep {
                        entry.rx_task.abort();
                    }
                    keep
                });
            }
            maybe_pkt = rx.recv() => {
                let Some(pkt) = maybe_pkt else { break; };
                let key = (pkt.src_ip, pkt.src_port, pkt.dst_ip, pkt.dst_port);
                if let Some(entry) = table.get_mut(&key) {
                    entry.last_active = Instant::now();
                    let _ = entry.sock.try_send(&pkt.payload);
                    continue;
                }
                if table.len() >= MAX_CONCURRENT_UDP_NAT_FLOWS {
                    if let Some(oldest) = table
                        .iter()
                        .min_by_key(|(_, v)| v.last_active)
                        .map(|(k, _)| *k)
                    {
                        if let Some(evicted) = table.remove(&oldest) {
                            evicted.rx_task.abort();
                        }
                    }
                }
                let Ok(sock) = bind_direct_udp(bypass_mark).await else { continue; };
                let target = SocketAddr::new(IpAddr::V4(pkt.dst_ip), pkt.dst_port);
                if sock.connect(target).await.is_err() {
                    continue;
                }
                let sock = Arc::new(sock);
                let _ = sock.send(&pkt.payload).await;

                let sock_r = Arc::clone(&sock);
                let tx_r = tun_write_tx.clone();
                let mut stop_r = stop_rx.clone();
                let (src_ip, src_port, dst_ip, dst_port) = key;
                let rx_task = tokio::spawn(async move {
                    let mut buf = vec![0u8; 1500];
                    loop {
                        tokio::select! {
                            changed = stop_r.changed() => {
                                if changed.is_err() || *stop_r.borrow() { break; }
                            }
                            res = tokio::time::timeout(UDP_NAT_IDLE_TIMEOUT, sock_r.recv(&mut buf)) => {
                                match res {
                                    Ok(Ok(n)) if n > 0 => {
                                        let reply = build_ipv4_udp_packet(
                                            dst_ip,
                                            dst_port,
                                            src_ip,
                                            src_port,
                                            &buf[..n],
                                        );
                                        let _ = tx_r.try_send(reply);
                                    }
                                    _ => break,
                                }
                            }
                        }
                    }
                });
                table.insert(key, NatEntry {
                    sock,
                    last_active: Instant::now(),
                    rx_task,
                });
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

struct TcpFlowEntry {
    handle: SocketHandle,
    to_upstream: Option<mpsc::Sender<Vec<u8>>>,
    rx_paused: Arc<AtomicBool>,
    from_upstream: mpsc::Receiver<Vec<u8>>,
    pending_tx: VecDeque<u8>,
    upstream_eof: bool,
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

    loop {
        let now = smol_now(epoch);
        let delay_ms = iface
            .poll_delay(now, &sockets)
            .map(|d| d.total_millis().clamp(1, 250))
            .unwrap_or(100);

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
                                epoch,
                                pkt,
                            );
                        }
                        Err(_) => break,
                    }
                }
            }
            _ = wake.notified() => {}
            _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
        }

        // Poll smoltcp state machine, pump all active TCP flows, and emit outbound packets.
        let now = smol_now(epoch);
        iface.poll(now, &mut device, &mut sockets);
        pump_tcp_flows(&mut sockets, &mut flows);
        iface.poll(smol_now(epoch), &mut device, &mut sockets);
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
    epoch: Instant,
    pkt: Vec<u8>,
) {
    if pkt.len() < 40 || (pkt[0] >> 4) != 4 {
        return;
    }
    let ihl = ((pkt[0] & 0x0f) as usize) * 4;
    if ihl < 20 || pkt.len() < ihl + 20 {
        return;
    }
    let src_ip = Ipv4Addr::new(pkt[12], pkt[13], pkt[14], pkt[15]);
    let dst_ip = Ipv4Addr::new(pkt[16], pkt[17], pkt[18], pkt[19]);
    let src_port = u16::from_be_bytes([pkt[ihl], pkt[ihl + 1]]);
    let dst_port = u16::from_be_bytes([pkt[ihl + 2], pkt[ihl + 3]]);
    let tcp_flags = pkt[ihl + 13];
    let is_syn = (tcp_flags & 0x12) == 0x02; // SYN=1, ACK=0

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
            && !evict_oldest_idle_flow(sockets, flows, TCP_FLOW_EVICT_MIN_IDLE)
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

        let (to_upstream_tx, to_upstream_rx) = mpsc::channel::<Vec<u8>>(128);
        let (from_upstream_tx, from_upstream_rx) = mpsc::channel::<Vec<u8>>(128);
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
                last_active: Instant::now(),
            },
        );

        // Immediately feed this SYN and poll once so smoltcp binds this exact Listen socket
        // before any subsequent concurrent SYN to the same `(dst_ip, dst_port)` arrives.
        device.rx_queue.push_back(pkt);
        iface.poll(smol_now(epoch), device, sockets);

        let shared_c = shared.clone();
        let wake_c = Arc::clone(wake);
        tokio::spawn(async move {
            run_tcp_upstream_relay(
                shared_c,
                dst_ip,
                dst_port,
                to_upstream_rx,
                rx_paused,
                from_upstream_tx,
                wake_c,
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

fn pump_tcp_flows(sockets: &mut SocketSet<'static>, flows: &mut HashMap<TcpFlowKey, TcpFlowEntry>) {
    let now = Instant::now();
    let mut to_remove = Vec::new();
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
        //    when space is available, or pre-buffer up to 64 KB / observe early EOF during SYN.
        while !flow.upstream_eof
            && ((flow.pending_tx.is_empty() && sock.can_send())
                || flow.pending_tx.len() < 65536)
        {
            match flow.from_upstream.try_recv() {
                Ok(chunk) => {
                    flow.last_active = now;
                    if chunk.is_empty() {
                        flow.upstream_eof = true;
                        break;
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
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    flow.upstream_eof = true;
                    break;
                }
            }
        }

        // 4. Half-close / full-close handling.
        if flow.upstream_eof && flow.pending_tx.is_empty() {
            if matches!(
                sock.state(),
                TcpState::Established | TcpState::CloseWait | TcpState::SynReceived
            ) {
                sock.close();
            }
        }

        let timed_out = now.duration_since(flow.last_active) > TCP_FLOW_IDLE_TIMEOUT;
        if timed_out || matches!(sock.state(), TcpState::Closed | TcpState::TimeWait) {
            if timed_out {
                sock.abort();
            }
            to_remove.push(*key);
        }
    }

    for key in to_remove {
        if let Some(flow) = flows.remove(&key) {
            sockets.remove(flow.handle);
        }
    }
}

/// Evicts the least-recently-active flow, but only when it has been idle for at least
/// `min_idle` (i.e. it has outlived its own idle timeout). Returns `false` when no flow
/// qualifies, so the caller can refuse the new SYN instead of resetting a connection that is
/// still alive.
fn evict_oldest_idle_flow(
    sockets: &mut SocketSet<'static>,
    flows: &mut HashMap<TcpFlowKey, TcpFlowEntry>,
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
            if domain_matches_suffix(&dom_lc, &router.bypass.exclude_domains)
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

/// Handles RFC 1035 DNS-over-TCP (2-byte length-prefixed framing) to `VIRTUAL_VPN_DNS_IP:53`
/// (triggered when an answer sets TC=1 truncated or exceeds UDP payload limits).
async fn run_virtual_tcp_dns(
    shared: &StackShared,
    to_upstream_rx: &mut mpsc::Receiver<Vec<u8>>,
    rx_paused: &AtomicBool,
    from_upstream_tx: &mpsc::Sender<Vec<u8>>,
    wake: &Notify,
) {
    let mut buf = Vec::<u8>::new();
    while let Ok(Some(chunk)) = tokio::time::timeout(
        Duration::from_secs(5),
        recv_upstream_chunk(to_upstream_rx, rx_paused, wake),
    )
    .await
    {
        buf.extend_from_slice(&chunk);
        while buf.len() >= 2 {
            let msg_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
            if msg_len == 0 || msg_len > 4096 {
                let _ = from_upstream_tx.send(Vec::new()).await;
                wake.notify_one();
                return;
            }
            if buf.len() < 2 + msg_len {
                break;
            }
            let query: Vec<u8> = buf.drain(..2 + msg_len).skip(2).collect();
            if let Some(reply) = handle_dns_query(shared, &query).await {
                if reply.len() <= u16::MAX as usize {
                    let mut framed = Vec::with_capacity(2 + reply.len());
                    framed.extend_from_slice(&(reply.len() as u16).to_be_bytes());
                    framed.extend_from_slice(&reply);
                    if from_upstream_tx.send(framed).await.is_err() {
                        wake.notify_one();
                        return;
                    }
                    wake.notify_one();
                }
            }
        }
    }
    let _ = from_upstream_tx.send(Vec::new()).await;
    wake.notify_one();
}

async fn run_tcp_upstream_relay(
    shared: StackShared,
    dst_ip: Ipv4Addr,
    dst_port: u16,
    mut to_upstream_rx: mpsc::Receiver<Vec<u8>>,
    rx_paused: Arc<AtomicBool>,
    from_upstream_tx: mpsc::Sender<Vec<u8>>,
    wake: Arc<Notify>,
) {
    if dst_ip == VIRTUAL_VPN_DNS_IP && dst_port == 53 {
        run_virtual_tcp_dns(&shared, &mut to_upstream_rx, &rx_paused, &from_upstream_tx, &wake)
            .await;
        return;
    }

    let mut snooped = shared
        .dns_state
        .read()
        .ok()
        .and_then(|s| s.lookup_domain(dst_ip));

    // Peek initial client bytes on port 443 (ALWAYS — overrides stale shared-CDN IP->domain
    // entries with the exact TLS SNI AND enables 0-RTT ClientHello pipelining on every HTTPS
    // connection) and on port 80 when DNS wasn't snooped.
    // Reassemble fragmented post-quantum TLS 1.3 ClientHellos (e.g. Chrome X25519MLKEM768
    // spanning 2 TCP segments at MTU 1380) so SNI is never missed when extension order permutes.
    let mut initial_chunk: Option<Vec<u8>> = None;
    if dst_port == 443 || (dst_port == 80 && snooped.is_none()) {
        let first_wait = if dst_port == 443 {
            Duration::from_millis(150)
        } else {
            Duration::from_millis(250)
        };
        if let Ok(Some(mut first)) =
            tokio::time::timeout(first_wait, recv_upstream_chunk(&mut to_upstream_rx, &rx_paused, &wake))
                .await
        {
            if dst_port == 443 {
                if first.len() >= 5 && first[0] == 0x16 {
                    let record_len = u16::from_be_bytes([first[3], first[4]]) as usize;
                    let target_len = (5 + record_len).min(4096);
                    let deadline = Instant::now() + Duration::from_millis(60);
                    while first.len() < target_len {
                        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                            break;
                        };
                        match tokio::time::timeout(
                            rem,
                            recv_upstream_chunk(&mut to_upstream_rx, &rx_paused, &wake),
                        )
                        .await
                        {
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
            let _ = from_upstream_tx.send(Vec::new()).await;
            wake.notify_one();
        }
        TcpRouteDecision::Direct => {
            let Ok(Ok(stream)) = tokio::time::timeout(
                Duration::from_secs(10),
                connect_direct_tcp(
                    SocketAddr::new(IpAddr::V4(dst_ip), dst_port),
                    shared.bypass_socket_mark,
                ),
            )
            .await
            else {
                let _ = from_upstream_tx.send(Vec::new()).await;
                wake.notify_one();
                return;
            };
            let _ = stream.set_nodelay(true);
            let (mut rd, mut wr) = stream.into_split();
            if let Some(first) = initial_chunk {
                if wr.write_all(&first).await.is_err() {
                    let _ = from_upstream_tx.send(Vec::new()).await;
                    wake.notify_one();
                    return;
                }
            }
            let wake_w = Arc::clone(&wake);
            let rx_paused_w = Arc::clone(&rx_paused);
            let write_fut = async {
                while let Some(chunk) =
                    recv_upstream_chunk(&mut to_upstream_rx, &rx_paused_w, &wake_w).await
                {
                    if wr.write_all(&chunk).await.is_err() {
                        break;
                    }
                }
                let _ = wr.shutdown().await;
            };
            let wake_r = Arc::clone(&wake);
            let read_fut = async {
                let mut buf = vec![0u8; 32768];
                loop {
                    match rd.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if from_upstream_tx.send(buf[..n].to_vec()).await.is_err() {
                                break;
                            }
                            wake_r.notify_one();
                        }
                    }
                }
                let _ = from_upstream_tx.send(Vec::new()).await;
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
            let Ok((mut send, mut recv)) = open_forward_stream_pipelined(
                &shared.node,
                peer,
                &host,
                dst_port,
                purpose,
                early,
            )
            .await
            else {
                let _ = from_upstream_tx.send(Vec::new()).await;
                wake.notify_one();
                return;
            };
            if let Some(ref c) = shared.traffic_counters {
                if !early.is_empty() {
                    c.bytes_tx.fetch_add(early.len() as u64, Ordering::Relaxed);
                }
            }
            let counters_w = shared.traffic_counters.clone();
            let wake_w = Arc::clone(&wake);
            let rx_paused_w = Arc::clone(&rx_paused);
            let (cancel_tx, mut cancel_rx) = tokio::sync::oneshot::channel::<()>();
            let write_fut = async {
                loop {
                    tokio::select! {
                        biased;
                        _ = &mut cancel_rx => {
                            let _ = send.reset(0u32.into());
                            return;
                        }
                        maybe = recv_upstream_chunk(&mut to_upstream_rx, &rx_paused_w, &wake_w) => {
                            let Some(chunk) = maybe else { break; };
                            if send.write_all(&chunk).await.is_err() {
                                return;
                            }
                            if let Some(ref c) = counters_w {
                                c.bytes_tx.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                            }
                        }
                    }
                }
                let _ = send.finish();
            };
            let counters_r = shared.traffic_counters.clone();
            let wake_r = Arc::clone(&wake);
            let read_fut = async {
                if await_forward_response(&mut recv).await.is_err() {
                    let _ = cancel_tx.send(());
                    let _ = from_upstream_tx.send(Vec::new()).await;
                    wake_r.notify_one();
                    return;
                }
                let mut buf = vec![0u8; 32768];
                loop {
                    match recv.read(&mut buf).await {
                        Ok(Some(n)) if n > 0 => {
                            if let Some(ref c) = counters_r {
                                c.bytes_rx.fetch_add(n as u64, Ordering::Relaxed);
                            }
                            if from_upstream_tx.send(buf[..n].to_vec()).await.is_err() {
                                break;
                            }
                            wake_r.notify_one();
                        }
                        _ => break,
                    }
                }
                let _ = from_upstream_tx.send(Vec::new()).await;
                wake_r.notify_one();
            };
            tokio::join!(write_fut, read_fut);
        }
    }
}

// ============================================================================
// Anti-Pollution Split DNS Resolver (UDP Direct CN + TCP-over-Exit Global)
// ============================================================================

/// Outer deadline + fail-fast wrapper around [`handle_dns_query_inner`]. Every failure that is a
/// deliberate fail-closed decision (no exit node, exit unreachable, follower timeout) is answered
/// with SERVFAIL so resolvers fail fast and negative-cache locally, instead of receiving nothing
/// and waiting a full 5 s timeout per lookup.
async fn handle_dns_query(shared: &StackShared, query: &[u8]) -> Option<Vec<u8>> {
    match tokio::time::timeout(DNS_QUERY_DEADLINE, handle_dns_query_inner(shared, query)).await {
        Ok(Some(resp)) => Some(resp),
        Ok(None) => Some(build_dns_servfail(query)),
        Err(_) => {
            debug!("dns query exceeded outer deadline; answering SERVFAIL");
            Some(build_dns_servfail(query))
        }
    }
}

async fn handle_dns_query_inner(shared: &StackShared, query: &[u8]) -> Option<Vec<u8>> {
    if query.len() < 12 {
        return None;
    }
    let tx_id = [query[0], query[1]];
    let (qname, qtype) = parse_dns_question(query)?;
    let qname_lc = qname.to_ascii_lowercase();

    // 1. Return instant empty NOERROR for AAAA (28) & HTTPS/SVCB (65) on IPv4-only VPN so browsers
    //    connect over IPv4 TCP immediately without stalling on IPv6 or QUIC ALPN hints.
    if qtype == 28 || qtype == 65 {
        return Some(build_dns_empty_noerror(query));
    }

    // 2. Resolve `<name>.astmora` directly to its `100.88.0.x` virtual Mesh IP.
    if qtype == 1 && qname_lc.ends_with(".astmora") {
        let host_label = qname_lc.trim_end_matches(".astmora");
        let peer_opt = shared
            .exit_router
            .read()
            .ok()
            .and_then(|r| r.peer_names.get(host_label).copied());
        if let Some(ep) = peer_opt {
            let ip_opt = shared.peer_ips.read().ok().and_then(|m| m.get(&ep).copied());
            if let Some(vip) = ip_opt {
                return Some(build_dns_a_response(query, vip, 60));
            }
        }
    }

    // 3. Check TTL cache (with singleflight coalescing for concurrent cold lookups of the same
    //    host, e.g. YouTube loading 10 thumbnails from `i.ytimg.com` simultaneously).
    let cache_key = (qname_lc.clone(), qtype);
    if let Some(mut cached) = shared.dns_state.read().ok().and_then(|s| s.get_cached(&cache_key)) {
        if cached.len() >= 2 {
            cached[0] = tx_id[0];
            cached[1] = tx_id[1];
        }
        return Some(cached);
    }

    let wait_notify = {
        let mut inflight = shared
            .inflight_dns
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = inflight.get(&cache_key) {
            Some(Arc::clone(existing))
        } else {
            inflight.insert(cache_key.clone(), Arc::new(Notify::new()));
            None
        }
    };
    let is_leader = wait_notify.is_none();
    if let Some(notify) = wait_notify {
        let _ = tokio::time::timeout(Duration::from_secs(4), notify.notified()).await;
        if let Some(mut cached) = shared.dns_state.read().ok().and_then(|s| s.get_cached(&cache_key))
        {
            if cached.len() >= 2 {
                cached[0] = tx_id[0];
                cached[1] = tx_id[1];
            }
            return Some(cached);
        }
        // Leader failed or timed out without caching. Do NOT resolve independently: when the exit
        // is dead, every follower would repeat the same slow lookup and multiply the load. Answer
        // SERVFAIL (via the wrapper) so the client fails fast and retries.
        return None;
    }
    struct InflightDnsGuard {
        map: Arc<std::sync::Mutex<HashMap<(String, u16), Arc<Notify>>>>,
        key: Option<(String, u16)>,
    }
    impl Drop for InflightDnsGuard {
        fn drop(&mut self) {
            if let Some(key) = self.key.take() {
                if let Some(n) = self
                    .map
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key)
                {
                    n.notify_waiters();
                }
            }
        }
    }
    let _inflight_guard = InflightDnsGuard {
        map: Arc::clone(&shared.inflight_dns),
        key: is_leader.then(|| cache_key.clone()),
    };

    // 4. Clash/Mihomo-style `fallback-filter (geoip: true)` anti-pollution Split DNS:
    //    - Force-exit domains (Google, YouTube, OpenAI, GitHub, X, Telegram, ...) ALWAYS resolve
    //      via Exit Node TCP-DNS (`1.1.1.1:53` / `8.8.8.8:53`), never touching local ISP DNS.
    //    - When `bypass_china_ips` is OFF (pure global mode), everything resolves via Exit Node.
    //    - When `bypass_china_ips` is ON, query domestic DNS (`223.5.5.5:53` -> `119.29.29.29:53`,
    //      ~12ms) FIRST and inspect ALL returned IPv4 A records against our 6,217-CIDR China GeoIP
    //      table (`accepts_domestic_dns_ipv4`):
    //        * If ALL A records are genuine Mainland China IPs (or domain matches explicit
    //          exclude_domains / domestic CN suffix), ACCEPT immediately -> optimal local CN CDN!
    //        * Otherwise (overseas site OR GFW-poisoned non-CN IP OR empty), DISCARD and cleanly
    //          resolve via Exit Node TCP-DNS (`1.1.1.1:53` / `8.8.8.8:53`)!
    let (exit_peer, bypass, force_exit, explicit_direct_domain) = {
        let router = shared
            .exit_router
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let force = is_force_exit_domain(&qname_lc);
        let explicit_direct = !force
            && (domain_matches_suffix(&qname_lc, &router.bypass.exclude_domains)
                || (router.bypass.bypass_china_ips && is_domestic_cn_domain(&qname_lc)));
        (
            router.exit_peer,
            router.bypass.clone(),
            force,
            explicit_direct,
        )
    };

    let (response, resolved_ips) = if let Some(peer) = exit_peer {
        if force_exit || (!bypass.bypass_china_ips && !explicit_direct_domain) {
            let r = query_dns_via_exit_capped(shared, peer, query).await?;
            let ips = extract_dns_a_records(&r);
            (r, ips)
        } else {
            // Try domestic DNS first (~12ms) with tight fail-fast timeouts (450ms / 350ms) so
            // GFW-dropped unlisted overseas domains fall back to Exit DNS immediately instead of
            // stalling 6 seconds.
            let domestic = query_dns_udp_domestic(query, true, shared.bypass_socket_mark).await;
            let accepted_domestic = domestic.and_then(|resp| {
                let ips = extract_dns_a_records(&resp);
                if explicit_direct_domain && !ips.is_empty() {
                    return Some((resp, ips));
                }
                if !ips.is_empty() && ips.iter().all(|ip| bypass.accepts_domestic_dns_ipv4(*ip)) {
                    return Some((resp, ips));
                }
                None
            });
            match accepted_domestic {
                Some(pair) => pair,
                None => {
                    let r = query_dns_via_exit_capped(shared, peer, query).await?;
                    let ips = extract_dns_a_records(&r);
                    (r, ips)
                }
            }
        }
    } else {
        match dns_without_exit(
            shared,
            query,
            force_exit,
            explicit_direct_domain,
            &bypass,
        )
        .await
        {
            Some(pair) => pair,
            None => return None,
        }
    };

    // 5. Cache valid responses (NEVER cache SERVFAIL/REFUSED) + snoop returned IPv4 A records ->
    //    domain mapping (before dropping `_inflight_guard` so coalesced waiters hit the cache).
    if let Some(ttl) = dns_response_cache_ttl(&response) {
        if let Ok(mut st) = shared.dns_state.write() {
            st.put_cached_with_ttl(cache_key, response.clone(), ttl);
            for ip in resolved_ips {
                st.record_ip_domain(ip, &qname_lc);
            }
        }
    }

    Some(response)
}

fn dns_response_cache_ttl(resp: &[u8]) -> Option<Duration> {
    if resp.len() < 12 {
        return None;
    }
    let rcode = resp[3] & 0x0F;
    match rcode {
        0 => Some(DNS_CACHE_TTL),          // NOERROR
        3 => Some(DNS_NXDOMAIN_CACHE_TTL), // NXDOMAIN (short TTL)
        _ => None,                         // SERVFAIL / REFUSED / FORMERR: never cache
    }
}

/// DNS while no exit node is effective. Force-exit names (Google, etc.) get no
/// answer, so they cannot be resolved by the ISP and then connected directly.
/// Domestic names and China-IP answers still resolve locally.
async fn dns_without_exit(
    shared: &StackShared,
    query: &[u8],
    force_exit: bool,
    explicit_direct_domain: bool,
    bypass: &ExitBypassPolicy,
) -> Option<(Vec<u8>, Vec<Ipv4Addr>)> {
    if force_exit || (!explicit_direct_domain && !bypass.bypass_china_ips) {
        return None;
    }
    if explicit_direct_domain {
        let response = query_dns_udp_domestic(query, false, shared.bypass_socket_mark).await?;
        let ips = extract_dns_a_records(&response);
        return Some((response, ips));
    }
    let domestic = query_dns_udp_domestic(query, true, shared.bypass_socket_mark).await?;
    let ips = extract_dns_a_records(&domestic);
    if !ips.is_empty() && ips.iter().all(|ip| bypass.accepts_domestic_dns_ipv4(*ip)) {
        Some((domestic, ips))
    } else {
        None
    }
}

async fn query_dns_udp_domestic(
    query: &[u8],
    fail_fast: bool,
    bypass_mark: Option<u32>,
) -> Option<Vec<u8>> {
    let primary_timeout = if fail_fast {
        Duration::from_millis(450)
    } else {
        Duration::from_millis(2000)
    };
    let fallback_timeout = if fail_fast {
        Duration::from_millis(350)
    } else {
        Duration::from_millis(2000)
    };
    match query_dns_udp_direct(DIRECT_CN_DNS_PRIMARY, query, primary_timeout, bypass_mark).await {
        Some(r) => Some(r),
        None => query_dns_udp_direct(DIRECT_CN_DNS_FALLBACK, query, fallback_timeout, bypass_mark).await,
    }
}

async fn query_dns_via_exit_with_fallback(
    node: &MeshNode,
    exit_peer: EndpointId,
    query: &[u8],
) -> Option<Vec<u8>> {
    match query_dns_tcp_via_exit(node, exit_peer, EXIT_TCP_DNS_PRIMARY, query).await {
        Some(r) => Some(r),
        None => query_dns_tcp_via_exit(node, exit_peer, EXIT_TCP_DNS_FALLBACK, query).await,
    }
}

/// Exit-DNS with its own concurrency cap. When the cap is hit the query fails fast (`None` ->
/// SERVFAIL at the wrapper) instead of queueing behind a dead exit and starving domestic lookups.
async fn query_dns_via_exit_capped(
    shared: &StackShared,
    exit_peer: EndpointId,
    query: &[u8],
) -> Option<Vec<u8>> {
    let _permit = shared.dns_exit_sem.try_acquire().ok()?;
    query_dns_via_exit_with_fallback(&shared.node, exit_peer, query).await
}

async fn query_dns_udp_direct(
    server: &str,
    query: &[u8],
    timeout: Duration,
    bypass_mark: Option<u32>,
) -> Option<Vec<u8>> {
    let sock = bind_direct_udp(bypass_mark).await.ok()?;
    sock.connect(server).await.ok()?;
    sock.send(query).await.ok()?;
    let mut buf = vec![0u8; 1500];
    let n = tokio::time::timeout(timeout, sock.recv(&mut buf))
        .await
        .ok()?
        .ok()?;
    buf.truncate(n);
    Some(buf)
}

async fn query_dns_tcp_via_exit(
    node: &MeshNode,
    exit_peer: EndpointId,
    dns_ip: &str,
    query: &[u8],
) -> Option<Vec<u8>> {
    if query.len() > u16::MAX as usize {
        return None;
    }
    // 0-RTT pipelined DNS-over-TCP via Exit Node: pack `ForwardConnectRequest(dns_ip:53)` and
    // the RFC 1035 TCP-framed DNS query into a single QUIC write, cutting cold DNS RTT in half!
    let mut framed_dns = Vec::with_capacity(2 + query.len());
    framed_dns.extend_from_slice(&(query.len() as u16).to_be_bytes());
    framed_dns.extend_from_slice(query);

    let (mut send, mut recv) = tokio::time::timeout(
        Duration::from_secs(5),
        open_forward_stream_pipelined(
            node,
            exit_peer,
            dns_ip,
            53,
            ForwardPurpose::Exit,
            &framed_dns,
        ),
    )
    .await
    .ok()?
    .ok()?;
    let _ = send.finish();

    tokio::time::timeout(Duration::from_secs(5), await_forward_response(&mut recv))
        .await
        .ok()?
        .ok()?;

    let mut len_buf = [0u8; 2];
    tokio::time::timeout(Duration::from_secs(5), recv.read_exact(&mut len_buf))
        .await
        .ok()?
        .ok()?;
    let resp_len = u16::from_be_bytes(len_buf) as usize;
    if resp_len < 12 || resp_len > 4096 {
        return None;
    }
    let mut resp = vec![0u8; resp_len];
    tokio::time::timeout(Duration::from_secs(5), recv.read_exact(&mut resp))
        .await
        .ok()?
        .ok()?;
    Some(resp)
}

pub fn is_domestic_cn_domain(domain_lc: &str) -> bool {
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

// ============================================================================
// Pure-Rust Wire Helpers (DNS, TLS SNI, IPv4/UDP/ICMP Checksums)
// ============================================================================

fn parse_dns_question(pkt: &[u8]) -> Option<(String, u16)> {
    if pkt.len() < 12 {
        return None;
    }
    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]);
    if qdcount == 0 {
        return None;
    }
    let (name, next) = read_dns_name(pkt, 12)?;
    if next + 4 > pkt.len() {
        return None;
    }
    let qtype = u16::from_be_bytes([pkt[next], pkt[next + 1]]);
    Some((name, qtype))
}

fn read_dns_name(pkt: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut jumped = false;
    let mut end_pos = pos;
    let mut jumps = 0usize;

    loop {
        if pos >= pkt.len() || jumps > 16 {
            return None;
        }
        let len = pkt[pos];
        if len == 0 {
            if !jumped {
                end_pos = pos + 1;
            }
            break;
        }
        if (len & 0xC0) == 0xC0 {
            if pos + 1 >= pkt.len() {
                return None;
            }
            let ptr = (((len & 0x3F) as usize) << 8) | (pkt[pos + 1] as usize);
            if !jumped {
                end_pos = pos + 2;
                jumped = true;
            }
            pos = ptr;
            jumps += 1;
            continue;
        }
        let l = len as usize;
        pos += 1;
        if pos + l > pkt.len() {
            return None;
        }
        let label = std::str::from_utf8(&pkt[pos..pos + l]).ok()?;
        labels.push(label.to_owned());
        pos += l;
    }
    Some((labels.join("."), end_pos))
}

fn extract_dns_a_records(pkt: &[u8]) -> Vec<Ipv4Addr> {
    let mut ips = Vec::new();
    if pkt.len() < 12 {
        return ips;
    }
    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
    let ancount = u16::from_be_bytes([pkt[6], pkt[7]]) as usize;
    let mut pos = 12usize;
    for _ in 0..qdcount {
        let Some((_, next)) = read_dns_name(pkt, pos) else {
            return ips;
        };
        if next + 4 > pkt.len() {
            return ips;
        }
        pos = next + 4;
    }
    for _ in 0..ancount {
        let Some((_, next)) = read_dns_name(pkt, pos) else {
            break;
        };
        if next + 10 > pkt.len() {
            break;
        }
        let rtype = u16::from_be_bytes([pkt[next], pkt[next + 1]]);
        let rclass = u16::from_be_bytes([pkt[next + 2], pkt[next + 3]]);
        let rdlen = u16::from_be_bytes([pkt[next + 8], pkt[next + 9]]) as usize;
        let rdata_start = next + 10;
        if rdata_start + rdlen > pkt.len() {
            break;
        }
        if rtype == 1 && rclass == 1 && rdlen == 4 {
            ips.push(Ipv4Addr::new(
                pkt[rdata_start],
                pkt[rdata_start + 1],
                pkt[rdata_start + 2],
                pkt[rdata_start + 3],
            ));
        }
        pos = rdata_start + rdlen;
    }
    ips
}

fn build_dns_empty_noerror(query: &[u8]) -> Vec<u8> {
    let Some((_, q_end)) = read_dns_name(query, 12) else {
        return Vec::new();
    };
    let end = (q_end + 4).min(query.len());
    let mut out = Vec::with_capacity(end);
    out.extend_from_slice(&query[..end]);
    if out.len() >= 12 {
        out[2] = 0x81; // QR=1, RD=1
        out[3] = 0x80; // RA=1, RCODE=0 (NOERROR)
        out[6] = 0;
        out[7] = 0;
        out[8] = 0;
        out[9] = 0;
        out[10] = 0;
        out[11] = 0;
    }
    out
}

fn build_dns_servfail(query: &[u8]) -> Vec<u8> {
    let mut out = build_dns_empty_noerror(query);
    if out.len() >= 12 {
        out[3] = 0x82; // RA=1, RCODE=2 (SERVFAIL)
    }
    out
}

fn build_dns_a_response(query: &[u8], ip: Ipv4Addr, ttl: u32) -> Vec<u8> {
    let mut out = build_dns_empty_noerror(query);
    if out.len() < 12 {
        return out;
    }
    out[7] = 1; // ANCOUNT = 1
    out.extend_from_slice(&[0xC0, 0x0C]); // Name pointer to offset 12
    out.extend_from_slice(&1u16.to_be_bytes()); // TYPE A
    out.extend_from_slice(&1u16.to_be_bytes()); // CLASS IN
    out.extend_from_slice(&ttl.to_be_bytes());
    out.extend_from_slice(&4u16.to_be_bytes()); // RDLENGTH = 4
    out.extend_from_slice(&ip.octets());
    out
}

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
        let (_from_up_tx, from_up_rx) = mpsc::channel::<Vec<u8>>(4);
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
}
