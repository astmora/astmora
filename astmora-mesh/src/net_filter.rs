//! Filters overlay / VPN / TUN / container virtual interfaces out of `astmora-mesh`
//! address discovery and QUIC path selection.
//!
//! When a host runs MoraLink (`moralink0` / `10.123.45.0/24`), EasyTier (`tun*`), Tailscale,
//! WireGuard, or Docker bridges alongside `astmora-mesh`, `iroh` enumerates every local IP on
//! `0.0.0.0:0`. Without filtering, `astmora-mesh` routes QUIC packets over another overlay's
//! TUN interface — causing double-tunnel overhead and misreporting Relay-backed TUN paths as
//! "direct" P2P.
//!
//! This module keeps `astmora-mesh` strictly isolated from external VPN/TUN overlays while
//! leaving those overlays untouched so both networks coexist cleanly without conflict.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, RwLock},
    time::Duration,
};

use ipnet::{IpNet, Ipv4Net};
use iroh::endpoint::transports::{
    AddrKind, FourTuple, PathSelection, PathSelectionContext, PathSelectionData, PathSelector,
};
use tracing::trace;

/// Well-known overlay subnets always excluded even on hosts that do not run those TUN
/// interfaces locally (protects against QUIC-over-TUN routing loops and double-encapsulation):
/// - `10.123.45.0/24`: MoraLink default mesh subnet
/// - `100.88.0.0/16`: Astmora Mesh optional virtual TUN subnet
fn well_known_overlay_nets() -> Vec<IpNet> {
    vec![
        IpNet::V4(Ipv4Net::new(Ipv4Addr::new(10, 123, 45, 0), 24).expect("valid CIDR")),
        IpNet::V4(Ipv4Net::new(Ipv4Addr::new(100, 88, 0, 0), 16).expect("valid CIDR")),
    ]
}

/// Interface name prefixes belonging to VPN / TUN / TAP / overlay / container virtual adapters.
const OVERLAY_IFACE_PREFIXES: &[&str] = &[
    "astmora",
    "moralink",
    "tun",
    "tap",
    "utun",
    "wg",
    "wireguard",
    "tailscale",
    "easytier",
    "zerotier",
    "zt",
    "docker",
    "br-",
    "veth",
    "virbr",
    "podman",
    "cni",
    "flannel",
    "calico",
    "kube",
    "vboxnet",
    "vmnet",
    "vethernet",
    "clash",
    "mihomo",
    "singbox",
    "sing-box",
    "xray",
    "v2ray",
    "hysteria",
    "flclash",
    "nekobox",
    "nordlynx",
    "mullvad",
    "warp",
    "openvpn",
    "ppp",
    "wintun",
];

/// Substrings matching friendly adapter names on Windows / macOS (e.g. `vEthernet (WSL)`).
const OVERLAY_IFACE_SUBSTRINGS: &[&str] = &[
    "astmora",
    "moralink",
    "easytier",
    "tailscale",
    "wireguard",
    "zerotier",
    "wintun",
    "vethernet",
    "hyper-v",
    "wsl",
    "vmware",
    "virtualbox",
    "clash",
    "mihomo",
    "sing-box",
];

/// Returns `true` if `name` identifies a VPN / TUN / overlay / container virtual interface.
pub fn is_overlay_interface_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if OVERLAY_IFACE_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return true;
    }
    if OVERLAY_IFACE_SUBSTRINGS
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return true;
    }
    false
}

/// Returns `true` if `name` is a kernel TUN/TAP device on Linux (catches arbitrarily named TUNs).
/// Skipped on Android where SELinux denies untrusted apps reading `/sys/class/net` and
/// `OVERLAY_IFACE_PREFIXES` already filters `tun*` / `astmora*`.
#[cfg(target_os = "linux")]
fn is_linux_tun_device(name: &str) -> bool {
    // Reject path separators to avoid unexpected path traversal.
    if name.is_empty() || name.contains('/') || name.contains('\0') {
        return false;
    }
    std::path::Path::new("/sys/class/net")
        .join(name)
        .join("tun_flags")
        .exists()
}

#[cfg(not(target_os = "linux"))]
fn is_linux_tun_device(_name: &str) -> bool {
    false
}

/// Dynamically tracks local overlay / TUN / container interface subnets that `astmora-mesh`
/// must never advertise, dial, or select as a direct QUIC path.
#[derive(Debug, Clone)]
pub struct OverlayFilter {
    excluded_nets: Arc<RwLock<Vec<IpNet>>>,
}

impl Default for OverlayFilter {
    fn default() -> Self {
        Self::new_static(Vec::new())
    }
}

impl OverlayFilter {
    /// Creates a filter pre-populated with well-known overlay subnets plus `extra_nets`.
    pub fn new_static(extra_nets: Vec<IpNet>) -> Self {
        let mut nets = well_known_overlay_nets();
        for net in extra_nets {
            if !nets.contains(&net) {
                nets.push(net);
            }
        }
        Self {
            excluded_nets: Arc::new(RwLock::new(nets)),
        }
    }

    /// Detects local virtual/TUN/overlay subnets right now using `netwatch`.
    pub async fn detect() -> Self {
        let filter = Self::default();
        filter.refresh().await;
        filter
    }

    /// Re-scans local host network interfaces and updates the excluded overlay subnet set.
    pub async fn refresh(&self) {
        let state = netwatch::interfaces::State::new().await;
        let nets = collect_overlay_nets_from_state(&state);
        *self
            .excluded_nets
            .write()
            .unwrap_or_else(|e| e.into_inner()) = nets;
    }

    /// Returns a snapshot of all currently excluded subnets (for diagnostics / tests).
    pub fn excluded_nets(&self) -> Vec<IpNet> {
        self.excluded_nets
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns `true` if `ip` falls inside an excluded overlay / TUN / container subnet.
    /// Loopback addresses (`127.0.0.1`, `::1`) are never excluded so local tests and loopback
    /// deployments continue working.
    pub fn is_excluded_ip(&self, ip: IpAddr) -> bool {
        let canonical = ip.to_canonical();
        if canonical.is_loopback() || canonical.is_unspecified() {
            return false;
        }
        let guard = self.excluded_nets.read().unwrap_or_else(|e| e.into_inner());
        guard.iter().any(|net| net.contains(&canonical))
    }

    /// Filters an iterator of `SocketAddr`, dropping addresses on excluded overlay/TUN subnets.
    pub fn filter_socket_addrs(&self, addrs: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
        addrs
            .into_iter()
            .filter(|addr| !self.is_excluded_ip(addr.ip()))
            .collect()
    }
}

fn collect_overlay_nets_from_state(state: &netwatch::interfaces::State) -> Vec<IpNet> {
    let mut nets = well_known_overlay_nets();
    for iface in state.interfaces.values() {
        let name = iface.name();
        if !is_overlay_interface_name(name) && !is_linux_tun_device(name) {
            continue;
        }
        for raw_net in iface.addrs() {
            let truncated = match raw_net {
                netwatch::interfaces::IpNet::V4(v4) => IpNet::V4(v4.trunc()),
                netwatch::interfaces::IpNet::V6 { net, .. } => IpNet::V6(net.trunc()),
            };
            // Never accidentally exclude a /0 default route or loopback range.
            if truncated.prefix_len() == 0 || truncated.addr().is_loopback() {
                continue;
            }
            if !nets.contains(&truncated) {
                nets.push(truncated);
            }
        }
    }
    nets
}

/// How much IPv6 direct paths are preferred over IPv4 direct paths (matches iroh default).
const IPV6_RTT_ADVANTAGE: Duration = Duration::from_millis(3);

/// Stickiness threshold for biased RTT comparisons to prevent path flapping (matches iroh default).
const RTT_SWITCHING_MIN: Duration = Duration::from_millis(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TransportTier {
    Primary = 0,
    Backup = 1,
}

/// Custom `iroh` [`PathSelector`] that mirrors `iroh`'s default RTT-biased selection
/// (Direct IP > Relay, IPv6 3ms advantage, 5ms anti-flapping hysteresis) while strictly refusing
/// to select any IP path traversing a detected overlay / TUN / VPN / container interface.
#[derive(Debug, Clone)]
pub struct OverlayAwarePathSelector {
    filter: Arc<OverlayFilter>,
}

impl OverlayAwarePathSelector {
    pub fn new(filter: Arc<OverlayFilter>) -> Self {
        Self { filter }
    }

    fn is_excluded_path(&self, path: &FourTuple) -> bool {
        match path {
            FourTuple::Ip { remote, local } => {
                self.filter.is_excluded_ip(remote.ip())
                    || local.is_some_and(|l| self.filter.is_excluded_ip(l))
            }
            FourTuple::Relay { .. } | FourTuple::Custom { .. } => false,
        }
    }

    fn sort_key(path: &FourTuple, rtt: Duration) -> (TransportTier, i128) {
        let (tier, bias_ns): (TransportTier, i128) = match path.addr_kind() {
            AddrKind::IpV4 => (TransportTier::Primary, 0),
            AddrKind::IpV6 => (
                TransportTier::Primary,
                -(IPV6_RTT_ADVANTAGE.as_nanos() as i128),
            ),
            AddrKind::Relay => (TransportTier::Backup, 0),
            AddrKind::Custom(_) => (TransportTier::Primary, 0),
        };
        let biased_rtt = (rtt.as_nanos() as i128).saturating_add(bias_ns);
        (tier, biased_rtt)
    }
}

impl PathSelector for OverlayAwarePathSelector {
    fn select(&self, ctx: &PathSelectionContext<'_>) -> PathSelection {
        let current = ctx.current();
        let mut best: Option<(PathSelectionData<'_>, (TransportTier, i128))> = None;
        let mut current_key: Option<(TransportTier, i128)> = None;

        for psd in ctx.paths() {
            let network_path = psd.network_path();
            if self.is_excluded_path(network_path) {
                trace!(%network_path, "skipping overlay/TUN path in astmora-mesh PathSelector");
                continue;
            }
            let Some(stats) = psd.stats() else {
                continue;
            };
            let key = Self::sort_key(network_path, stats.rtt);

            if Some(network_path) == current && current_key.is_none_or(|c| key < c) {
                current_key = Some(key);
            }
            if best.as_ref().is_none_or(|(_, b)| key < *b) {
                best = Some((psd, key));
            }
        }

        let mut selection = PathSelection::none();
        let Some((best_psd, (best_tier, best_biased))) = best else {
            return selection;
        };

        // If we have no current path (or current path was an excluded overlay), switch immediately.
        let Some((current_tier, current_biased)) = current_key else {
            selection.set(&best_psd);
            return selection;
        };

        if current_tier != best_tier {
            selection.set(&best_psd);
        } else if best_biased + RTT_SWITCHING_MIN.as_nanos() as i128 <= current_biased {
            selection.set(&best_psd);
        }
        selection
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_interface_names_are_identified_without_false_positives() {
        for overlay in [
            "astmora0",
            "AstmoraMesh",
            "moralink0",
            "MoraLink",
            "tun0",
            "tun1",
            "utun3",
            "wg0",
            "tailscale0",
            "docker0",
            "br-e4a39b6d2116",
            "veth0920c8b",
            "vEthernet (WSL)",
            "vEthernet (Default Switch)",
            "Wintun Userspace Tunnel",
            "clash0",
            "zt3j4k5l",
        ] {
            assert!(
                is_overlay_interface_name(overlay),
                "expected {overlay} to be recognized as overlay/virtual"
            );
        }

        for physical in [
            "enp6s0",
            "eth0",
            "eno1",
            "ens33",
            "wlan0",
            "wlp3s0",
            "en0",
            "en1",
            "rmnet_data0",
            "Ethernet",
            "Wi-Fi",
            "以太网",
        ] {
            assert!(
                !is_overlay_interface_name(physical),
                "expected physical interface {physical} not to be excluded"
            );
        }
    }

    #[test]
    fn filter_excludes_moralink_and_configured_tun_subnets_but_keeps_lan_public_and_loopback() {
        let filter = OverlayFilter::new_static(vec![
            "10.126.126.0/24".parse().unwrap(),
            "10.10.10.0/24".parse().unwrap(),
            "172.17.0.0/16".parse().unwrap(),
        ]);

        // Excluded overlay/container subnets
        assert!(filter.is_excluded_ip("100.88.0.1".parse().unwrap()));
        assert!(filter.is_excluded_ip("100.88.12.34".parse().unwrap()));
        assert!(filter.is_excluded_ip("::ffff:100.88.0.5".parse().unwrap()));
        assert!(filter.is_excluded_ip("10.123.45.4".parse().unwrap()));
        assert!(filter.is_excluded_ip("10.123.45.14".parse().unwrap()));
        assert!(filter.is_excluded_ip("10.126.126.110".parse().unwrap()));
        assert!(filter.is_excluded_ip("10.10.10.110".parse().unwrap()));
        assert!(filter.is_excluded_ip("172.17.0.1".parse().unwrap()));
        // IPv4-mapped IPv6 of excluded IPv4
        assert!(filter.is_excluded_ip("::ffff:10.123.45.5".parse().unwrap()));

        // Allowed physical LAN, public IPv4/IPv6, and loopback
        assert!(!filter.is_excluded_ip("192.168.31.110".parse().unwrap()));
        assert!(!filter.is_excluded_ip("192.168.31.104".parse().unwrap()));
        assert!(!filter.is_excluded_ip("116.30.193.50".parse().unwrap()));
        assert!(!filter.is_excluded_ip("183.23.96.181".parse().unwrap()));
        assert!(!filter.is_excluded_ip("2409:815a:3495:7526::1".parse().unwrap()));
        assert!(!filter.is_excluded_ip("127.0.0.1".parse().unwrap()));
        assert!(!filter.is_excluded_ip("::1".parse().unwrap()));
    }

    #[test]
    fn path_selector_excludes_overlay_four_tuples() {
        let filter = Arc::new(OverlayFilter::new_static(vec![
            "10.126.126.0/24".parse().unwrap(),
        ]));
        let selector = OverlayAwarePathSelector::new(filter);

        let astmora_tun_remote = FourTuple::Ip {
            remote: "100.88.0.2:16880".parse().unwrap(),
            local: Some("100.88.0.1".parse().unwrap()),
        };
        assert!(selector.is_excluded_path(&astmora_tun_remote));

        let moralink_remote = FourTuple::Ip {
            remote: "10.123.45.14:50698".parse().unwrap(),
            local: Some("10.123.45.4".parse().unwrap()),
        };
        assert!(selector.is_excluded_path(&moralink_remote));

        let overlay_local_only = FourTuple::Ip {
            remote: "116.30.193.50:45494".parse().unwrap(),
            local: Some("10.126.126.110".parse().unwrap()),
        };
        assert!(selector.is_excluded_path(&overlay_local_only));

        let lan_direct = FourTuple::Ip {
            remote: "192.168.31.104:35284".parse().unwrap(),
            local: Some("192.168.31.110".parse().unwrap()),
        };
        assert!(!selector.is_excluded_path(&lan_direct));

        let public_direct = FourTuple::Ip {
            remote: "183.23.96.181:40165".parse().unwrap(),
            local: Some("192.168.31.110".parse().unwrap()),
        };
        assert!(!selector.is_excluded_path(&public_direct));
    }
}
