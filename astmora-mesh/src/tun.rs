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
    collections::HashMap,
    future::Future,
    net::Ipv4Addr,
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, RwLock, Weak,
    },
    time::{Duration, Instant},
};

use bytes::Bytes;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh_base::EndpointId;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, watch, Mutex};
use tracing::{debug, info, trace, warn};

use crate::{
    endpoint::{MeshNode, TunConnectionHandler},
    proto::{ASTMORA_MESH_TUN_MTU, ASTMORA_MESH_TUN_PREFIX_LEN, ASTMORA_MESH_VIRTUAL_NET_CIDR},
};

const MAX_TUN_PACKET_BYTES: usize = 4096;
const PEER_TX_QUEUE_DEPTH: usize = 1024;
const PEER_DIAL_COOLDOWN: Duration = Duration::from_secs(2);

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
        let copy_len = bytes.len().min(libc::IFNAMSIZ - 1);
        req.ifr_name[..copy_len].copy_from_slice(&bytes[..copy_len]);

        let ret = unsafe { libc::ioctl(file.as_raw_fd(), TUNSETIFF as _, &mut req) };
        if ret < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::PermissionDenied
                || err.raw_os_error() == Some(libc::EPERM)
            {
                return Err(TunError::PermissionDenied(format!(
                    "创建虚拟网卡 {if_name} 权限不足，请使用 root 运行或执行 sudo setcap cap_net_admin+ep（{err}）"
                )));
            }
            return Err(TunError::Io(err));
        }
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
    if !clean.is_empty() && clean.len() < libc::IFNAMSIZ {
        if let Ok(file) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/net/tun")
        {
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
                    let _ = libc::ioctl(file.as_raw_fd(), TUNSETPERSIST as _, 0 as libc::c_int);
                }
            }
        }
    }
    if let Some(ip) = self_ip {
        if let Ok(overlay) = ipnet::Ipv4Net::new(ip, prefix_len) {
            let _ = netlink_ipv4_policy_rule(
                false,
                overlay.trunc().network(),
                prefix_len,
                LINUX_TUN_POLICY_RULE_PRIO,
            );
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn destroy_persistent_tun(_if_name: &str, _self_ip: Option<Ipv4Addr>, _prefix_len: u8) {}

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

    let mut reply = [0u8; 256];
    let n = unsafe { libc::recv(sock, reply.as_mut_ptr().cast(), reply.len(), 0) };
    if n < 20 {
        return Ok(());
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
const LINUX_EXIT_RULE_DNS_UDP_PRIO: u32 = 5030;
#[cfg(target_os = "linux")]
const LINUX_EXIT_RULE_BYPASS_CIDR_BASE_PRIO: u32 = 5040;
#[cfg(target_os = "linux")]
const LINUX_EXIT_RULE_APP_UID_PRIO: u32 = 5060;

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
    buf.push(libc::AF_INET as u8);
    buf.push(0); // dst_len = 0 (default 0.0.0.0/0)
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

#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
struct NetlinkRuleSpec {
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

        buf.push(libc::AF_INET as u8);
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
fn build_linux_exit_rule_specs(
    local_bypass_cidrs: &[crate::bypass::Ipv4Cidr],
    bypass_mark: u32,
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
        nl_append_rta(&mut attrs, FRA_FWMARK, &bypass_mark.to_ne_bytes());
        nl_append_rta(
            &mut attrs,
            FRA_FWMASK,
            &LINUX_EXIT_BYPASS_MARK_MASK.to_ne_bytes(),
        );
        nl_append_rta(&mut attrs, FRA_GOTO, &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes());
        rules.push(NetlinkRuleSpec {
            dst_len: 0,
            table: 0,
            action: FR_ACT_GOTO,
            attrs,
        });
    }

    // 3. prio 5030: Intercept ALL unmarked IPv4 UDP/53 DNS queries (including Android `netd` UID 0)
    //    into table 200 -> `astmora0` anti-pollution Split DNS (which also strips AAAA/HTTPS).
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
            dst_len: 0,
            table: LINUX_EXIT_ROUTE_TABLE,
            action: FR_ACT_TO_TBL,
            attrs,
        });
    }

    // 4. prio 5040+: Keep multicast, broadcast, link-local, and local physical LAN subnets on
    //    the physical NIC directly (note: router DNS :53 was already matched at prio 5030).
    let mut bypass_cidrs: Vec<(Ipv4Addr, u8)> = vec![
        (Ipv4Addr::new(224, 0, 0, 0), 4),
        (Ipv4Addr::new(255, 255, 255, 255), 32),
        (Ipv4Addr::new(169, 254, 0, 0), 16),
    ];
    for c in local_bypass_cidrs.iter().take(16) {
        let pair = (c.network, c.prefix_len);
        if !bypass_cidrs.contains(&pair) {
            bypass_cidrs.push(pair);
        }
    }
    for (idx, (net, prefix_len)) in bypass_cidrs.into_iter().enumerate() {
        let prio = LINUX_EXIT_RULE_BYPASS_CIDR_BASE_PRIO + idx as u32;
        let mut attrs = Vec::new();
        nl_append_rta(&mut attrs, FRA_PRIORITY, &prio.to_ne_bytes());
        nl_append_rta(&mut attrs, FRA_DST, &net.octets());
        nl_append_rta(&mut attrs, FRA_GOTO, &LINUX_EXIT_ANCHOR_PRIO.to_ne_bytes());
        rules.push(NetlinkRuleSpec {
            dst_len: prefix_len,
            table: 0,
            action: FR_ACT_GOTO,
            attrs,
        });
    }

    // 5. prio 5060: Capture all Android apps & non-root user processes (UID 1000..=u32::MAX-1)
    //    into table 200 -> `astmora0` (`smoltcp` smart-exit). UID 0 (`astmora-server` / iroh QUIC)
    //    is excluded so the tunnel itself can never loop back into `astmora0`.
    {
        let mut attrs = Vec::new();
        nl_append_rta(
            &mut attrs,
            FRA_PRIORITY,
            &LINUX_EXIT_RULE_APP_UID_PRIO.to_ne_bytes(),
        );
        let mut uid_range = [0u8; 8];
        uid_range[0..4].copy_from_slice(&1000u32.to_ne_bytes());
        uid_range[4..8].copy_from_slice(&(u32::MAX - 1).to_ne_bytes());
        nl_append_rta(&mut attrs, FRA_UID_RANGE, &uid_range);
        rules.push(NetlinkRuleSpec {
            dst_len: 0,
            table: LINUX_EXIT_ROUTE_TABLE,
            action: FR_ACT_TO_TBL,
            attrs,
        });
    }

    rules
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

    let mut reply = [0u8; 256];
    let n = unsafe { libc::recv(sock, reply.as_mut_ptr().cast(), reply.len(), 0) };
    if n < 20 {
        return Ok(());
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

/// RAII guard for Linux / Android Root transparent exit policy routing (`table 200` +
/// `prio 5010..5200` Netlink rules). Automatically removes all installed rules and routes on drop.
#[cfg(target_os = "linux")]
pub struct LinuxExitRoutingGuard {
    oif_index: u32,
    rules: Vec<NetlinkRuleSpec>,
    active: bool,
}

#[cfg(target_os = "linux")]
impl LinuxExitRoutingGuard {
    pub fn install(
        if_name: &str,
        local_bypass_cidrs: &[crate::bypass::Ipv4Cidr],
        bypass_mark: u32,
    ) -> Result<Self, TunError> {
        if unsafe { libc::geteuid() } != 0 {
            return Err(TunError::PermissionDenied(
                "Root 透明出口模式需要以 root (UID 0) 身份运行以隔离进程路由环路；非 root 环境请使用本地混合代理或 Android 系统 VPN 模式".to_owned(),
            ));
        }
        let c_name = std::ffi::CString::new(if_name.trim())
            .map_err(|_| TunError::Other("invalid TUN interface name".to_owned()))?;
        let oif_index = unsafe { libc::if_nametoindex(c_name.as_ptr()) };
        if oif_index == 0 {
            return Err(TunError::Other(format!(
                "找不到虚拟网卡接口 `{if_name}`（if_nametoindex=0）"
            )));
        }

        // Disable strict reverse-path filtering on the TUN interface so smoltcp replies are never dropped.
        let rp_path = format!("/proc/sys/net/ipv4/conf/{}/rp_filter", if_name.trim());
        let _ = std::fs::write(&rp_path, b"0\n");

        // Install default route `0.0.0.0/0 dev <if_name> table 200`.
        let route_msg = build_netlink_default_route_msg(true, LINUX_EXIT_ROUTE_TABLE, oif_index);
        netlink_send_raw(&route_msg, true).map_err(|e| {
            TunError::Other(format!("写入 Root 出口路由表 (table 200) 失败：{e}"))
        })?;

        let specs = build_linux_exit_rule_specs(local_bypass_cidrs, bypass_mark);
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
                return Err(TunError::Other(format!(
                    "写入 Root 策略路由规则失败：{err}"
                )));
            }
            installed.push(spec);
        }

        info!(
            interface = %if_name,
            oif_index,
            rule_count = installed.len(),
            "installed Linux Root transparent exit Netlink routing rules"
        );
        Ok(Self {
            oif_index,
            rules: installed,
            active: true,
        })
    }

    pub fn teardown(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        // Remove child rules in reverse order before removing the prio 5200 anchor rule.
        for spec in self.rules.iter().rev() {
            let _ = netlink_send_raw(&spec.to_msg(false), false);
        }
        let del_route =
            build_netlink_default_route_msg(false, LINUX_EXIT_ROUTE_TABLE, self.oif_index);
        let _ = netlink_send_raw(&del_route, false);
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
            let _ = std::process::Command::new(ip_bin)
                .args(["-4", "addr", "flush", "dev", if_name, "scope", "global"])
                .output();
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
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                for rel in [
                    "wintun.dll",
                    "astmora-wintun.dll",
                    r"drivers\wintun.dll",
                    r"drivers\wintun\amd64\wintun.dll",
                ] {
                    let p = dir.join(rel);
                    if p.exists() {
                        return Ok(p);
                    }
                }
            }
        }
        for fallback in [
            r"C:\Program Files\Astmora\wintun.dll",
            r"C:\Program Files\AstmoraLink\wintun.dll",
            "wintun.dll",
        ] {
            let p = PathBuf::from(fallback);
            if p.exists() {
                return Ok(p);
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
    last_dial_fail: Mutex<Option<Instant>>,
}

struct PeerLiveConn {
    conn: Connection,
    uni_send: Option<SendStream>,
}

struct RouterShared {
    node: Weak<MeshNode>,
    tun: Arc<dyn TunDevice>,
    self_ip: Ipv4Addr,
    interface_name: String,
    mtu: u16,
    routes: RwLock<PeerRoutingTable>,
    peers: Mutex<HashMap<EndpointId, Arc<PeerLinkSlot>>>,
    counters: TunCounters,
    stop_tx: watch::Sender<bool>,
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

        let shared = Arc::new(RouterShared {
            node: Arc::downgrade(&node),
            tun,
            self_ip,
            interface_name: interface_name.clone(),
            mtu,
            routes: RwLock::new(PeerRoutingTable::default()),
            peers: Mutex::new(HashMap::new()),
            counters: TunCounters::default(),
            stop_tx,
        });

        // Register inbound `ALPN_TUN` connection handler on `MeshNode`.
        let shared_in = shared.clone();
        let handler: TunConnectionHandler = Arc::new(move |peer_auth, conn| {
            let shared_c = shared_in.clone();
            Box::pin(async move {
                if !peer_auth.is_trusted_mesh() {
                    conn.close(403u32.into(), b"tun requires trusted mesh peer");
                    return;
                }
                let remote_peer = conn.remote_id();
                install_peer_connection(shared_c, remote_peer, conn).await;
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

    /// Convenience helper: opens native OS TUN (`astmora0` / `<self_ip>/16`, MTU 1380) and starts routing.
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

        // Evict cached links for peers no longer in our trusted routing table.
        let allowed_ids: std::collections::HashSet<EndpointId> = {
            let routes = self.shared.routes.read().unwrap_or_else(|e| e.into_inner());
            routes.peer_to_ip.keys().copied().collect()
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
            if let Some(live) = slot.conn.lock().await.take() {
                live.conn.close(403u32.into(), b"peer removed from tun table");
            }
        }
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
            last_error: None,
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
        info!(
            interface = %self.shared.interface_name,
            mesh_ip = %self.shared.self_ip,
            "astmora-mesh L3 TUN router stopped"
        );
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

async fn get_or_spawn_peer_slot(
    shared: &Arc<RouterShared>,
    peer_id: EndpointId,
) -> Arc<PeerLinkSlot> {
    let mut peers = shared.peers.lock().await;
    if let Some(slot) = peers.get(&peer_id) {
        return slot.clone();
    }
    let (tx_queue, rx_queue) = mpsc::channel(PEER_TX_QUEUE_DEPTH);
    let slot = Arc::new(PeerLinkSlot {
        conn: Mutex::new(None),
        tx_queue,
        last_dial_fail: Mutex::new(None),
    });
    peers.insert(peer_id, slot.clone());
    drop(peers);

    let shared_c = shared.clone();
    let slot_c = slot.clone();
    let stop_rx = shared.stop_tx.subscribe();
    tokio::spawn(async move {
        run_peer_tx_worker(shared_c, peer_id, slot_c, rx_queue, stop_rx).await;
    });
    slot
}

async fn install_peer_connection(
    shared: Arc<RouterShared>,
    remote_peer: EndpointId,
    conn: Connection,
) {
    let slot = get_or_spawn_peer_slot(&shared, remote_peer).await;
    {
        let mut guard = slot.conn.lock().await;
        let should_replace = match guard.as_ref() {
            None => true,
            Some(existing) => existing.conn.close_reason().is_some(),
        };
        if should_replace {
            *guard = Some(PeerLiveConn {
                conn: conn.clone(),
                uni_send: None,
            });
        }
    }
    spawn_connection_readers(shared, remote_peer, conn);
}

fn spawn_connection_readers(
    shared: Arc<RouterShared>,
    remote_peer: EndpointId,
    conn: Connection,
) {
    // 1. QUIC unreliable datagram reader (fast path for <= ~1150B packets).
    let shared_dg = shared.clone();
    let conn_dg = conn.clone();
    let mut stop_dg = shared.stop_tx.subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop_dg.changed() => {
                    if *stop_dg.borrow() {
                        break;
                    }
                }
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

    // 2. QUIC uni-stream framed reader (fallback for > max_datagram_size packets, e.g. full 1380B TCP segments).
    let shared_uni = shared.clone();
    let mut stop_uni = shared.stop_tx.subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop_uni.changed() => {
                    if *stop_uni.borrow() {
                        break;
                    }
                }
                res = conn.accept_uni() => {
                    match res {
                        Ok(recv) => {
                            let s = shared_uni.clone();
                            let st = shared_uni.stop_tx.subscribe();
                            tokio::spawn(async move {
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
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
                continue;
            }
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
        if recv.read_exact(&mut pkt_buf[..pkt_len]).await.is_err() {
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
    };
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
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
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
        };
        let Some(peer_id) = target_peer else {
            continue;
        };
        let slot = get_or_spawn_peer_slot(&shared, peer_id).await;
        if slot.tx_queue.try_send(pkt.to_vec()).is_err() {
            trace!(%peer_id, "dropped outbound TUN packet due to full peer queue");
        }
    }
}

async fn run_peer_tx_worker(
    shared: Arc<RouterShared>,
    peer_id: EndpointId,
    slot: Arc<PeerLinkSlot>,
    mut rx_queue: mpsc::Receiver<Vec<u8>>,
    mut stop_rx: watch::Receiver<bool>,
) {
    loop {
        let pkt = tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
                continue;
            }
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
            {
                let last_fail = slot.last_dial_fail.lock().await;
                if let Some(ts) = *last_fail {
                    if ts.elapsed() < PEER_DIAL_COOLDOWN {
                        continue;
                    }
                }
            }
            let Some(node) = shared.node.upgrade() else {
                break;
            };
            match tokio::time::timeout(Duration::from_secs(5), node.connect_tun(peer_id)).await {
                Ok(Ok(conn)) => {
                    {
                        let mut guard = slot.conn.lock().await;
                        *guard = Some(PeerLiveConn {
                            conn: conn.clone(),
                            uni_send: None,
                        });
                    }
                    *slot.last_dial_fail.lock().await = None;
                    spawn_connection_readers(shared.clone(), peer_id, conn);
                }
                Ok(Err(err)) => {
                    debug!(%peer_id, %err, "ALPN_TUN connect failed");
                    *slot.last_dial_fail.lock().await = Some(Instant::now());
                    continue;
                }
                Err(_) => {
                    debug!(%peer_id, "ALPN_TUN connect timed out");
                    *slot.last_dial_fail.lock().await = Some(Instant::now());
                    continue;
                }
            }
        }

        // Send via QUIC datagram if it fits within `max_datagram_size()`, otherwise framed uni-stream.
        let send_ok = {
            let mut guard = slot.conn.lock().await;
            if let Some(live) = guard.as_mut() {
                let can_dgram = live
                    .conn
                    .max_datagram_size()
                    .is_some_and(|max_sz| pkt.len() <= max_sz);
                let sent_dgram = if can_dgram {
                    live.conn.send_datagram(Bytes::copy_from_slice(&pkt)).is_ok()
                } else {
                    false
                };
                if sent_dgram {
                    true
                } else {
                    // Fallback to persistent length-prefixed uni-stream `[u16 BE len][pkt]`.
                    if live.uni_send.is_none() {
                        match live.conn.open_uni().await {
                            Ok(s) => live.uni_send = Some(s),
                            Err(err) => {
                                debug!(%peer_id, %err, "ALPN_TUN open_uni failed");
                                *guard = None;
                            }
                        }
                    }
                    if let Some(live) = guard.as_mut() {
                        if let Some(stream) = live.uni_send.as_mut() {
                            let mut framed = Vec::with_capacity(2 + pkt.len());
                            framed.extend_from_slice(&(pkt.len() as u16).to_be_bytes());
                            framed.extend_from_slice(&pkt);
                            let res = stream.write_all(&framed).await;
                            if res.is_ok() {
                                true
                            } else {
                                live.uni_send = None;
                                if live.conn.close_reason().is_some() {
                                    *guard = None;
                                }
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
            } else {
                false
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
}
