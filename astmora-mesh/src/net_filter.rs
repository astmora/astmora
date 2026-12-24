//! Filters overlay / VPN / TUN / container virtual interfaces out of `astmora-mesh`
//! address discovery and QUIC path selection.
//!
//! When a host runs Astmora Mesh (`astmora0` / `10.123.45.0/24`), MoraLink (`moralink0`),
//! EasyTier (`tun*`), Tailscale, WireGuard, or Docker bridges alongside `astmora-mesh`, `iroh`
//! enumerates every local IP on `0.0.0.0:0`. Without filtering, `astmora-mesh` routes QUIC
//! packets over another overlay's TUN interface — causing double-tunnel overhead and misreporting
//! Relay-backed TUN paths as "direct" P2P.
//!
//! This module keeps `astmora-mesh` strictly isolated from external VPN/TUN overlays while
//! leaving those overlays untouched so both networks coexist cleanly without conflict.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, RwLock,
    },
    time::Duration,
};

use ipnet::{IpNet, Ipv4Net};
use iroh::endpoint::transports::{
    AddrKind, FourTuple, PathSelection, PathSelectionContext, PathSelectionData, PathSelector,
};
use tracing::{trace, warn};

/// Well-known overlay subnets always excluded even on hosts that do not run those TUN
/// interfaces locally (protects against QUIC-over-TUN routing loops and double-encapsulation):
/// - `10.123.45.0/24`: Astmora Mesh virtual TUN subnet (shared with MoraLink mesh subnet)
/// - `100.88.0.0/16`: Legacy Astmora Mesh virtual TUN subnet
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
    /// Caller-supplied subnets from [`OverlayFilter::new_static`]; kept across `refresh()`.
    static_extra_nets: Vec<IpNet>,
    /// Whether the host's effective default route leaves through one of the excluded
    /// overlay / TUN interfaces.
    ///
    /// A TUN-mode proxy (Xray / Clash / sing-box) installs `default dev <tun> metric 1`, so
    /// every foreign destination is sourced from that TUN's address. Refusing direct QUIC paths
    /// by that specific TUN's local address would reject *every* direct path — while the relay
    /// fallback uses the very same socket and route. However, local addresses belonging to
    /// *other* overlay interfaces (such as `astmora0`, `docker0`, or `wg0`) must remain excluded.
    default_egress_is_overlay: Arc<AtomicBool>,
    /// Subnets belonging specifically to the default-egress overlay interface (when
    /// `default_egress_is_overlay` is `true`). Only local addresses in these subnets are
    /// exempted from local-overlay rejection.
    default_egress_overlay_nets: Arc<RwLock<Vec<IpNet>>>,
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
        for net in &extra_nets {
            if !nets.contains(net) {
                nets.push(*net);
            }
        }
        Self {
            excluded_nets: Arc::new(RwLock::new(nets)),
            static_extra_nets: extra_nets,
            default_egress_is_overlay: Arc::new(AtomicBool::new(false)),
            default_egress_overlay_nets: Arc::new(RwLock::new(Vec::new())),
        }
    }

    /// Test-only constructor with a fixed state (no host inspection).
    #[cfg(test)]
    fn new_for_test(
        excluded_nets: Vec<IpNet>,
        default_egress_overlay_nets: Vec<IpNet>,
    ) -> Self {
        let is_overlay = !default_egress_overlay_nets.is_empty();
        Self {
            excluded_nets: Arc::new(RwLock::new(excluded_nets)),
            static_extra_nets: Vec::new(),
            default_egress_is_overlay: Arc::new(AtomicBool::new(is_overlay)),
            default_egress_overlay_nets: Arc::new(RwLock::new(default_egress_overlay_nets)),
        }
    }

    /// Detects local virtual/TUN/overlay subnets right now using `netwatch`.
    pub async fn detect() -> Self {
        let filter = Self::default();
        filter.refresh().await;
        filter
    }

    /// Re-scans local host network interfaces and updates the excluded overlay subnet set.
    /// Subnets passed to [`OverlayFilter::new_static`] are kept: they are part of the contract, not
    /// a one-shot seed, and dropping them after a refresh silently re-enables overlay paths.
    pub async fn refresh(&self) {
        let state = netwatch::interfaces::State::new().await;
        let mut nets = collect_overlay_nets_from_state(&state);
        for net in &self.static_extra_nets {
            if !nets.contains(net) {
                nets.push(*net);
            }
        }
        let (egress_is_overlay, egress_nets) = default_egress_overlay_state(&state, &nets);
        *self
            .excluded_nets
            .write()
            .unwrap_or_else(|e| e.into_inner()) = nets;
        *self
            .default_egress_overlay_nets
            .write()
            .unwrap_or_else(|e| e.into_inner()) = egress_nets;
        self.default_egress_is_overlay
            .store(egress_is_overlay, Ordering::Relaxed);
    }

    /// Returns `true` when the host's effective default route leaves through a detected
    /// overlay / TUN interface (e.g. a TUN-mode proxy installed `default dev xray0 metric 1`).
    pub fn default_egress_is_overlay(&self) -> bool {
        self.default_egress_is_overlay.load(Ordering::Relaxed)
    }

    /// Returns `true` when `ip` belongs specifically to the subnets of the overlay interface
    /// carrying the host's effective default route.
    pub fn is_default_egress_overlay_ip(&self, ip: IpAddr) -> bool {
        let canonical = ip.to_canonical();
        if canonical.is_loopback() || canonical.is_unspecified() {
            return false;
        }
        let guard = self
            .default_egress_overlay_nets
            .read()
            .unwrap_or_else(|e| e.into_inner());
        guard.iter().any(|net| net.contains(&canonical))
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

/// Environment variable holding a comma-separated list of IPs that may be announced to the Hub.
pub const PUBLISH_ADDRS_ENV: &str = "ASTMORA_MESH_PUBLISH_ADDRS";

/// Restricts the addresses a node announces to the Hub to an explicit allowlist.
///
/// A node normally announces every address it discovered: the public STUN address plus the
/// private addresses of its own interfaces. Private addresses are only routable for peers that
/// share that exact network — and the same private range is routinely reused by unrelated
/// networks (a cloud VPC, a VPN tunnel, a container bridge). A peer dialing such an announced
/// address then reaches a *different* host, and the "direct path" fails after a full handshake
/// timeout even though the Hub advertised it as a working path to this node.
///
/// The allowlist states exactly which addresses peers may use. Matching is by IP only: the
/// transport port belongs to the node's own QUIC socket and is not part of the operator's
/// decision.
pub fn filter_publish_addrs(
    addrs: impl IntoIterator<Item = SocketAddr>,
    allowlist: Option<&[IpAddr]>,
) -> Vec<SocketAddr> {
    let Some(allowlist) = allowlist else {
        return addrs.into_iter().collect();
    };
    addrs
        .into_iter()
        .filter(|addr| {
            let target = addr.ip().to_canonical();
            allowlist.iter().any(|ip| ip.to_canonical() == target)
        })
        .collect()
}

/// Reads [`PUBLISH_ADDRS_ENV`] and parses it into a publish allowlist.
///
/// The variable holds a comma-separated list of IP addresses. When it is set but contains no
/// usable address the result is an *empty* allowlist (announce nothing) rather than "announce
/// everything": a typo must not silently re-publish the addresses the operator wanted hidden.
/// An empty value is treated as "no allowlist configured".
pub fn publish_addr_allowlist_from_env() -> Option<Vec<IpAddr>> {
    let raw = std::env::var(PUBLISH_ADDRS_ENV).ok()?;
    let parsed: Vec<IpAddr> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter_map(|s| match s.parse::<IpAddr>() {
            Ok(ip) => Some(ip),
            Err(err) => {
                warn!("{PUBLISH_ADDRS_ENV}: ignoring invalid IP address {s:?}: {err}");
                None
            }
        })
        .collect();
    if raw.trim().is_empty() {
        return None;
    }
    Some(parsed)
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

/// Detects whether the host's effective default route leaves through an excluded overlay / TUN,
/// and returns that specific default-egress interface's own subnets so only *those* subnets are
/// exempted from local-overlay path filtering (keeping all other overlays excluded).
fn default_egress_overlay_state(
    state: &netwatch::interfaces::State,
    excluded: &[IpNet],
) -> (bool, Vec<IpNet>) {
    let Some(name) = effective_default_route_interface(state) else {
        return (false, Vec::new());
    };
    let is_overlay_name = is_overlay_interface_name(&name) || is_linux_tun_device(&name);
    let Some(iface) = state.interfaces.get(&name) else {
        return (is_overlay_name, Vec::new());
    };

    let mut iface_nets = Vec::new();
    let mut has_excluded_addr = false;
    for raw in iface.addrs() {
        let (addr, truncated) = match raw {
            netwatch::interfaces::IpNet::V4(v4) => (IpAddr::V4(v4.addr()), IpNet::V4(v4.trunc())),
            netwatch::interfaces::IpNet::V6 { net, .. } => {
                (IpAddr::V6(net.addr()), IpNet::V6(net.trunc()))
            }
        };
        let canonical = addr.to_canonical();
        if !canonical.is_loopback() && excluded.iter().any(|net| net.contains(&canonical)) {
            has_excluded_addr = true;
        }
        if truncated.prefix_len() != 0
            && !truncated.addr().is_loopback()
            && !iface_nets.contains(&truncated)
        {
            iface_nets.push(truncated);
        }
    }

    if is_overlay_name || has_excluded_addr {
        (true, iface_nets)
    } else {
        (false, Vec::new())
    }
}

/// The interface that carries the host's effective default route.
fn effective_default_route_interface(state: &netwatch::interfaces::State) -> Option<String> {
    #[cfg(target_os = "linux")]
    if let Some(name) = linux_default_route_interface() {
        return Some(name);
    }
    state.default_route_interface.clone()
}

/// Reads the effective default route interface from `/proc/net/route`.
///
/// The kernel picks the default route with the lowest metric, so the metric decides which
/// interface really carries the host's egress: a TUN-mode proxy installs `default dev <tun>
/// metric 1`, which beats the physical NIC's `metric 100`.
#[cfg(target_os = "linux")]
fn linux_default_route_interface() -> Option<String> {
    let content = std::fs::read_to_string("/proc/net/route").ok()?;
    default_route_interface_from_proc(&content)
}

/// Parses `/proc/net/route` and returns the interface of the effective default route.
///
/// Requires `RTF_UP` (`flags & 0x1 != 0`). Falls back to `/1` split-default routes
/// (`0.0.0.0/1` or `128.0.0.0/1`) when no `/0` default route is present.
#[cfg(any(target_os = "linux", test))]
fn default_route_interface_from_proc(content: &str) -> Option<String> {
    const RTF_UP: u32 = 0x1;
    // `/proc/net/route` formats IPv4 addresses/masks as host-endian 32-bit hex (e.g. `00000080`
    // for `128.0.0.0` on little-endian Linux).
    const SPLIT_HALF_HOST_ENDIAN: u32 = u32::from_ne_bytes([128, 0, 0, 0]);

    let mut best_default: Option<(u32, String)> = None;
    let mut best_split: Option<(u32, String)> = None;
    for line in content.lines().skip(1) {
        let mut fields = line.split_ascii_whitespace();
        let Some(iface) = fields.next() else {
            continue;
        };
        let Some(destination) = fields.next() else {
            continue;
        };
        let Some(_gateway) = fields.next() else {
            continue;
        };
        let Some(flags_hex) = fields.next() else {
            continue;
        };
        let Ok(flags) = u32::from_str_radix(flags_hex, 16) else {
            continue;
        };
        if (flags & RTF_UP) == 0 {
            continue;
        }
        let Some(_refcnt) = fields.next() else {
            continue;
        };
        let Some(_use) = fields.next() else {
            continue;
        };
        let metric = fields
            .next()
            .and_then(|m| m.parse::<u32>().ok())
            .unwrap_or(u32::MAX);
        let Some(mask) = fields.next() else {
            continue;
        };
        let (Ok(dest_val), Ok(mask_val)) = (
            u32::from_str_radix(destination, 16),
            u32::from_str_radix(mask, 16),
        ) else {
            continue;
        };

        if dest_val == 0 && mask_val == 0 {
            if best_default
                .as_ref()
                .is_none_or(|(best_metric, _)| metric < *best_metric)
            {
                best_default = Some((metric, iface.to_owned()));
            }
        } else if mask_val == SPLIT_HALF_HOST_ENDIAN
            && (dest_val == 0 || dest_val == SPLIT_HALF_HOST_ENDIAN)
        {
            if best_split
                .as_ref()
                .is_none_or(|(best_metric, _)| metric < *best_metric)
            {
                best_split = Some((metric, iface.to_owned()));
            }
        }
    }
    best_default.or(best_split).map(|(_, iface)| iface)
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
                self.ip_path_is_overlay_traversal(*remote, *local)
            }
            FourTuple::Relay { .. } | FourTuple::Custom { .. } => false,
        }
    }

    /// Whether a direct IP path has to be refused because it would traverse a local overlay.
    ///
    /// A peer address inside an overlay is always refused: the mesh must not tunnel through
    /// another VPN / overlay network. The path's *local* address only proves that the path
    /// traverses a local overlay while the host still has another, non-overlay egress to
    /// choose from.
    ///
    /// When the overlay *is* the system's default route (a TUN-mode proxy such as Xray / Clash
    /// / sing-box installs `default dev <tun> metric 1`), every foreign destination is sourced
    /// from the overlay address, so refusing those paths would reject every direct path — while
    /// the relay fallback uses the very same socket and the very same route. No isolation is
    /// gained, and the mesh is only pushed onto a slow relay.
    fn ip_path_is_overlay_traversal(&self, remote: SocketAddr, local: Option<IpAddr>) -> bool {
        if self.filter.is_excluded_ip(remote.ip()) {
            return true;
        }
        let Some(local_ip) = local else {
            return false;
        };
        if !self.filter.is_excluded_ip(local_ip) {
            return false;
        }
        // Only exempt local addresses belonging to the specific overlay interface carrying
        // the host's default egress (e.g. `xray0`'s subnet), never unrelated overlays.
        !self.filter.is_default_egress_overlay_ip(local_ip)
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
    fn overlay_default_egress_keeps_direct_paths_usable() {
        // A TUN-mode proxy owns the default route (`172.31.254.0/30`), so direct paths sourced
        // from that specific TUN stay usable, while unrelated overlays (`10.0.0.0/24`) remain
        // refused even as local addresses.
        let filter = OverlayFilter::new_for_test(
            vec![
                "172.31.254.0/30".parse::<IpNet>().unwrap(),
                "10.0.0.0/24".parse::<IpNet>().unwrap(),
            ],
            vec!["172.31.254.0/30".parse::<IpNet>().unwrap()],
        );
        let selector = OverlayAwarePathSelector::new(Arc::new(filter));
        assert!(
            !selector.ip_path_is_overlay_traversal(
                "198.104.117.214:16993".parse::<SocketAddr>().unwrap(),
                Some("172.31.254.1".parse::<IpAddr>().unwrap()),
            ),
            "a direct path through the default-egress overlay must stay usable"
        );
        // Local address on a *different* overlay interface must still be refused!
        assert!(
            selector.ip_path_is_overlay_traversal(
                "198.104.117.214:16993".parse::<SocketAddr>().unwrap(),
                Some("10.0.0.1".parse::<IpAddr>().unwrap()),
            ),
            "an unrelated overlay local address must still be excluded"
        );
        // A peer that lives inside the overlay is still refused: the mesh must not tunnel
        // through another VPN / overlay network.
        assert!(selector.ip_path_is_overlay_traversal(
            "10.0.0.2:16993".parse::<SocketAddr>().unwrap(),
            Some("172.31.254.1".parse::<IpAddr>().unwrap()),
        ));
    }

    #[test]
    fn overlay_local_address_is_refused_when_a_physical_egress_exists() {
        let filter = OverlayFilter::new_for_test(
            vec!["172.31.254.0/30".parse::<IpNet>().unwrap()],
            Vec::new(),
        );
        let selector = OverlayAwarePathSelector::new(Arc::new(filter));
        assert!(selector.ip_path_is_overlay_traversal(
            "198.104.117.214:16993".parse::<SocketAddr>().unwrap(),
            Some("172.31.254.1".parse::<IpAddr>().unwrap()),
        ));
        // A physical local address is never an overlay traversal.
        assert!(!selector.ip_path_is_overlay_traversal(
            "198.104.117.214:16993".parse::<SocketAddr>().unwrap(),
            Some("192.168.31.110".parse::<IpAddr>().unwrap()),
        ));
    }

    #[test]
    fn default_route_interface_follows_the_lowest_metric() {
        // Mirrors a host with a TUN-mode proxy: the TUN wins the default route by metric.
        let proc_net_route = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n\
xray0\t00000000\t00000000\t0001\t0\t0\t1\t00000000\t0\t0\t0\n\
br0\t00000000\t0102A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
wlan0\t00000000\t0102A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
enp6s0\t0002A8C0\t00000000\t0001\t0\t0\t50\t00F0FFFF\t0\t0\t0\n";
        assert_eq!(
            default_route_interface_from_proc(proc_net_route).as_deref(),
            Some("xray0"),
            "the lowest-metric default route carries the host egress"
        );
        // Without a default route there is no egress interface at all.
        assert_eq!(default_route_interface_from_proc("Iface\tDestination\n"), None);
    }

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
    #[test]
    fn publish_allowlist_keeps_only_listed_addresses() {
        // A node on a cloud VPC announces its VPC-internal address next to the public one.
        // That private address is unreachable for every peer outside the VPC — and inside the
        // operator's own VPN it may even point at a completely different host.
        let addrs = vec![
            "10.0.0.2:16993".parse::<SocketAddr>().unwrap(),
            "198.104.117.214:16993".parse::<SocketAddr>().unwrap(),
        ];
        let allowlist = vec!["198.104.117.214".parse::<IpAddr>().unwrap()];
        let kept = filter_publish_addrs(addrs, Some(&allowlist));
        assert_eq!(kept, vec!["198.104.117.214:16993".parse::<SocketAddr>().unwrap()]);
    }

    #[test]
    fn publish_allowlist_absent_keeps_every_address() {
        let addrs = vec![
            "10.0.0.2:16993".parse::<SocketAddr>().unwrap(),
            "198.104.117.214:16993".parse::<SocketAddr>().unwrap(),
        ];
        let kept = filter_publish_addrs(addrs.clone(), None);
        assert_eq!(kept, addrs);
    }

    #[test]
    fn publish_allowlist_empty_announces_no_address() {
        // An allowlist that matches nothing must not fall back to "announce everything":
        // a typo in the configured list must not re-publish the hidden addresses.
        let addrs = vec!["198.104.117.214:16993".parse::<SocketAddr>().unwrap()];
        assert!(filter_publish_addrs(addrs, Some(&[])).is_empty());
    }

    #[test]
    fn publish_allowlist_from_env_behaviour() {
        // One test for the whole env contract: the variable is process-global, so splitting
        // these cases into separate tests would let them race on the same variable.
        std::env::set_var(PUBLISH_ADDRS_ENV, "198.104.117.214, 72.249.200.130");
        assert_eq!(
            publish_addr_allowlist_from_env().expect("allowlist"),
            vec![
                "198.104.117.214".parse::<IpAddr>().unwrap(),
                "72.249.200.130".parse::<IpAddr>().unwrap(),
            ]
        );

        std::env::set_var(PUBLISH_ADDRS_ENV, "198.104.117.214,not-an-ip");
        assert_eq!(
            publish_addr_allowlist_from_env().expect("allowlist"),
            vec!["198.104.117.214".parse::<IpAddr>().unwrap()]
        );

        // An unset value means "no allowlist"; a blank value is treated the same way.
        std::env::set_var(PUBLISH_ADDRS_ENV, "   ");
        assert!(publish_addr_allowlist_from_env().is_none());
        std::env::remove_var(PUBLISH_ADDRS_ENV);
        assert!(publish_addr_allowlist_from_env().is_none());
    }

    #[test]
    fn publish_allowlist_canonicalizes_ipv4_mapped_ipv6_addresses() {
        let addrs = vec![
            "[::ffff:198.104.117.214]:16993".parse::<SocketAddr>().unwrap(),
            "10.0.0.2:16993".parse::<SocketAddr>().unwrap(),
        ];
        let allowlist = vec!["198.104.117.214".parse::<IpAddr>().unwrap()];
        let kept = filter_publish_addrs(addrs, Some(&allowlist));
        assert_eq!(
            kept,
            vec!["[::ffff:198.104.117.214]:16993".parse::<SocketAddr>().unwrap()]
        );

        let addrs_v4 = vec!["198.104.117.214:16993".parse::<SocketAddr>().unwrap()];
        let allowlist_mapped = vec!["::ffff:198.104.117.214".parse::<IpAddr>().unwrap()];
        let kept_v4 = filter_publish_addrs(addrs_v4.clone(), Some(&allowlist_mapped));
        assert_eq!(kept_v4, addrs_v4);
    }

    #[test]
    fn default_route_interface_requires_rtf_up_and_supports_split_default() {
        // A down route (Flags=0000) with lower metric must be ignored in favor of an UP route.
        let with_down_route = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n\
xray0\t00000000\t00000000\t0000\t0\t0\t1\t00000000\t0\t0\t0\n\
eth0\t00000000\t0102A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n";
        assert_eq!(
            default_route_interface_from_proc(with_down_route).as_deref(),
            Some("eth0")
        );

        // When no /0 default exists, /1 split-default routes (`0.0.0.0/1` / `128.0.0.0/1`) are recognized.
        let split_default_only = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n\
tun0\t00000000\t00000000\t0001\t0\t0\t5\t00000080\t0\t0\t0\n\
tun0\t00000080\t00000000\t0001\t0\t0\t5\t00000080\t0\t0\t0\n\
eth0\t0002A8C0\t00000000\t0001\t0\t0\t50\t00FFFFFF\t0\t0\t0\n";
        assert_eq!(
            default_route_interface_from_proc(split_default_only).as_deref(),
            Some("tun0")
        );
    }
}
