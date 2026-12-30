//! Optional cross-platform L3 virtual NIC (TUN) over Astmora Mesh QUIC (`ALPN_TUN`).
//!
//! - Disabled by default (opt-in) so unprivileged desktop/server users run zero-privilege Mesh.
//! - Zero external TUN crate dependencies:
//!   - Linux: pure `libc` `/dev/net/tun` (`IFF_TUN | IFF_NO_PI`) + `ip` CLI (100% static musl safe).
//!   - Windows: zero-crate dynamic `LoadLibraryW("wintun.dll")` FFI + `netsh`.
//!   - Tests: `MemoryTun` pair for deterministic, root-free E2E packet forwarding tests.
//! - Security:
//!   - `ALPN_TUN` is accepted ONLY from trusted same-account or same-Mesh-group peers (`is_trusted_mesh()`).
//!   - Every inbound IPv4 packet MUST pass strict source-IP anti-spoofing (`peer_to_ip[remote_peer] == src_ip`)
//!     and match `dst_ip == local_mesh_ip`.

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    net::Ipv4Addr,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, RwLock, Weak,
    },
    time::{Duration, Instant},
};

use bytes::Bytes;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh_base::EndpointId;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, watch, Mutex, Semaphore};
use tracing::{debug, info, trace, warn};

use crate::{
    endpoint::{MeshNode, TunConnectionHandler},
    proto::{
        is_astmora_mesh_ip, ASTMORA_MESH_TUN_MTU, ASTMORA_MESH_TUN_PREFIX_LEN,
        ASTMORA_MESH_VIRTUAL_NET_CIDR,
    },
};

const MAX_TUN_PACKET_BYTES: usize = 4096;
const PEER_TX_QUEUE_DEPTH: usize = 1024;
/// Maximum concurrent framed uni-stream reader tasks spawned per `ALPN_TUN` connection.
const MAX_CONCURRENT_UNI_READERS_PER_CONN: usize = 64;
const HUBNET_PEER_TTL: Duration = Duration::from_secs(300);
const HUBNET_NEG_IP_TTL: Duration = Duration::from_secs(15);
const HUBNET_NEG_PEER_TTL: Duration = Duration::from_secs(30);
const HUBNET_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
const HUBNET_CACHE_MAX_ENTRIES: usize = 4096;
const MAX_CONCURRENT_HUBNET_LOOKUPS: usize = 16;
/// Base backoff after a failed peer dial. It doubles per consecutive failure (up to
/// `PEER_DIAL_BACKOFF_MAX`) and is jittered, so a hub outage does not turn into a request
/// storm: without this, every routed peer retried on its own fixed 2 s timer, i.e. up to
/// `N / 2` hub requests per second.
const PEER_DIAL_BACKOFF_BASE: Duration = Duration::from_secs(2);
/// Upper bound for the per-peer exponential backoff.
const PEER_DIAL_BACKOFF_MAX: Duration = Duration::from_secs(60);
/// Global pause applied to EVERY peer after a dial failure.
///
/// A dial needs the Hub to resolve the peer's addresses, so one Hub outage makes every peer's
/// dial fail. Without a shared pause each peer would keep hammering the Hub independently.
/// While this is set, no peer dials at all; the first peer that gets through clears it again.
const HUB_DIAL_PAUSE: Duration = Duration::from_secs(5);
/// A probe that never reported back (the dialing task died) must not keep the breaker stuck, so
/// a probe older than this is considered dead and may be replaced.
const HUB_DIAL_PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// Upper bound for a single peer dial, so a stalled Hub cannot pin the TX worker forever.
const PEER_DIAL_TIMEOUT: Duration = Duration::from_secs(5);
/// Upper bound for opening / writing the fallback uni-stream to a peer, so a stalled peer can
/// never block the per-peer TX worker (and with it TUN shutdown) forever.
const PEER_UNI_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Error)]
pub enum TunError {
    #[error("TUN I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TUN device closed")]
    Closed,
    #[error("TUN permission denied: {0}")]
    PermissionDenied(String),
    #[error("TUN unsupported on this platform: {0}")]
    Unsupported(String),
    #[error("TUN error: {0}")]
    Other(String),
}

pub type BoxTunFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, TunError>> + Send + 'a>>;

pub trait TunDevice: Send + Sync {
    fn mtu(&self) -> u16;
    fn read_packet<'a>(&'a self, buf: &'a mut [u8]) -> BoxTunFuture<'a, usize>;
    fn write_packet<'a>(&'a self, packet: &'a [u8]) -> BoxTunFuture<'a, ()>;
}

/// Runtime snapshot exposed to local HTTP API, Desktop/Web UI, and CLI `status`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunStatusSnapshot {
    pub enabled: bool,
    pub running: bool,
    #[serde(default)]
    pub interface_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_ip: Option<String>,
    #[serde(default)]
    pub cidr: String,
    #[serde(default)]
    pub mtu: u16,
    #[serde(default)]
    pub peer_count: usize,
    #[serde(default)]
    pub tx_packets: u64,
    #[serde(default)]
    pub rx_packets: u64,
    #[serde(default)]
    pub tx_bytes: u64,
    #[serde(default)]
    pub rx_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// In-memory TUN endpoint paired with a counterpart for deterministic testing without root.
pub struct MemoryTun {
    mtu: u16,
    tx: mpsc::Sender<Vec<u8>>,
    rx: Mutex<mpsc::Receiver<Vec<u8>>>,
}

impl MemoryTun {
    /// Injects a raw IPv4 packet into the peer half (simulating the OS kernel writing to TUN).
    pub async fn inject(&self, packet: Vec<u8>) -> Result<(), TunError> {
        self.tx.send(packet).await.map_err(|_| TunError::Closed)
    }

    /// Reads the next raw IPv4 packet delivered to this end (simulating the OS kernel receiving).
    pub async fn recv(&self) -> Option<Vec<u8>> {
        self.rx.lock().await.recv().await
    }
}

impl TunDevice for MemoryTun {
    fn mtu(&self) -> u16 {
        self.mtu
    }

    fn read_packet<'a>(&'a self, buf: &'a mut [u8]) -> BoxTunFuture<'a, usize> {
        Box::pin(async move {
            let mut rx = self.rx.lock().await;
            let Some(pkt) = rx.recv().await else {
                return Err(TunError::Closed);
            };
            let len = pkt.len().min(buf.len());
            buf[..len].copy_from_slice(&pkt[..len]);
            Ok(len)
        })
    }

    fn write_packet<'a>(&'a self, packet: &'a [u8]) -> BoxTunFuture<'a, ()> {
        let owned = packet.to_vec();
        Box::pin(async move { self.tx.send(owned).await.map_err(|_| TunError::Closed) })
    }
}

/// Creates a connected pair `(router_tun, kernel_harness)` of in-memory TUN devices.
pub fn memory_tun_pair(mtu: u16) -> (MemoryTun, MemoryTun) {
    let (a_tx, b_rx) = mpsc::channel(256);
    let (b_tx, a_rx) = mpsc::channel(256);
    (
        MemoryTun {
            mtu,
            tx: a_tx,
            rx: Mutex::new(a_rx),
        },
        MemoryTun {
            mtu,
            tx: b_tx,
            rx: Mutex::new(b_rx),
        },
    )
}

// ============================================================================
// Platform Native TUN Devices (Zero External Crate Dependencies)
// ============================================================================

#[cfg(unix)]
pub struct FdTunDevice {
    mtu: u16,
    async_fd: tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>,
    #[cfg(target_os = "linux")]
    policy_rule_subnet: Option<(Ipv4Addr, u8)>,
}

#[cfg(unix)]
impl FdTunDevice {
    pub fn from_owned_fd(fd: std::os::fd::OwnedFd, mtu: u16) -> Result<Self, TunError> {
        use std::os::fd::AsRawFd;
        let raw = fd.as_raw_fd();
        unsafe {
            let flags = libc::fcntl(raw, libc::F_GETFL);
            if flags < 0 {
                return Err(TunError::Io(std::io::Error::last_os_error()));
            }
            if libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
                return Err(TunError::Io(std::io::Error::last_os_error()));
            }
        }
        // SAFETY: `OwnedFd` exclusively owns the non-blocking TUN descriptor for the lifetime of `AsyncFd`.
        let async_fd = unsafe { tokio::io::unix::AsyncFd::register(fd) }
            .map_err(|e| TunError::Other(format!("register AsyncFd failed: {e}")))?;
        Ok(Self {
            mtu,
            async_fd,
            #[cfg(target_os = "linux")]
            policy_rule_subnet: None,
        })
    }

    /// Opens a Linux/Android TUN interface (`/dev/net/tun`, falling back to `/dev/tun` on Android)
    /// with `IFF_TUN | IFF_NO_PI`.
    #[cfg(target_os = "linux")]
    pub fn open_linux(if_name: &str, mtu: u16) -> Result<Self, TunError> {
        use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
        const IFF_TUN: libc::c_short = 0x0001;
        const IFF_NO_PI: libc::c_short = 0x1000;
        const TUNSETIFF: libc::c_ulong = 0x4004_54ca;
        const TUNSETPERSIST: libc::c_ulong = 0x4004_54cb;
        const TUNSETOWNER: libc::c_ulong = 0x4004_54cc;

        #[repr(C)]
        struct IfReq {
            ifr_name: [u8; libc::IFNAMSIZ],
            ifr_flags: libc::c_short,
            _pad: [u8; 22],
        }

        let mut last_not_found = None;
        let mut opened_file = None;
        for path in ["/dev/net/tun", "/dev/tun"] {
            match std::fs::OpenOptions::new().read(true).write(true).open(path) {
                Ok(f) => {
                    opened_file = Some(f);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    last_not_found = Some(e);
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    return Err(TunError::PermissionDenied(format!(
                        "无法打开 {path}，请使用 root 或赋予 CAP_NET_ADMIN 权限（{e}）"
                    )));
                }
                Err(e) => return Err(TunError::Io(e)),
            }
        }
        let file = opened_file.ok_or_else(|| {
            TunError::Other(format!(
                "未找到内核 TUN 设备节点（/dev/net/tun 或 /dev/tun）：{}",
                last_not_found
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "not found".to_owned())
            ))
        })?;
        let mut req = IfReq {
            ifr_name: [0u8; libc::IFNAMSIZ],
            ifr_flags: IFF_TUN | IFF_NO_PI,
            _pad: [0u8; 22],
        };
        let bytes = if_name.as_bytes();
        // Reject over-long names instead of truncating: two distinct names that truncate to the
        // same IFNAMSIZ buffer would silently alias one interface.
        if bytes.len() >= libc::IFNAMSIZ {
            return Err(TunError::Other(format!(
                "虚拟网卡接口名过长（最多 {} 字节，不含结尾 NUL）：{}",
                libc::IFNAMSIZ - 1,
                if_name
            )));
        }
        let copy_len = bytes.len();
        req.ifr_name[..copy_len].copy_from_slice(&bytes[..copy_len]);

        // `TUNSETIFF` returns EBUSY while the interface already exists and is still attached to
        // another fd. `astmora0` is persistent, so it outlives the fd that created it, and
        // switching between the mesh-only router and the exit stack can race the previous
        // owner's teardown (which waits for its detached tasks). Retry for ~2 s instead of
        // failing the whole transition.
        const ATTACH_ATTEMPTS: u32 = 40;
        const ATTACH_BACKOFF: Duration = Duration::from_millis(50);
        let mut attempt = 1;
        let ret = loop {
            let ret = unsafe { libc::ioctl(file.as_raw_fd(), TUNSETIFF as _, &mut req) };
            if ret >= 0 {
                break ret;
            }
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::EBUSY) || attempt >= ATTACH_ATTEMPTS {
                if err.kind() == std::io::ErrorKind::PermissionDenied
                    || err.raw_os_error() == Some(libc::EPERM)
                {
                    return Err(TunError::PermissionDenied(format!(
                        "创建虚拟网卡 {if_name} 权限不足，请使用 root 运行或执行 sudo setcap cap_net_admin+ep（{err}）"
                    )));
                }
                return Err(TunError::Io(err));
            }
            attempt += 1;
            std::thread::sleep(ATTACH_BACKOFF);
        };
        let _ = ret;
        // Mark the TUN interface persistent and owned by our effective UID so restarting or
        // upgrading `astmora-server` never destroys `astmora0`, never drops kernel routes, and
        // allows seamless re-attach without disconnecting active SSH/TCP sessions!
        unsafe {
            let euid = libc::geteuid();
            let _ = libc::ioctl(file.as_raw_fd(), TUNSETOWNER as _, euid as libc::c_ulong);
            let _ = libc::ioctl(file.as_raw_fd(), TUNSETPERSIST as _, 1 as libc::c_int);
        }
        let owned = unsafe { OwnedFd::from_raw_fd(file.into_raw_fd()) };
        Self::from_owned_fd(owned, mtu)
    }

    #[cfg(target_os = "linux")]
    fn set_policy_rule_subnet(&mut self, net: Ipv4Addr, prefix_len: u8) {
        self.policy_rule_subnet = Some((net, prefix_len));
    }
}

#[cfg(target_os = "linux")]
impl Drop for FdTunDevice {
    fn drop(&mut self) {
        // Keep persistent TUN & policy rule intact across process restarts so active
        // TCP/SSH connections survive seamlessly. Explicit user disable calls
        // `destroy_persistent_tun(...)` to tear down both the interface and the rule.
        let _ = self.policy_rule_subnet.take();
    }
}

/// Explicitly tears down a persistent Linux TUN interface (`TUNSETPERSIST = 0`) and its
/// policy routing rule. Called ONLY when the user explicitly disables TUN (NOT on restart).
#[cfg(target_os = "linux")]
pub fn destroy_persistent_tun(if_name: &str, self_ip: Option<Ipv4Addr>, prefix_len: u8) {
    use std::os::fd::AsRawFd;
    const IFF_TUN: libc::c_short = 0x0001;
    const IFF_NO_PI: libc::c_short = 0x1000;
    const TUNSETIFF: libc::c_ulong = 0x4004_54ca;
    const TUNSETPERSIST: libc::c_ulong = 0x4004_54cb;

    #[repr(C)]
    struct IfReq {
        ifr_name: [u8; libc::IFNAMSIZ],
        ifr_flags: libc::c_short,
        _pad: [u8; 22],
    }

    let clean = if_name.trim();
    let mut destroyed = false;
    if !clean.is_empty() && clean.len() < libc::IFNAMSIZ {
        let mut opened_file = None;
        for path in ["/dev/net/tun", "/dev/tun"] {
            if let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(path) {
                opened_file = Some(f);
                break;
            }
        }
        if let Some(file) = opened_file {
            let mut req = IfReq {
                ifr_name: [0u8; libc::IFNAMSIZ],
                ifr_flags: IFF_TUN | IFF_NO_PI,
                _pad: [0u8; 22],
            };
            let bytes = clean.as_bytes();
            let n = bytes.len().min(libc::IFNAMSIZ - 1);
            req.ifr_name[..n].copy_from_slice(&bytes[..n]);
            unsafe {
                if libc::ioctl(file.as_raw_fd(), TUNSETIFF as _, &mut req) == 0 {
                    // Fails with EBUSY while another process still holds the device open.
                    destroyed = libc::ioctl(file.as_raw_fd(), TUNSETPERSIST as _, 0 as libc::c_int)
                        == 0;
                }
            }
        }
    }
    let still_present = std::ffi::CString::new(clean)
        .ok()
        .is_some_and(|c_name| unsafe { libc::if_nametoindex(c_name.as_ptr()) != 0 });
    // Only drop the mesh policy rule once the device is really gone: removing it while `astmora0`
    // still exists (e.g. the destroy failed with EBUSY) would send the whole mesh subnet back to
    // the main table, where it has no route.
    if destroyed || !still_present {
        let rule_net: Option<(Ipv4Addr, u8)> = if let Some(ip) = self_ip {
            ipnet::Ipv4Net::new(ip, prefix_len)
                .ok()
                .map(|ov| (ov.trunc().network(), prefix_len))
        } else {
            ASTMORA_MESH_VIRTUAL_NET_CIDR
                .parse::<ipnet::Ipv4Net>()
                .ok()
                .map(|ov| (ov.trunc().network(), ov.prefix_len()))
        };
        if let Some((net, pfx)) = rule_net {
            let _ = netlink_ipv4_policy_rule(false, net, pfx, LINUX_TUN_POLICY_RULE_PRIO);
        }
    } else {
        tracing::warn!(
            interface = %clean,
            "persistent TUN is still in use; keeping the mesh policy rule"
        );
    }
}

#[cfg(not(target_os = "linux"))]
pub fn destroy_persistent_tun(_if_name: &str, _self_ip: Option<Ipv4Addr>, _prefix_len: u8) {}

/// Async wrapper around [`destroy_persistent_tun`] running blocking ioctl/Netlink calls on the
/// blocking pool instead of a tokio worker thread.
pub async fn destroy_persistent_tun_async(
    if_name: &str,
    self_ip: Option<Ipv4Addr>,
    prefix_len: u8,
) {
    let if_name = if_name.to_owned();
    let _ = tokio::task::spawn_blocking(move || {
        destroy_persistent_tun(&if_name, self_ip, prefix_len);
    })
    .await;
}

#[cfg(unix)]
impl TunDevice for FdTunDevice {
    fn mtu(&self) -> u16 {
        self.mtu
    }

    fn read_packet<'a>(&'a self, buf: &'a mut [u8]) -> BoxTunFuture<'a, usize> {
        use std::os::fd::AsRawFd;
        Box::pin(async move {
            loop {
                let mut guard = self.async_fd.readable().await?;
                match guard.try_io(|inner| {
                    let ret = unsafe {
                        libc::read(inner.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len())
                    };
                    if ret < 0 {
                        Err(std::io::Error::last_os_error())
                    } else {
                        Ok(ret as usize)
                    }
                }) {
                    Ok(res) => return res.map_err(TunError::Io),
                    Err(_would_block) => continue,
                }
            }
        })
    }

    fn write_packet<'a>(&'a self, packet: &'a [u8]) -> BoxTunFuture<'a, ()> {
        use std::os::fd::AsRawFd;
        Box::pin(async move {
            loop {
                let mut guard = self.async_fd.writable().await?;
                match guard.try_io(|inner| {
                    let ret = unsafe {
                        libc::write(inner.as_raw_fd(), packet.as_ptr().cast(), packet.len())
                    };
                    if ret < 0 {
                        Err(std::io::Error::last_os_error())
                    } else {
                        Ok(())
                    }
                }) {
                    Ok(res) => return res.map_err(TunError::Io),
                    Err(_would_block) => continue,
                }
            }
        })
    }
}

/// Priority for the `to 10.123.45.0/24 lookup main` IPv4 policy routing rule.
/// Sits above Android `netd` per-interface fwmark rules (`9999..22000`) and below `local` (`0`)
/// so Android apps (and policy-routed Linux hosts) always route `10.123.45.0/24` into `astmora0`.
#[cfg(target_os = "linux")]
const LINUX_TUN_POLICY_RULE_PRIO: u32 = 5000;

#[cfg(target_os = "linux")]
fn ipv4_prefix_mask(prefix_len: u8) -> Ipv4Addr {
    if prefix_len == 0 {
        Ipv4Addr::from(0u32)
    } else if prefix_len >= 32 {
        Ipv4Addr::from(u32::MAX)
    } else {
        Ipv4Addr::from(u32::MAX << (32 - prefix_len))
    }
}

#[cfg(target_os = "linux")]
fn find_linux_ip_binary() -> Option<&'static str> {
    for candidate in ["/usr/sbin/ip", "/sbin/ip", "/usr/bin/ip", "/bin/ip", "/system/bin/ip"] {
        if std::path::Path::new(candidate).exists() {
            return Some(candidate);
        }
    }
    if std::process::Command::new("ip")
        .arg("-V")
        .output()
        .is_ok()
    {
        return Some("ip");
    }
    None
}

/// Zero-dependency Linux `ioctl` TUN configuration (`SIOCSIFMTU`, `SIOCSIFADDR`,
/// `SIOCSIFNETMASK`, `SIOCSIFFLAGS`), used when `iproute2` (`ip`) is absent (e.g. Debian slim
/// Android KernelSU chroot). Linux automatically inserts the connected subnet route in `main`.
#[cfg(target_os = "linux")]
fn configure_linux_tun_ioctl(
    if_name: &str,
    vip: Ipv4Addr,
    prefix_len: u8,
    mtu: u16,
) -> Result<(), TunError> {
    #[repr(C)]
    struct IfReqAddr {
        ifr_name: [u8; libc::IFNAMSIZ],
        ifr_addr: libc::sockaddr_in,
        _pad: [u8; 8],
    }

    #[repr(C)]
    struct IfReqInt {
        ifr_name: [u8; libc::IFNAMSIZ],
        ifr_val: libc::c_int,
        _pad: [u8; 20],
    }

    #[repr(C)]
    struct IfReqFlags {
        ifr_name: [u8; libc::IFNAMSIZ],
        ifr_flags: libc::c_short,
        _pad: [u8; 22],
    }

    let make_name = || -> [u8; libc::IFNAMSIZ] {
        let mut arr = [0u8; libc::IFNAMSIZ];
        let b = if_name.as_bytes();
        let n = b.len().min(libc::IFNAMSIZ - 1);
        arr[..n].copy_from_slice(&b[..n]);
        arr
    };

    let make_sin = |ip: Ipv4Addr| -> libc::sockaddr_in {
        let mut sin: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        sin.sin_family = libc::AF_INET as libc::sa_family_t;
        sin.sin_addr = libc::in_addr {
            s_addr: u32::from_ne_bytes(ip.octets()),
        };
        sin
    };

    let sock = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
    if sock < 0 {
        return Err(TunError::Io(std::io::Error::last_os_error()));
    }
    struct SockGuard(libc::c_int);
    impl Drop for SockGuard {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.0);
            }
        }
    }
    let _guard = SockGuard(sock);

    let map_ioctl_err = |op: &str| -> TunError {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::PermissionDenied
            || err.raw_os_error() == Some(libc::EPERM)
        {
            TunError::PermissionDenied(format!(
                "配置虚拟网卡 {if_name} ({op}) 权限不足（需 root 或 CAP_NET_ADMIN）：{err}"
            ))
        } else {
            TunError::Other(format!("ioctl {op} on {if_name} failed: {err}"))
        }
    };

    // 1. Set MTU (skip privileged ioctl if persistent interface already has the target MTU)
    let mut cur_mtu_req = IfReqInt {
        ifr_name: make_name(),
        ifr_val: 0,
        _pad: [0u8; 20],
    };
    let mtu_matches = unsafe { libc::ioctl(sock, libc::SIOCGIFMTU as _, &mut cur_mtu_req) } == 0
        && cur_mtu_req.ifr_val == mtu as libc::c_int;
    if !mtu_matches {
        let mut mtu_req = IfReqInt {
            ifr_name: make_name(),
            ifr_val: mtu as libc::c_int,
            _pad: [0u8; 20],
        };
        if unsafe { libc::ioctl(sock, libc::SIOCSIFMTU as _, &mut mtu_req) } < 0 {
            return Err(map_ioctl_err("SIOCSIFMTU"));
        }
    }

    // 2. Set IPv4 address (skip privileged ioctl if persistent interface already holds `vip`)
    let mut cur_addr_req = IfReqAddr {
        ifr_name: make_name(),
        ifr_addr: make_sin(Ipv4Addr::UNSPECIFIED),
        _pad: [0u8; 8],
    };
    let want_addr_raw = u32::from_ne_bytes(vip.octets());
    let addr_matches = unsafe { libc::ioctl(sock, libc::SIOCGIFADDR as _, &mut cur_addr_req) } == 0
        && cur_addr_req.ifr_addr.sin_addr.s_addr == want_addr_raw;
    if !addr_matches {
        let mut addr_req = IfReqAddr {
            ifr_name: make_name(),
            ifr_addr: make_sin(vip),
            _pad: [0u8; 8],
        };
        if unsafe { libc::ioctl(sock, libc::SIOCSIFADDR as _, &mut addr_req) } < 0 {
            return Err(map_ioctl_err("SIOCSIFADDR"));
        }
    }

    // 3. Set IPv4 netmask (skip privileged ioctl if persistent interface already has the netmask)
    let want_mask = ipv4_prefix_mask(prefix_len);
    let mut cur_mask_req = IfReqAddr {
        ifr_name: make_name(),
        ifr_addr: make_sin(Ipv4Addr::UNSPECIFIED),
        _pad: [0u8; 8],
    };
    let mask_matches = unsafe { libc::ioctl(sock, libc::SIOCGIFNETMASK as _, &mut cur_mask_req) } == 0
        && cur_mask_req.ifr_addr.sin_addr.s_addr == u32::from_ne_bytes(want_mask.octets());
    if !mask_matches {
        let mut mask_req = IfReqAddr {
            ifr_name: make_name(),
            ifr_addr: make_sin(want_mask),
            _pad: [0u8; 8],
        };
        if unsafe { libc::ioctl(sock, libc::SIOCSIFNETMASK as _, &mut mask_req) } < 0 {
            return Err(map_ioctl_err("SIOCSIFNETMASK"));
        }
    }

    // 4. Bring interface UP + RUNNING (skip privileged ioctl if already UP)
    let mut flags_req = IfReqFlags {
        ifr_name: make_name(),
        ifr_flags: 0,
        _pad: [0u8; 22],
    };
    if unsafe { libc::ioctl(sock, libc::SIOCGIFFLAGS as _, &mut flags_req) } < 0 {
        return Err(map_ioctl_err("SIOCGIFFLAGS"));
    }
    let want_flags = (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
    if (flags_req.ifr_flags & libc::IFF_UP as libc::c_short) == 0 {
        flags_req.ifr_flags |= want_flags;
        if unsafe { libc::ioctl(sock, libc::SIOCSIFFLAGS as _, &mut flags_req) } < 0 {
            return Err(map_ioctl_err("SIOCSIFFLAGS"));
        }
    }
    Ok(())
}

/// Builds a 44-byte `NETLINK_ROUTE` `RTM_NEWRULE` / `RTM_DELRULE` request for
/// `pref <priority> to <dst_net>/<dst_len> lookup main`.
#[cfg(target_os = "linux")]
fn build_netlink_ipv4_rule_msg(
    add: bool,
    dst_net: Ipv4Addr,
    dst_len: u8,
    priority: u32,
) -> [u8; 44] {
    const RTM_NEWRULE: u16 = 32;
    const RTM_DELRULE: u16 = 33;
    const NLM_F_REQUEST: u16 = 0x0001;
    const NLM_F_ACK: u16 = 0x0004;
    const NLM_F_EXCL: u16 = 0x0200;
    const NLM_F_CREATE: u16 = 0x0400;
    const RT_TABLE_MAIN: u8 = 254;
    const FR_ACT_TO_TBL: u8 = 1;
    const FRA_DST: u16 = 1;
    const FRA_PRIORITY: u16 = 6;

    let mut buf = [0u8; 44];
    // nlmsghdr (16 bytes)
    buf[0..4].copy_from_slice(&44u32.to_ne_bytes());
    let msg_type = if add { RTM_NEWRULE } else { RTM_DELRULE };
    let msg_flags = if add {
        NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_EXCL
    } else {
        NLM_F_REQUEST | NLM_F_ACK
    };
    buf[4..6].copy_from_slice(&msg_type.to_ne_bytes());
    buf[6..8].copy_from_slice(&msg_flags.to_ne_bytes());
    buf[8..12].copy_from_slice(&1u32.to_ne_bytes()); // seq
    buf[12..16].copy_from_slice(&0u32.to_ne_bytes()); // pid

    // fib_rule_hdr (12 bytes)
    buf[16] = libc::AF_INET as u8;
    buf[17] = dst_len;
    buf[18] = 0; // src_len
    buf[19] = 0; // tos
    buf[20] = RT_TABLE_MAIN;
    buf[21] = 0;
    buf[22] = 0;
    buf[23] = FR_ACT_TO_TBL;
    buf[24..28].copy_from_slice(&0u32.to_ne_bytes()); // flags

    // rtattr: FRA_DST (8 bytes)
    buf[28..30].copy_from_slice(&8u16.to_ne_bytes());
    buf[30..32].copy_from_slice(&FRA_DST.to_ne_bytes());
    buf[32..36].copy_from_slice(&dst_net.octets());

    // rtattr: FRA_PRIORITY (8 bytes)
    buf[36..38].copy_from_slice(&8u16.to_ne_bytes());
    buf[38..40].copy_from_slice(&FRA_PRIORITY.to_ne_bytes());
    buf[40..44].copy_from_slice(&priority.to_ne_bytes());

    buf
}

/// Adds or removes an IPv4 policy routing rule via raw `AF_NETLINK` (`NETLINK_ROUTE`),
/// requiring zero external `iproute2` binaries inside minimal Android/Debian chroots.
#[cfg(target_os = "linux")]
fn netlink_ipv4_policy_rule(
    add: bool,
    dst_net: Ipv4Addr,
    dst_len: u8,
    priority: u32,
) -> Result<(), std::io::Error> {
    let sock = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM, libc::NETLINK_ROUTE) };
    if sock < 0 {
        return Err(std::io::Error::last_os_error());
    }
    struct NlGuard(libc::c_int);
    impl Drop for NlGuard {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.0);
            }
        }
    }
    let _guard = NlGuard(sock);

    let mut local: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    local.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    if unsafe {
        libc::bind(
            sock,
            (&local as *const libc::sockaddr_nl).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    } < 0
    {
        return Err(std::io::Error::last_os_error());
    }

    let msg = build_netlink_ipv4_rule_msg(add, dst_net, dst_len, priority);
    let mut kernel: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    kernel.nl_family = libc::AF_NETLINK as libc::sa_family_t;

    let sent = unsafe {
        libc::sendto(
            sock,
            msg.as_ptr().cast(),
            msg.len(),
            0,
            (&kernel as *const libc::sockaddr_nl).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if sent < 0 {
        return Err(std::io::Error::last_os_error());
    }

    let rcv_timeo = libc::timeval {
        tv_sec: 3,
        tv_usec: 0,
    };
    unsafe {
        libc::setsockopt(
            sock,
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&rcv_timeo as *const libc::timeval).cast(),
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        );
    }

    let mut reply = [0u8; 256];
    let n = unsafe { libc::recv(sock, reply.as_mut_ptr().cast(), reply.len(), 0) };
    if n < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if n < 20 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "netlink reply too short",
        ));
    }
    let msg_type = u16::from_ne_bytes([reply[4], reply[5]]);
    if msg_type == libc::NLMSG_ERROR as u16 {
        let code = i32::from_ne_bytes([reply[16], reply[17], reply[18], reply[19]]);
        if code == 0 || (add && code == -libc::EEXIST) || (!add && code == -libc::ENOENT) {
            return Ok(());
        }
        return Err(std::io::Error::from_raw_os_error(-code));
    }
    Ok(())
}

/// Linux `SO_MARK` applied to `astmora-server`'s own direct bypass TCP/UDP/CN-DNS sockets in
/// Root transparent exit mode so Netlink policy routing rules never loop them back into `astmora0`.
///
/// MUST live in the upper bits (`>= bit 20`) and NEVER touch the lower 16 bits (`0x0000_ffff`),
/// because Android `netd` reserves bits `0..=15` for `netId` and routes default traffic via
/// `fwmark 0x0/0xffff` (any non-zero lower 16 bits fall through to `FR_ACT_UNREACHABLE`!).
pub const LINUX_EXIT_BYPASS_SOCKET_MARK: u32 = 0x0020_0000;

#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_cap_eff_has_net_admin(status_text: &str) -> bool {
    const CAP_NET_ADMIN_BIT: u32 = 12;
    for line in status_text.lines() {
        let Some(rest) = line.strip_prefix("CapEff:") else {
            continue;
        };
        let hex = rest.trim().trim_start_matches("0x").trim_start_matches("0X");
        if let Ok(bits) = u64::from_str_radix(hex, 16) {
            return (bits & (1u64 << CAP_NET_ADMIN_BIT)) != 0;
        }
    }
    false
}

/// Returns `true` if the current Linux process runs as root (`UID 0`) or carries effective
/// `CAP_NET_ADMIN` (e.g. via `sudo setcap cap_net_admin+ep` or systemd `AmbientCapabilities`).
#[cfg(target_os = "linux")]
pub fn has_linux_cap_net_admin() -> bool {
    if unsafe { libc::geteuid() } == 0 {
        return true;
    }
    std::fs::read_to_string("/proc/self/status")
        .map(|text| parse_cap_eff_has_net_admin(&text))
        .unwrap_or(false)
}

/// Detects whether the current Linux process is running on Android (either natively or inside a
/// Root Debian/Ubuntu chroot where `/system/build.prop` and `ANDROID_ROOT` are absent).
#[cfg(target_os = "linux")]
pub fn detect_is_android_linux() -> bool {
    let host_platform = std::env::var("ASTMORA_HOST_PLATFORM").ok();
    let proc_version = std::fs::read_to_string("/proc/version").ok();
    detect_is_android_from_signals(
        std::path::Path::new("/system/build.prop").exists(),
        std::env::var_os("ANDROID_ROOT").is_some(),
        std::path::Path::new("/data/adb").exists(),
        host_platform.as_deref(),
        proc_version.as_deref(),
    )
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn detect_is_android_from_signals(
    has_build_prop: bool,
    has_android_root_env: bool,
    has_data_adb: bool,
    host_platform_env: Option<&str>,
    proc_version: Option<&str>,
) -> bool {
    if has_build_prop || has_android_root_env || has_data_adb {
        return true;
    }
    if let Some(p) = host_platform_env {
        let lc = p.trim().to_ascii_lowercase();
        if lc == "android" || lc == "harmonyos" {
            return true;
        }
    }
    proc_version.is_some_and(|v| v.to_ascii_lowercase().contains("android"))
}

#[cfg(target_os = "linux")]
const LINUX_EXIT_BYPASS_MARK_MASK: u32 = 0x0020_0000;
#[cfg(target_os = "linux")]
const LINUX_EXIT_ROUTE_TABLE: u8 = 200;
#[cfg(target_os = "linux")]
const LINUX_EXIT_ANCHOR_PRIO: u32 = 5200;
#[cfg(target_os = "linux")]
const LINUX_EXIT_ANCHOR_MARK: u32 = 0xdead_beef;
#[cfg(target_os = "linux")]
const LINUX_EXIT_RULE_BYPASS_MARK_PRIO: u32 = 5010;
#[cfg(target_os = "linux")]
const LINUX_EXIT_RULE_IROH_SPORT_BASE_PRIO: u32 = 5012;
#[cfg(target_os = "linux")]
const LINUX_EXIT_RULE_UNDERLAY_BASE_PRIO: u32 = 5020;
#[cfg(target_os = "linux")]
// DNS capture sits AFTER the bypass-CIDR rules (5130..5169) so queries to LAN / link-local
// resolvers stay on the physical NIC; only DNS to non-bypassed resolvers enters `astmora0`.
const LINUX_EXIT_RULE_DNS_UDP_PRIO: u32 = 5170;
#[cfg(target_os = "linux")]
const LINUX_EXIT_RULE_REMOTE_SUBNET_BASE_PRIO: u32 = 5110;
#[cfg(target_os = "linux")]
const LINUX_EXIT_RULE_BYPASS_CIDR_BASE_PRIO: u32 = 5130;
#[cfg(target_os = "linux")]
const LINUX_EXIT_RULE_CATCH_ALL_PRIO: u32 = 5180;

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Default)]
pub struct LinuxExitRoutingOptions {
    pub local_bypass_cidrs: Vec<crate::bypass::Ipv4Cidr>,
    pub bypass_lan: bool,
    pub remote_subnet_cidrs: Vec<crate::bypass::Ipv4Cidr>,
    pub underlay_bypass_ips: Vec<Ipv4Addr>,
    pub iroh_udp_local_ports: Vec<u16>,
    pub bypass_mark: u32,
    pub is_android: bool,
}

#[cfg(target_os = "linux")]
fn nl_append_rta(buf: &mut Vec<u8>, rta_type: u16, payload: &[u8]) {
    let rta_len = (4 + payload.len()) as u16;
    buf.extend_from_slice(&rta_len.to_ne_bytes());
    buf.extend_from_slice(&rta_type.to_ne_bytes());
    buf.extend_from_slice(payload);
    let pad = (4 - (buf.len() % 4)) % 4;
    buf.resize(buf.len() + pad, 0);
}

#[cfg(target_os = "linux")]
fn build_netlink_default_route_msg(add: bool, table: u8, oif_index: u32) -> Vec<u8> {
    build_netlink_default_route_msg_for_family(add, libc::AF_INET as u8, table, oif_index)
}

#[cfg(target_os = "linux")]
fn build_netlink_default_route_msg_for_family(
    add: bool,
    family: u8,
    table: u8,
    oif_index: u32,
) -> Vec<u8> {
    const RTM_NEWROUTE: u16 = 24;
    const RTM_DELROUTE: u16 = 25;
    const NLM_F_REQUEST: u16 = 0x0001;
    const NLM_F_ACK: u16 = 0x0004;
    const NLM_F_REPLACE: u16 = 0x0100;
    const NLM_F_CREATE: u16 = 0x0400;
    const RTPROT_STATIC: u8 = 4;
    const RT_SCOPE_LINK: u8 = 253;
    const RT_SCOPE_NOWHERE: u8 = 255;
    const RTN_UNICAST: u8 = 1;
    const RTA_OIF: u16 = 4;

    let mut attrs = Vec::with_capacity(8);
    nl_append_rta(&mut attrs, RTA_OIF, &oif_index.to_ne_bytes());

    let total_len = (16 + 12 + attrs.len()) as u32;
    let mut buf = Vec::with_capacity(total_len as usize);
    buf.extend_from_slice(&total_len.to_ne_bytes());
    let msg_type = if add { RTM_NEWROUTE } else { RTM_DELROUTE };
    let msg_flags = if add {
        NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_REPLACE
    } else {
        NLM_F_REQUEST | NLM_F_ACK
    };
    buf.extend_from_slice(&msg_type.to_ne_bytes());
    buf.extend_from_slice(&msg_flags.to_ne_bytes());
    buf.extend_from_slice(&1u32.to_ne_bytes()); // seq
    buf.extend_from_slice(&0u32.to_ne_bytes()); // pid

    // rtmsg (12 bytes): family, dst_len=0, src_len=0, tos=0, table, protocol, scope, type, flags
    buf.push(family);
    buf.push(0); // dst_len = 0 (default 0.0.0.0/0 or ::/0)
    buf.push(0); // src_len
    buf.push(0); // tos
    buf.push(table);
    buf.push(if add { RTPROT_STATIC } else { 0 });
    buf.push(if add { RT_SCOPE_LINK } else { RT_SCOPE_NOWHERE });
    buf.push(if add { RTN_UNICAST } else { 0 });
    buf.extend_from_slice(&0u32.to_ne_bytes()); // rtm_flags
    buf.extend_from_slice(&attrs);
    buf
}

/// Builds an `RTM_DELROUTE` request deleting any default route (`0.0.0.0/0` or `::/0`) in `table`
/// regardless of output interface index (`RTA_OIF` omitted). Used by `sweep_stale_linux_exit_rules`
/// so stale routes left behind by a crashed process are cleaned even if `astmora0` changed ifindex.
#[cfg(target_os = "linux")]
fn build_netlink_del_default_route_any_oif(family: u8, table: u8) -> Vec<u8> {
    const RTM_DELROUTE: u16 = 25;
    const NLM_F_REQUEST: u16 = 0x0001;
    const NLM_F_ACK: u16 = 0x0004;
    const RT_SCOPE_NOWHERE: u8 = 255;

    let total_len: u32 = 16 + 12;
    let mut buf = Vec::with_capacity(total_len as usize);
    buf.extend_from_slice(&total_len.to_ne_bytes());
    buf.extend_from_slice(&RTM_DELROUTE.to_ne_bytes());
    buf.extend_from_slice(&(NLM_F_REQUEST | NLM_F_ACK).to_ne_bytes());
    buf.extend_from_slice(&1u32.to_ne_bytes()); // seq
    buf.extend_from_slice(&0u32.to_ne_bytes()); // pid
    // rtmsg (12 bytes)
    buf.push(family);
    buf.push(0); // dst_len = 0
    buf.push(0); // src_len
    buf.push(0); // tos
    buf.push(table);
    buf.push(0); // protocol = RTPROT_UNSPEC
    buf.push(RT_SCOPE_NOWHERE);
    buf.push(0); // type = RTN_UNSPEC
    buf.extend_from_slice(&0u32.to_ne_bytes()); // rtm_flags
    buf
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
struct NetlinkRuleSpec {
    family: u8,
    dst_len: u8,
    table: u8,
    action: u8,
    attrs: Vec<u8>,
}

#[cfg(target_os = "linux")]
impl NetlinkRuleSpec {
    fn to_msg(&self, add: bool) -> Vec<u8> {
        const RTM_NEWRULE: u16 = 32;
        const RTM_DELRULE: u16 = 33;
        const NLM_F_REQUEST: u16 = 0x0001;
        const NLM_F_ACK: u16 = 0x0004;
        const NLM_F_EXCL: u16 = 0x0200;
        const NLM_F_CREATE: u16 = 0x0400;

        let total_len = (16 + 12 + self.attrs.len()) as u32;
        let mut buf = Vec::with_capacity(total_len as usize);
        buf.extend_from_slice(&total_len.to_ne_bytes());
        let msg_type = if add { RTM_NEWRULE } else { RTM_DELRULE };
        let msg_flags = if add {
            NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_EXCL
        } else {
            NLM_F_REQUEST | NLM_F_ACK
        };
        buf.extend_from_slice(&msg_type.to_ne_bytes());
        buf.extend_from_slice(&msg_flags.to_ne_bytes());
        buf.extend_from_slice(&1u32.to_ne_bytes());
        buf.extend_from_slice(&0u32.to_ne_bytes());

        buf.push(self.family);
        buf.push(self.dst_len);
        buf.push(0); // src_len
        buf.push(0); // tos
        buf.push(self.table);
        buf.push(0); // res1
        buf.push(0); // res2
        buf.push(self.action);
        buf.extend_from_slice(&0u32.to_ne_bytes()); // flags
        buf.extend_from_slice(&self.attrs);
        buf
    }
}

#[cfg(target_os = "linux")]
fn build_linux_exit_rule_specs_with_options(
    opts: &LinuxExitRoutingOptions,
    is_root: bool,
) -> Vec<NetlinkRuleSpec> {
    const RT_TABLE_MAIN: u8 = 254;
    const FR_ACT_TO_TBL: u8 = 1;
    const FR_ACT_GOTO: u8 = 2;
    const FRA_DST: u16 = 1;
    const FRA_GOTO: u16 = 4;
    const FRA_PRIORITY: u16 = 6;
    const FRA_FWMARK: u16 = 10;
    const FRA_FWMASK: u16 = 16;
    const FRA_UID_RANGE: u16 = 20;
    const FRA_IP_PROTO: u16 = 22;
    const FRA_SPORT_RANGE: u16 = 23;
    const FRA_DPORT_RANGE: u16 = 24;

    let mut rules = Vec::new();

    // 1. Anchor rule at prio 5200 (installed FIRST so FRA_GOTO targets exist; removed LAST).
    //    Never matches real traffic (`fwmark 0xdeadbeef/0xffffffff`), so jumped packets continue
    //    into Android `netd` (11000..31000) / Linux `main` (32766) seamlessly.
    {
        let mut attrs = Vec::new();
        nl_append_rta(&mut attrs, FRA_PRIORITY, &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes());
        nl_append_rta(&mut attrs, FRA_FWMARK, &LINUX_EXIT_ANCHOR_MARK.to_ne_bytes());
        nl_append_rta(&mut attrs, FRA_FWMASK, &u32::MAX.to_ne_bytes());
        rules.push(NetlinkRuleSpec {
            family: libc::AF_INET as u8,
            dst_len: 0,
            table: RT_TABLE_MAIN,
            action: FR_ACT_TO_TBL,
            attrs,
        });
    }

    // 2. prio 5010: astmora-server's own marked bypass sockets (direct CN DNS / LAN / CN bypass)
    //    jump past table 200 directly to normal OS/Android routing.
    {
        let mut attrs = Vec::new();
        nl_append_rta(
            &mut attrs,
            FRA_PRIORITY,
            &LINUX_EXIT_RULE_BYPASS_MARK_PRIO.to_ne_bytes(),
        );
        nl_append_rta(&mut attrs, FRA_FWMARK, &opts.bypass_mark.to_ne_bytes());
        nl_append_rta(
            &mut attrs,
            FRA_FWMASK,
            &LINUX_EXIT_BYPASS_MARK_MASK.to_ne_bytes(),
        );
        nl_append_rta(&mut attrs, FRA_GOTO, &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes());
        rules.push(NetlinkRuleSpec {
            family: libc::AF_INET as u8,
            dst_len: 0,
            table: 0,
            action: FR_ACT_GOTO,
            attrs,
        });
    }

    // 3. When running non-root with `CAP_NET_ADMIN`, UID isolation cannot separate `astmora`
    //    underlay traffic from user apps. Exempt `iroh`'s bound UDP QUIC ports via `FRA_SPORT_RANGE`
    //    (prio 5012..5019) and public Hub/Relay/Peer underlay IPs via `/32` (prio 5020..5083) so
    //    the Mesh tunnel itself never loops back into `astmora0`.
    if !is_root {
        let mut ports: Vec<u16> = Vec::new();
        for &p in &opts.iroh_udp_local_ports {
            if p != 0 && !ports.contains(&p) {
                ports.push(p);
                if ports.len() >= 8 {
                    break;
                }
            }
        }
        for (idx, port) in ports.into_iter().enumerate() {
            let prio = LINUX_EXIT_RULE_IROH_SPORT_BASE_PRIO + idx as u32;
            let mut attrs = Vec::new();
            nl_append_rta(&mut attrs, FRA_PRIORITY, &prio.to_ne_bytes());
            nl_append_rta(&mut attrs, FRA_IP_PROTO, &[17u8]);
            let mut sport = [0u8; 4];
            sport[0..2].copy_from_slice(&port.to_ne_bytes());
            sport[2..4].copy_from_slice(&port.to_ne_bytes());
            nl_append_rta(&mut attrs, FRA_SPORT_RANGE, &sport);
            nl_append_rta(&mut attrs, FRA_GOTO, &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes());
            rules.push(NetlinkRuleSpec {
                family: libc::AF_INET as u8,
                dst_len: 0,
                table: 0,
                action: FR_ACT_GOTO,
                attrs,
            });
        }

        let mut underlay: Vec<Ipv4Addr> = Vec::new();
        for &ip in &opts.underlay_bypass_ips {
            if crate::bypass::is_routable_public_ipv4(ip) && !underlay.contains(&ip) {
                underlay.push(ip);
                if underlay.len() >= 64 {
                    break;
                }
            }
        }
        for (idx, ip) in underlay.into_iter().enumerate() {
            let prio = LINUX_EXIT_RULE_UNDERLAY_BASE_PRIO + idx as u32;
            let mut attrs = Vec::new();
            nl_append_rta(&mut attrs, FRA_PRIORITY, &prio.to_ne_bytes());
            nl_append_rta(&mut attrs, FRA_DST, &ip.octets());
            nl_append_rta(&mut attrs, FRA_GOTO, &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes());
            rules.push(NetlinkRuleSpec {
                family: libc::AF_INET as u8,
                dst_len: 32,
                table: 0,
                action: FR_ACT_GOTO,
                attrs,
            });
        }
    }

    // 4. prio 5100: Intercept ALL unmarked IPv4 UDP/53 DNS queries into table 200 -> `astmora0`
    //    anti-pollution Split DNS (which also strips AAAA/HTTPS).
    {
        let mut attrs = Vec::new();
        nl_append_rta(
            &mut attrs,
            FRA_PRIORITY,
            &LINUX_EXIT_RULE_DNS_UDP_PRIO.to_ne_bytes(),
        );
        nl_append_rta(&mut attrs, FRA_IP_PROTO, &[17u8]);
        let mut dport = [0u8; 4];
        dport[0..2].copy_from_slice(&53u16.to_ne_bytes());
        dport[2..4].copy_from_slice(&53u16.to_ne_bytes());
        nl_append_rta(&mut attrs, FRA_DPORT_RANGE, &dport);
        rules.push(NetlinkRuleSpec {
            family: libc::AF_INET as u8,
            dst_len: 0,
            table: LINUX_EXIT_ROUTE_TABLE,
            action: FR_ACT_TO_TBL,
            attrs,
        });
    }

    // 5. prio 5110..5125: Remote advertised SD-WAN subnets route into `astmora0` BEFORE LAN bypass!
    {
        let mut seen_remote: Vec<(Ipv4Addr, u8)> = Vec::new();
        for c in &opts.remote_subnet_cidrs {
            let pair = (c.network, c.prefix_len);
            if !seen_remote.contains(&pair) {
                seen_remote.push(pair);
                if seen_remote.len() >= 16 {
                    break;
                }
            }
        }
        for (idx, (net, prefix_len)) in seen_remote.into_iter().enumerate() {
            let prio = LINUX_EXIT_RULE_REMOTE_SUBNET_BASE_PRIO + idx as u32;
            let mut attrs = Vec::new();
            nl_append_rta(&mut attrs, FRA_PRIORITY, &prio.to_ne_bytes());
            nl_append_rta(&mut attrs, FRA_DST, &net.octets());
            rules.push(NetlinkRuleSpec {
                family: libc::AF_INET as u8,
                dst_len: prefix_len,
                table: LINUX_EXIT_ROUTE_TABLE,
                action: FR_ACT_TO_TBL,
                attrs,
            });
        }
    }

    // 6. prio 5130..5169: Keep multicast, broadcast, link-local, local physical LAN subnets, and
    //    RFC1918 private LANs (when `bypass_lan`) on the physical NIC directly.
    let mut bypass_cidrs: Vec<(Ipv4Addr, u8)> = vec![
        (Ipv4Addr::new(224, 0, 0, 0), 4),
        (Ipv4Addr::new(255, 255, 255, 255), 32),
        (Ipv4Addr::new(169, 254, 0, 0), 16),
    ];
    for c in opts.local_bypass_cidrs.iter().take(16) {
        let pair = (c.network, c.prefix_len);
        if !bypass_cidrs.contains(&pair) {
            bypass_cidrs.push(pair);
        }
    }
    if opts.bypass_lan {
        for pair in [
            (Ipv4Addr::new(10, 0, 0, 0), 8),
            (Ipv4Addr::new(172, 16, 0, 0), 12),
            (Ipv4Addr::new(192, 168, 0, 0), 16),
        ] {
            if !bypass_cidrs.contains(&pair) {
                bypass_cidrs.push(pair);
            }
        }
    }
    for (idx, (net, prefix_len)) in bypass_cidrs.into_iter().take(40).enumerate() {
        let prio = LINUX_EXIT_RULE_BYPASS_CIDR_BASE_PRIO + idx as u32;
        let mut attrs = Vec::new();
        nl_append_rta(&mut attrs, FRA_PRIORITY, &prio.to_ne_bytes());
        nl_append_rta(&mut attrs, FRA_DST, &net.octets());
        nl_append_rta(&mut attrs, FRA_GOTO, &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes());
        rules.push(NetlinkRuleSpec {
            family: libc::AF_INET as u8,
            dst_len: prefix_len,
            table: 0,
            action: FR_ACT_GOTO,
            attrs,
        });
    }

    // 7. prio 5180: Capture remaining IPv4 traffic into table 200 -> `astmora0` (`smoltcp` smart-exit).
    //    - Root / Android Root keeps `FRA_UID_RANGE 1000..=u32::MAX-1` so UID 0 (`astmora-server`) is isolated.
    //    - Non-root desktop with `CAP_NET_ADMIN` captures all traffic (`from all`) since its own
    //      underlay sockets are already exempted at prio 5010 / 5012..5019 / 5020..5083.
    {
        let mut attrs = Vec::new();
        nl_append_rta(
            &mut attrs,
            FRA_PRIORITY,
            &LINUX_EXIT_RULE_CATCH_ALL_PRIO.to_ne_bytes(),
        );
        if is_root {
            let mut uid_range = [0u8; 8];
            uid_range[0..4].copy_from_slice(&1000u32.to_ne_bytes());
            uid_range[4..8].copy_from_slice(&(u32::MAX - 1).to_ne_bytes());
            nl_append_rta(&mut attrs, FRA_UID_RANGE, &uid_range);
        }
        rules.push(NetlinkRuleSpec {
            family: libc::AF_INET as u8,
            dst_len: 0,
            table: LINUX_EXIT_ROUTE_TABLE,
            action: FR_ACT_TO_TBL,
            attrs,
        });
    }

    rules
}

/// Companion `AF_INET6` Netlink policy rules for Root transparent exit mode.
///
/// On dual-stack cellular networks (e.g. China Mobile 5G/4G where `rmnet_data1` ONLY advertises
/// IPv6 DNS servers like `2409:8057:2000::8`!), IPv4-only rules let all carrier DNS and IPv6
/// app traffic bypass `astmora0` completely. These rules:
/// 1. Redirect unmarked IPv6 UDP/53 queries (`netd`) into `table 200` -> `astmora0` Split-DNS.
/// 2. Keep link-local (`fe80::/10`), multicast (`ff00::/8`), and `bypass_mark` untouched.
/// 3. Return immediate `FR_ACT_UNREACHABLE` for user-app IPv6 sockets (UID >= 2000 on Android so
///    `root=0`, `system=1000`, `clatd=1029`, `dns=1051`, `network_stack=1073` keep full IPv6
///    underlay/464XLAT plumbing!) so apps fall back cleanly to IPv4 through `astmora0`.
#[cfg(target_os = "linux")]
fn build_linux_exit_ipv6_rule_specs(
    opts: &LinuxExitRoutingOptions,
    is_root: bool,
    host_has_ipv4_default: bool,
) -> Vec<NetlinkRuleSpec> {
    // Non-root desktop: there is no UID isolation, so a v6 catch-all also hits `astmora`'s own
    // underlay sockets. Install it only when the host still has an IPv4 default route (an
    // IPv6-only host would otherwise lose the Hub and every connection), exempt iroh's bound UDP
    // source ports, and do NOT capture v6 DNS: blocked v6 DNS fast-fails so resolvers retry over
    // IPv4, where the v4 DNS rule captures it into Split-DNS.
    if !is_root && !host_has_ipv4_default {
        return Vec::new();
    }
    const RT_TABLE_MAIN: u8 = 254;
    const FR_ACT_TO_TBL: u8 = 1;
    const FR_ACT_GOTO: u8 = 2;
    const FR_ACT_UNREACHABLE: u8 = 6;
    const FRA_DST: u16 = 1;
    const FRA_GOTO: u16 = 4;
    const FRA_PRIORITY: u16 = 6;
    const FRA_FWMARK: u16 = 10;
    const FRA_FWMASK: u16 = 16;
    const FRA_UID_RANGE: u16 = 20;
    const FRA_IP_PROTO: u16 = 22;
    const FRA_SPORT_RANGE: u16 = 23;
    const FRA_DPORT_RANGE: u16 = 24;

    let fam = libc::AF_INET6 as u8;
    let mut rules = Vec::new();

    // 1. Anchor at prio 5200 (installed FIRST, removed LAST).
    {
        let mut attrs = Vec::new();
        nl_append_rta(&mut attrs, FRA_PRIORITY, &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes());
        nl_append_rta(&mut attrs, FRA_FWMARK, &LINUX_EXIT_ANCHOR_MARK.to_ne_bytes());
        nl_append_rta(&mut attrs, FRA_FWMASK, &u32::MAX.to_ne_bytes());
        rules.push(NetlinkRuleSpec {
            family: fam,
            dst_len: 0,
            table: RT_TABLE_MAIN,
            action: FR_ACT_TO_TBL,
            attrs,
        });
    }

    // 2. prio 5010: bypass_mark jumps past table 200 / unreachable.
    {
        let mut attrs = Vec::new();
        nl_append_rta(
            &mut attrs,
            FRA_PRIORITY,
            &LINUX_EXIT_RULE_BYPASS_MARK_PRIO.to_ne_bytes(),
        );
        nl_append_rta(&mut attrs, FRA_FWMARK, &opts.bypass_mark.to_ne_bytes());
        nl_append_rta(
            &mut attrs,
            FRA_FWMASK,
            &LINUX_EXIT_BYPASS_MARK_MASK.to_ne_bytes(),
        );
        nl_append_rta(&mut attrs, FRA_GOTO, &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes());
        rules.push(NetlinkRuleSpec {
            family: fam,
            dst_len: 0,
            table: 0,
            action: FR_ACT_GOTO,
            attrs,
        });
    }

    // 3. prio 5170: Intercept IPv6 UDP/53 DNS into table 200 -> `astmora0` Split-DNS (root only;
    //    in non-root mode v6 DNS is left to fast-fail so resolvers retry over IPv4).
    if is_root {
        let mut attrs = Vec::new();
        nl_append_rta(
            &mut attrs,
            FRA_PRIORITY,
            &LINUX_EXIT_RULE_DNS_UDP_PRIO.to_ne_bytes(),
        );
        nl_append_rta(&mut attrs, FRA_IP_PROTO, &[17u8]);
        let mut dport = [0u8; 4];
        dport[0..2].copy_from_slice(&53u16.to_ne_bytes());
        dport[2..4].copy_from_slice(&53u16.to_ne_bytes());
        nl_append_rta(&mut attrs, FRA_DPORT_RANGE, &dport);
        rules.push(NetlinkRuleSpec {
            family: fam,
            dst_len: 0,
            table: LINUX_EXIT_ROUTE_TABLE,
            action: FR_ACT_TO_TBL,
            attrs,
        });
    }

    // 3b. prio 5012..5019 (non-root): exempt iroh's bound UDP QUIC source ports so the Mesh
    //     underlay never loops back into `astmora0`.
    if !is_root {
        let mut ports: Vec<u16> = Vec::new();
        for &p in &opts.iroh_udp_local_ports {
            if p != 0 && !ports.contains(&p) {
                ports.push(p);
                if ports.len() >= 8 {
                    break;
                }
            }
        }
        for (idx, port) in ports.into_iter().enumerate() {
            let prio = LINUX_EXIT_RULE_IROH_SPORT_BASE_PRIO + idx as u32;
            let mut attrs = Vec::new();
            nl_append_rta(&mut attrs, FRA_PRIORITY, &prio.to_ne_bytes());
            nl_append_rta(&mut attrs, FRA_IP_PROTO, &[17u8]);
            let mut sport = [0u8; 4];
            sport[0..2].copy_from_slice(&port.to_ne_bytes());
            sport[2..4].copy_from_slice(&port.to_ne_bytes());
            nl_append_rta(&mut attrs, FRA_SPORT_RANGE, &sport);
            nl_append_rta(&mut attrs, FRA_GOTO, &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes());
            rules.push(NetlinkRuleSpec {
                family: fam,
                dst_len: 0,
                table: 0,
                action: FR_ACT_GOTO,
                attrs,
            });
        }
    }

    // 4. prio 5130..5131: Keep IPv6 link-local (fe80::/10) and multicast (ff00::/8) untouched.
    let v6_bypass: [([u8; 16], u8); 2] = [
        ([0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 10),
        ([0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8),
    ];
    for (idx, (net, pfx)) in v6_bypass.into_iter().enumerate() {
        let prio = LINUX_EXIT_RULE_BYPASS_CIDR_BASE_PRIO + idx as u32;
        let mut attrs = Vec::new();
        nl_append_rta(&mut attrs, FRA_PRIORITY, &prio.to_ne_bytes());
        nl_append_rta(&mut attrs, FRA_DST, &net);
        nl_append_rta(&mut attrs, FRA_GOTO, &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes());
        rules.push(NetlinkRuleSpec {
            family: fam,
            dst_len: pfx,
            table: 0,
            action: FR_ACT_GOTO,
            attrs,
        });
    }

    // 5. prio 5180: Fast-fail app IPv6 connections with ENETUNREACH so apps immediately use IPv4
    //    via `astmora0` instead of leaking or hanging on GFW-blocked IPv6.
    //    Root: On Android start at UID 2000 (shell + all apps >= 10000), preserving root(0),
    //    system(1000), clatd(1029) for 464XLAT IPv6-only carriers, dns(1051), and
    //    network_stack(1073); on Linux root start at UID 1000. Non-root has no UID isolation, so
    //    the catch-all applies to every v6 socket (iroh's own ports are exempted at 5012..5019).
    {
        let start_uid: u32 = if opts.is_android { 2000 } else { 1000 };
        let mut attrs = Vec::new();
        nl_append_rta(
            &mut attrs,
            FRA_PRIORITY,
            &LINUX_EXIT_RULE_CATCH_ALL_PRIO.to_ne_bytes(),
        );
        if is_root {
            let mut uid_range = [0u8; 8];
            uid_range[0..4].copy_from_slice(&start_uid.to_ne_bytes());
            uid_range[4..8].copy_from_slice(&(u32::MAX - 1).to_ne_bytes());
            nl_append_rta(&mut attrs, FRA_UID_RANGE, &uid_range);
        }
        rules.push(NetlinkRuleSpec {
            family: fam,
            dst_len: 0,
            table: 0,
            action: FR_ACT_UNREACHABLE,
            attrs,
        });
    }

    rules
}

#[cfg(target_os = "linux")]
#[allow(dead_code)]
fn build_linux_exit_rule_specs(
    local_bypass_cidrs: &[crate::bypass::Ipv4Cidr],
    bypass_mark: u32,
) -> Vec<NetlinkRuleSpec> {
    build_linux_exit_rule_specs_with_options(
        &LinuxExitRoutingOptions {
            local_bypass_cidrs: local_bypass_cidrs.to_vec(),
            bypass_lan: false,
            bypass_mark,
            is_android: true,
            ..Default::default()
        },
        true,
    )
}

#[cfg(target_os = "linux")]
fn netlink_send_raw(msg: &[u8], add: bool) -> Result<(), std::io::Error> {
    let sock = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM, libc::NETLINK_ROUTE) };
    if sock < 0 {
        return Err(std::io::Error::last_os_error());
    }
    struct NlGuard(libc::c_int);
    impl Drop for NlGuard {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.0);
            }
        }
    }
    let _guard = NlGuard(sock);

    let mut local: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    local.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    if unsafe {
        libc::bind(
            sock,
            (&local as *const libc::sockaddr_nl).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    } < 0
    {
        return Err(std::io::Error::last_os_error());
    }

    let mut kernel: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    kernel.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    let sent = unsafe {
        libc::sendto(
            sock,
            msg.as_ptr().cast(),
            msg.len(),
            0,
            (&kernel as *const libc::sockaddr_nl).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if sent < 0 {
        return Err(std::io::Error::last_os_error());
    }

    // Never block forever on a missing kernel ACK: a 3 s receive timeout turns a hang into an error
    // so the caller can roll back instead of stalling TUN setup indefinitely.
    let rcv_timeo = libc::timeval {
        tv_sec: 3,
        tv_usec: 0,
    };
    unsafe {
        libc::setsockopt(
            sock,
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&rcv_timeo as *const libc::timeval).cast(),
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        );
    }

    let mut reply = [0u8; 256];
    let n = unsafe { libc::recv(sock, reply.as_mut_ptr().cast(), reply.len(), 0) };
    if n < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if n < 20 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "netlink reply too short",
        ));
    }
    let msg_type = u16::from_ne_bytes([reply[4], reply[5]]);
    if msg_type == libc::NLMSG_ERROR as u16 {
        let code = i32::from_ne_bytes([reply[16], reply[17], reply[18], reply[19]]);
        if code == 0
            || (add && code == -libc::EEXIST)
            || (!add && (code == -libc::ENOENT || code == -libc::ESRCH))
        {
            return Ok(());
        }
        return Err(std::io::Error::from_raw_os_error(-code));
    }
    Ok(())
}

/// Builds an `RTM_DELRULE` request.
///
/// The kernel matches a delete against the rules whose *specified* attributes are all equal to
/// the ones in the request; attributes left out are wildcards, while `action` and `table` (from
/// the `fib_rule_hdr`) are always compared. That is what lets the sweep below delete only the
/// rules Astmora installed without touching anything the host owns.
#[cfg(target_os = "linux")]
fn build_netlink_del_rule_msg(
    family: u8,
    table: u8,
    action: u8,
    attrs: &[u8],
) -> Vec<u8> {
    const RTM_DELRULE: u16 = 33;
    const NLM_F_REQUEST: u16 = 0x0001;
    const NLM_F_ACK: u16 = 0x0004;

    let total_len = (16 + 12 + attrs.len()) as u32;
    let mut buf = Vec::with_capacity(total_len as usize);
    buf.extend_from_slice(&total_len.to_ne_bytes());
    buf.extend_from_slice(&RTM_DELRULE.to_ne_bytes());
    buf.extend_from_slice(&(NLM_F_REQUEST | NLM_F_ACK).to_ne_bytes());
    buf.extend_from_slice(&1u32.to_ne_bytes()); // seq
    buf.extend_from_slice(&0u32.to_ne_bytes()); // pid
    // fib_rule_hdr
    buf.push(family);
    buf.push(0); // dst_len
    buf.push(0); // src_len
    buf.push(0); // tos
    buf.push(table);
    buf.push(0); // res1
    buf.push(0); // res2
    buf.push(action);
    buf.extend_from_slice(&0u32.to_ne_bytes()); // flags
    buf.extend_from_slice(attrs);
    buf
}

/// Issues one `RTM_DELRULE` or `RTM_DELROUTE` and reports whether an entry was actually removed.
///
/// `Ok(true)` – a matching entry was deleted. `Ok(false)` – nothing matched (already gone).
/// `Err(_)` – the kernel rejected the request for a different reason.
#[cfg(target_os = "linux")]
fn netlink_try_delete_rule(msg: &[u8]) -> Result<bool, std::io::Error> {
    const RTM_DELROUTE: u16 = 25;
    const RTM_DELRULE: u16 = 33;

    let sock = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM, libc::NETLINK_ROUTE) };
    if sock < 0 {
        return Err(std::io::Error::last_os_error());
    }
    struct NlGuard(libc::c_int);
    impl Drop for NlGuard {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.0);
            }
        }
    }
    let _guard = NlGuard(sock);

    let mut local: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    local.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    if unsafe {
        libc::bind(
            sock,
            (&local as *const libc::sockaddr_nl).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    } < 0
    {
        return Err(std::io::Error::last_os_error());
    }

    let mut kernel: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    kernel.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    let sent = unsafe {
        libc::sendto(
            sock,
            msg.as_ptr().cast(),
            msg.len(),
            0,
            (&kernel as *const libc::sockaddr_nl).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if sent < 0 {
        return Err(std::io::Error::last_os_error());
    }

    let rcv_timeo = libc::timeval {
        tv_sec: 3,
        tv_usec: 0,
    };
    unsafe {
        libc::setsockopt(
            sock,
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&rcv_timeo as *const libc::timeval).cast(),
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        );
    }

    let mut reply = [0u8; 256];
    let n = unsafe { libc::recv(sock, reply.as_mut_ptr().cast(), reply.len(), 0) };
    if n < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if n < 20 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "netlink reply too short",
        ));
    }
    let msg_type = u16::from_ne_bytes([reply[4], reply[5]]);
    if msg_type == libc::NLMSG_ERROR as u16 {
        let code = i32::from_ne_bytes([reply[16], reply[17], reply[18], reply[19]]);
        if code == 0 {
            return Ok(true);
        }
        // ENOENT / ESRCH / ENODEV: nothing matched any more. EINVAL: a `goto` whose target rule is
        // already gone — also "nothing left to delete".
        if code == -libc::ENOENT
            || code == -libc::ESRCH
            || code == -libc::EINVAL
            || code == -libc::ENODEV
        {
            return Ok(false);
        }
        return Err(std::io::Error::from_raw_os_error(-code));
    }
    if msg_type == RTM_DELRULE || msg_type == RTM_DELROUTE {
        return Ok(true);
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "unexpected netlink reply for RTM_DELRULE",
    ))
}

/// Removes every policy rule that Astmora's transparent exit installed, and nothing else.
///
/// Call this before installing a fresh rule set, and whenever the exit stack cannot be
/// brought up: a hard crash (SIGKILL / OOM) leaves the rules and the `table 200` default route
/// behind on the persistent TUN, and with no reader on `astmora0` every captured packet is
/// dropped, so the host stays black-holed until something removes them.
///
/// The rules are matched by the signature Astmora itself installs, never by bare priority:
/// every rule we create either targets `table 200`, jumps to our anchor priority, *is* the
/// anchor (unique fwmark), or is the IPv6 fast-fail rule (unique action + priority). A host
/// rule that merely happens to sit inside `5010..=5200` is therefore never removed.
#[cfg(target_os = "linux")]
pub fn sweep_stale_linux_exit_rules() {
    const RT_TABLE_MAIN: u8 = 254;
    const FR_ACT_TO_TBL: u8 = 1;
    const FR_ACT_GOTO: u8 = 2;
    const FR_ACT_UNREACHABLE: u8 = 6;
    const FRA_PRIORITY: u16 = 6;
    const FRA_GOTO: u16 = 4;
    const FRA_FWMARK: u16 = 10;
    const FRA_FWMASK: u16 = 16;

    // Safety valve: the sweep loops until the kernel reports "nothing matched", but never
    // more than this many deletions per signature.
    const MAX_DELETES_PER_SIGNATURE: usize = 128;

    /// Deletes every rule matching one signature, until the kernel says there is no match.
    fn sweep_signature(
        family: u8,
        table: u8,
        action: u8,
        attrs: &[u8],
        label: &'static str,
    ) {
        let msg = build_netlink_del_rule_msg(family, table, action, attrs);
        for _ in 0..MAX_DELETES_PER_SIGNATURE {
            match netlink_try_delete_rule(&msg) {
                Ok(true) => {}
                Ok(false) => return,
                Err(err) => {
                    debug!(%err, family, label, "stale exit rule sweep failed");
                    return;
                }
            }
        }
        debug!(family, label, "stale exit rule sweep hit its per-signature safety limit");
    }

    for family in [libc::AF_INET as u8, libc::AF_INET6 as u8] {
        // 1. Rules that steer traffic into the exit route table (DNS capture, remote advertised
        //    subnets, the IPv4 catch-all).
        sweep_signature(
            family,
            LINUX_EXIT_ROUTE_TABLE,
            FR_ACT_TO_TBL,
            &[],
            "exit route table",
        );

        // 2. Rules that jump past the exit into the anchor priority (bypass-mark socket, the
        //    underlay exemptions, the LAN / multicast bypasses).
        let mut goto_attrs = Vec::with_capacity(8);
        nl_append_rta(
            &mut goto_attrs,
            FRA_GOTO,
            &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes(),
        );
        sweep_signature(family, 0, FR_ACT_GOTO, &goto_attrs, "anchor goto");

        // 3. The anchor itself: the only rule carrying our unique fwmark.
        let mut anchor_attrs = Vec::with_capacity(24);
        nl_append_rta(
            &mut anchor_attrs,
            FRA_PRIORITY,
            &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes(),
        );
        nl_append_rta(
            &mut anchor_attrs,
            FRA_FWMARK,
            &LINUX_EXIT_ANCHOR_MARK.to_ne_bytes(),
        );
        nl_append_rta(
            &mut anchor_attrs,
            FRA_FWMASK,
            &u32::MAX.to_ne_bytes(),
        );
        sweep_signature(
            family,
            RT_TABLE_MAIN,
            FR_ACT_TO_TBL,
            &anchor_attrs,
            "anchor",
        );

        // 4. The IPv6 fast-fail rule (FR_ACT_UNREACHABLE): it carries neither table nor goto, so
        //    it is pinned by its action plus the catch-all priority.
        let mut unreachable_attrs = Vec::with_capacity(8);
        nl_append_rta(
            &mut unreachable_attrs,
            FRA_PRIORITY,
            &LINUX_EXIT_RULE_CATCH_ALL_PRIO.to_ne_bytes(),
        );
        sweep_signature(
            family,
            0,
            FR_ACT_UNREACHABLE,
            &unreachable_attrs,
            "ipv6 fast fail",
        );

        // 5. Also delete any stale IPv4 / IPv6 default routes left in `table 200`, ignoring
        //    ESRCH / ENOENT when no route is present.
        let del_route_msg = build_netlink_del_default_route_any_oif(family, LINUX_EXIT_ROUTE_TABLE);
        for _ in 0..16 {
            match netlink_try_delete_rule(&del_route_msg) {
                Ok(true) => {}
                Ok(false) => break,
                Err(err) => {
                    debug!(%err, family, "stale exit table 200 default route sweep failed");
                    break;
                }
            }
        }
    }
}

/// Async wrapper around [`sweep_stale_linux_exit_rules`] running blocking Netlink calls on the
/// blocking pool instead of a tokio worker thread.
#[cfg(target_os = "linux")]
pub async fn sweep_stale_linux_exit_rules_async() {
    let _ = tokio::task::spawn_blocking(sweep_stale_linux_exit_rules).await;
}

/// True when the host still has an IPv4 default route in the main table (`/proc/net/route`).
#[cfg(target_os = "linux")]
fn host_has_ipv4_default_route() -> bool {
    let Ok(text) = std::fs::read_to_string("/proc/net/route") else {
        return false;
    };
    text.lines().skip(1).any(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // Iface Destination Gateway Flags RefCnt Use Metric Mask ...
        fields.len() >= 8
            && fields[1] == "00000000"
            && fields[7] == "00000000"
            && u32::from_str_radix(fields[3], 16).is_ok_and(|flags| flags & 0x1 != 0)
    })
}

/// RAII guard for Linux / Android Root transparent exit policy routing (`table 200` +
/// `prio 5010..5200` Netlink rules). Automatically removes all installed rules and routes on drop.
#[cfg(target_os = "linux")]
pub struct LinuxExitRoutingGuard {
    oif_index: u32,
    rules: Vec<NetlinkRuleSpec>,
    ipv6_rules: Vec<NetlinkRuleSpec>,
    ipv6_route_installed: bool,
    saved_all_rp_filter: Option<String>,
    active: bool,
}

#[cfg(target_os = "linux")]
impl LinuxExitRoutingGuard {
    pub fn install(
        if_name: &str,
        local_bypass_cidrs: &[crate::bypass::Ipv4Cidr],
        bypass_mark: u32,
    ) -> Result<Self, TunError> {
        let is_android = detect_is_android_linux();
        Self::install_with_options(
            if_name,
            &LinuxExitRoutingOptions {
                local_bypass_cidrs: local_bypass_cidrs.to_vec(),
                bypass_lan: !is_android,
                bypass_mark,
                is_android,
                ..Default::default()
            },
        )
    }

    pub fn install_with_options(
        if_name: &str,
        opts: &LinuxExitRoutingOptions,
    ) -> Result<Self, TunError> {
        let is_root = unsafe { libc::geteuid() } == 0;
        if opts.is_android {
            if !is_root {
                return Err(TunError::PermissionDenied(
                    "Root 透明出口模式需要以 root (UID 0) 身份运行以隔离进程路由环路；非 root 环境请使用 Android 系统 VPN 模式或本地混合代理".to_owned(),
                ));
            }
        } else if !has_linux_cap_net_admin() {
            let exe_hint = std::env::current_exe()
                .ok()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "astmora".to_owned());
            return Err(TunError::PermissionDenied(format!(
                "Linux 桌面端开启 TUN 透明出口需要 CAP_NET_ADMIN 权限（无需 root 运行），可执行一次：sudo setcap cap_net_admin+ep {exe_hint} 并重启服务；或直接使用免权限的「一键开启系统代理」"
            )));
        }
        let c_name = std::ffi::CString::new(if_name.trim())
            .map_err(|_| TunError::Other("invalid TUN interface name".to_owned()))?;
        let oif_index = unsafe { libc::if_nametoindex(c_name.as_ptr()) };
        if oif_index == 0 {
            return Err(TunError::Other(format!(
                "找不到虚拟网卡接口 `{if_name}`（if_nametoindex=0）"
            )));
        }
        // A zero bypass mark would turn the prio-5010 rule into `fwmark 0x0/0x200000`, which matches
        // every packet and silently disables the whole exit while reporting success.
        if opts.bypass_mark == 0 || opts.bypass_mark & !LINUX_EXIT_BYPASS_MARK_MASK != 0 {
            return Err(TunError::Other(format!(
                "无效的旁路套接字标记 0x{:x}：必须非零且只能使用 0x{:x} 这一位",
                opts.bypass_mark, LINUX_EXIT_BYPASS_MARK_MASK
            )));
        }
        // Remove anything a previous (possibly crashed) run left in our priority range so stale
        // rules can never outlive the option set they were built for.
        sweep_stale_linux_exit_rules();

        // Disable strict reverse-path filtering on the TUN interface when privileged so `smoltcp`
        // replies are never dropped as martians. Linux computes `max(all/rp_filter, <if>/rp_filter)`,
        // so when `all/rp_filter` is strict (`1`), relax it to loose (`2`) and restore on teardown.
        let rp_path = format!("/proc/sys/net/ipv4/conf/{}/rp_filter", if_name.trim());
        let _ = std::fs::write(&rp_path, b"0\n");
        let mut saved_all_rp_filter: Option<String> = None;
        if is_root {
            const ALL_RP_PATH: &str = "/proc/sys/net/ipv4/conf/all/rp_filter";
            if let Ok(cur) = std::fs::read_to_string(ALL_RP_PATH) {
                if cur.trim() == "1" && std::fs::write(ALL_RP_PATH, b"2\n").is_ok() {
                    saved_all_rp_filter = Some(cur);
                }
            }
        }

        // Install default route `0.0.0.0/0 dev <if_name> table 200`.
        let route_msg = build_netlink_default_route_msg(true, LINUX_EXIT_ROUTE_TABLE, oif_index);
        netlink_send_raw(&route_msg, true).map_err(|e| {
            if let Some(ref orig) = saved_all_rp_filter {
                let _ = std::fs::write("/proc/sys/net/ipv4/conf/all/rp_filter", orig);
            }
            TunError::Other(format!("写入透明出口路由表 (table 200) 失败：{e}"))
        })?;

        let specs = build_linux_exit_rule_specs_with_options(opts, is_root);
        let mut installed: Vec<NetlinkRuleSpec> = Vec::with_capacity(specs.len());
        for spec in specs {
            let msg = spec.to_msg(true);
            if let Err(err) = netlink_send_raw(&msg, true) {
                // Roll back already installed rules in reverse order (children before anchor) + route.
                for prev in installed.iter().rev() {
                    let _ = netlink_send_raw(&prev.to_msg(false), false);
                }
                let del_route =
                    build_netlink_default_route_msg(false, LINUX_EXIT_ROUTE_TABLE, oif_index);
                let _ = netlink_send_raw(&del_route, false);
                if let Some(ref orig) = saved_all_rp_filter {
                    let _ = std::fs::write("/proc/sys/net/ipv4/conf/all/rp_filter", orig);
                }
                return Err(TunError::Other(format!(
                    "写入透明出口策略路由规则失败：{err}"
                )));
            }
            installed.push(spec);
        }

        // Best-effort companion IPv6 policy rules so dual-stack / IPv6-only cellular DNS routes
        // into `astmora0` Split-DNS (root) and user-app IPv6 connections fast-fail cleanly onto
        // IPv4 instead of leaking past `astmora0`.
        //
        // In non-root `CAP_NET_ADMIN` mode (`!is_root`), no rule references `table 200` (only
        // fast-fail `FR_ACT_UNREACHABLE` rules are installed), so skip writing the unwritable
        // `/proc/sys/net/ipv6/conf/<if>/disable_ipv6` and skip adding the unused `::/0 table 200`
        // route so fast-fail IPv6 rules are still installed cleanly.
        let mut ipv6_installed: Vec<NetlinkRuleSpec> = Vec::new();
        let mut ipv6_route_installed = false;
        let v6_specs =
            build_linux_exit_ipv6_rule_specs(opts, is_root, host_has_ipv4_default_route());
        let v6_needs_route = v6_specs.iter().any(|s| s.table == LINUX_EXIT_ROUTE_TABLE);
        if !v6_specs.is_empty() {
            let mut v6_route_ok = true;
            if v6_needs_route {
                let v6_disable_path =
                    format!("/proc/sys/net/ipv6/conf/{}/disable_ipv6", if_name.trim());
                let _ = std::fs::write(&v6_disable_path, b"0\n");
                let v6_route = build_netlink_default_route_msg_for_family(
                    true,
                    libc::AF_INET6 as u8,
                    LINUX_EXIT_ROUTE_TABLE,
                    oif_index,
                );
                if let Err(err) = netlink_send_raw(&v6_route, true) {
                    debug!(%err, interface = %if_name, "best-effort IPv6 table 200 default route skipped");
                    v6_route_ok = false;
                } else {
                    ipv6_route_installed = true;
                }
            }
            if v6_route_ok {
                let mut v6_failed = false;
                for spec in v6_specs {
                    if let Err(err) = netlink_send_raw(&spec.to_msg(true), true) {
                        debug!(%err, "best-effort IPv6 transparent exit rule skipped; rolling back IPv6 rules");
                        v6_failed = true;
                        break;
                    }
                    ipv6_installed.push(spec);
                }
                if v6_failed {
                    for prev in ipv6_installed.iter().rev() {
                        let _ = netlink_send_raw(&prev.to_msg(false), false);
                    }
                    ipv6_installed.clear();
                    if ipv6_route_installed {
                        let del_v6_route = build_netlink_default_route_msg_for_family(
                            false,
                            libc::AF_INET6 as u8,
                            LINUX_EXIT_ROUTE_TABLE,
                            oif_index,
                        );
                        let _ = netlink_send_raw(&del_v6_route, false);
                        ipv6_route_installed = false;
                    }
                }
            }
        }

        info!(
            interface = %if_name,
            oif_index,
            is_root,
            is_android = opts.is_android,
            rule_count = installed.len(),
            ipv6_rule_count = ipv6_installed.len(),
            "installed Linux transparent exit Netlink routing rules"
        );
        Ok(Self {
            oif_index,
            rules: installed,
            ipv6_rules: ipv6_installed,
            ipv6_route_installed,
            saved_all_rp_filter,
            active: true,
        })
    }

    /// Async wrapper around [`Self::install_with_options`] running blocking Netlink/sysctl calls
    /// on the blocking pool instead of a tokio worker thread.
    pub async fn install_with_options_async(
        if_name: &str,
        opts: &LinuxExitRoutingOptions,
    ) -> Result<Self, TunError> {
        let if_name = if_name.to_owned();
        let opts = opts.clone();
        tokio::task::spawn_blocking(move || Self::install_with_options(&if_name, &opts))
            .await
            .map_err(|err| TunError::Other(format!("Linux exit routing install task failed: {err}")))?
    }

    /// Async wrapper around [`Self::teardown`] running blocking Netlink/sysctl calls on the
    /// blocking pool instead of a tokio worker thread.
    pub async fn teardown_async(&mut self) {
        if !self.active {
            return;
        }
        let detached = Self {
            oif_index: self.oif_index,
            rules: std::mem::take(&mut self.rules),
            ipv6_rules: std::mem::take(&mut self.ipv6_rules),
            ipv6_route_installed: std::mem::take(&mut self.ipv6_route_installed),
            saved_all_rp_filter: self.saved_all_rp_filter.take(),
            active: true,
        };
        self.active = false;
        let _ = tokio::task::spawn_blocking(move || {
            let mut guard = detached;
            guard.teardown();
        })
        .await;
    }

    pub fn teardown(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        // Remove IPv6 companion rules in reverse order (children before anchor) + IPv6 route.
        for spec in self.ipv6_rules.iter().rev() {
            let _ = netlink_send_raw(&spec.to_msg(false), false);
        }
        if self.ipv6_route_installed {
            let del_v6_route = build_netlink_default_route_msg_for_family(
                false,
                libc::AF_INET6 as u8,
                LINUX_EXIT_ROUTE_TABLE,
                self.oif_index,
            );
            let _ = netlink_send_raw(&del_v6_route, false);
            self.ipv6_route_installed = false;
        }
        // Remove child rules in reverse order before removing the prio 5200 anchor rule.
        for spec in self.rules.iter().rev() {
            let _ = netlink_send_raw(&spec.to_msg(false), false);
        }
        let del_route =
            build_netlink_default_route_msg(false, LINUX_EXIT_ROUTE_TABLE, self.oif_index);
        let _ = netlink_send_raw(&del_route, false);
        if let Some(orig) = self.saved_all_rp_filter.take() {
            let _ = std::fs::write("/proc/sys/net/ipv4/conf/all/rp_filter", orig);
        }
        info!(
            oif_index = self.oif_index,
            "removed Linux Root transparent exit Netlink routing rules"
        );
    }
}

#[cfg(target_os = "linux")]
impl Drop for LinuxExitRoutingGuard {
    fn drop(&mut self) {
        self.teardown();
    }
}

#[cfg(target_os = "linux")]
pub fn configure_linux_tun(
    if_name: &str,
    vip: Ipv4Addr,
    prefix_len: u8,
    mtu: u16,
) -> Result<(), TunError> {
    let overlay = ipnet::Ipv4Net::new(vip, prefix_len)
        .map_err(|e| TunError::Other(format!("invalid TUN prefix {vip}/{prefix_len}: {e}")))?
        .trunc();

    // Prefer zero-dependency in-process libc ioctl FIRST:
    // 1) Preserves non-root `CAP_NET_ADMIN` (`sudo setcap cap_net_admin+ep`) which Linux `execve`
    //    would drop when spawning an external `ip` child process;
    // 2) Works identically inside minimal Debian slim Android chroots lacking `iproute2`.
    // Fall back to `ip` CLI only if the ioctl path returns an unexpected error.
    if let Err(ioctl_err) = configure_linux_tun_ioctl(if_name, vip, prefix_len, mtu) {
        if let Some(ip_bin) = find_linux_ip_binary() {
            let run = |args: &[&str]| -> Result<(), TunError> {
                let out = std::process::Command::new(ip_bin).args(args).output()?;
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                    if stderr.contains("Operation not permitted") {
                        return Err(TunError::PermissionDenied(format!(
                            "配置虚拟网卡 {if_name} 权限不足（需 root 或 CAP_NET_ADMIN）：{stderr}"
                        )));
                    }
                    return Err(TunError::Other(format!("{ip_bin} {args:?} failed: {stderr}")));
                }
                Ok(())
            };
            let mtu_str = mtu.to_string();
            let cidr = format!("{vip}/{prefix_len}");
            let overlay_str = overlay.to_string();
            // NO `addr flush` here: flushing the global scope also drops the connected route
            // 10.123.45.0/24 from the main table, so a failure of any later command would leave
            // the interface address-less with no mesh route at all (every mesh packet black-holed)
            // — and even on success there is a window without the mesh route, which breaks the
            // very live sessions the persistent-TUN work is meant to protect. `addr replace` is
            // idempotent and keeps the address (and its route) in place.
            run(&["link", "set", "dev", if_name, "mtu", &mtu_str, "up"])?;
            run(&["addr", "replace", &cidr, "dev", if_name])?;
            run(&["route", "replace", &overlay_str, "dev", if_name])?;
        } else {
            return Err(ioctl_err);
        }
    }

    // Install high-priority policy rule (`pref 5000 to 10.123.45.0/24 lookup main`) so Android
    // `netd` per-network fwmark tables (prio 9999+) and Linux VPN policy tables never hijack
    // virtual Mesh IP traffic away from `astmora0`. Best-effort if kernel lacks policy routing.
    if let Err(err) =
        netlink_ipv4_policy_rule(true, overlay.network(), prefix_len, LINUX_TUN_POLICY_RULE_PRIO)
    {
        debug!(%err, subnet = %overlay, "best-effort Netlink policy routing rule skipped");
    }
    Ok(())
}

/// Windows Wintun zero-crate FFI TUN device (`wintun.dll` loaded dynamically via `LoadLibraryW`).
#[cfg(target_os = "windows")]
pub struct WintunDevice {
    mtu: u16,
    state: Arc<wintun_ffi::SharedState>,
    packets: Mutex<mpsc::Receiver<Vec<u8>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    reader: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "windows")]
mod wintun_ffi {
    use super::TunError;
    use std::ffi::{c_char, c_void};
    use std::path::PathBuf;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::mpsc;

    const RING_CAPACITY: u32 = 0x80_0000; // 8 MiB ring buffer
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_BUFFER_OVERFLOW: i32 = 111;
    const ERROR_ALREADY_EXISTS: i32 = 183;
    const ERROR_NO_MORE_ITEMS: i32 = 259;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WinGuid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    fn deterministic_adapter_guid(name: &str) -> WinGuid {
        let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
        let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
        for (idx, b) in b"astmora-mesh-wintun:"
            .iter()
            .chain(name.as_bytes().iter())
            .enumerate()
        {
            h1 ^= u64::from(*b);
            h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
            h2 ^= u64::from(*b).wrapping_add(idx as u64);
            h2 = h2.wrapping_mul(0x0000_0100_0000_01b3).rotate_left(7);
        }
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&h1.to_le_bytes());
        bytes[8..].copy_from_slice(&h2.to_le_bytes());
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        WinGuid {
            data1: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            data2: u16::from_le_bytes([bytes[4], bytes[5]]),
            data3: u16::from_le_bytes([bytes[6], bytes[7]]),
            data4: [
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15],
            ],
        }
    }

    pub(super) type AdapterHandle = *mut c_void;
    pub(super) type SessionHandle = *mut c_void;
    type CreateAdapter =
        unsafe extern "system" fn(*const u16, *const u16, *const c_void) -> AdapterHandle;
    type OpenAdapter = unsafe extern "system" fn(*const u16) -> AdapterHandle;
    type CloseAdapter = unsafe extern "system" fn(AdapterHandle);
    type StartSession = unsafe extern "system" fn(AdapterHandle, u32) -> SessionHandle;
    type EndSession = unsafe extern "system" fn(SessionHandle);
    type GetReadWaitEvent = unsafe extern "system" fn(SessionHandle) -> *mut c_void;
    type ReceivePacket = unsafe extern "system" fn(SessionHandle, *mut u32) -> *mut u8;
    type ReleaseReceivePacket = unsafe extern "system" fn(SessionHandle, *const u8);
    type AllocateSendPacket = unsafe extern "system" fn(SessionHandle, u32) -> *mut u8;
    type SendPacket = unsafe extern "system" fn(SessionHandle, *const u8);

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(path: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    }

    pub(super) struct Api {
        pub(super) create_adapter: CreateAdapter,
        pub(super) open_adapter: OpenAdapter,
        pub(super) close_adapter: CloseAdapter,
        pub(super) start_session: StartSession,
        pub(super) end_session: EndSession,
        pub(super) get_read_wait_event: GetReadWaitEvent,
        pub(super) receive_packet: ReceivePacket,
        pub(super) release_receive_packet: ReleaseReceivePacket,
        pub(super) allocate_send_packet: AllocateSendPacket,
        pub(super) send_packet: SendPacket,
    }
    unsafe impl Send for Api {}
    unsafe impl Sync for Api {}

    pub(super) struct SharedState {
        pub(super) api: Arc<Api>,
        pub(super) adapter: AdapterHandle,
        pub(super) session: SessionHandle,
        pub(super) event: *mut c_void,
    }
    unsafe impl Send for SharedState {}
    unsafe impl Sync for SharedState {}

    impl Drop for SharedState {
        fn drop(&mut self) {
            unsafe {
                if !self.session.is_null() {
                    (self.api.end_session)(self.session);
                }
                if !self.adapter.is_null() {
                    (self.api.close_adapter)(self.adapter);
                }
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn find_wintun_dll() -> Result<PathBuf, TunError> {
        // Security: NEVER load a relative `"wintun.dll"` from CWD (prevents DLL hijacking when
        // running elevated). Only search absolute, trusted installation / system directories.
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                for rel in [
                    "wintun.dll",
                    "astmora-wintun.dll",
                    r"drivers\wintun.dll",
                    r"drivers\wintun\amd64\wintun.dll",
                ] {
                    let p = dir.join(rel);
                    if p.is_absolute() && p.is_file() {
                        return Ok(p);
                    }
                }
            }
        }
        let program_files = std::env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        let system_root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        for candidate in [
            program_files.join("Astmora").join("wintun.dll"),
            program_files.join("AstmoraLink").join("wintun.dll"),
            system_root.join("System32").join("wintun.dll"),
        ] {
            if candidate.is_absolute() && candidate.is_file() {
                return Ok(candidate);
            }
        }
        Err(TunError::Other(
            "未找到 wintun.dll，请升级至包含 Wintun 驱动的 Astmora 安装包".into(),
        ))
    }

    pub(super) fn create_state(name: &str) -> Result<Arc<SharedState>, TunError> {
        let dll_path = find_wintun_dll()?;
        let module = unsafe { LoadLibraryW(wide(&dll_path.to_string_lossy()).as_ptr()) };
        if module.is_null() {
            return Err(TunError::Other(format!(
                "LoadLibraryW({}) failed: {}",
                dll_path.display(),
                std::io::Error::last_os_error()
            )));
        }
        macro_rules! proc {
            ($sym:literal, $ty:ty) => {{
                let addr = unsafe { GetProcAddress(module, concat!($sym, "\0").as_ptr().cast()) };
                if addr.is_null() {
                    return Err(TunError::Other(format!("wintun.dll missing export {}", $sym)));
                }
                unsafe { std::mem::transmute::<*mut c_void, $ty>(addr) }
            }};
        }
        let api = Arc::new(Api {
            create_adapter: proc!("WintunCreateAdapter", CreateAdapter),
            open_adapter: proc!("WintunOpenAdapter", OpenAdapter),
            close_adapter: proc!("WintunCloseAdapter", CloseAdapter),
            start_session: proc!("WintunStartSession", StartSession),
            end_session: proc!("WintunEndSession", EndSession),
            get_read_wait_event: proc!("WintunGetReadWaitEvent", GetReadWaitEvent),
            receive_packet: proc!("WintunReceivePacket", ReceivePacket),
            release_receive_packet: proc!("WintunReleaseReceivePacket", ReleaseReceivePacket),
            allocate_send_packet: proc!("WintunAllocateSendPacket", AllocateSendPacket),
            send_packet: proc!("WintunSendPacket", SendPacket),
        });

        let wname = wide(name);
        let wtype = wide("AstmoraMesh");
        let guid = deterministic_adapter_guid(name);
        let mut adapter = ptr::null_mut();
        let mut last_create_err: Option<std::io::Error> = None;

        for attempt in 0..8 {
            adapter = unsafe {
                (api.create_adapter)(
                    wname.as_ptr(),
                    wtype.as_ptr(),
                    (&guid as *const WinGuid).cast::<c_void>(),
                )
            };
            if !adapter.is_null() {
                break;
            }
            let err = std::io::Error::last_os_error();
            let code = err.raw_os_error();
            if code == Some(ERROR_ACCESS_DENIED) {
                return Err(TunError::PermissionDenied(format!(
                    "权限不足，请以管理员身份运行 Astmora 以启用虚拟网卡 ({err})"
                )));
            }
            if code == Some(ERROR_ALREADY_EXISTS) {
                let opened = unsafe { (api.open_adapter)(wname.as_ptr()) };
                if !opened.is_null() {
                    adapter = opened;
                    break;
                }
            }
            last_create_err = Some(err);
            if attempt < 7 {
                std::thread::sleep(Duration::from_millis((200 + attempt as u64 * 50).min(500)));
            }
        }
        if adapter.is_null() {
            adapter = unsafe { (api.open_adapter)(wname.as_ptr()) };
        }
        if adapter.is_null() {
            let err_str = match last_create_err {
                Some(e) => e.to_string(),
                None => std::io::Error::last_os_error().to_string(),
            };
            return Err(TunError::Other(format!(
                "WintunCreateAdapter({name}) failed: {err_str}"
            )));
        }
        let session = unsafe { (api.start_session)(adapter, RING_CAPACITY) };
        if session.is_null() {
            unsafe { (api.close_adapter)(adapter) };
            return Err(TunError::Other(format!(
                "WintunStartSession failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        let event = unsafe { (api.get_read_wait_event)(session) };
        Ok(Arc::new(SharedState {
            api,
            adapter,
            session,
            event,
        }))
    }

    pub(super) fn receive_loop(
        state: Arc<SharedState>,
        tx: mpsc::Sender<Vec<u8>>,
        stop: Arc<AtomicBool>,
    ) {
        while !stop.load(Ordering::Acquire) {
            let mut size = 0u32;
            let ptr = unsafe { (state.api.receive_packet)(state.session, &mut size) };
            if !ptr.is_null() {
                let pkt = unsafe { std::slice::from_raw_parts(ptr, size as usize).to_vec() };
                unsafe { (state.api.release_receive_packet)(state.session, ptr) };
                if let Err(mpsc::error::TrySendError::Closed(_)) = tx.try_send(pkt) {
                    return;
                }
                continue;
            }
            match std::io::Error::last_os_error().raw_os_error() {
                Some(ERROR_NO_MORE_ITEMS) => {
                    if state.event.is_null() {
                        std::thread::sleep(Duration::from_millis(10));
                    } else {
                        let w = unsafe { WaitForSingleObject(state.event, 50) };
                        if w != 0 && w != WAIT_TIMEOUT {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                }
                _ => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    pub(super) fn write_packet(state: &SharedState, pkt: &[u8]) -> Result<(), TunError> {
        if pkt.is_empty() {
            return Ok(());
        }
        let dst = unsafe { (state.api.allocate_send_packet)(state.session, pkt.len() as u32) };
        if !dst.is_null() {
            unsafe {
                ptr::copy_nonoverlapping(pkt.as_ptr(), dst, pkt.len());
                (state.api.send_packet)(state.session, dst);
            }
            return Ok(());
        }
        if std::io::Error::last_os_error().raw_os_error() == Some(ERROR_BUFFER_OVERFLOW) {
            return Ok(());
        }
        Err(TunError::Io(std::io::Error::last_os_error()))
    }
}

#[cfg(target_os = "windows")]
impl WintunDevice {
    pub fn open_windows(if_name: &str, mtu: u16) -> Result<Self, TunError> {
        let state = wintun_ffi::create_state(if_name)?;
        let (tx, rx) = mpsc::channel(4096);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let st = state.clone();
        let sp = stop.clone();
        let reader = std::thread::Builder::new()
            .name("astmora-mesh-wintun-rx".into())
            .spawn(move || wintun_ffi::receive_loop(st, tx, sp))?;
        Ok(Self {
            mtu,
            state,
            packets: Mutex::new(rx),
            stop,
            reader: Some(reader),
        })
    }
}

#[cfg(target_os = "windows")]
impl Drop for WintunDevice {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(h) = self.reader.take() {
            let _ = h.join();
        }
    }
}

#[cfg(target_os = "windows")]
impl TunDevice for WintunDevice {
    fn mtu(&self) -> u16 {
        self.mtu
    }

    fn read_packet<'a>(&'a self, buf: &'a mut [u8]) -> BoxTunFuture<'a, usize> {
        Box::pin(async move {
            let Some(pkt) = self.packets.lock().await.recv().await else {
                return Err(TunError::Closed);
            };
            let len = pkt.len().min(buf.len());
            buf[..len].copy_from_slice(&pkt[..len]);
            Ok(len)
        })
    }

    fn write_packet<'a>(&'a self, packet: &'a [u8]) -> BoxTunFuture<'a, ()> {
        let state = self.state.clone();
        let pkt = packet.to_vec();
        Box::pin(async move { wintun_ffi::write_packet(&state, &pkt) })
    }
}

#[cfg(target_os = "windows")]
fn prefix_mask_ipv4(prefix_len: u8) -> Ipv4Addr {
    if prefix_len == 0 {
        Ipv4Addr::from(0u32)
    } else if prefix_len >= 32 {
        Ipv4Addr::from(u32::MAX)
    } else {
        Ipv4Addr::from(u32::MAX << (32 - prefix_len))
    }
}

#[cfg(target_os = "windows")]
pub fn configure_windows_tun(
    if_name: &str,
    vip: Ipv4Addr,
    prefix_len: u8,
    mtu: u16,
) -> Result<(), TunError> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let vip_str = vip.to_string();
    let mask_str = prefix_mask_ipv4(prefix_len).to_string();
    let name_arg = format!("name={if_name}");
    let mut last_err = String::new();
    for attempt in 0..8 {
        let out = std::process::Command::new("netsh")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "interface",
                "ipv4",
                "set",
                "address",
                &name_arg,
                "static",
                &vip_str,
                &mask_str,
            ])
            .output()?;
        if out.status.success() {
            last_err.clear();
            break;
        }
        last_err = format!(
            "{} {}",
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
        if attempt < 7 {
            std::thread::sleep(Duration::from_millis(400));
        }
    }
    if !last_err.is_empty() {
        return Err(TunError::Other(format!("netsh set address failed: {last_err}")));
    }
    let mtu_arg = format!("mtu={mtu}");
    let _ = std::process::Command::new("netsh")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "interface",
            "ipv4",
            "set",
            "subinterface",
            if_name,
            &mtu_arg,
            "store=active",
        ])
        .output();
    Ok(())
}

/// Returns `true` when the current Windows process holds elevated administrator privileges.
#[cfg(target_os = "windows")]
pub fn is_windows_elevated() -> bool {
    use std::ffi::{c_char, c_void};
    type IsUserAnAdminFn = unsafe extern "system" fn() -> i32;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(path: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }

    let wide: Vec<u16> = "shell32.dll\0".encode_utf16().collect();
    unsafe {
        let module = LoadLibraryW(wide.as_ptr());
        if module.is_null() {
            return false;
        }
        let sym = GetProcAddress(module, b"IsUserAnAdmin\0".as_ptr().cast());
        let elevated = if !sym.is_null() {
            let func: IsUserAnAdminFn = std::mem::transmute(sym);
            func() != 0
        } else {
            false
        };
        let _ = FreeLibrary(module);
        elevated
    }
}

#[cfg(target_os = "windows")]
#[derive(Clone, Debug, Default)]
pub struct WindowsExitRoutingOptions {
    pub bypass_lan: bool,
    pub bypass_china_ips: bool,
    pub exclude_cidrs: Vec<crate::bypass::Ipv4Cidr>,
    pub remote_subnet_cidrs: Vec<crate::bypass::Ipv4Cidr>,
    pub underlay_bypass_ips: Vec<Ipv4Addr>,
}

/// RAII guard for Windows Wintun transparent exit split routing (`0.0.0.0/1` + `128.0.0.0/1`),
/// bypass routes (`LAN` / `geoip:cn` / underlay `/32` via physical gateway), and Split DNS
/// (`198.18.0.2`, aligned with `exit_stack::VIRTUAL_VPN_DNS_IP`). Restores all owned routes on
/// teardown or `Drop`.
#[cfg(target_os = "windows")]
pub struct WindowsExitRoutingGuard {
    tun_idx: u32,
    phys_idx: u32,
    owned_bypass_routes: Vec<crate::bypass::Ipv4Cidr>,
    owned_subnet_routes: Vec<crate::bypass::Ipv4Cidr>,
    active: bool,
}

#[cfg(target_os = "windows")]
mod win_exit_routes {
    use super::*;
    use crate::bypass::Ipv4Cidr;
    use std::collections::HashSet;
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MibIpForwardRow {
        dw_forward_dest: u32,
        dw_forward_mask: u32,
        dw_forward_policy: u32,
        dw_forward_next_hop: u32,
        dw_forward_if_index: u32,
        dw_forward_type: u32,
        dw_forward_proto: u32,
        dw_forward_age: u32,
        dw_forward_next_hop_as: u32,
        dw_forward_metric1: u32,
        dw_forward_metric2: u32,
        dw_forward_metric3: u32,
        dw_forward_metric4: u32,
        dw_forward_metric5: u32,
    }

    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetIpForwardTable(table: *mut u8, size: *mut u32, order: i32) -> u32;
        fn ConvertInterfaceAliasToLuid(alias: *const u16, luid: *mut u64) -> u32;
        fn ConvertInterfaceLuidToIndex(luid: *const u64, index: *mut u32) -> u32;
    }

    pub(super) fn lookup_interface_index(alias: &str) -> Option<u32> {
        let wide: Vec<u16> = alias.encode_utf16().chain(Some(0)).collect();
        let mut luid = 0u64;
        let rc = unsafe { ConvertInterfaceAliasToLuid(wide.as_ptr(), &mut luid) };
        if rc != 0 {
            return None;
        }
        let mut idx = 0u32;
        let rc = unsafe { ConvertInterfaceLuidToIndex(&luid, &mut idx) };
        if rc == 0 && idx > 0 {
            Some(idx)
        } else {
            None
        }
    }

    fn read_forward_rows() -> Result<Vec<MibIpForwardRow>, String> {
        let mut size = 0u32;
        unsafe { GetIpForwardTable(std::ptr::null_mut(), &mut size, 0) };
        if size == 0 {
            return Err("GetIpForwardTable 返回空表".to_owned());
        }
        let mut buf = vec![0u8; size as usize + 4096];
        let mut cap = buf.len() as u32;
        let rc = unsafe { GetIpForwardTable(buf.as_mut_ptr(), &mut cap, 0) };
        if rc != 0 {
            return Err(format!("GetIpForwardTable 失败: error={rc}"));
        }
        if buf.len() < 4 {
            return Ok(Vec::new());
        }
        let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let row_size = std::mem::size_of::<MibIpForwardRow>();
        let max_count = (buf.len().saturating_sub(4)) / row_size;
        let actual = count.min(max_count);
        let ptr = unsafe { buf.as_ptr().add(4) as *const MibIpForwardRow };
        let slice = unsafe { std::slice::from_raw_parts(ptr, actual) };
        Ok(slice.to_vec())
    }

    fn dotted_ne(v: u32) -> String {
        let b = v.to_ne_bytes();
        format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
    }

    pub(super) fn discover_physical_gateway(tun_ifindex: u32) -> Result<(u32, String), String> {
        let rows = read_forward_rows()?;
        let best = rows
            .iter()
            .filter(|r| {
                r.dw_forward_dest == 0
                    && r.dw_forward_mask == 0
                    && r.dw_forward_next_hop != 0
                    && r.dw_forward_if_index != 0
                    && r.dw_forward_if_index != tun_ifindex
            })
            .min_by_key(|r| (r.dw_forward_metric1, r.dw_forward_if_index))
            .ok_or_else(|| "Windows 未检测到可用的物理默认网卡网关".to_owned())?;
        Ok((best.dw_forward_if_index, dotted_ne(best.dw_forward_next_hop)))
    }

    pub(super) fn local_direct_subnets(tun_idx: u32) -> Vec<Ipv4Cidr> {
        let Ok(rows) = read_forward_rows() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for r in rows {
            if r.dw_forward_type != 3 || (tun_idx != 0 && r.dw_forward_if_index == tun_idx) {
                continue;
            }
            let mask_host = u32::from_be_bytes(r.dw_forward_mask.to_ne_bytes());
            let pfx = mask_host.leading_ones();
            if !(8..=30).contains(&pfx) || mask_host != (u32::MAX << (32 - pfx)) {
                continue;
            }
            let dest_host = u32::from_be_bytes(r.dw_forward_dest.to_ne_bytes());
            let Ok(cidr) = Ipv4Cidr::new(Ipv4Addr::from(dest_host), pfx as u8) else {
                continue;
            };
            let [a, b, _, _] = cidr.network.octets();
            if a == 0
                || a == 127
                || (a == 169 && b == 254)
                || (a == 100 && (64..=127).contains(&b))
                || a >= 224
            {
                continue;
            }
            if !out.contains(&cidr) {
                out.push(cidr);
            }
        }
        out.sort_unstable();
        out
    }

    pub(super) fn existing_route_cidrs_on(if_index: u32) -> HashSet<Ipv4Cidr> {
        let Ok(rows) = read_forward_rows() else {
            return HashSet::new();
        };
        let mut out = HashSet::new();
        for r in rows {
            if r.dw_forward_if_index != if_index {
                continue;
            }
            let mask_host = u32::from_be_bytes(r.dw_forward_mask.to_ne_bytes());
            if mask_host == 0 {
                continue;
            }
            let pfx = mask_host.leading_ones();
            if !(2..=32).contains(&pfx) || mask_host != (u32::MAX << (32 - pfx)) {
                continue;
            }
            let dest_host = u32::from_be_bytes(r.dw_forward_dest.to_ne_bytes());
            if let Ok(c) = Ipv4Cidr::new(Ipv4Addr::from(dest_host), pfx as u8) {
                out.insert(c);
            }
        }
        out
    }

    pub(super) fn has_split_routes(tun_idx: u32) -> bool {
        let Ok(rows) = read_forward_rows() else {
            return false;
        };
        let mut has_low = false;
        let mut has_high = false;
        for r in rows {
            if r.dw_forward_if_index != tun_idx {
                continue;
            }
            let dest_host = u32::from_be_bytes(r.dw_forward_dest.to_ne_bytes());
            let mask_host = u32::from_be_bytes(r.dw_forward_mask.to_ne_bytes());
            if dest_host == 0 && mask_host == 0x8000_0000 {
                has_low = true;
            } else if dest_host == 0x8000_0000 && mask_host == 0x8000_0000 {
                has_high = true;
            }
        }
        has_low && has_high
    }

    pub(super) fn flush_dns_cache() {
        let _ = Command::new("ipconfig")
            .arg("/flushdns")
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    pub(super) fn run_netsh_script(script: &str) -> Result<(), String> {
        if script.trim().is_empty() {
            return Ok(());
        }
        let mut child = Command::new("netsh")
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("启动 netsh 失败: {e}"))?;
        let bytes = script.as_bytes().to_vec();
        let writer = child.stdin.take().map(|mut stdin| {
            std::thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
            })
        });
        let out = child
            .wait_with_output()
            .map_err(|e| format!("等待 netsh 失败: {e}"))?;
        if let Some(handle) = writer {
            let _ = handle.join();
        }
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }

    /// Matches `exit_stack::VIRTUAL_VPN_DNS_IP` (`198.18.0.2`) so Split-DNS + DoT/DoH fast-RST
    /// work consistently on Windows Wintun.
    const WIN_VIRTUAL_DNS_IP: &str = "198.18.0.2";

    pub(super) fn install_script(tun_idx: u32) -> String {
        format!(
            "interface ipv4 set interface interface={tun_idx} metric=3 store=active\r\n\
             interface ipv4 set dnsservers name={tun_idx} source=static address={WIN_VIRTUAL_DNS_IP} register=none validate=no\r\n\
             interface ipv4 add route prefix={WIN_VIRTUAL_DNS_IP}/32 interface={tun_idx} metric=1 store=active\r\n\
             interface ipv4 add route prefix=0.0.0.0/1 interface={tun_idx} metric=5 store=active\r\n\
             interface ipv4 add route prefix=128.0.0.0/1 interface={tun_idx} metric=5 store=active\r\n"
        )
    }

    pub(super) fn teardown_script(tun_idx: u32) -> String {
        format!(
            "interface ipv4 delete route prefix=0.0.0.0/1 interface={tun_idx} store=active\r\n\
             interface ipv4 delete route prefix=128.0.0.0/1 interface={tun_idx} store=active\r\n\
             interface ipv4 delete route prefix={WIN_VIRTUAL_DNS_IP}/32 interface={tun_idx} store=active\r\n\
             interface ipv4 delete dnsservers name={tun_idx} address=all validate=no\r\n"
        )
    }
}

#[cfg(target_os = "windows")]
impl WindowsExitRoutingGuard {
    pub fn install(if_name: &str, opts: &WindowsExitRoutingOptions) -> Result<Self, TunError> {
        use crate::bypass::{geoip_cn_ipv4, is_routable_public_ipv4, Ipv4Cidr};
        use std::collections::HashSet;

        if !is_windows_elevated() {
            return Err(TunError::PermissionDenied(
                "Windows 桌面端开启 TUN 透明出口需要管理员权限（及 wintun.dll）；免管理员可直接使用「一键开启系统代理」或本地混合代理"
                    .to_owned(),
            ));
        }

        let tun_idx = win_exit_routes::lookup_interface_index(if_name.trim()).ok_or_else(|| {
            TunError::Other(format!("找不到 Windows Wintun 虚拟网卡 `{if_name}`"))
        })?;
        let (phys_idx, phys_gw) = win_exit_routes::discover_physical_gateway(tun_idx)
            .map_err(TunError::Other)?;

        let privates: Vec<Ipv4Cidr> = [
            "10.0.0.0/8",
            "172.16.0.0/12",
            "192.168.0.0/16",
            "169.254.0.0/16",
        ]
        .iter()
        .filter_map(|s| s.parse().ok())
        .collect();

        let mut desired_bypass: Vec<Ipv4Cidr> = Vec::new();
        for &ip in &opts.underlay_bypass_ips {
            if is_routable_public_ipv4(ip) {
                desired_bypass.push(Ipv4Cidr::host(ip));
            }
        }
        // Domestic DNS resolvers used directly by `exit_stack` Split DNS must bypass Wintun.
        desired_bypass.push(Ipv4Cidr::host(Ipv4Addr::new(223, 5, 5, 5)));
        desired_bypass.push(Ipv4Cidr::host(Ipv4Addr::new(119, 29, 29, 29)));
        if opts.bypass_lan {
            desired_bypass.extend(privates.iter().copied());
        }
        if opts.bypass_china_ips {
            for &c in geoip_cn_ipv4() {
                if c.prefix_len >= 2
                    && (!opts.bypass_lan
                        || !privates
                            .iter()
                            .any(|p| p.prefix_len <= c.prefix_len && p.contains(c.network)))
                {
                    desired_bypass.push(c);
                }
            }
        }
        for &c in &opts.exclude_cidrs {
            if c.prefix_len >= 2 {
                desired_bypass.push(c);
            }
        }
        desired_bypass.sort_unstable();
        desired_bypass.dedup();

        let existing = win_exit_routes::existing_route_cidrs_on(phys_idx);
        let mut bypass_script = String::new();
        let mut to_create = Vec::new();
        for r in desired_bypass {
            if !existing.contains(&r) {
                // Give broad RFC1918 private bypasses metric=5 so equal-prefix remote advertised
                // subnets on `tun_idx` (metric=1) are not shadowed by generic private bypasses.
                let metric = if privates.contains(&r) { 5 } else { 1 };
                bypass_script.push_str(&format!(
                    "interface ipv4 add route prefix={r} interface={phys_idx} nexthop={phys_gw} metric={metric} store=active\r\n"
                ));
                to_create.push(r);
            }
        }
        let _ = win_exit_routes::run_netsh_script(&bypass_script);
        let after_bypass = win_exit_routes::existing_route_cidrs_on(phys_idx);
        let owned_bypass_routes: Vec<Ipv4Cidr> = to_create
            .into_iter()
            .filter(|r| after_bypass.contains(r))
            .collect();

        let split_res =
            win_exit_routes::run_netsh_script(&win_exit_routes::install_script(tun_idx));
        if !win_exit_routes::has_split_routes(tun_idx) {
            let _ = win_exit_routes::run_netsh_script(&win_exit_routes::teardown_script(tun_idx));
            let mut rollback = String::new();
            for r in &owned_bypass_routes {
                rollback.push_str(&format!(
                    "interface ipv4 delete route prefix={r} interface={phys_idx} store=active\r\n"
                ));
            }
            let _ = win_exit_routes::run_netsh_script(&rollback);
            win_exit_routes::flush_dns_cache();
            let err_msg = match split_res {
                Err(e) if !e.is_empty() => format!("安装 Windows TUN 出口路由失败: {e}"),
                _ => format!("安装 Windows TUN 出口路由失败（网卡 index={tun_idx}）"),
            };
            return Err(TunError::Other(err_msg));
        }

        let local_subnets = win_exit_routes::local_direct_subnets(tun_idx);
        let overlay = ASTMORA_MESH_VIRTUAL_NET_CIDR
            .parse::<Ipv4Cidr>()
            .ok();
        let mut subnet_candidates: Vec<Ipv4Cidr> = Vec::new();
        let mut seen: HashSet<Ipv4Cidr> = HashSet::new();
        for &c in &opts.remote_subnet_cidrs {
            if c.prefix_len < 8 || overlay.is_some_and(|ov| ov.overlaps(c)) {
                continue;
            }
            if local_subnets.iter().any(|l| l.overlaps(c)) {
                continue;
            }
            if seen.insert(c) {
                subnet_candidates.push(c);
            }
        }
        let existing_tun = win_exit_routes::existing_route_cidrs_on(tun_idx);
        let mut subnet_script = String::new();
        let mut to_create_subnets = Vec::new();
        for r in subnet_candidates {
            if !existing_tun.contains(&r) {
                subnet_script.push_str(&format!(
                    "interface ipv4 add route prefix={r} interface={tun_idx} metric=1 store=active\r\n"
                ));
                to_create_subnets.push(r);
            }
        }
        let _ = win_exit_routes::run_netsh_script(&subnet_script);
        let after_subnets = win_exit_routes::existing_route_cidrs_on(tun_idx);
        let owned_subnet_routes: Vec<Ipv4Cidr> = to_create_subnets
            .into_iter()
            .filter(|r| after_subnets.contains(r))
            .collect();

        win_exit_routes::flush_dns_cache();
        info!(
            interface = %if_name,
            tun_idx,
            phys_idx,
            bypass_routes = owned_bypass_routes.len(),
            subnet_routes = owned_subnet_routes.len(),
            "installed Windows Wintun transparent exit split routes"
        );
        Ok(Self {
            tun_idx,
            phys_idx,
            owned_bypass_routes,
            owned_subnet_routes,
            active: true,
        })
    }

    pub fn teardown(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let mut script = win_exit_routes::teardown_script(self.tun_idx);
        for r in self.owned_subnet_routes.drain(..) {
            script.push_str(&format!(
                "interface ipv4 delete route prefix={r} interface={} store=active\r\n",
                self.tun_idx
            ));
        }
        for r in self.owned_bypass_routes.drain(..) {
            script.push_str(&format!(
                "interface ipv4 delete route prefix={r} interface={} store=active\r\n",
                self.phys_idx
            ));
        }
        let _ = win_exit_routes::run_netsh_script(&script);
        win_exit_routes::flush_dns_cache();
        info!(
            tun_idx = self.tun_idx,
            "removed Windows Wintun transparent exit split routes"
        );
    }
}

#[cfg(target_os = "windows")]
impl Drop for WindowsExitRoutingGuard {
    fn drop(&mut self) {
        self.teardown();
    }
}

/// Async wrapper around [`open_system_tun`].
///
/// Opening the interface is blocking by nature — ioctl, the `ip` CLI fallback and the EBUSY
/// retry sleep all block — so it must not run on a tokio worker thread. The whole sequence runs
/// on the blocking pool instead, which keeps the async runtime responsive while the TUN is
/// (re-)attached.
#[cfg(feature = "endpoint")]
pub async fn open_system_tun_async(
    if_name: &str,
    vip: Ipv4Addr,
    prefix_len: u8,
    mtu: u16,
) -> Result<Arc<dyn TunDevice>, TunError> {
    let if_name = if_name.to_owned();
    tokio::task::spawn_blocking(move || open_system_tun(&if_name, vip, prefix_len, mtu))
        .await
        .map_err(|err| TunError::Other(format!("TUN open task failed: {err}")))?
}

/// Opens and configures the native OS TUN interface (`astmora0` / `100.88.0.x/16`) on Linux or Windows.
pub fn open_system_tun(
    if_name: &str,
    vip: Ipv4Addr,
    prefix_len: u8,
    mtu: u16,
) -> Result<Arc<dyn TunDevice>, TunError> {
    let clean_name = if_name.trim();
    if clean_name.is_empty() || clean_name.len() > 15 {
        return Err(TunError::Other(
            "TUN interface name must be 1..=15 ASCII characters".into(),
        ));
    }

    #[cfg(target_os = "linux")]
    {
        let mut dev = FdTunDevice::open_linux(clean_name, mtu)?;
        configure_linux_tun(clean_name, vip, prefix_len, mtu)?;
        if let Ok(net) = ipnet::Ipv4Net::new(vip, prefix_len) {
            dev.set_policy_rule_subnet(net.trunc().network(), prefix_len);
        }
        Ok(Arc::new(dev))
    }

    #[cfg(target_os = "windows")]
    {
        let dev = WintunDevice::open_windows(clean_name, mtu)?;
        configure_windows_tun(clean_name, vip, prefix_len, mtu)?;
        Ok(Arc::new(dev))
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (vip, prefix_len, mtu);
        Err(TunError::Unsupported(format!(
            "当前平台暂不支持自动创建系统虚拟网卡（{clean_name}）"
        )))
    }
}

// ============================================================================
// L3 IPv4 Mesh TUN Router over `ALPN_TUN` (QUIC Datagrams + Framed Uni-Stream Fallback)
// ============================================================================

#[derive(Default)]
struct PeerRoutingTable {
    ip_to_peer: HashMap<Ipv4Addr, EndpointId>,
    peer_to_ip: HashMap<EndpointId, Ipv4Addr>,
}

#[derive(Clone, Copy, Debug)]
struct HubNetPeerEntry {
    peer_id: EndpointId,
    ip: Ipv4Addr,
    expires_at: Instant,
}

#[derive(Default)]
struct HubNetRoutingTable {
    ip_to_entry: HashMap<Ipv4Addr, HubNetPeerEntry>,
    peer_to_entry: HashMap<EndpointId, HubNetPeerEntry>,
    neg_ip_cache: HashMap<Ipv4Addr, Instant>,
    neg_peer_cache: HashMap<EndpointId, Instant>,
    inflight_ips: HashSet<Ipv4Addr>,
}

impl HubNetRoutingTable {
    fn prune_if_needed(&mut self, now: Instant) {
        if self.peer_to_entry.len() >= HUBNET_CACHE_MAX_ENTRIES {
            self.peer_to_entry.retain(|_, e| e.expires_at > now);
            self.ip_to_entry.retain(|_, e| e.expires_at > now);
            if self.peer_to_entry.len() >= HUBNET_CACHE_MAX_ENTRIES {
                self.peer_to_entry.clear();
                self.ip_to_entry.clear();
            }
        }
        if self.neg_ip_cache.len() >= HUBNET_CACHE_MAX_ENTRIES / 2 {
            self.neg_ip_cache.retain(|_, exp| *exp > now);
        }
        if self.neg_peer_cache.len() >= HUBNET_CACHE_MAX_ENTRIES / 2 {
            self.neg_peer_cache.retain(|_, exp| *exp > now);
        }
    }

    fn insert(&mut self, peer_id: EndpointId, ip: Ipv4Addr, now: Instant) {
        self.prune_if_needed(now);
        // Evict stale mappings if an IP or peer rotated.
        if let Some(prev) = self.peer_to_entry.remove(&peer_id) {
            if prev.ip != ip {
                self.ip_to_entry.remove(&prev.ip);
            }
        }
        if let Some(prev) = self.ip_to_entry.remove(&ip) {
            if prev.peer_id != peer_id {
                self.peer_to_entry.remove(&prev.peer_id);
            }
        }
        self.neg_ip_cache.remove(&ip);
        self.neg_peer_cache.remove(&peer_id);
        let entry = HubNetPeerEntry {
            peer_id,
            ip,
            expires_at: now + HUBNET_PEER_TTL,
        };
        self.ip_to_entry.insert(ip, entry);
        self.peer_to_entry.insert(peer_id, entry);
    }

    fn lookup_peer_by_ip(&self, ip: Ipv4Addr, now: Instant) -> Option<EndpointId> {
        self.ip_to_entry
            .get(&ip)
            .filter(|e| e.expires_at > now)
            .map(|e| e.peer_id)
    }

    fn lookup_ip_by_peer(&self, peer_id: &EndpointId, now: Instant) -> Option<Ipv4Addr> {
        self.peer_to_entry
            .get(peer_id)
            .filter(|e| e.expires_at > now)
            .map(|e| e.ip)
    }

    fn clear_all(&mut self) {
        self.ip_to_entry.clear();
        self.peer_to_entry.clear();
        self.neg_ip_cache.clear();
        self.neg_peer_cache.clear();
        self.inflight_ips.clear();
    }
}

struct TunCounters {
    tx_packets: AtomicU64,
    rx_packets: AtomicU64,
    tx_bytes: AtomicU64,
    rx_bytes: AtomicU64,
}

impl Default for TunCounters {
    fn default() -> Self {
        Self {
            tx_packets: AtomicU64::new(0),
            rx_packets: AtomicU64::new(0),
            tx_bytes: AtomicU64::new(0),
            rx_bytes: AtomicU64::new(0),
        }
    }
}

struct PeerLinkSlot {
    conn: Mutex<Option<PeerLiveConn>>,
    tx_queue: mpsc::Sender<Vec<u8>>,
    /// The instant before which no dial to this peer may be attempted (exponential backoff).
    next_dial_at: Mutex<Option<Instant>>,
    /// Consecutive dial failures for this peer, used to grow the exponential backoff.
    dial_failures: Mutex<u32>,
    /// Signals the per-peer TX worker to exit when the peer is evicted from the routing table.
    evict_tx: watch::Sender<bool>,
}

/// State of the shared Hub dial circuit breaker.
///
/// A peer dial needs the Hub to resolve the peer's addresses, so one Hub outage makes every
/// peer's dial fail at the same time. Without a shared breaker each peer retries on its own
/// timer, which turns a Hub outage into a request storm (`N` peers / `cooldown` per second).
#[derive(Debug, Default, PartialEq, Eq)]
enum HubDialBreakerState {
    /// No failure seen: every peer may dial in parallel (normal, healthy path).
    #[default]
    Closed,
    /// A dial failed: no peer may dial before `until`.
    Open { until: Instant },
    /// Exactly one peer is probing the Hub; no other peer may dial until the probe resolves.
    Probing { started: Instant },
}

/// Shared circuit breaker for Hub-dependent peer dials.
#[derive(Debug, Default)]
struct HubDialBreaker {
    state: HubDialBreakerState,
}

impl HubDialBreaker {
    /// Reserves the right to perform a Hub-dependent dial.
    ///
    /// Returns `true` when the caller may dial. In the healthy state (`Closed`) every peer may
    /// dial in parallel; after a failure the breaker opens and only a single probe is allowed
    /// once the pause expired, so a Hub outage costs one request per `HUB_DIAL_PAUSE` instead
    /// of one per peer.
    fn try_start_dial(&mut self, now: Instant) -> bool {
        match self.state {
            HubDialBreakerState::Closed => true,
            HubDialBreakerState::Open { until } => {
                if now < until {
                    return false;
                }
                self.state = HubDialBreakerState::Probing { started: now };
                true
            }
            HubDialBreakerState::Probing { started } => {
                if now.saturating_duration_since(started) < HUB_DIAL_PROBE_TIMEOUT {
                    return false;
                }
                // The probe never reported back (dead task): take the slot over.
                self.state = HubDialBreakerState::Probing { started: now };
                true
            }
        }
    }

    /// A dial succeeded: the Hub is reachable, so the breaker closes again.
    fn on_success(&mut self) {
        self.state = HubDialBreakerState::Closed;
    }

    /// A dial failed: open the breaker for `HUB_DIAL_PAUSE`.
    fn on_failure(&mut self, now: Instant) {
        self.state = HubDialBreakerState::Open {
            until: now + HUB_DIAL_PAUSE,
        };
    }

    /// A dial failed for a peer-specific reason (not a Hub lookup failure, e.g. single-peer
    /// QUIC connect timeout/error). Never trips a `Closed` breaker, and releases the `Probing`
    /// slot back to `Closed` if this peer held it so healthy peers are not stalled.
    fn on_non_hub_failure(&mut self) {
        if matches!(self.state, HubDialBreakerState::Probing { .. }) {
            self.state = HubDialBreakerState::Closed;
        }
    }
}

/// Exponential backoff for a peer whose dial just failed: `BASE * 2^(failures - 1)`, capped at
/// `PEER_DIAL_BACKOFF_MAX`.
fn peer_dial_backoff(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(6);
    PEER_DIAL_BACKOFF_BASE
        .saturating_mul(1u32 << shift)
        .min(PEER_DIAL_BACKOFF_MAX)
}

/// Spreads retries of peers that failed together over time, so they do not retry in lockstep.
fn jitter_backoff(base: Duration, salt: u64) -> Duration {
    let mut x = salt ^ jitter_nonce();
    // SplitMix64 finalizer.
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^= x >> 33;
    // 70% .. 130% of the nominal backoff.
    let pct = 70u64 + (x % 61);
    base.mul_f64(pct as f64 / 100.0)
}

/// Cheap, dependency-free entropy for the jitter: wall-clock nanoseconds mixed with a
/// per-process counter, so two peers failing in the same millisecond still differ.
fn jitter_nonce() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    nanos ^ COUNTER.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

/// Stable per-peer salt for the backoff jitter.
fn peer_jitter_salt(peer_id: &EndpointId) -> u64 {
    let bytes = peer_id.as_bytes();
    let mut acc = 0xcbf2_9ce4_8422_2325u64;
    for b in bytes {
        acc ^= u64::from(*b);
        acc = acc.wrapping_mul(0x0000_0100_0000_01b3);
    }
    acc
}

struct PeerLiveConn {
    conn: Connection,
    uni_send: Option<SendStream>,
    is_outbound: bool,
}

/// Deterministic simultaneous-open tie-breaker for `ALPN_TUN` connections:
/// when both peers dial each other simultaneously, the smaller `EndpointId`'s outbound
/// connection wins on both sides so every duplicate / superseded connection can be closed
/// immediately without simultaneous-close livelock.
fn should_replace_live_peer_conn(
    self_node_id: EndpointId,
    remote_peer: EndpointId,
    existing_is_outbound: bool,
    new_is_outbound: bool,
) -> bool {
    if existing_is_outbound == new_is_outbound {
        return true;
    }
    if new_is_outbound {
        self_node_id.as_bytes() < remote_peer.as_bytes()
    } else {
        self_node_id.as_bytes() > remote_peer.as_bytes()
    }
}

struct RouterShared {
    node: Weak<MeshNode>,
    self_node_id: EndpointId,
    tun: Arc<dyn TunDevice>,
    self_ip: Ipv4Addr,
    interface_name: String,
    mtu: u16,
    routes: RwLock<PeerRoutingTable>,
    hubnet_enabled: AtomicBool,
    hubnet_allow_inbound: AtomicBool,
    hubnet_routes: RwLock<HubNetRoutingTable>,
    hubnet_lookup_sem: Arc<Semaphore>,
    peers: Mutex<HashMap<EndpointId, Arc<PeerLinkSlot>>>,
    counters: TunCounters,
    stop_tx: watch::Sender<bool>,
    last_error: std::sync::Mutex<Option<String>>,
    /// Shared circuit breaker for Hub-dependent peer dials.
    hub_dial_breaker: Mutex<HubDialBreaker>,
}

/// Handle to a running `MeshTunRouter`. Dropping or calling `shutdown()` tears down the TUN interface.
pub struct MeshTunHandle {
    shared: Arc<RouterShared>,
    outbound_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

pub struct MeshTunRouter;

impl MeshTunRouter {
    /// Starts L3 IPv4 routing between `tun` and trusted peers over `node`'s `ALPN_TUN`.
    pub fn start(
        node: Arc<MeshNode>,
        tun: Arc<dyn TunDevice>,
        self_ip: Ipv4Addr,
        interface_name: impl Into<String>,
    ) -> MeshTunHandle {
        let interface_name = interface_name.into();
        let mtu = tun.mtu();
        let (stop_tx, stop_rx) = watch::channel(false);

        let self_node_id = node.node_id();
        let shared = Arc::new(RouterShared {
            node: Arc::downgrade(&node),
            self_node_id,
            tun,
            self_ip,
            interface_name: interface_name.clone(),
            mtu,
            routes: RwLock::new(PeerRoutingTable::default()),
            hubnet_enabled: AtomicBool::new(false),
            hubnet_allow_inbound: AtomicBool::new(false),
            hubnet_routes: RwLock::new(HubNetRoutingTable::default()),
            hubnet_lookup_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_HUBNET_LOOKUPS)),
            peers: Mutex::new(HashMap::new()),
            counters: TunCounters::default(),
            stop_tx,
            last_error: std::sync::Mutex::new(None),
            hub_dial_breaker: Mutex::new(HubDialBreaker::default()),
        });

        // Register inbound `ALPN_TUN` connection handler on `MeshNode`.
        let shared_in = shared.clone();
        let handler: TunConnectionHandler = Arc::new(move |peer_auth, conn| {
            let shared_c = shared_in.clone();
            Box::pin(async move {
                let remote_peer = conn.remote_id();
                if peer_auth.is_trusted_mesh() {
                    install_peer_connection(shared_c, remote_peer, conn).await;
                    return;
                }
                if !peer_auth.is_hubnet_pending {
                    conn.close(403u32.into(), b"tun requires trusted mesh peer");
                    return;
                }
                if !shared_c.hubnet_enabled.load(Ordering::Relaxed) {
                    conn.close(403u32.into(), b"hubnet disabled");
                    return;
                }
                let now = Instant::now();
                let already_verified = {
                    let guard = shared_c
                        .hubnet_routes
                        .read()
                        .unwrap_or_else(|e| e.into_inner());
                    guard.lookup_ip_by_peer(&remote_peer, now).is_some()
                };
                if already_verified {
                    install_peer_connection(shared_c, remote_peer, conn).await;
                    return;
                }
                if !shared_c.hubnet_allow_inbound.load(Ordering::Relaxed) {
                    debug!(%remote_peer, "rejected unsolicited HubNet inbound ALPN_TUN (hubnet_allow_inbound=false)");
                    conn.close(403u32.into(), b"hubnet inbound disabled");
                    return;
                }
                let negatively_cached = {
                    let guard = shared_c
                        .hubnet_routes
                        .read()
                        .unwrap_or_else(|e| e.into_inner());
                    guard
                        .neg_peer_cache
                        .get(&remote_peer)
                        .is_some_and(|exp| *exp > now)
                };
                if negatively_cached {
                    conn.close(403u32.into(), b"hubnet peer rejected");
                    return;
                }
                let Ok(_permit) = Arc::clone(&shared_c.hubnet_lookup_sem).try_acquire_owned() else {
                    conn.close(503u32.into(), b"hubnet verify busy");
                    return;
                };
                let Some(node) = shared_c.node.upgrade() else {
                    conn.close(503u32.into(), b"node shutting down");
                    return;
                };
                let verify = tokio::time::timeout(
                    HUBNET_LOOKUP_TIMEOUT,
                    node.hub_client()
                        .resolve_hubnet_node_id(&remote_peer.to_string()),
                )
                .await;
                match verify {
                    Ok(Ok(resp)) => {
                        let verified_ip = resp
                            .mesh_ip
                            .parse::<Ipv4Addr>()
                            .ok()
                            .filter(|ip| is_astmora_mesh_ip(*ip) && *ip != shared_c.self_ip);
                        if let Some(official_ip) = verified_ip {
                            {
                                let mut guard = shared_c
                                    .hubnet_routes
                                    .write()
                                    .unwrap_or_else(|e| e.into_inner());
                                guard.insert(remote_peer, official_ip, Instant::now());
                            }
                            debug!(%remote_peer, %official_ip, "accepted verified HubNet inbound ALPN_TUN peer");
                            install_peer_connection(shared_c, remote_peer, conn).await;
                        } else {
                            let mut guard = shared_c
                                .hubnet_routes
                                .write()
                                .unwrap_or_else(|e| e.into_inner());
                            guard
                                .neg_peer_cache
                                .insert(remote_peer, Instant::now() + HUBNET_NEG_PEER_TTL);
                            conn.close(403u32.into(), b"hubnet peer invalid mesh ip");
                        }
                    }
                    _ => {
                        let mut guard = shared_c
                            .hubnet_routes
                            .write()
                            .unwrap_or_else(|e| e.into_inner());
                        guard
                            .neg_peer_cache
                            .insert(remote_peer, Instant::now() + HUBNET_NEG_PEER_TTL);
                        conn.close(403u32.into(), b"hubnet peer verification failed");
                    }
                }
            })
        });
        node.set_tun_handler(Some(handler));

        let shared_out = shared.clone();
        let outbound_task = tokio::spawn(async move {
            run_tun_outbound_loop(shared_out, stop_rx).await;
        });

        info!(
            interface = %interface_name,
            mesh_ip = %self_ip,
            mtu,
            "astmora-mesh L3 TUN router started"
        );

        MeshTunHandle {
            shared,
            outbound_task: Mutex::new(Some(outbound_task)),
        }
    }

    /// Convenience helper: opens native OS TUN (`astmora0` / `<self_ip>/24`, MTU 1380) and starts routing.
    pub fn start_system(
        node: Arc<MeshNode>,
        self_ip: Ipv4Addr,
        interface_name: impl Into<String>,
    ) -> Result<MeshTunHandle, TunError> {
        let if_name = interface_name.into();
        let tun = open_system_tun(
            &if_name,
            self_ip,
            ASTMORA_MESH_TUN_PREFIX_LEN,
            ASTMORA_MESH_TUN_MTU,
        )?;
        Ok(Self::start(node, tun, self_ip, if_name))
    }

    /// Async variant of [`MeshTunRouter::start_system`].
    ///
    /// The TUN open (ioctl + `ip` CLI + EBUSY retry) is blocking, so it runs on the blocking
    /// pool instead of on a tokio worker thread.
    pub async fn start_system_async(
        node: Arc<MeshNode>,
        self_ip: Ipv4Addr,
        interface_name: impl Into<String>,
    ) -> Result<MeshTunHandle, TunError> {
        let if_name = interface_name.into();
        let tun = open_system_tun_async(
            &if_name,
            self_ip,
            ASTMORA_MESH_TUN_PREFIX_LEN,
            ASTMORA_MESH_TUN_MTU,
        )
        .await?;
        Ok(Self::start(node, tun, self_ip, if_name))
    }

    /// Adopts a pre-configured OS TUN file descriptor (e.g. Android `VpnService` detached `ParcelFileDescriptor`
    /// fd) and starts L3 IPv4 routing over `ALPN_TUN`.
    ///
    /// # Safety
    /// The caller transfers exclusive ownership of `raw_fd` to the returned `MeshTunHandle`
    /// (which closes `raw_fd` when shut down or dropped).
    #[cfg(unix)]
    pub unsafe fn start_with_raw_fd(
        node: Arc<MeshNode>,
        self_ip: Ipv4Addr,
        raw_fd: std::os::fd::RawFd,
        interface_name: impl Into<String>,
        mtu: u16,
    ) -> Result<MeshTunHandle, TunError> {
        use std::os::fd::FromRawFd;
        if raw_fd < 0 {
            return Err(TunError::Other(format!("invalid raw TUN fd: {raw_fd}")));
        }
        let owned = std::os::fd::OwnedFd::from_raw_fd(raw_fd);
        let safe_mtu = if mtu >= 576 { mtu } else { ASTMORA_MESH_TUN_MTU };
        let dev = FdTunDevice::from_owned_fd(owned, safe_mtu)?;
        Ok(Self::start(node, Arc::new(dev), self_ip, interface_name))
    }
}

impl MeshTunHandle {
    pub fn self_ip(&self) -> Ipv4Addr {
        self.shared.self_ip
    }

    pub fn interface_name(&self) -> &str {
        &self.shared.interface_name
    }

    /// Replaces the trusted `(EndpointId, Ipv4Addr)` peer routing table.
    /// Peers removed from the table have their cached `ALPN_TUN` links closed immediately.
    pub async fn update_peers(&self, entries: &[(EndpointId, Ipv4Addr)]) {
        let mut next = PeerRoutingTable::default();
        for &(peer_id, ip) in entries {
            if ip == self.shared.self_ip {
                continue;
            }
            next.ip_to_peer.insert(ip, peer_id);
            next.peer_to_ip.insert(peer_id, ip);
        }
        {
            let mut guard = self
                .shared
                .routes
                .write()
                .unwrap_or_else(|e| e.into_inner());
            *guard = next;
        }

        // Evict cached links for peers no longer in our trusted or active HubNet routing tables.
        let now = Instant::now();
        let allowed_ids: HashSet<EndpointId> = {
            let routes = self.shared.routes.read().unwrap_or_else(|e| e.into_inner());
            let hubnet = self
                .shared
                .hubnet_routes
                .read()
                .unwrap_or_else(|e| e.into_inner());
            let mut ids: HashSet<EndpointId> = routes.peer_to_ip.keys().copied().collect();
            if self.shared.hubnet_enabled.load(Ordering::Relaxed) {
                for (pid, entry) in &hubnet.peer_to_entry {
                    if entry.expires_at > now {
                        ids.insert(*pid);
                    }
                }
            }
            ids
        };
        let removed: Vec<Arc<PeerLinkSlot>> = {
            let mut peers = self.shared.peers.lock().await;
            let stale_ids: Vec<EndpointId> = peers
                .keys()
                .copied()
                .filter(|id| !allowed_ids.contains(id))
                .collect();
            stale_ids
                .into_iter()
                .filter_map(|id| peers.remove(&id))
                .collect()
        };
        for slot in removed {
            // Stop the per-peer TX worker; otherwise it idles forever holding `Arc<RouterShared>`.
            let _ = slot.evict_tx.send(true);
            if let Some(live) = slot.conn.lock().await.take() {
                live.conn.close(403u32.into(), b"peer removed from tun table");
            }
        }
    }

    /// Updates live HubNet L3 policy (`enabled`: allow on-demand cross-account `ALPN_TUN`
    /// resolution; `allow_inbound`: allow unsolicited cross-account peers to initiate `ALPN_TUN`
    /// connections to this device's open ports).
    pub async fn set_hubnet_policy(&self, enabled: bool, allow_inbound: bool) {
        self.shared
            .hubnet_enabled
            .store(enabled, Ordering::Relaxed);
        self.shared
            .hubnet_allow_inbound
            .store(enabled && allow_inbound, Ordering::Relaxed);
        if !enabled {
            self.shared
                .hubnet_routes
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .clear_all();
            let trusted_ids: HashSet<EndpointId> = {
                let routes = self.shared.routes.read().unwrap_or_else(|e| e.into_inner());
                routes.peer_to_ip.keys().copied().collect()
            };
            let removed: Vec<Arc<PeerLinkSlot>> = {
                let mut peers = self.shared.peers.lock().await;
                let stale: Vec<EndpointId> = peers
                    .keys()
                    .copied()
                    .filter(|id| !trusted_ids.contains(id))
                    .collect();
                stale
                    .into_iter()
                    .filter_map(|id| peers.remove(&id))
                    .collect()
            };
            for slot in removed {
                let _ = slot.evict_tx.send(true);
                if let Some(live) = slot.conn.lock().await.take() {
                    live.conn.close(403u32.into(), b"hubnet disabled");
                }
            }
        }
    }

    /// Pre-warms an on-demand HubNet peer mapping (e.g. immediately after private domain DNS
    /// resolution of `<slug>.mora`) so the very first outbound IP packet connects with zero drop.
    pub fn register_hubnet_peer(&self, peer_id: EndpointId, ip: Ipv4Addr) {
        if ip == self.shared.self_ip || !is_astmora_mesh_ip(ip) {
            return;
        }
        let mut guard = self
            .shared
            .hubnet_routes
            .write()
            .unwrap_or_else(|e| e.into_inner());
        guard.insert(peer_id, ip, Instant::now());
    }

    pub fn hubnet_peer_count(&self) -> usize {
        let now = Instant::now();
        self.shared
            .hubnet_routes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .peer_to_entry
            .values()
            .filter(|e| e.expires_at > now)
            .count()
    }

    /// Looks up the cryptographically verified `EndpointId` currently mapped to an Astmora Mesh
    /// IPv4 address on this TUN interface.
    ///
    /// Returns `(peer_id, is_personal_mesh)`:
    /// - `is_personal_mesh == true`: peer belongs to our same-account or same-Mesh-group table.
    /// - `is_personal_mesh == false`: peer was verified via HubNet anti-spoofing lookup.
    pub fn lookup_peer_by_mesh_ip(&self, ip: Ipv4Addr) -> Option<(EndpointId, bool)> {
        if let Some(&peer_id) = self
            .shared
            .routes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .ip_to_peer
            .get(&ip)
        {
            return Some((peer_id, true));
        }
        if self.shared.hubnet_enabled.load(Ordering::Relaxed) {
            let now = Instant::now();
            if let Some(peer_id) = self
                .shared
                .hubnet_routes
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .lookup_peer_by_ip(ip, now)
            {
                return Some((peer_id, false));
            }
        }
        None
    }

    pub fn status(&self) -> TunStatusSnapshot {
        let peer_count = self
            .shared
            .routes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .peer_to_ip
            .len();
        let running = !*self.shared.stop_tx.borrow();
        TunStatusSnapshot {
            enabled: running,
            running,
            interface_name: self.shared.interface_name.clone(),
            mesh_ip: Some(self.shared.self_ip.to_string()),
            cidr: ASTMORA_MESH_VIRTUAL_NET_CIDR.to_owned(),
            mtu: self.shared.mtu,
            peer_count,
            tx_packets: self.shared.counters.tx_packets.load(Ordering::Relaxed),
            rx_packets: self.shared.counters.rx_packets.load(Ordering::Relaxed),
            tx_bytes: self.shared.counters.tx_bytes.load(Ordering::Relaxed),
            rx_bytes: self.shared.counters.rx_bytes.load(Ordering::Relaxed),
            last_error: self
                .shared
                .last_error
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        }
    }

    pub async fn shutdown(&self) {
        let _ = self.shared.stop_tx.send(true);
        if let Some(node) = self.shared.node.upgrade() {
            node.set_tun_handler(None);
        }
        let slots: Vec<Arc<PeerLinkSlot>> = {
            let mut peers = self.shared.peers.lock().await;
            peers.drain().map(|(_, v)| v).collect()
        };
        for slot in slots {
            if let Some(live) = slot.conn.lock().await.take() {
                live.conn.close(0u32.into(), b"tun shutdown");
            }
        }
        if let Some(task) = self.outbound_task.lock().await.take() {
            task.abort();
            let _ = task.await;
        }
        await_detached_tasks_released(&self.shared).await;
        info!(
            interface = %self.shared.interface_name,
            mesh_ip = %self.shared.self_ip,
            "astmora-mesh L3 TUN router stopped"
        );
    }
}

/// Waits until `shared` is referenced only by its owning handle.
///
/// `get_or_spawn_peer_slot` and `spawn_connection_readers` spawn detached tasks that each clone
/// `Arc<RouterShared>`. They observe `stop_tx` and exit on their own, but `shutdown` does not
/// join them. Until every one is gone, `RouterShared.tun` keeps the TUN fd open, so a later
/// `TUNSETIFF` on the same interface fails with EBUSY. Draining here lets the fd close as soon
/// as the caller drops the handle.
async fn await_detached_tasks_released(shared: &Arc<RouterShared>) {
    const DEADLINE: Duration = Duration::from_secs(2);
    const POLL_INTERVAL: Duration = Duration::from_millis(5);
    let started = Instant::now();
    while Arc::strong_count(shared) > 1 {
        if started.elapsed() >= DEADLINE {
            warn!(
                interface = %shared.interface_name,
                outstanding = Arc::strong_count(shared) - 1,
                "TUN router shutdown timed out waiting for detached tasks to release the TUN fd"
            );
            return;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

impl Drop for MeshTunHandle {
    fn drop(&mut self) {
        let _ = self.shared.stop_tx.send(true);
        if let Some(node) = self.shared.node.upgrade() {
            node.set_tun_handler(None);
        }
    }
}

fn parse_ipv4_endpoints(pkt: &[u8]) -> Option<(Ipv4Addr, Ipv4Addr)> {
    if pkt.len() < 20 {
        return None;
    }
    let version = pkt[0] >> 4;
    if version != 4 {
        return None;
    }
    let ihl = ((pkt[0] & 0x0f) as usize) * 4;
    if ihl < 20 || pkt.len() < ihl {
        return None;
    }
    let src = Ipv4Addr::new(pkt[12], pkt[13], pkt[14], pkt[15]);
    let dst = Ipv4Addr::new(pkt[16], pkt[17], pkt[18], pkt[19]);
    Some((src, dst))
}

/// ICMP Destination Unreachable (type 3, code 1: host unreachable) quoting the original IPv4
/// header + the first 8 bytes of its payload, so a connection to an unassigned mesh IP fails fast
/// instead of hanging until the client's own SYN timeout.
fn build_ipv4_icmp_host_unreachable(src: Ipv4Addr, dst: Ipv4Addr, orig: &[u8]) -> Vec<u8> {
    let quote_len = orig.len().min(28);
    let total_len = (20 + 8 + quote_len) as u16;
    let mut pkt = vec![0u8; total_len as usize];
    pkt[0] = 0x45; // IPv4, IHL = 5
    pkt[2..4].copy_from_slice(&total_len.to_be_bytes());
    pkt[8] = 64; // TTL
    pkt[9] = 1; // ICMP
    pkt[12..16].copy_from_slice(&src.octets());
    pkt[16..20].copy_from_slice(&dst.octets());

    let mut sum: u32 = pkt[..20]
        .chunks_exact(2)
        .map(|c| u32::from(u16::from_be_bytes([c[0], c[1]])))
        .sum();
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    let hdr_cksum = !(sum as u16);
    pkt[10..12].copy_from_slice(&hdr_cksum.to_be_bytes());

    pkt[20] = 3; // Destination Unreachable
    pkt[21] = 1; // Host Unreachable
    pkt[28..].copy_from_slice(&orig[..quote_len]);

    let mut sum: u32 = 0;
    let body = &pkt[20..];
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
    let icmp_cksum = !(sum as u16);
    pkt[22..24].copy_from_slice(&icmp_cksum.to_be_bytes());
    pkt
}

async fn get_or_spawn_peer_slot(
    shared: &Arc<RouterShared>,
    peer_id: EndpointId,
) -> Arc<PeerLinkSlot> {
    let mut peers = shared.peers.lock().await;
    if let Some(slot) = peers.get(&peer_id) {
        return slot.clone();
    }
    let (tx_queue, rx_queue) = mpsc::channel(PEER_TX_QUEUE_DEPTH);
    let (evict_tx, evict_rx) = watch::channel(false);
    let slot = Arc::new(PeerLinkSlot {
        conn: Mutex::new(None),
        tx_queue,
        next_dial_at: Mutex::new(None),
        dial_failures: Mutex::new(0),
        evict_tx,
    });
    peers.insert(peer_id, slot.clone());
    drop(peers);

    let shared_c = shared.clone();
    let slot_c = slot.clone();
    let stop_rx = shared.stop_tx.subscribe();
    tokio::spawn(async move {
        run_peer_tx_worker(shared_c, peer_id, slot_c, rx_queue, stop_rx, evict_rx).await;
    });
    slot
}

async fn install_peer_connection(
    shared: Arc<RouterShared>,
    remote_peer: EndpointId,
    conn: Connection,
) {
    let slot = get_or_spawn_peer_slot(&shared, remote_peer).await;
    let accepted = {
        let mut guard = slot.conn.lock().await;
        let should_replace = match guard.as_ref() {
            None => true,
            Some(existing) if existing.conn.close_reason().is_some() => true,
            Some(existing) => should_replace_live_peer_conn(
                shared.self_node_id,
                remote_peer,
                existing.is_outbound,
                false,
            ),
        };
        if should_replace {
            if let Some(prev) = guard.replace(PeerLiveConn {
                conn: conn.clone(),
                uni_send: None,
                is_outbound: false,
            }) {
                prev.conn.close(0u32.into(), b"superseded tun connection");
            }
            true
        } else {
            false
        }
    };
    if !accepted {
        conn.close(0u32.into(), b"duplicate tun connection");
        return;
    }
    spawn_connection_readers(shared, remote_peer, conn);
}

async fn wait_watch_true(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|v| *v).await;
}

fn spawn_connection_readers(
    shared: Arc<RouterShared>,
    remote_peer: EndpointId,
    conn: Connection,
) {
    // 1. QUIC unreliable datagram reader (fast path for every packet that fits into one
    //    datagram; on a direct path the MTU discovery raises the budget to the full TUN MTU).
    let shared_dg = shared.clone();
    let conn_dg = conn.clone();
    let mut stop_dg = shared.stop_tx.subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = wait_watch_true(&mut stop_dg) => break,
                res = conn_dg.read_datagram() => {
                    match res {
                        Ok(dgram) => {
                            handle_inbound_packet(&shared_dg, remote_peer, &dgram).await;
                        }
                        Err(err) => {
                            trace!(%remote_peer, %err, "ALPN_TUN datagram reader closed");
                            break;
                        }
                    }
                }
            }
        }
    });

    // 2. QUIC uni-stream framed reader (fallback for packets above `max_datagram_size`, e.g. a
    //    full 1380B TCP segment before the path MTU discovery has converged, or on a relay path
    //    whose MTU is fixed). Concurrency is capped per peer connection so a peer cannot spawn
    //    unbounded reader tasks.
    let shared_uni = shared.clone();
    let mut stop_uni = shared.stop_tx.subscribe();
    let uni_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_UNI_READERS_PER_CONN));
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = wait_watch_true(&mut stop_uni) => break,
                res = conn.accept_uni() => {
                    match res {
                        Ok(recv) => {
                            let Ok(permit) = Arc::clone(&uni_sem).try_acquire_owned() else {
                                warn!(
                                    %remote_peer,
                                    limit = MAX_CONCURRENT_UNI_READERS_PER_CONN,
                                    "ALPN_TUN uni-stream reader concurrency limit reached; dropping stream"
                                );
                                drop(recv);
                                continue;
                            };
                            let s = shared_uni.clone();
                            let st = shared_uni.stop_tx.subscribe();
                            tokio::spawn(async move {
                                let _permit = permit;
                                read_framed_uni_stream(s, remote_peer, recv, st).await;
                            });
                        }
                        Err(err) => {
                            trace!(%remote_peer, %err, "ALPN_TUN uni-stream acceptor closed");
                            break;
                        }
                    }
                }
            }
        }
    });
}

async fn read_framed_uni_stream(
    shared: Arc<RouterShared>,
    remote_peer: EndpointId,
    mut recv: RecvStream,
    mut stop_rx: watch::Receiver<bool>,
) {
    let mut len_buf = [0u8; 2];
    let mut pkt_buf = vec![0u8; MAX_TUN_PACKET_BYTES];
    loop {
        let read_len = tokio::select! {
            biased;
            _ = wait_watch_true(&mut stop_rx) => break,
            res = recv.read_exact(&mut len_buf) => res,
        };
        if read_len.is_err() {
            break;
        }
        let pkt_len = u16::from_be_bytes(len_buf) as usize;
        if pkt_len == 0 || pkt_len > MAX_TUN_PACKET_BYTES {
            warn!(%remote_peer, pkt_len, "invalid ALPN_TUN framed packet length; closing stream");
            break;
        }
        let read_body = tokio::select! {
            biased;
            _ = wait_watch_true(&mut stop_rx) => break,
            res = recv.read_exact(&mut pkt_buf[..pkt_len]) => res,
        };
        if read_body.is_err() {
            break;
        }
        handle_inbound_packet(&shared, remote_peer, &pkt_buf[..pkt_len]).await;
    }
}

async fn handle_inbound_packet(shared: &RouterShared, remote_peer: EndpointId, pkt: &[u8]) {
    let Some((src_ip, dst_ip)) = parse_ipv4_endpoints(pkt) else {
        return;
    };
    if dst_ip != shared.self_ip {
        trace!(%remote_peer, %src_ip, %dst_ip, self_ip = %shared.self_ip, "dropping TUN packet not destined to self_ip");
        return;
    }
    let allowed_src = {
        let routes = shared.routes.read().unwrap_or_else(|e| e.into_inner());
        routes.peer_to_ip.get(&remote_peer).copied()
    }
    .or_else(|| {
        if !shared.hubnet_enabled.load(Ordering::Relaxed) {
            return None;
        }
        let now = Instant::now();
        let guard = shared
            .hubnet_routes
            .read()
            .unwrap_or_else(|e| e.into_inner());
        guard.lookup_ip_by_peer(&remote_peer, now)
    });
    if allowed_src != Some(src_ip) {
        warn!(
            %remote_peer,
            claimed_src = %src_ip,
            expected_src = ?allowed_src,
            "dropped spoofed or unauthorized inbound ALPN_TUN IPv4 packet"
        );
        return;
    }
    if let Err(err) = shared.tun.write_packet(pkt).await {
        debug!(%remote_peer, %err, "failed writing inbound packet to TUN");
        return;
    }
    shared.counters.rx_packets.fetch_add(1, Ordering::Relaxed);
    shared
        .counters
        .rx_bytes
        .fetch_add(pkt.len() as u64, Ordering::Relaxed);
}

async fn run_tun_outbound_loop(shared: Arc<RouterShared>, mut stop_rx: watch::Receiver<bool>) {
    let mut buf = vec![0u8; MAX_TUN_PACKET_BYTES];
    loop {
        let n = tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    break;
                }
                continue;
            }
            res = shared.tun.read_packet(&mut buf) => {
                match res {
                    Ok(n) if n > 0 => n,
                    Ok(_) => continue,
                    Err(TunError::Closed) => break,
                    Err(err) => {
                        warn!(%err, "TUN read_packet failed; exiting outbound router loop");
                        // Report the failure: without this the handle keeps answering `running: true`
                        // with no reader on the device, so the UI shows a healthy TUN while every
                        // packet is dropped.
                        *shared
                            .last_error
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(format!("TUN read failed: {err}"));
                        let _ = shared.stop_tx.send(true);
                        break;
                    }
                }
            }
        };

        let pkt = &buf[..n];
        let Some((src_ip, dst_ip)) = parse_ipv4_endpoints(pkt) else {
            continue;
        };
        if src_ip != shared.self_ip || dst_ip == shared.self_ip || dst_ip.is_multicast() || dst_ip.is_broadcast() {
            continue;
        }
        let target_peer = {
            let routes = shared.routes.read().unwrap_or_else(|e| e.into_inner());
            routes.ip_to_peer.get(&dst_ip).copied()
        }
        .or_else(|| {
            if !shared.hubnet_enabled.load(Ordering::Relaxed) {
                return None;
            }
            let guard = shared
                .hubnet_routes
                .read()
                .unwrap_or_else(|e| e.into_inner());
            guard.lookup_peer_by_ip(dst_ip, Instant::now())
        });
        let Some(peer_id) = target_peer else {
            // If HubNet is enabled and destination is inside the Astmora Mesh IP space, perform an
            // async singleflight on-demand resolution against Hub instead of failing immediately.
            if shared.hubnet_enabled.load(Ordering::Relaxed) && is_astmora_mesh_ip(dst_ip) {
                let now = Instant::now();
                let (neg_cached, started_lookup) = {
                    let mut guard = shared
                        .hubnet_routes
                        .write()
                        .unwrap_or_else(|e| e.into_inner());
                    if guard.neg_ip_cache.get(&dst_ip).is_some_and(|exp| *exp > now) {
                        (true, false)
                    } else if guard.inflight_ips.contains(&dst_ip) {
                        (false, false)
                    } else {
                        guard.inflight_ips.insert(dst_ip);
                        (false, true)
                    }
                };
                if started_lookup {
                    if let (Some(node), Ok(permit)) = (
                        shared.node.upgrade(),
                        Arc::clone(&shared.hubnet_lookup_sem).try_acquire_owned(),
                    ) {
                        let shared_c = shared.clone();
                        let pkt_owned = pkt.to_vec();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let res = tokio::time::timeout(
                                HUBNET_LOOKUP_TIMEOUT,
                                node.hub_client().resolve_hubnet_ip(dst_ip),
                            )
                            .await;
                            let resolved = match res {
                                Ok(Ok(resp)) => resp
                                    .node_id
                                    .parse::<EndpointId>()
                                    .ok()
                                    .filter(|_| resp.mesh_ip.parse::<Ipv4Addr>().ok() == Some(dst_ip)),
                                _ => None,
                            };
                            {
                                let mut guard = shared_c
                                    .hubnet_routes
                                    .write()
                                    .unwrap_or_else(|e| e.into_inner());
                                guard.inflight_ips.remove(&dst_ip);
                                if let Some(ep) = resolved {
                                    guard.insert(ep, dst_ip, Instant::now());
                                } else {
                                    guard
                                        .neg_ip_cache
                                        .insert(dst_ip, Instant::now() + HUBNET_NEG_IP_TTL);
                                }
                            }
                            if let Some(ep) = resolved {
                                let slot = get_or_spawn_peer_slot(&shared_c, ep).await;
                                let _ = slot.tx_queue.try_send(pkt_owned);
                            } else {
                                let icmp =
                                    build_ipv4_icmp_host_unreachable(shared_c.self_ip, src_ip, &pkt_owned);
                                let _ = shared_c.tun.write_packet(&icmp).await;
                            }
                        });
                        continue;
                    } else {
                        shared
                            .hubnet_routes
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .inflight_ips
                            .remove(&dst_ip);
                    }
                } else if !neg_cached {
                    // Lookup already in flight; drop duplicate SYN without emitting false ICMP error.
                    continue;
                }
            }
            // Unassigned mesh IP: answer ICMP Host Unreachable so the connection fails fast instead
            // of hanging until the client's own SYN timeout. (Multicast / broadcast / self-addressed
            // packets were already filtered above.)
            let icmp = build_ipv4_icmp_host_unreachable(shared.self_ip, src_ip, pkt);
            if let Err(err) = shared.tun.write_packet(&icmp).await {
                debug!(%err, "failed to write ICMP host unreachable to TUN");
            }
            continue;
        };
        let slot = get_or_spawn_peer_slot(&shared, peer_id).await;
        if slot.tx_queue.try_send(pkt.to_vec()).is_err() {
            trace!(%peer_id, "dropped outbound TUN packet due to full peer queue");
        }
    }
}

/// Records a failed peer dial: grows the per-peer backoff and opens the shared Hub breaker
/// ONLY when the failure was an actual Hub lookup failure (`MeshError::Hub(_)`), never for a
/// single-peer QUIC connect timeout or peer-specific error.
async fn note_peer_dial_failure(
    shared: &Arc<RouterShared>,
    slot: &Arc<PeerLinkSlot>,
    peer_id: EndpointId,
    is_hub_failure: bool,
) {
    let failures = {
        let mut guard = slot.dial_failures.lock().await;
        *guard = guard.saturating_add(1);
        *guard
    };
    let backoff = jitter_backoff(peer_dial_backoff(failures), peer_jitter_salt(&peer_id));
    *slot.next_dial_at.lock().await = Some(Instant::now() + backoff);
    {
        let mut breaker = shared.hub_dial_breaker.lock().await;
        if is_hub_failure {
            breaker.on_failure(Instant::now());
        } else {
            breaker.on_non_hub_failure();
        }
    }
    debug!(
        %peer_id,
        failures,
        is_hub_failure,
        backoff_ms = backoff.as_millis() as u64,
        "peer dial failed; backing off"
    );
}

async fn run_peer_tx_worker(
    shared: Arc<RouterShared>,
    peer_id: EndpointId,
    slot: Arc<PeerLinkSlot>,
    mut rx_queue: mpsc::Receiver<Vec<u8>>,
    mut stop_rx: watch::Receiver<bool>,
    mut evict_rx: watch::Receiver<bool>,
) {
    loop {
        let pkt = tokio::select! {
            biased;
            _ = wait_watch_true(&mut stop_rx) => break,
            _ = wait_watch_true(&mut evict_rx) => break,
            maybe = rx_queue.recv() => {
                match maybe {
                    Some(p) => p,
                    None => break,
                }
            }
        };
        if pkt.len() > u16::MAX as usize {
            continue;
        }

        // Ensure we have a live ALPN_TUN connection (reusing inbound or previous outbound).
        let needs_dial = {
            let mut guard = slot.conn.lock().await;
            match guard.as_ref() {
                Some(live) if live.conn.close_reason().is_none() => false,
                _ => {
                    *guard = None;
                    true
                }
            }
        };
        if needs_dial {
            // 1. Per-peer exponential backoff: the longer the dial keeps failing, the longer
            //    this peer waits before it tries again.
            {
                let next_at = slot.next_dial_at.lock().await;
                if let Some(at) = *next_at {
                    if Instant::now() < at {
                        continue;
                    }
                }
            }
            let Some(node) = shared.node.upgrade() else {
                break;
            };
            // 2. Shared Hub breaker: after a Hub lookup failure the Hub is considered suspect, so
            //    only a single peer probes it per `HUB_DIAL_PAUSE` instead of every peer
            //    hammering the Hub on its own timer.
            let now = Instant::now();
            {
                let mut breaker = shared.hub_dial_breaker.lock().await;
                if !breaker.try_start_dial(now) {
                    continue;
                }
            }
            let is_trusted_peer = {
                let routes = shared.routes.read().unwrap_or_else(|e| e.into_inner());
                routes.peer_to_ip.contains_key(&peer_id)
            };
            let dial_fut = async {
                if is_trusted_peer {
                    node.connect_tun(peer_id).await
                } else {
                    node.connect_hubnet_tun(peer_id).await
                }
            };
            let dial_res = tokio::select! {
                biased;
                _ = wait_watch_true(&mut stop_rx) => {
                    shared.hub_dial_breaker.lock().await.on_non_hub_failure();
                    break;
                }
                _ = wait_watch_true(&mut evict_rx) => {
                    shared.hub_dial_breaker.lock().await.on_non_hub_failure();
                    break;
                }
                res = tokio::time::timeout(PEER_DIAL_TIMEOUT, dial_fut) => res,
            };
            match dial_res {
                Ok(Ok(conn)) => {
                    let installed = {
                        let mut guard = slot.conn.lock().await;
                        let should_replace = match guard.as_ref() {
                            None => true,
                            Some(existing) if existing.conn.close_reason().is_some() => true,
                            Some(existing) => should_replace_live_peer_conn(
                                shared.self_node_id,
                                peer_id,
                                existing.is_outbound,
                                true,
                            ),
                        };
                        if should_replace {
                            if let Some(prev) = guard.replace(PeerLiveConn {
                                conn: conn.clone(),
                                uni_send: None,
                                is_outbound: true,
                            }) {
                                prev.conn.close(0u32.into(), b"superseded tun connection");
                            }
                            true
                        } else {
                            false
                        }
                    };
                    *slot.dial_failures.lock().await = 0;
                    *slot.next_dial_at.lock().await = None;
                    shared.hub_dial_breaker.lock().await.on_success();
                    if installed {
                        spawn_connection_readers(shared.clone(), peer_id, conn);
                    } else {
                        conn.close(0u32.into(), b"duplicate outbound tun connection");
                    }
                }
                Ok(Err(err)) => {
                    let is_hub_failure = matches!(err, crate::endpoint::MeshError::Hub(_));
                    debug!(%peer_id, %err, is_hub_failure, "ALPN_TUN connect failed");
                    note_peer_dial_failure(&shared, &slot, peer_id, is_hub_failure).await;
                    continue;
                }
                Err(_) => {
                    debug!(%peer_id, "ALPN_TUN connect timed out");
                    note_peer_dial_failure(&shared, &slot, peer_id, false).await;
                    continue;
                }
            }
        }

        // Send via QUIC datagram if it fits within `max_datagram_size()`, otherwise framed uni-stream.
        // The slot mutex is NEVER held across an await: `shutdown()` and `update_peers()` take the
        // same lock, and a stalled peer (QUIC flow control) would otherwise pin the TUN fd forever.
        enum SendPlan {
            Done(bool),
            Uni(Connection, Option<SendStream>),
            NoConn,
        }
        let plan = {
            let mut guard = slot.conn.lock().await;
            match guard.as_mut() {
                Some(live) if live.conn.close_reason().is_none() => {
                    let can_dgram = live
                        .conn
                        .max_datagram_size()
                        .is_some_and(|max_sz| pkt.len() <= max_sz);
                    if can_dgram {
                        SendPlan::Done(
                            live.conn
                                .send_datagram(Bytes::copy_from_slice(&pkt))
                                .is_ok(),
                        )
                    } else {
                        // Take the persistent uni-stream out; it is put back after the write.
                        SendPlan::Uni(live.conn.clone(), live.uni_send.take())
                    }
                }
                _ => {
                    *guard = None;
                    SendPlan::NoConn
                }
            }
        };
        let send_ok = match plan {
            SendPlan::Done(ok) => ok,
            SendPlan::NoConn => false,
            SendPlan::Uni(conn, existing) => {
                let mut stream = match existing {
                    Some(s) => Some(s),
                    None => {
                        let open_res = tokio::select! {
                            biased;
                            _ = wait_watch_true(&mut stop_rx) => break,
                            _ = wait_watch_true(&mut evict_rx) => break,
                            res = tokio::time::timeout(PEER_UNI_TIMEOUT, conn.open_uni()) => res,
                        };
                        match open_res {
                            Ok(Ok(s)) => Some(s),
                            Ok(Err(err)) => {
                                debug!(%peer_id, %err, "ALPN_TUN open_uni failed");
                                None
                            }
                            Err(_) => {
                                debug!(%peer_id, "ALPN_TUN open_uni timed out");
                                None
                            }
                        }
                    }
                };
                let mut ok = false;
                if let Some(s) = stream.as_mut() {
                    let mut framed = Vec::with_capacity(2 + pkt.len());
                    framed.extend_from_slice(&(pkt.len() as u16).to_be_bytes());
                    framed.extend_from_slice(&pkt);
                    let write_res = tokio::select! {
                        biased;
                        _ = wait_watch_true(&mut stop_rx) => break,
                        _ = wait_watch_true(&mut evict_rx) => break,
                        res = tokio::time::timeout(PEER_UNI_TIMEOUT, s.write_all(&framed)) => res,
                    };
                    ok = write_res.is_ok_and(|res| res.is_ok());
                }
                // Put the stream back only if this is still the same live connection.
                let mut guard = slot.conn.lock().await;
                match guard.as_mut() {
                    Some(live) if live.conn.stable_id() == conn.stable_id() => {
                        if ok {
                            live.uni_send = stream;
                        } else {
                            live.uni_send = None;
                            if live.conn.close_reason().is_some() {
                                *guard = None;
                            }
                        }
                    }
                    _ => {
                        // Connection was replaced or removed while we were writing; drop the stream.
                    }
                }
                ok
            }
        };

        if send_ok {
            shared.counters.tx_packets.fetch_add(1, Ordering::Relaxed);
            shared
                .counters
                .tx_bytes
                .fetch_add(pkt.len() as u64, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installs one rule through the production path.
    #[cfg(target_os = "linux")]
    fn install_rule(spec: &NetlinkRuleSpec) -> bool {
        netlink_send_raw(&spec.to_msg(true), true).is_ok()
    }

    /// Current policy rules, rendered like `ip rule show`.
    #[cfg(target_os = "linux")]
    fn ip_rule_show() -> String {
        std::process::Command::new("ip")
            .arg("rule")
            .arg("show")
            .output()
            .ok()
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .unwrap_or_default()
    }

    /// The stale-rule sweep must remove exactly the rules Astmora installs and leave every
    /// other host rule alone.
    ///
    /// Needs `CAP_NET_ADMIN`; run it inside a throw-away namespace:
    /// `unshare -Urn cargo test --lib -- --ignored sweep_removes_only_astmora_rules`
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs CAP_NET_ADMIN; run under `unshare -Urn`"]
    fn sweep_removes_only_astmora_rules() {
        const FRA_PRIORITY: u16 = 6;
        const FRA_GOTO: u16 = 4;
        const FRA_FWMARK: u16 = 10;
        const FRA_FWMASK: u16 = 16;
        const FR_ACT_TO_TBL: u8 = 1;
        const FR_ACT_GOTO: u8 = 2;
        const RT_TABLE_MAIN: u8 = 254;

        fn prio(p: u32) -> Vec<u8> {
            let mut a = Vec::with_capacity(8);
            nl_append_rta(&mut a, FRA_PRIORITY, &p.to_ne_bytes());
            a
        }

        // 1. A rule that steers traffic into the exit route table.
        let table_attrs = prio(5100);
        assert!(install_rule(&NetlinkRuleSpec {
            family: libc::AF_INET as u8,
            dst_len: 0,
            table: LINUX_EXIT_ROUTE_TABLE,
            action: FR_ACT_TO_TBL,
            attrs: table_attrs.clone(),
        }));
        // 2. A rule that jumps to our anchor priority.
        let mut goto_attrs = prio(5150);
        nl_append_rta(&mut goto_attrs, FRA_GOTO, &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes());
        assert!(install_rule(&NetlinkRuleSpec {
            family: libc::AF_INET as u8,
            dst_len: 0,
            table: 0,
            action: FR_ACT_GOTO,
            attrs: goto_attrs.clone(),
        }));
        // 3. The anchor itself.
        let mut anchor_attrs = prio(LINUX_EXIT_ANCHOR_PRIO);
        nl_append_rta(
            &mut anchor_attrs,
            FRA_FWMARK,
            &LINUX_EXIT_ANCHOR_MARK.to_ne_bytes(),
        );
        nl_append_rta(&mut anchor_attrs, FRA_FWMASK, &u32::MAX.to_ne_bytes());
        assert!(install_rule(&NetlinkRuleSpec {
            family: libc::AF_INET as u8,
            dst_len: 0,
            table: RT_TABLE_MAIN,
            action: FR_ACT_TO_TBL,
            attrs: anchor_attrs.clone(),
        }));
        // 4. A host rule that merely sits in our priority range: it must survive.
        let host_attrs = prio(5160);
        assert!(install_rule(&NetlinkRuleSpec {
            family: libc::AF_INET as u8,
            dst_len: 0,
            table: 100,
            action: FR_ACT_TO_TBL,
            attrs: host_attrs.clone(),
        }));

        let before = ip_rule_show();
        assert!(
            before.contains("5100:") && before.contains("5150:") && before.contains("5160:"),
            "setup failed, rules:\n{before}"
        );

        sweep_stale_linux_exit_rules();

        let after = ip_rule_show();
        assert!(
            !after.contains("5100:"),
            "the table-200 rule must be gone:\n{after}"
        );
        assert!(
            !after.contains("5150:"),
            "the goto rule must be gone:\n{after}"
        );
        assert!(
            !after.contains(&format!("{}:", LINUX_EXIT_ANCHOR_PRIO)),
            "the anchor must be gone:\n{after}"
        );
        assert!(
            after.contains("5160:"),
            "the host's own rule must survive the sweep:\n{after}"
        );
    }

    fn build_ipv4_packet(src: Ipv4Addr, dst: Ipv4Addr, payload: &[u8]) -> Vec<u8> {
        let total_len = (20 + payload.len()) as u16;
        let mut pkt = vec![0u8; total_len as usize];
        pkt[0] = 0x45; // IPv4, IHL=5 (20 bytes)
        pkt[2..4].copy_from_slice(&total_len.to_be_bytes());
        pkt[8] = 64; // TTL
        pkt[9] = 17; // UDP
        pkt[12..16].copy_from_slice(&src.octets());
        pkt[16..20].copy_from_slice(&dst.octets());
        pkt[20..].copy_from_slice(payload);
        pkt
    }

    #[test]
    fn icmp_host_unreachable_quotes_original_and_has_valid_checksums() {
        let src: Ipv4Addr = "10.123.45.1".parse().unwrap();
        let dst: Ipv4Addr = "10.123.45.9".parse().unwrap();
        let orig = build_ipv4_packet(src, dst, &[1, 2, 3, 4, 5, 6, 7, 8]);
        let icmp = build_ipv4_icmp_host_unreachable(src, dst, &orig);
        assert_eq!(icmp[0] >> 4, 4);
        assert_eq!(icmp[9], 1); // ICMP
        assert_eq!(icmp[20], 3); // Destination Unreachable
        assert_eq!(icmp[21], 1); // Host Unreachable
        assert_eq!(&icmp[12..16], &src.octets());
        assert_eq!(&icmp[16..20], &dst.octets());
        assert_eq!(&icmp[28..], &orig[..28]);

        for range in [&icmp[..20], &icmp[20..]] {
            let mut sum: u32 = range
                .chunks_exact(2)
                .map(|c| u32::from(u16::from_be_bytes([c[0], c[1]])))
                .sum();
            while (sum >> 16) != 0 {
                sum = (sum & 0xFFFF) + (sum >> 16);
            }
            assert_eq!(sum, 0xFFFF, "checksum must verify");
        }
    }

    #[test]
    fn parse_ipv4_endpoints_accepts_valid_ipv4_and_rejects_ipv6_and_truncated() {
        let pkt = build_ipv4_packet(
            Ipv4Addr::new(100, 88, 0, 1),
            Ipv4Addr::new(100, 88, 0, 2),
            b"hello",
        );
        assert_eq!(
            parse_ipv4_endpoints(&pkt),
            Some((Ipv4Addr::new(100, 88, 0, 1), Ipv4Addr::new(100, 88, 0, 2)))
        );

        let mut ipv6_pkt = vec![0u8; 40];
        ipv6_pkt[0] = 0x60;
        assert_eq!(parse_ipv4_endpoints(&ipv6_pkt), None);

        assert_eq!(parse_ipv4_endpoints(&pkt[..10]), None);
    }

    #[tokio::test]
    async fn memory_tun_pair_roundtrips_packets() {
        let (a, b) = memory_tun_pair(ASTMORA_MESH_TUN_MTU);
        let pkt = build_ipv4_packet(
            Ipv4Addr::new(100, 88, 0, 1),
            Ipv4Addr::new(100, 88, 0, 2),
            b"ping",
        );
        b.inject(pkt.clone()).await.unwrap();
        let mut buf = [0u8; 256];
        let n = a.read_packet(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], pkt.as_slice());

        a.write_packet(&pkt).await.unwrap();
        let back = b.recv().await.unwrap();
        assert_eq!(back, pkt);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn netlink_ipv4_rule_message_matches_kernel_abi() {
        let msg = build_netlink_ipv4_rule_msg(
            true,
            Ipv4Addr::new(10, 123, 45, 0),
            24,
            LINUX_TUN_POLICY_RULE_PRIO,
        );
        assert_eq!(u32::from_ne_bytes([msg[0], msg[1], msg[2], msg[3]]), 44);
        assert_eq!(u16::from_ne_bytes([msg[4], msg[5]]), 32); // RTM_NEWRULE
        assert_eq!(msg[16], libc::AF_INET as u8);
        assert_eq!(msg[17], 24); // dst_len
        assert_eq!(msg[20], 254); // RT_TABLE_MAIN
        assert_eq!(msg[23], 1); // FR_ACT_TO_TBL
        assert_eq!(u16::from_ne_bytes([msg[30], msg[31]]), 1); // FRA_DST
        assert_eq!(&msg[32..36], &[10, 123, 45, 0]);
        assert_eq!(u16::from_ne_bytes([msg[38], msg[39]]), 6); // FRA_PRIORITY
        assert_eq!(
            u32::from_ne_bytes([msg[40], msg[41], msg[42], msg[43]]),
            LINUX_TUN_POLICY_RULE_PRIO
        );

        let del = build_netlink_ipv4_rule_msg(
            false,
            Ipv4Addr::new(10, 123, 45, 0),
            24,
            LINUX_TUN_POLICY_RULE_PRIO,
        );
        assert_eq!(u16::from_ne_bytes([del[4], del[5]]), 33); // RTM_DELRULE
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn netlink_root_exit_route_and_rules_build_cleanly() {
        let route_add = build_netlink_default_route_msg(true, LINUX_EXIT_ROUTE_TABLE, 42);
        assert_eq!(
            u32::from_ne_bytes([route_add[0], route_add[1], route_add[2], route_add[3]]) as usize,
            route_add.len()
        );
        assert_eq!(u16::from_ne_bytes([route_add[4], route_add[5]]), 24); // RTM_NEWROUTE
        assert_eq!(route_add[16], libc::AF_INET as u8);
        assert_eq!(route_add[17], 0); // dst_len = 0 (0.0.0.0/0)
        assert_eq!(route_add[20], LINUX_EXIT_ROUTE_TABLE);
        assert_eq!(u32::from_ne_bytes([route_add[32], route_add[33], route_add[34], route_add[35]]), 42);

        let local_lan = vec!["192.168.31.0/24".parse::<crate::bypass::Ipv4Cidr>().unwrap()];
        let specs = build_linux_exit_rule_specs(&local_lan, LINUX_EXIT_BYPASS_SOCKET_MARK);
        // 1 anchor + 1 bypass-mark + 1 DNS UDP/53 + 4 bypass CIDRs (multicast, bcast, link-local, 192.168.31.0/24) + 1 uidrange
        assert_eq!(specs.len(), 8);
        // Anchor must be first so all subsequent FRA_GOTO rules resolve cleanly, and removed last on reverse teardown.
        assert_eq!(specs[0].table, 254);
        assert_eq!(specs[0].action, 1);
        // Bypass mark rule uses FRA_GOTO (action=2).
        assert_eq!(specs[1].action, 2);
        // DNS UDP/53 rule targets table 200.
        assert_eq!(specs[2].table, LINUX_EXIT_ROUTE_TABLE);
        // App UID range rule targets table 200.
        assert_eq!(specs.last().unwrap().table, LINUX_EXIT_ROUTE_TABLE);
        for spec in &specs {
            let add_msg = spec.to_msg(true);
            assert_eq!(add_msg.len() % 4, 0);
            assert_eq!(
                u32::from_ne_bytes([add_msg[0], add_msg[1], add_msg[2], add_msg[3]]) as usize,
                add_msg.len()
            );
        }
    }

    #[test]
    fn cap_eff_parser_detects_cap_net_admin_bit_12() {
        let without = "Name:\tastmora\nUid:\t1000\t1000\t1000\t1000\nCapEff:\t0000000000000000\n";
        let with_net_admin = "Name:\tastmora\nCapInh:\t0000000000003000\nCapEff:\t0000000000001000\n";
        let with_both = "CapEff:\t0000000000003000\n";
        assert!(!parse_cap_eff_has_net_admin(without));
        assert!(parse_cap_eff_has_net_admin(with_net_admin));
        assert!(parse_cap_eff_has_net_admin(with_both));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn netlink_desktop_cap_net_admin_exit_rules_build_cleanly() {
        let opts = LinuxExitRoutingOptions {
            local_bypass_cidrs: vec!["192.168.31.0/24".parse::<crate::bypass::Ipv4Cidr>().unwrap()],
            bypass_lan: true,
            remote_subnet_cidrs: vec!["10.20.0.0/24".parse::<crate::bypass::Ipv4Cidr>().unwrap()],
            underlay_bypass_ips: vec![
                Ipv4Addr::new(144, 225, 124, 184),
                Ipv4Addr::new(192, 168, 31, 1), // private LAN IP ignored in underlay list
            ],
            iroh_udp_local_ports: vec![45678, 0, 45678],
            bypass_mark: LINUX_EXIT_BYPASS_SOCKET_MARK,
            is_android: false,
        };
        let specs = build_linux_exit_rule_specs_with_options(&opts, false);
        // 1 anchor (5200)
        // + 1 bypass mark (5010)
        // + 1 iroh sport (5012, deduped + zero skipped)
        // + 1 public underlay /32 (5020, private IP ignored)
        // + 1 DNS UDP/53 (5100)
        // + 1 remote subnet (5110)
        // + 7 bypass CIDRs (multicast, bcast, link-local, 192.168.31.0/24, 10/8, 172.16/12, 192.168/16)
        // + 1 wildcard catch-all (5180)
        // = 14 rules
        assert_eq!(specs.len(), 14);
        assert_eq!(specs[0].table, 254); // anchor first
        assert_eq!(specs[1].action, 2); // bypass mark goto anchor
        assert_eq!(specs[2].action, 2); // iroh sport goto anchor
        assert_eq!(specs[3].dst_len, 32); // underlay /32
        assert_eq!(specs[4].table, LINUX_EXIT_ROUTE_TABLE); // DNS UDP/53
        assert_eq!(specs[5].table, LINUX_EXIT_ROUTE_TABLE); // remote subnet BEFORE LAN bypass
        assert_eq!(specs[5].dst_len, 24);
        let last = specs.last().unwrap();
        assert_eq!(last.table, LINUX_EXIT_ROUTE_TABLE);
        assert_eq!(last.dst_len, 0);

        for spec in &specs {
            let add_msg = spec.to_msg(true);
            assert_eq!(add_msg.len() % 4, 0);
            assert_eq!(
                u32::from_ne_bytes([add_msg[0], add_msg[1], add_msg[2], add_msg[3]]) as usize,
                add_msg.len()
            );
        }
    }

    #[cfg(target_os = "linux")]
    fn rule_priority(spec: &NetlinkRuleSpec) -> u32 {
        let mut pos = 0usize;
        while pos + 4 <= spec.attrs.len() {
            let rta_len = u16::from_ne_bytes([spec.attrs[pos], spec.attrs[pos + 1]]) as usize;
            let rta_type = u16::from_ne_bytes([spec.attrs[pos + 2], spec.attrs[pos + 3]]);
            if rta_len < 4 || pos + rta_len > spec.attrs.len() {
                break;
            }
            if rta_type == 6 && rta_len >= 8 {
                return u32::from_ne_bytes([
                    spec.attrs[pos + 4],
                    spec.attrs[pos + 5],
                    spec.attrs[pos + 6],
                    spec.attrs[pos + 7],
                ]);
            }
            pos += (rta_len + 3) & !3;
        }
        panic!("rule has no FRA_PRIORITY attribute");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dns_capture_rule_is_evaluated_after_lan_bypass_cidrs() {
        let opts = LinuxExitRoutingOptions {
            local_bypass_cidrs: vec!["192.168.31.0/24".parse::<crate::bypass::Ipv4Cidr>().unwrap()],
            bypass_lan: true,
            bypass_mark: LINUX_EXIT_BYPASS_SOCKET_MARK,
            ..Default::default()
        };
        let specs = build_linux_exit_rule_specs_with_options(&opts, false);
        let dns = specs
            .iter()
            .find(|s| {
                s.table == LINUX_EXIT_ROUTE_TABLE
                    && s.dst_len == 0
                    && rule_priority(s) == LINUX_EXIT_RULE_DNS_UDP_PRIO
            })
            .expect("DNS capture rule present");
        let highest_bypass = specs
            .iter()
            .filter(|s| s.action == 2)
            .map(rule_priority)
            .max()
            .unwrap();
        assert!(
            rule_priority(dns) > highest_bypass,
            "DNS capture must be evaluated after every bypass rule so LAN resolvers stay direct"
        );
        assert!(rule_priority(dns) < LINUX_EXIT_RULE_CATCH_ALL_PRIO);
    }

    #[test]
    fn android_chroot_detection_handles_missing_build_prop_and_env() {
        assert!(!detect_is_android_from_signals(
            false,
            false,
            false,
            None,
            Some("Linux version 6.8.0-generic (ubuntu)"),
        ));
        // Android Debian chroot strips ANDROID_ROOT and lacks /system/build.prop, but /proc/version has "android".
        assert!(detect_is_android_from_signals(
            false,
            false,
            false,
            None,
            Some("Linux version 5.10.269-android12-9-gki"),
        ));
        assert!(detect_is_android_from_signals(
            false,
            false,
            false,
            Some("android"),
            None,
        ));
        assert!(detect_is_android_from_signals(false, false, true, None, None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn netlink_root_ipv6_exit_rules_intercept_dns_and_preserve_android_system_uids() {
        let opts = LinuxExitRoutingOptions {
            bypass_mark: LINUX_EXIT_BYPASS_SOCKET_MARK,
            is_android: true,
            ..Default::default()
        };
        // Non-root on an IPv6-only host (no IPv4 default route): nothing, or the host would lose
        // the Hub and every connection.
        assert!(build_linux_exit_ipv6_rule_specs(&opts, false, false).is_empty());
        // Non-root with IPv4 connectivity: fast-fail catch-all without DNS capture and without a
        // UID range (there is no UID isolation in non-root mode).
        let non_root = build_linux_exit_ipv6_rule_specs(&opts, false, true);
        assert!(non_root
            .iter()
            .all(|s| s.table != LINUX_EXIT_ROUTE_TABLE));
        assert_eq!(non_root.last().unwrap().action, 6); // FR_ACT_UNREACHABLE
        let specs = build_linux_exit_ipv6_rule_specs(&opts, true, true);
        // anchor + bypass_mark + UDP/53 + fe80::/10 + ff00::/8 + unreachable uidrange
        assert_eq!(specs.len(), 6);
        assert_eq!(specs[0].family, libc::AF_INET6 as u8);
        assert_eq!(specs[2].table, LINUX_EXIT_ROUTE_TABLE); // IPv6 UDP/53 -> table 200
        assert_eq!(specs.last().unwrap().action, 6); // FR_ACT_UNREACHABLE
        for spec in &specs {
            let msg = spec.to_msg(true);
            assert_eq!(msg.len() % 4, 0);
            assert_eq!(msg[16], libc::AF_INET6 as u8);
        }
    }

    #[test]
    fn peer_dial_backoff_grows_exponentially_and_is_capped() {
        assert_eq!(peer_dial_backoff(0), PEER_DIAL_BACKOFF_BASE);
        assert_eq!(peer_dial_backoff(1), PEER_DIAL_BACKOFF_BASE);
        assert_eq!(peer_dial_backoff(2), PEER_DIAL_BACKOFF_BASE * 2);
        assert_eq!(peer_dial_backoff(3), PEER_DIAL_BACKOFF_BASE * 4);
        assert_eq!(peer_dial_backoff(4), PEER_DIAL_BACKOFF_BASE * 8);
        assert_eq!(peer_dial_backoff(5), PEER_DIAL_BACKOFF_BASE * 16);
        // Capped, and never panics on absurd failure counts.
        assert_eq!(peer_dial_backoff(6), PEER_DIAL_BACKOFF_MAX);
        assert_eq!(peer_dial_backoff(7), PEER_DIAL_BACKOFF_MAX);
        assert_eq!(peer_dial_backoff(64), PEER_DIAL_BACKOFF_MAX);
        assert_eq!(peer_dial_backoff(u32::MAX), PEER_DIAL_BACKOFF_MAX);
    }

    #[test]
    fn jittered_backoff_stays_within_bounds_and_spreads_retries() {
        let base = PEER_DIAL_BACKOFF_BASE;
        let mut seen = std::collections::HashSet::new();
        for i in 0..64u64 {
            let d = jitter_backoff(base, i);
            assert!(
                d >= base.mul_f64(0.70) && d <= base.mul_f64(1.30),
                "jitter out of bounds: {d:?}"
            );
            seen.insert(d.as_millis());
        }
        // Different peers must not all get the same delay, otherwise they retry in lockstep.
        assert!(
            seen.len() > 32,
            "jitter is not spreading peers: {} distinct values",
            seen.len()
        );
    }

    #[test]
    fn hub_dial_breaker_limits_parallel_probes_after_a_failure() {
        let now = Instant::now();
        let mut breaker = HubDialBreaker::default();

        // Healthy path: every peer may dial in parallel.
        assert!(breaker.try_start_dial(now));
        assert!(breaker.try_start_dial(now));

        // One dial failed -> the breaker opens and blocks everyone.
        breaker.on_failure(now);
        assert!(!breaker.try_start_dial(now));
        assert!(!breaker.try_start_dial(now + HUB_DIAL_PAUSE / 2));

        // After the pause exactly ONE peer may probe the Hub again.
        let after = now + HUB_DIAL_PAUSE;
        assert!(breaker.try_start_dial(after));
        assert!(
            !breaker.try_start_dial(after),
            "only one probe may run while the breaker is open"
        );

        // A successful probe closes the breaker: parallel dials are allowed again.
        breaker.on_success();
        assert!(breaker.try_start_dial(after));
        assert!(breaker.try_start_dial(after));
    }

    #[test]
    fn hub_dial_breaker_reclaims_a_dead_probe_slot() {
        let now = Instant::now();
        let mut breaker = HubDialBreaker::default();
        breaker.on_failure(now);
        let after = now + HUB_DIAL_PAUSE;
        assert!(breaker.try_start_dial(after));
        // The probe never reported back: after the probe timeout another peer may take over.
        assert!(!breaker.try_start_dial(after + HUB_DIAL_PROBE_TIMEOUT / 2));
        assert!(breaker.try_start_dial(after + HUB_DIAL_PROBE_TIMEOUT));
    }

    #[test]
    fn hub_dial_breaker_ignores_non_hub_peer_failures_and_releases_probe_slot() {
        let now = Instant::now();
        let mut breaker = HubDialBreaker::default();

        // A single-peer QUIC timeout/error while Closed must NOT open the global Hub breaker.
        breaker.on_non_hub_failure();
        assert_eq!(breaker.state, HubDialBreakerState::Closed);
        assert!(breaker.try_start_dial(now));

        // If a probe hits a peer-specific (non-Hub) failure, the probe slot is released back to
        // Closed so other peers are not blocked for HUB_DIAL_PROBE_TIMEOUT.
        breaker.on_failure(now);
        let after = now + HUB_DIAL_PAUSE;
        assert!(breaker.try_start_dial(after));
        assert!(!breaker.try_start_dial(after));
        breaker.on_non_hub_failure();
        assert_eq!(breaker.state, HubDialBreakerState::Closed);
        assert!(breaker.try_start_dial(after));
    }

    #[test]
    fn simultaneous_open_tie_breaker_converges_on_single_connection() {
        let id_a = crate::SecretKey::from_bytes(&[1u8; 32]).public();
        let id_b = crate::SecretKey::from_bytes(&[2u8; 32]).public();
        let (small, large) = if id_a.as_bytes() < id_b.as_bytes() {
            (id_a, id_b)
        } else {
            (id_b, id_a)
        };

        // Smaller ID always prefers its outbound over peer's inbound.
        assert!(!should_replace_live_peer_conn(small, large, true, false));
        assert!(should_replace_live_peer_conn(small, large, false, true));

        // Larger ID always prefers peer's inbound over its own outbound.
        assert!(should_replace_live_peer_conn(large, small, true, false));
        assert!(!should_replace_live_peer_conn(large, small, false, true));

        // Same-direction reconnects always replace stale connections.
        assert!(should_replace_live_peer_conn(small, large, false, false));
        assert!(should_replace_live_peer_conn(large, small, true, true));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn netlink_del_default_route_any_oif_matches_kernel_abi() {
        for fam in [libc::AF_INET as u8, libc::AF_INET6 as u8] {
            let msg = build_netlink_del_default_route_any_oif(fam, LINUX_EXIT_ROUTE_TABLE);
            assert_eq!(msg.len(), 28);
            assert_eq!(u32::from_ne_bytes([msg[0], msg[1], msg[2], msg[3]]), 28);
            assert_eq!(u16::from_ne_bytes([msg[4], msg[5]]), 25); // RTM_DELROUTE
            assert_eq!(msg[16], fam);
            assert_eq!(msg[17], 0); // dst_len = 0
            assert_eq!(msg[20], LINUX_EXIT_ROUTE_TABLE);
            assert_eq!(msg[22], 255); // RT_SCOPE_NOWHERE
        }
    }
}
