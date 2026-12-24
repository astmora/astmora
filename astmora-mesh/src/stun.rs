//! Lightweight RFC 5389 STUN external-address probe for `astmora-mesh`.
//!
//! Why this exists alongside `astmora-hub` QAD:
//! When `astmora-hub` is hosted overseas while peers sit in mainland China behind split-tunnel
//! VPNs/proxies (bypass-CN), QAD UDP packets to the overseas Hub traverse the proxy and report
//! the proxy's exit IP instead of the peer's real ISP NAT address — preventing cross-NAT P2P.
//! Probing domestic RFC 5389 STUN servers bypasses overseas proxies, discovers the peer's real
//! ISP public IPv4(s) (including both egress IPs on multi-IP CGNAT pools), and binds `iroh` on
//! the exact same local UDP port so port-preserving Cone NAT mappings carry straight over into
//! `iroh` QUIC NAT traversal.

use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    time::{Duration, Instant},
};

use tokio::net::UdpSocket;
use tracing::{debug, trace};
use uuid::Uuid;

use crate::net_filter::OverlayFilter;

const STUN_BINDING_REQUEST: u16 = 0x0001;
const STUN_BINDING_SUCCESS: u16 = 0x0101;
const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

/// Default domestic RFC 5389 STUN servers (numeric IPv4 so zero DNS overhead and bypass-CN friendly).
const DEFAULT_STUN_SERVERS: &[&str] = &[
    "106.12.251.52:3478",
    "106.13.248.6:3478",
    "106.12.251.31:3478",
    "106.12.71.140:3478",
];

/// Fallback domestic probe target used purely for kernel route-table lookup
/// (`UdpSocket::connect` sends zero packets) when `ASTMORA_MESH_STUN_SERVERS` is disabled.
const FALLBACK_ROUTE_PROBE_TARGET: &str = "223.5.5.5:53";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StunProbeResult {
    pub bind_ip: Ipv4Addr,
    pub local_port: u16,
    pub external_addrs: Vec<SocketAddr>,
}

fn configured_stun_servers() -> Vec<SocketAddr> {
    if let Ok(raw) = std::env::var("ASTMORA_MESH_STUN_SERVERS") {
        let trimmed = raw.trim();
        if matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "0" | "off" | "none" | "false" | "disabled"
        ) {
            return Vec::new();
        }
        if !trimmed.is_empty() {
            let parsed: Vec<SocketAddr> = trimmed
                .split(',')
                .filter_map(|s| s.trim().parse::<SocketAddr>().ok())
                .collect();
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }
    DEFAULT_STUN_SERVERS
        .iter()
        .filter_map(|s| s.parse::<SocketAddr>().ok())
        .collect()
}

pub fn build_binding_request(txid: [u8; 12]) -> [u8; 20] {
    let mut pkt = [0u8; 20];
    pkt[0..2].copy_from_slice(&STUN_BINDING_REQUEST.to_be_bytes());
    pkt[2..4].copy_from_slice(&0u16.to_be_bytes());
    pkt[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
    pkt[8..20].copy_from_slice(&txid);
    pkt
}

pub fn parse_binding_response(buf: &[u8], expected_txid: &[u8; 12]) -> Option<SocketAddrV4> {
    if buf.len() < 20 {
        return None;
    }
    let msg_type = u16::from_be_bytes([buf[0], buf[1]]);
    let msg_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    let cookie = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    if msg_type != STUN_BINDING_SUCCESS || cookie != STUN_MAGIC_COOKIE {
        return None;
    }
    if &buf[8..20] != expected_txid {
        return None;
    }
    let end = (20 + msg_len).min(buf.len());
    let mut offset = 20;
    let mut fallback_mapped: Option<SocketAddrV4> = None;

    while offset + 4 <= end {
        let attr_type = u16::from_be_bytes([buf[offset], buf[offset + 1]]);
        let attr_len = u16::from_be_bytes([buf[offset + 2], buf[offset + 3]]) as usize;
        offset += 4;
        if offset + attr_len > end {
            break;
        }
        let val = &buf[offset..offset + attr_len];
        if attr_type == ATTR_XOR_MAPPED_ADDRESS && val.len() >= 8 && val[1] == 0x01 {
            let xport = u16::from_be_bytes([val[2], val[3]]) ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
            let xip = u32::from_be_bytes([val[4], val[5], val[6], val[7]]) ^ STUN_MAGIC_COOKIE;
            return Some(SocketAddrV4::new(Ipv4Addr::from(xip), xport));
        }
        if attr_type == ATTR_MAPPED_ADDRESS && val.len() >= 8 && val[1] == 0x01 {
            let port = u16::from_be_bytes([val[2], val[3]]);
            let ip = Ipv4Addr::new(val[4], val[5], val[6], val[7]);
            fallback_mapped = Some(SocketAddrV4::new(ip, port));
        }
        // STUN attributes are padded to 4-byte boundaries.
        offset += (attr_len + 3) & !3;
    }
    fallback_mapped
}

fn is_benchmarking_v4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    // RFC 2544 benchmarking space (198.18.0.0/15), widely used by Clash/Mihomo/sing-box TUNs.
    octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)
}

fn is_cgnat_v4(ip: Ipv4Addr) -> bool {
    // RFC 6598 Shared Address Space / CGNAT (100.64.0.0/10), also used by Tailscale & overlays.
    let octets = ip.octets();
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

fn is_usable_public_v4(ip: Ipv4Addr, overlay_filter: &OverlayFilter) -> bool {
    if ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_benchmarking_v4(ip)
        || is_cgnat_v4(ip)
    {
        return false;
    }
    !overlay_filter.is_excluded_ip(IpAddr::V4(ip))
}

fn is_usable_local_bind_v4(ip: Ipv4Addr, overlay_filter: &OverlayFilter) -> bool {
    if ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || is_benchmarking_v4(ip)
        || is_cgnat_v4(ip)
    {
        return false;
    }
    !overlay_filter.is_excluded_ip(IpAddr::V4(ip))
}

/// Discovers the host's primary non-overlay physical IPv4 address using an OS routing-table
/// lookup (`UdpSocket::connect` sends no packets on the wire).
///
/// Binding `iroh` to this specific IPv4 instead of `0.0.0.0` prevents `iroh` from enumerating
/// co-resident VPN / TUN / Hyper-V / Docker interfaces (such as MoraLink `10.123.45.x` or
/// Windows `vEthernet`) as internal QNT candidates, ensuring overlay paths never shadow or
/// suppress real cross-NAT UDP hole-punching.
///
/// Returns `None` if the egress route itself goes through an excluded overlay/TUN interface
/// (for example on Android root chroot where UID 0 is captured by a VPN `tun0`), allowing the
/// caller to fall back cleanly to `0.0.0.0`.
pub async fn detect_primary_physical_v4(overlay_filter: &OverlayFilter) -> Option<Ipv4Addr> {
    let mut targets = configured_stun_servers();
    if let Ok(fallback) = FALLBACK_ROUTE_PROBE_TARGET.parse::<SocketAddr>() {
        if !targets.contains(&fallback) {
            targets.push(fallback);
        }
    }

    for target in targets {
        let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await else {
            continue;
        };
        if sock.connect(target).await.is_err() {
            continue;
        }
        if let Ok(SocketAddr::V4(local)) = sock.local_addr() {
            let ip = *local.ip();
            if is_usable_local_bind_v4(ip, overlay_filter) {
                debug!(%ip, %target, "detected primary physical IPv4 for astmora-mesh");
                return Some(ip);
            }
            debug!(
                %ip,
                %target,
                "route probe returned excluded/non-physical local IPv4; skipping"
            );
        }
    }

    None
}

/// Probes configured IPv4 STUN servers from an ephemeral UDP socket bound to `bind_ip` to
/// discover public reflexive IPv4 addresses that preserve the bound local port (or map
/// consistently across multiple STUN servers).
///
/// The temporary socket is closed before returning so the caller can immediately bind `iroh`
/// to `<bind_ip>:<local_port>` and reuse the exact same NAT mapping.
pub async fn probe_external_v4(
    overlay_filter: &OverlayFilter,
    bind_ip: Ipv4Addr,
) -> Option<StunProbeResult> {
    let servers = configured_stun_servers();
    if servers.is_empty() {
        return None;
    }

    let sock = UdpSocket::bind(SocketAddrV4::new(bind_ip, 0)).await.ok()?;
    let local_port = sock.local_addr().ok()?.port();
    if local_port == 0 {
        return None;
    }

    let mut txids: Vec<([u8; 12], SocketAddr)> = Vec::with_capacity(servers.len());
    for srv in &servers {
        let mut txid = [0u8; 12];
        txid.copy_from_slice(&Uuid::new_v4().as_bytes()[..12]);
        let req = build_binding_request(txid);
        if sock.send_to(&req, srv).await.is_ok() {
            txids.push((txid, *srv));
        }
    }
    if txids.is_empty() {
        return None;
    }

    let deadline = Instant::now() + Duration::from_millis(1200);
    let mut grace_deadline: Option<Instant> = None;
    let mut responses: Vec<(SocketAddr, SocketAddrV4)> = Vec::new();
    let mut buf = [0u8; 512];
    let mut consecutive_recv_errs: u32 = 0;

    while responses.len() < txids.len() {
        let now = Instant::now();
        let active_deadline = grace_deadline.map_or(deadline, |g| g.min(deadline));
        if now >= active_deadline {
            break;
        }
        let remain = active_deadline - now;
        match tokio::time::timeout(remain, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) => {
                consecutive_recv_errs = 0;
                for (txid, srv) in &txids {
                    if responses.iter().any(|(seen_srv, _)| seen_srv == srv) {
                        continue;
                    }
                    if let Some(mapped) = parse_binding_response(&buf[..n], txid) {
                        trace!(%srv, %from, %mapped, local_port, "STUN response received");
                        responses.push((*srv, mapped));
                        if responses.len() >= 2 && grace_deadline.is_none() {
                            // Give remaining STUN servers a short window to report a second
                            // egress IP on multi-IP CGNAT pools without delaying startup.
                            grace_deadline = Some(Instant::now() + Duration::from_millis(250));
                        }
                        break;
                    }
                }
            }
            Ok(Err(err)) => {
                // Transient socket/ICMP errors (e.g. WSAECONNRESET / ConnectionReset from one
                // unreachable STUN server) must not abort collecting replies from healthy servers.
                consecutive_recv_errs += 1;
                trace!(%err, consecutive_recv_errs, "transient UDP recv error during STUN probe");
                if consecutive_recv_errs >= 16 {
                    break;
                }
                continue;
            }
            Err(_) => break,
        }
    }

    drop(sock);

    let valid_mapped: Vec<SocketAddrV4> = responses
        .into_iter()
        .map(|(_, m)| m)
        .filter(|m| is_usable_public_v4(*m.ip(), overlay_filter))
        .collect();
    let external_addrs = select_consistent_stun_addrs(&valid_mapped, local_port);
    if external_addrs.is_empty() {
        if !valid_mapped.is_empty() {
            debug!(local_port, ?valid_mapped, "STUN detected symmetric port-varying NAT; skipping static external_addr");
        }
        return None;
    }

    debug!(%bind_ip, local_port, ?external_addrs, "domestic STUN discovered external IPv4 addresses");
    Some(StunProbeResult {
        bind_ip,
        local_port,
        external_addrs,
    })
}

/// Selects consistent reflexive external addresses from STUN responses.
///
/// - When 2+ STUN servers answered, ALL responses MUST agree on the exact same external port
///   (proving endpoint-independent Cone NAT mapping, even across multi-IP CGNAT pools). If one
///   server happened to echo `local_port` while another observed a different port, the NAT is
///   symmetric and no static external address may be advertised.
/// - When only 1 STUN server answered, accept it only if the port was preserved (`== local_port`).
fn select_consistent_stun_addrs(valid_mapped: &[SocketAddrV4], local_port: u16) -> Vec<SocketAddr> {
    if valid_mapped.is_empty() {
        return Vec::new();
    }
    let mut selected: BTreeSet<SocketAddr> = BTreeSet::new();
    if valid_mapped.len() >= 2 {
        let first_port = valid_mapped[0].port();
        if valid_mapped.iter().all(|m| m.port() == first_port) {
            for m in valid_mapped {
                selected.insert(SocketAddr::V4(*m));
            }
        }
    } else if valid_mapped[0].port() == local_port {
        selected.insert(SocketAddr::V4(valid_mapped[0]));
    }
    selected.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stun_request_and_xor_mapped_response_roundtrip() {
        let txid = *b"123456789012";
        let req = build_binding_request(txid);
        assert_eq!(req.len(), 20);
        assert_eq!(&req[4..8], &STUN_MAGIC_COOKIE.to_be_bytes());
        assert_eq!(&req[8..20], &txid);

        // Craft a valid Binding Success with XOR-MAPPED-ADDRESS 183.23.96.181:40031
        let ip = Ipv4Addr::new(183, 23, 96, 181);
        let port: u16 = 40031;
        let xport = port ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
        let xip = u32::from(ip) ^ STUN_MAGIC_COOKIE;
        let mut resp = Vec::new();
        resp.extend_from_slice(&STUN_BINDING_SUCCESS.to_be_bytes());
        resp.extend_from_slice(&12u16.to_be_bytes());
        resp.extend_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
        resp.extend_from_slice(&txid);
        resp.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
        resp.extend_from_slice(&8u16.to_be_bytes());
        resp.extend_from_slice(&[0x00, 0x01]);
        resp.extend_from_slice(&xport.to_be_bytes());
        resp.extend_from_slice(&xip.to_be_bytes());

        let parsed = parse_binding_response(&resp, &txid).expect("parse XOR-MAPPED-ADDRESS");
        assert_eq!(parsed, SocketAddrV4::new(ip, port));

        // Mismatched transaction ID must be rejected
        let wrong_txid = *b"abcdefghijkl";
        assert!(parse_binding_response(&resp, &wrong_txid).is_none());
    }

    #[test]
    fn filters_non_public_and_overlay_ips() {
        let filter = OverlayFilter::default();
        assert!(is_usable_public_v4(Ipv4Addr::new(183, 23, 96, 181), &filter));
        assert!(is_usable_public_v4(Ipv4Addr::new(116, 30, 193, 49), &filter));
        assert!(!is_usable_public_v4(Ipv4Addr::new(10, 123, 45, 5), &filter));
        assert!(!is_usable_public_v4(Ipv4Addr::new(192, 168, 31, 110), &filter));
        assert!(!is_usable_public_v4(Ipv4Addr::new(100, 64, 1, 2), &filter));
        assert!(!is_usable_public_v4(Ipv4Addr::new(198, 18, 0, 1), &filter));
        assert!(!is_usable_public_v4(Ipv4Addr::new(127, 0, 0, 1), &filter));
    }

    #[test]
    fn filters_local_bind_ips_to_physical_non_overlay_ipv4() {
        let filter = OverlayFilter::new_static(vec![
            "10.126.126.0/24".parse().unwrap(),
            "172.17.0.0/16".parse().unwrap(),
        ]);
        // Physical LAN / WAN IPv4 addresses are allowed
        assert!(is_usable_local_bind_v4(
            Ipv4Addr::new(192, 168, 31, 110),
            &filter
        ));
        assert!(is_usable_local_bind_v4(
            Ipv4Addr::new(192, 168, 2, 181),
            &filter
        ));
        assert!(is_usable_local_bind_v4(Ipv4Addr::new(10, 0, 0, 15), &filter));

        // Overlay / TUN / Clash / loopback / link-local / unspecified are rejected
        assert!(!is_usable_local_bind_v4(
            Ipv4Addr::new(10, 123, 45, 4),
            &filter
        ));
        assert!(!is_usable_local_bind_v4(
            Ipv4Addr::new(10, 126, 126, 110),
            &filter
        ));
        assert!(!is_usable_local_bind_v4(
            Ipv4Addr::new(172, 17, 0, 1),
            &filter
        ));
        assert!(!is_usable_local_bind_v4(
            Ipv4Addr::new(198, 18, 0, 1),
            &filter
        ));
        assert!(!is_usable_local_bind_v4(
            Ipv4Addr::new(169, 254, 1, 1),
            &filter
        ));
        assert!(!is_usable_local_bind_v4(
            Ipv4Addr::new(100, 64, 1, 2),
            &filter
        ));
        assert!(!is_usable_local_bind_v4(
            Ipv4Addr::new(100, 127, 255, 254),
            &filter
        ));
        assert!(!is_usable_local_bind_v4(
            Ipv4Addr::new(127, 0, 0, 1),
            &filter
        ));
        assert!(!is_usable_local_bind_v4(Ipv4Addr::UNSPECIFIED, &filter));
    }

    #[test]
    fn stun_port_consistency_rejects_symmetric_nat_even_when_one_matches_local_port() {
        let local_port = 41234;
        // Symmetric NAT: server 1 saw local_port, server 2 saw a different port -> MUST reject!
        let symmetric = vec![
            SocketAddrV4::new(Ipv4Addr::new(183, 23, 96, 181), local_port),
            SocketAddrV4::new(Ipv4Addr::new(183, 23, 96, 181), local_port + 1),
        ];
        assert!(
            select_consistent_stun_addrs(&symmetric, local_port).is_empty(),
            "mixed mapped ports prove symmetric NAT even if one equals local_port"
        );

        // Multi-IP CGNAT with consistent port -> accept all distinct egress IPs.
        let consistent_cgnat = vec![
            SocketAddrV4::new(Ipv4Addr::new(116, 30, 193, 49), local_port),
            SocketAddrV4::new(Ipv4Addr::new(116, 30, 193, 50), local_port),
        ];
        assert_eq!(
            select_consistent_stun_addrs(&consistent_cgnat, local_port).len(),
            2
        );

        // Port-translating Cone NAT with 2 consistent replies -> accept.
        let cone_translated = vec![
            SocketAddrV4::new(Ipv4Addr::new(183, 23, 96, 181), 55000),
            SocketAddrV4::new(Ipv4Addr::new(183, 23, 96, 181), 55000),
        ];
        assert_eq!(
            select_consistent_stun_addrs(&cone_translated, local_port),
            vec!["183.23.96.181:55000".parse::<SocketAddr>().unwrap()]
        );

        // Single non-port-preserving reply cannot prove Cone NAT -> reject.
        let single_translated = vec![SocketAddrV4::new(Ipv4Addr::new(183, 23, 96, 181), 55000)];
        assert!(select_consistent_stun_addrs(&single_translated, local_port).is_empty());
    }
}
