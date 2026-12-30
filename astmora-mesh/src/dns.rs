//! Unified Split-DNS engine and local UDP/TCP DNS server for Astmora.
//!
//! One [`MeshDnsResolver`] serves EVERY mode — sharing the same [`ExitProxyRouter`], TTL cache,
//! singleflight coalescing table, IP->domain snoop table, and concurrency limits:
//! - Standalone local UDP+TCP listener ([`MeshDnsServer`], e.g. `127.0.0.1:1053` or `127.0.0.1:53`),
//!   eliminating the need for an external unmanaged `dnsmasq` service even when TUN exit is off.
//! - In-process L3 transparent TUN exit stack (`exit_stack.rs`), which passes intercepted UDP/53
//!   and TCP/53 queries directly into the same [`MeshDnsResolver`] instance.
//!
//! Routing policy (Clash/Mihomo `fallback-filter (geoip: true)` style):
//! 1. `AAAA` (28) / `HTTPS/SVCB` (65): instant empty `NOERROR` (prevents IPv6 / HTTP3 leaks).
//! 2. `*.astmora` / `localhost`: resolved strictly locally from live Mesh peer IPs (never leaked).
//! 3. Force-exit domains (Google, YouTube, OpenAI, GitHub, ...): ALWAYS resolved via Exit Node
//!    DNS-over-TCP (`1.1.1.1:53` -> `8.8.8.8:53`), or fail-closed `SERVFAIL` when no exit is active.
//! 4. Domestic CN / user-excluded domains (when `bypass_china_ips` is ON): resolved via domestic
//!    UDP DNS (`223.5.5.5:53` -> `119.29.29.29:53`) with Linux `SO_MARK` bypass so TUN never loops;
//!    unlisted domains whose answers are NOT genuine Mainland China IPv4s fall back to Exit Node.

use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, RwLock as StdRwLock, Weak,
    },
    time::{Duration, Instant},
};

use iroh_base::EndpointId;
use serde::Serialize;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::{watch, OwnedSemaphorePermit, Semaphore},
    task::JoinHandle,
};
use tracing::{debug, info, warn};

use crate::{
    bypass::{is_domestic_cn_domain, is_force_exit_domain, ExitBypassPolicy},
    endpoint::MeshNode,
    forward::{
        await_forward_response, open_forward_stream_pipelined_with_conn, ExitProxyRouter,
        ForwardPurpose,
    },
    proto::{
        extract_wildcard_device_label, HubNetConfig, DEFAULT_PERSONAL_MESH_DOMAIN_SUFFIX,
    },
    tun::MeshTunHandle,
};

/// Default unprivileged port for the built-in unified Split-DNS server.
/// Operators with `CAP_NET_BIND_SERVICE` (or root) can bind `53` directly to replace `dnsmasq`.
pub const DEFAULT_DNS_PORT: u16 = 1053;

pub const DNS_CACHE_MAX_ENTRIES: usize = 2048;
pub const DNS_CACHE_TTL: Duration = Duration::from_secs(300);
pub const DNS_NXDOMAIN_CACHE_TTL: Duration = Duration::from_secs(30);
const DNS_SNOOP_MAX_ENTRIES: usize = 4096;

/// Overall concurrent DNS resolutions (domestic + exit).
pub const MAX_CONCURRENT_DNS_TASKS: usize = 64;
/// Concurrent DNS-over-exit queries. Capped separately from the overall DNS permits so a dead or
/// slow exit node can never starve domestic (`223.5.5.5`) resolution.
const MAX_CONCURRENT_EXIT_DNS_TASKS: usize = 24;
/// Outer deadline for one whole DNS query. Without it a single unreachable exit pins a permit for
/// up to ~40 s (2 servers x 4 x 5 s stages) and the whole device loses DNS.
const DNS_QUERY_DEADLINE: Duration = Duration::from_secs(6);
/// Bounded wait for a DNS permit; on saturation the caller answers SERVFAIL instead of dropping.
const DNS_PERMIT_WAIT: Duration = Duration::from_millis(250);
const MAX_CONCURRENT_TCP_DNS_CLIENTS: usize = 64;

const DIRECT_CN_DNS_PRIMARY: &str = "223.5.5.5:53";
const DIRECT_CN_DNS_FALLBACK: &str = "119.29.29.29:53";
const EXIT_TCP_DNS_PRIMARY: &str = "1.1.1.1";
const EXIT_TCP_DNS_FALLBACK: &str = "8.8.8.8";

#[derive(Clone, Debug, Default, Serialize)]
pub struct DnsStatsSnapshot {
    pub queries_total: u64,
    pub cache_hits: u64,
    pub mesh_domain_queries: u64,
    pub domestic_queries: u64,
    pub exit_queries: u64,
    pub errors: u64,
}

#[derive(Default)]
struct DnsStats {
    queries_total: AtomicU64,
    cache_hits: AtomicU64,
    mesh_domain_queries: AtomicU64,
    domestic_queries: AtomicU64,
    exit_queries: AtomicU64,
    errors: AtomicU64,
}

impl DnsStats {
    fn snapshot(&self) -> DnsStatsSnapshot {
        DnsStatsSnapshot {
            queries_total: self.queries_total.load(Ordering::Relaxed),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
            mesh_domain_queries: self.mesh_domain_queries.load(Ordering::Relaxed),
            domestic_queries: self.domestic_queries.load(Ordering::Relaxed),
            exit_queries: self.exit_queries.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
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
            self.ip_to_domain.retain(|_, (_, exp)| *exp > now);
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

type InflightDnsMap =
    Arc<std::sync::Mutex<HashMap<(String, u16), watch::Receiver<Option<Vec<u8>>>>>>;

const HUBNET_DNS_POS_TTL: Duration = Duration::from_secs(60);
const HUBNET_DNS_NEG_TTL: Duration = Duration::from_secs(15);
const HUBNET_DNS_CACHE_MAX_ENTRIES: usize = 2048;
const HUBNET_DNS_LOOKUP_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone, Copy)]
struct HubNetDnsCacheEntry {
    ip: Option<Ipv4Addr>,
    expires_at: Instant,
}

/// Unified, thread-safe Split-DNS resolver shared by both [`MeshDnsServer`] (standalone local
/// UDP/TCP listener) and `exit_stack` (L3 transparent TUN interception).
pub struct MeshDnsResolver {
    node: StdRwLock<Option<Arc<MeshNode>>>,
    exit_router: Arc<StdRwLock<ExitProxyRouter>>,
    peer_ips: StdRwLock<HashMap<EndpointId, Ipv4Addr>>,
    peer_domains: StdRwLock<HashMap<String, Ipv4Addr>>,
    self_record: StdRwLock<Option<(String, Ipv4Addr)>>,
    self_domain: StdRwLock<Option<(String, Ipv4Addr)>>,
    hubnet_config: StdRwLock<HubNetConfig>,
    hubnet_cache: StdRwLock<HashMap<String, HubNetDnsCacheEntry>>,
    tun_handle: StdRwLock<Option<Weak<MeshTunHandle>>>,
    state: StdRwLock<DnsState>,
    inflight: InflightDnsMap,
    dns_sem: Arc<Semaphore>,
    dns_exit_sem: Arc<Semaphore>,
    bypass_socket_mark: Option<u32>,
    stats: DnsStats,
}

impl MeshDnsResolver {
    pub fn new(
        exit_router: Arc<StdRwLock<ExitProxyRouter>>,
        bypass_socket_mark: Option<u32>,
    ) -> Self {
        Self {
            node: StdRwLock::new(None),
            exit_router,
            peer_ips: StdRwLock::new(HashMap::new()),
            peer_domains: StdRwLock::new(HashMap::new()),
            self_record: StdRwLock::new(None),
            self_domain: StdRwLock::new(None),
            hubnet_config: StdRwLock::new(HubNetConfig::default()),
            hubnet_cache: StdRwLock::new(HashMap::new()),
            tun_handle: StdRwLock::new(None),
            state: StdRwLock::new(DnsState::default()),
            inflight: Arc::new(std::sync::Mutex::new(HashMap::new())),
            dns_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_DNS_TASKS)),
            dns_exit_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_EXIT_DNS_TASKS)),
            bypass_socket_mark,
            stats: DnsStats::default(),
        }
    }

    /// Attaches or detaches the live [`MeshNode`] used for Exit-Node DNS-over-TCP tunneling and
    /// on-demand HubNet private domain resolution.
    pub fn set_node(&self, node: Option<Arc<MeshNode>>) {
        if let Ok(mut guard) = self.node.write() {
            *guard = node;
        }
    }

    /// Attaches an optional weak reference to [`MeshTunHandle`] so on-demand HubNet domain
    /// lookups immediately pre-warm the L3 TUN route table before the client's first SYN packet.
    pub fn set_tun_handle(&self, tun: Option<Weak<MeshTunHandle>>) {
        if let Ok(mut guard) = self.tun_handle.write() {
            *guard = tun;
        }
    }

    /// Updates HubNet private DNS config (`enabled` + `domain_suffix`, default `"mora"`).
    pub fn set_hubnet_config(&self, cfg: HubNetConfig) {
        if let Ok(mut guard) = self.hubnet_config.write() {
            if *guard != cfg {
                *guard = cfg;
                if let Ok(mut cache) = self.hubnet_cache.write() {
                    cache.clear();
                }
            }
        }
    }

    /// Updates claimed private `mesh_domain -> 10.123.x.y` entries for known Personal Mesh peers.
    pub fn update_peer_domains(&self, entries: &[(String, Ipv4Addr)]) {
        if let Ok(mut map) = self.peer_domains.write() {
            map.clear();
            for (dom, ip) in entries {
                let clean = dom.trim().to_ascii_lowercase();
                if !clean.is_empty() {
                    map.insert(clean, *ip);
                }
            }
        }
    }

    /// Updates the local host's own claimed `<mesh_domain> -> 10.123.x.y` record.
    pub fn set_self_domain(&self, domain: Option<String>, ip: Option<Ipv4Addr>) {
        if let Ok(mut guard) = self.self_domain.write() {
            *guard = match (domain, ip) {
                (Some(d), Some(ip)) => {
                    let clean = d.trim().to_ascii_lowercase();
                    if clean.is_empty() {
                        None
                    } else {
                        Some((clean, ip))
                    }
                }
                _ => None,
            };
        }
    }

    /// Updates the live peer `EndpointId -> 10.123.45.x` map used for `<name>.astmora` lookups.
    pub fn update_peers(&self, entries: &[(EndpointId, Ipv4Addr)]) {
        if let Ok(mut map) = self.peer_ips.write() {
            map.clear();
            for &(ep, ip) in entries {
                map.insert(ep, ip);
            }
        }
    }

    /// Updates the local host's own `<self-name>.astmora -> 10.123.45.x` record.
    pub fn set_self_record(&self, name: Option<String>, ip: Option<Ipv4Addr>) {
        if let Ok(mut guard) = self.self_record.write() {
            *guard = match (name, ip) {
                (Some(n), Some(ip)) => {
                    let clean = n.trim().to_ascii_lowercase();
                    if clean.is_empty() {
                        None
                    } else {
                        Some((clean, ip))
                    }
                }
                _ => None,
            };
        }
    }

    /// Clears cached DNS replies and snooped IP->domain mappings (call when bypass/exit rules change).
    pub fn clear_cache(&self) {
        if let Ok(mut st) = self.state.write() {
            st.cache.clear();
            st.ip_to_domain.clear();
        }
        if let Ok(mut cache) = self.hubnet_cache.write() {
            cache.clear();
        }
    }

    /// Looks up the most recently snooped domain name for an IPv4 address (used by `exit_stack`
    /// for L3 TCP routing before TLS SNI / HTTP Host inspection).
    pub fn lookup_snooped_domain(&self, ip: Ipv4Addr) -> Option<String> {
        self.state.read().ok().and_then(|s| s.lookup_domain(ip))
    }

    pub fn stats_snapshot(&self) -> DnsStatsSnapshot {
        self.stats.snapshot()
    }

    pub fn try_acquire_permit(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.dns_sem).try_acquire_owned().ok()
    }

    pub async fn acquire_permit(&self) -> Option<OwnedSemaphorePermit> {
        match tokio::time::timeout(DNS_PERMIT_WAIT, Arc::clone(&self.dns_sem).acquire_owned()).await
        {
            Ok(Ok(permit)) => Some(permit),
            _ => None,
        }
    }

    /// Outer deadline + fail-fast wrapper around [`Self::handle_query_inner`]. Every failure that
    /// is a deliberate fail-closed decision (no exit node, exit unreachable, follower timeout) is
    /// answered with `SERVFAIL` so resolvers fail fast and negative-cache locally, instead of
    /// receiving nothing and waiting a full 5 s timeout per lookup.
    pub async fn handle_query(&self, query: &[u8]) -> Option<Vec<u8>> {
        self.stats.queries_total.fetch_add(1, Ordering::Relaxed);
        match tokio::time::timeout(DNS_QUERY_DEADLINE, self.handle_query_inner(query)).await {
            Ok(Some(resp)) => Some(resp),
            Ok(None) => {
                self.stats.errors.fetch_add(1, Ordering::Relaxed);
                Some(build_dns_servfail(query))
            }
            Err(_) => {
                self.stats.errors.fetch_add(1, Ordering::Relaxed);
                debug!("dns query exceeded outer deadline; answering SERVFAIL");
                Some(build_dns_servfail(query))
            }
        }
    }

    async fn handle_query_inner(&self, query: &[u8]) -> Option<Vec<u8>> {
        if query.len() < 12 {
            return None;
        }
        let tx_id = [query[0], query[1]];
        let (qname, qtype) = parse_dns_question(query)?;
        let qname_lc = qname.to_ascii_lowercase();

        // 1. Return instant empty NOERROR for AAAA (28) & HTTPS/SVCB (65) on IPv4-only VPN so
        //    browsers connect over IPv4 TCP immediately without stalling on IPv6 or QUIC ALPN hints.
        if qtype == 28 || qtype == 65 {
            return Some(build_dns_empty_noerror(query));
        }

        // 1b. Answer `localhost` strictly locally.
        if qname_lc == "localhost" {
            return if qtype == 1 {
                Some(build_dns_a_response(query, Ipv4Addr::LOCALHOST, 300))
            } else {
                Some(build_dns_empty_noerror(query))
            };
        }

        // 2a. Resolve Personal Mesh `<device>.astmora` AND wildcard `*.<device>.astmora` strictly
        //     locally (never leak internal `.astmora` names to `223.5.5.5` or `1.1.1.1`).
        if qname_lc == DEFAULT_PERSONAL_MESH_DOMAIN_SUFFIX
            || qname_lc.ends_with(".astmora")
        {
            self.stats
                .mesh_domain_queries
                .fetch_add(1, Ordering::Relaxed);
            if let Some(device_label) =
                extract_wildcard_device_label(&qname_lc, DEFAULT_PERSONAL_MESH_DOMAIN_SUFFIX)
            {
                let resolved_ip = self
                    .self_domain
                    .read()
                    .ok()
                    .and_then(|g| {
                        g.as_ref()
                            .filter(|(dom, _)| dom == device_label)
                            .map(|(_, ip)| *ip)
                    })
                    .or_else(|| {
                        self.self_record.read().ok().and_then(|g| {
                            g.as_ref()
                                .filter(|(name, _)| name == device_label)
                                .map(|(_, ip)| *ip)
                        })
                    })
                    .or_else(|| {
                        self.peer_domains
                            .read()
                            .ok()
                            .and_then(|m| m.get(device_label).copied())
                    })
                    .or_else(|| {
                        let ep = self
                            .exit_router
                            .read()
                            .ok()
                            .and_then(|r| r.peer_names.get(device_label).copied())?;
                        self.peer_ips.read().ok().and_then(|m| m.get(&ep).copied())
                    });
                if let Some(vip) = resolved_ip {
                    return if qtype == 1 {
                        Some(build_dns_a_response(query, vip, 60))
                    } else {
                        Some(build_dns_empty_noerror(query))
                    };
                }
            }
            return Some(build_dns_nxdomain(query));
        }

        // 2b. Resolve HubNet `<slug>.<hubnet_suffix>` AND wildcard `*.<slug>.<hubnet_suffix>`
        //     (default `*.mora`). Never leaks private suffix queries to public upstream DNS.
        let hubnet_cfg = self
            .hubnet_config
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let hubnet_suffix = hubnet_cfg.domain_suffix.trim().to_ascii_lowercase();
        let is_hubnet_query = !hubnet_suffix.is_empty()
            && (qname_lc == hubnet_suffix
                || (qname_lc.len() > hubnet_suffix.len()
                    && qname_lc.ends_with(&hubnet_suffix)
                    && qname_lc.as_bytes()[qname_lc.len() - hubnet_suffix.len() - 1] == b'.'));
        if is_hubnet_query {
            self.stats
                .mesh_domain_queries
                .fetch_add(1, Ordering::Relaxed);
            if let Some(device_slug) = extract_wildcard_device_label(&qname_lc, &hubnet_suffix) {
                // Fast local hit: self claimed domain or known Personal Mesh peer's claimed domain.
                let local_ip = self
                    .self_domain
                    .read()
                    .ok()
                    .and_then(|g| {
                        g.as_ref()
                            .filter(|(dom, _)| dom == device_slug)
                            .map(|(_, ip)| *ip)
                    })
                    .or_else(|| {
                        self.peer_domains
                            .read()
                            .ok()
                            .and_then(|m| m.get(device_slug).copied())
                    });
                if let Some(vip) = local_ip {
                    return if qtype == 1 {
                        Some(build_dns_a_response(query, vip, 60))
                    } else {
                        Some(build_dns_empty_noerror(query))
                    };
                }

                if hubnet_cfg.enabled {
                    let now = Instant::now();
                    let cached = self.hubnet_cache.read().ok().and_then(|c| {
                        c.get(device_slug)
                            .filter(|e| e.expires_at > now)
                            .map(|e| e.ip)
                    });
                    let resolved_ip = match cached {
                        Some(hit) => hit,
                        None => {
                            let node_opt = self.node.read().ok().and_then(|g| g.clone());
                            let lookup_res = if let Some(node) = node_opt {
                                tokio::time::timeout(
                                    HUBNET_DNS_LOOKUP_TIMEOUT,
                                    node.hub_client().resolve_hubnet_domain(device_slug),
                                )
                                .await
                                .ok()
                                .and_then(Result::ok)
                            } else {
                                None
                            };
                            let resolved = lookup_res.and_then(|resp| {
                                let vip = resp.mesh_ip.parse::<Ipv4Addr>().ok()?;
                                if let Ok(ep) = resp.node_id.parse::<EndpointId>() {
                                    if let Some(tun) = self
                                        .tun_handle
                                        .read()
                                        .ok()
                                        .and_then(|g| g.as_ref().and_then(Weak::upgrade))
                                    {
                                        tun.register_hubnet_peer(ep, vip);
                                    }
                                }
                                Some(vip)
                            });
                            if let Ok(mut cache) = self.hubnet_cache.write() {
                                if cache.len() >= HUBNET_DNS_CACHE_MAX_ENTRIES {
                                    let t = Instant::now();
                                    cache.retain(|_, e| e.expires_at > t);
                                }
                                let ttl = if resolved.is_some() {
                                    HUBNET_DNS_POS_TTL
                                } else {
                                    HUBNET_DNS_NEG_TTL
                                };
                                cache.insert(
                                    device_slug.to_owned(),
                                    HubNetDnsCacheEntry {
                                        ip: resolved,
                                        expires_at: Instant::now() + ttl,
                                    },
                                );
                            }
                            resolved
                        }
                    };
                    if let Some(vip) = resolved_ip {
                        return if qtype == 1 {
                            Some(build_dns_a_response(query, vip, 60))
                        } else {
                            Some(build_dns_empty_noerror(query))
                        };
                    }
                }
            }
            return Some(build_dns_nxdomain(query));
        }

        // 3. Check TTL cache (with watch-based singleflight coalescing for concurrent cold lookups
        //    of the same host, e.g. YouTube loading 10 thumbnails from `i.ytimg.com` simultaneously).
        let cache_key = (qname_lc.clone(), qtype);
        if let Some(mut cached) = self.state.read().ok().and_then(|s| s.get_cached(&cache_key)) {
            self.stats.cache_hits.fetch_add(1, Ordering::Relaxed);
            if cached.len() >= 2 {
                cached[0] = tx_id[0];
                cached[1] = tx_id[1];
            }
            return Some(cached);
        }

        let leader_or_waiter = {
            let mut inflight = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing_rx) = inflight.get(&cache_key) {
                Err(existing_rx.clone())
            } else {
                let (tx, rx) = watch::channel::<Option<Vec<u8>>>(None);
                inflight.insert(cache_key.clone(), rx);
                Ok(tx)
            }
        };
        let inflight_tx = match leader_or_waiter {
            Ok(tx) => tx,
            Err(mut wait_rx) => {
                // `watch::Receiver::wait_for` inspects the current value BEFORE awaiting, so a
                // leader that completes or fails before the follower reaches this line never causes
                // a lost wakeup or 4 s stall.
                if let Ok(Ok(guard)) =
                    tokio::time::timeout(Duration::from_secs(4), wait_rx.wait_for(|v| v.is_some()))
                        .await
                {
                    if let Some(mut resp) = (*guard).clone() {
                        self.stats.cache_hits.fetch_add(1, Ordering::Relaxed);
                        if resp.len() >= 2 {
                            resp[0] = tx_id[0];
                            resp[1] = tx_id[1];
                        }
                        return Some(resp);
                    }
                }
                if let Some(mut cached) =
                    self.state.read().ok().and_then(|s| s.get_cached(&cache_key))
                {
                    self.stats.cache_hits.fetch_add(1, Ordering::Relaxed);
                    if cached.len() >= 2 {
                        cached[0] = tx_id[0];
                        cached[1] = tx_id[1];
                    }
                    return Some(cached);
                }
                // Leader failed or timed out without caching. Do NOT resolve independently: when
                // the exit is dead, every follower would repeat the same slow lookup and multiply
                // the load. Answer SERVFAIL (via the wrapper) so the client fails fast and retries.
                return None;
            }
        };

        struct InflightDnsGuard {
            map: InflightDnsMap,
            key: Option<(String, u16)>,
            tx: Option<watch::Sender<Option<Vec<u8>>>>,
        }
        impl InflightDnsGuard {
            fn complete(mut self, resp: Vec<u8>) {
                if let Some(key) = self.key.take() {
                    self.map
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&key);
                }
                if let Some(tx) = self.tx.take() {
                    let _ = tx.send_replace(Some(resp));
                }
            }
        }
        impl Drop for InflightDnsGuard {
            fn drop(&mut self) {
                if let Some(key) = self.key.take() {
                    self.map
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&key);
                }
                // Dropping `self.tx` without sending `Some(_)` closes the watch channel so any
                // coalesced followers immediately wake with `RecvError` instead of stalling 4 s.
                let _ = self.tx.take();
            }
        }
        let inflight_guard = InflightDnsGuard {
            map: Arc::clone(&self.inflight),
            key: Some(cache_key.clone()),
            tx: Some(inflight_tx),
        };

        // 4. Clash/Mihomo-style `fallback-filter (geoip: true)` anti-pollution Split DNS.
        let active_node = self.node.read().ok().and_then(|g| g.clone());
        let (exit_peer, bypass, force_exit, explicit_direct_domain) = {
            let router = self.exit_router.read().unwrap_or_else(|e| e.into_inner());
            let force = is_force_exit_domain(&qname_lc);
            let explicit_direct = !force
                && (router.bypass.matches_excluded_domain(&qname_lc)
                    || (router.bypass.bypass_china_ips && is_domestic_cn_domain(&qname_lc)));
            (
                router.exit_peer,
                router.bypass.clone(),
                force,
                explicit_direct,
            )
        };

        let (response, resolved_ips) = if let (Some(node), Some(peer)) = (active_node, exit_peer) {
            if force_exit || (!bypass.bypass_china_ips && !explicit_direct_domain) {
                let r = self.query_via_exit_capped(&node, peer, query).await?;
                self.stats.exit_queries.fetch_add(1, Ordering::Relaxed);
                let ips = extract_dns_a_records(&r);
                (r, ips)
            } else {
                // Try domestic DNS first (~12ms) with tight fail-fast timeouts (450ms / 350ms) so
                // GFW-dropped unlisted overseas domains fall back to Exit DNS immediately instead
                // of stalling 6 seconds.
                let domestic = query_dns_udp_domestic(query, true, self.bypass_socket_mark).await;
                let accepted_domestic = domestic.and_then(|resp| {
                    accept_domestic_dns_response(qtype, explicit_direct_domain, &bypass, resp)
                });
                match accepted_domestic {
                    Some(pair) => {
                        self.stats.domestic_queries.fetch_add(1, Ordering::Relaxed);
                        pair
                    }
                    None => {
                        let r = self.query_via_exit_capped(&node, peer, query).await?;
                        self.stats.exit_queries.fetch_add(1, Ordering::Relaxed);
                        let ips = extract_dns_a_records(&r);
                        (r, ips)
                    }
                }
            }
        } else {
            let pair = self
                .dns_without_exit(query, qtype, force_exit, explicit_direct_domain, &bypass)
                .await?;
            self.stats.domestic_queries.fetch_add(1, Ordering::Relaxed);
            pair
        };

        // 5. Cache valid responses (NEVER cache SERVFAIL/REFUSED) + snoop returned IPv4 A records ->
        //    domain mapping (before completing `inflight_guard` so coalesced waiters see both the
        //    watch payload and the cached entry).
        if let Some(ttl) = dns_response_cache_ttl(&response) {
            if let Ok(mut st) = self.state.write() {
                st.put_cached_with_ttl(cache_key, response.clone(), ttl);
                for ip in resolved_ips {
                    st.record_ip_domain(ip, &qname_lc);
                }
            }
        }
        inflight_guard.complete(response.clone());

        Some(response)
    }

    async fn dns_without_exit(
        &self,
        query: &[u8],
        qtype: u16,
        force_exit: bool,
        explicit_direct_domain: bool,
        bypass: &ExitBypassPolicy,
    ) -> Option<(Vec<u8>, Vec<Ipv4Addr>)> {
        if force_exit || (!explicit_direct_domain && !bypass.bypass_china_ips) {
            return None;
        }
        if explicit_direct_domain {
            let response = query_dns_udp_domestic(query, false, self.bypass_socket_mark).await?;
            let ips = extract_dns_a_records(&response);
            return Some((response, ips));
        }
        let domestic = query_dns_udp_domestic(query, true, self.bypass_socket_mark).await?;
        accept_domestic_dns_response(qtype, false, bypass, domestic)
    }

    /// Exit-DNS with its own concurrency cap. When the cap is hit the query fails fast (`None` ->
    /// SERVFAIL at the wrapper) instead of queueing behind a dead exit and starving domestic lookups.
    async fn query_via_exit_capped(
        &self,
        node: &MeshNode,
        exit_peer: EndpointId,
        query: &[u8],
    ) -> Option<Vec<u8>> {
        let _permit = self.dns_exit_sem.try_acquire().ok()?;
        query_dns_via_exit_with_fallback(node, exit_peer, query).await
    }
}

/// Standalone local UDP + TCP DNS listener backed by a shared [`MeshDnsResolver`].
/// Replaces external unmanaged `dnsmasq` setups and works identically with TUN exit ON or OFF.
pub struct MeshDnsServer {
    local_addr: SocketAddr,
    stop_tx: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl MeshDnsServer {
    pub async fn start(bind_addr: &str, resolver: Arc<MeshDnsResolver>) -> Result<Self, String> {
        let udp = UdpSocket::bind(bind_addr)
            .await
            .map_err(|e| format!("监听内置 DNS UDP 地址 {bind_addr} 失败：{e}"))?;
        let local_addr = udp
            .local_addr()
            .map_err(|e| format!("读取内置 DNS 监听地址失败：{e}"))?;
        let tcp = TcpListener::bind(local_addr)
            .await
            .map_err(|e| format!("监听内置 DNS TCP 地址 {local_addr} 失败：{e}"))?;

        let (stop_tx, stop_rx) = watch::channel(false);
        let udp = Arc::new(udp);
        let is_v6 = local_addr.is_ipv6();

        info!(%local_addr, "started built-in unified Split-DNS server (UDP + TCP)");

        let udp_task = {
            let udp_sock = Arc::clone(&udp);
            let resolver_u = Arc::clone(&resolver);
            let mut stop_u = stop_rx.clone();
            let stop_template = stop_rx.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                loop {
                    let recv_res = tokio::select! {
                        changed = stop_u.changed() => {
                            if changed.is_err() || *stop_u.borrow() { break; }
                            continue;
                        }
                        res = udp_sock.recv_from(&mut buf) => res,
                    };
                    let (n, peer) = match recv_res {
                        Ok(pair) if pair.0 >= 12 => pair,
                        Ok(_) => continue,
                        Err(err) => {
                            debug!(error = %err, "built-in DNS UDP recv_from error");
                            continue;
                        }
                    };
                    let query = buf[..n].to_vec();
                    let Some(permit) = resolver_u.try_acquire_permit() else {
                        let servfail = build_dns_servfail(&query);
                        if !servfail.is_empty() {
                            let _ = udp_sock.send_to(&servfail, peer).await;
                        }
                        continue;
                    };
                    let sock_c = Arc::clone(&udp_sock);
                    let res_c = Arc::clone(&resolver_u);
                    let mut stop_q = stop_template.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let reply_opt = tokio::select! {
                            changed = stop_q.changed() => {
                                if changed.is_err() || *stop_q.borrow() { return; }
                                return;
                            }
                            res = res_c.handle_query(&query) => res,
                        };
                        if let Some(reply) = reply_opt {
                            if !reply.is_empty() {
                                let capped = cap_dns_udp_response(&query, reply, 1280, is_v6);
                                if !capped.is_empty() {
                                    let _ = sock_c.send_to(&capped, peer).await;
                                }
                            }
                        }
                    });
                }
            })
        };

        let tcp_task = {
            let resolver_t = Arc::clone(&resolver);
            let mut stop_t = stop_rx.clone();
            let stop_template = stop_rx;
            tokio::spawn(async move {
                let client_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_TCP_DNS_CLIENTS));
                loop {
                    let accept_res = tokio::select! {
                        changed = stop_t.changed() => {
                            if changed.is_err() || *stop_t.borrow() { break; }
                            continue;
                        }
                        res = tcp.accept() => res,
                    };
                    let (stream, _peer) = match accept_res {
                        Ok(pair) => pair,
                        Err(err) => {
                            warn!(error = %err, "built-in DNS TCP accept error");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                    };
                    let Ok(permit) = Arc::clone(&client_sem).try_acquire_owned() else {
                        drop(stream);
                        continue;
                    };
                    let res_c = Arc::clone(&resolver_t);
                    let stop_c = stop_template.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        serve_tcp_dns_client(stream, res_c, stop_c).await;
                    });
                }
            })
        };

        Ok(Self {
            local_addr,
            stop_tx,
            tasks: vec![udp_task, tcp_task],
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn is_alive(&self) -> bool {
        !self.tasks.is_empty() && self.tasks.iter().all(|t| !t.is_finished())
    }

    pub async fn shutdown(mut self) {
        let _ = self.stop_tx.send(true);
        for task in self.tasks.drain(..) {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for MeshDnsServer {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

async fn serve_tcp_dns_client(
    mut stream: TcpStream,
    resolver: Arc<MeshDnsResolver>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let _ = stream.set_nodelay(true);
    let mut len_buf = [0u8; 2];
    loop {
        let read_len = tokio::select! {
            biased;
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() { return; }
                continue;
            }
            res = tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut len_buf)) => res,
        };
        let Ok(Ok(_)) = read_len else {
            return;
        };
        let msg_len = u16::from_be_bytes(len_buf) as usize;
        if msg_len < 12 || msg_len > 4096 {
            return;
        }
        let mut query = vec![0u8; msg_len];
        let read_body = tokio::select! {
            biased;
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() { return; }
                continue;
            }
            res = tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut query)) => res,
        };
        let Ok(Ok(_)) = read_body else {
            return;
        };
        let reply_opt = tokio::select! {
            biased;
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() { return; }
                return;
            }
            res = async {
                let Some(_permit) = resolver.acquire_permit().await else {
                    return Some(build_dns_servfail(&query));
                };
                resolver.handle_query(&query).await
            } => res,
        };
        if let Some(reply) = reply_opt {
            if !reply.is_empty() && reply.len() <= u16::MAX as usize {
                let mut framed = Vec::with_capacity(2 + reply.len());
                framed.extend_from_slice(&(reply.len() as u16).to_be_bytes());
                framed.extend_from_slice(&reply);
                if tokio::time::timeout(Duration::from_secs(5), stream.write_all(&framed))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}

// ============================================================================
// Direct & Exit Upstream Queries
// ============================================================================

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
        None => {
            query_dns_udp_direct(DIRECT_CN_DNS_FALLBACK, query, fallback_timeout, bypass_mark).await
        }
    }
}

async fn query_dns_udp_direct(
    server: &str,
    query: &[u8],
    timeout: Duration,
    bypass_mark: Option<u32>,
) -> Option<Vec<u8>> {
    if query.len() < 12 {
        return None;
    }
    let sock = bind_direct_udp(bypass_mark).await.ok()?;
    sock.connect(server).await.ok()?;
    sock.send(query).await.ok()?;
    let deadline = Instant::now() + timeout;
    let mut buf = vec![0u8; 1500];
    for _ in 0..4 {
        let rem = deadline.checked_duration_since(Instant::now())?;
        let n = tokio::time::timeout(rem, sock.recv(&mut buf))
            .await
            .ok()?
            .ok()?;
        if is_valid_dns_response_for_query(query, &buf[..n]) {
            buf.truncate(n);
            return Some(buf);
        }
    }
    None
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

async fn query_dns_tcp_via_exit(
    node: &MeshNode,
    exit_peer: EndpointId,
    dns_ip: &str,
    query: &[u8],
) -> Option<Vec<u8>> {
    if query.len() < 12 || query.len() > u16::MAX as usize {
        return None;
    }
    // 0-RTT pipelined DNS-over-TCP via Exit Node: pack `ForwardConnectRequest(dns_ip:53)` and
    // the RFC 1035 TCP-framed DNS query into a single QUIC write, cutting cold DNS RTT in half!
    let mut framed_dns = Vec::with_capacity(2 + query.len());
    framed_dns.extend_from_slice(&(query.len() as u16).to_be_bytes());
    framed_dns.extend_from_slice(query);

    let (mut send, mut recv, pooled_conn) = tokio::time::timeout(
        Duration::from_secs(5),
        open_forward_stream_pipelined_with_conn(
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

    match tokio::time::timeout(Duration::from_secs(5), await_forward_response(&mut recv)).await {
        Ok(Ok(_)) => {}
        Ok(Err(err)) => {
            if err.contains("超时") {
                node.retire_forward_conn(exit_peer, &pooled_conn);
            }
            return None;
        }
        Err(_) => {
            node.retire_forward_conn(exit_peer, &pooled_conn);
            return None;
        }
    }

    let mut len_buf = [0u8; 2];
    match tokio::time::timeout(Duration::from_secs(5), recv.read_exact(&mut len_buf)).await {
        Ok(Ok(_)) => {}
        Ok(Err(_)) => return None,
        Err(_) => {
            node.retire_forward_conn(exit_peer, &pooled_conn);
            return None;
        }
    }
    let resp_len = u16::from_be_bytes(len_buf) as usize;
    if resp_len < 12 || resp_len > 4096 {
        return None;
    }
    let mut resp = vec![0u8; resp_len];
    tokio::time::timeout(Duration::from_secs(5), recv.read_exact(&mut resp))
        .await
        .ok()?
        .ok()?;
    if !is_valid_dns_response_for_query(query, &resp) {
        return None;
    }
    Some(resp)
}

// ============================================================================
// Pure-Rust RFC 1035 DNS Wire Helpers
// ============================================================================

/// Validates that `resp` is a genuine DNS response (`QR=1`) matching `query`'s transaction ID.
pub fn is_valid_dns_response_for_query(query: &[u8], resp: &[u8]) -> bool {
    query.len() >= 12
        && resp.len() >= 12
        && resp[0..2] == query[0..2]
        && (resp[2] & 0x80) != 0
}

/// Decides whether a domestic DNS reply can be accepted directly instead of falling back to
/// Exit DNS. For `explicit_direct_domain` (which includes `.cn` and user-excluded domains),
/// valid `NOERROR` replies for non-`A` qtypes (`TXT`/`MX`/`SRV`/`CNAME`/`PTR`/...) are accepted
/// even though they contain zero `A` records.
pub fn accept_domestic_dns_response(
    qtype: u16,
    explicit_direct_domain: bool,
    bypass: &ExitBypassPolicy,
    resp: Vec<u8>,
) -> Option<(Vec<u8>, Vec<Ipv4Addr>)> {
    if resp.len() < 12 {
        return None;
    }
    let rcode = resp[3] & 0x0F;
    let ips = extract_dns_a_records(&resp);
    if explicit_direct_domain {
        if !ips.is_empty() {
            return Some((resp, ips));
        }
        if qtype != 1 && rcode == 0 {
            return Some((resp, ips));
        }
        return None;
    }
    if !ips.is_empty() && ips.iter().all(|ip| bypass.accepts_domestic_dns_ipv4(*ip)) {
        return Some((resp, ips));
    }
    None
}

pub fn dns_response_cache_ttl(resp: &[u8]) -> Option<Duration> {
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

pub fn parse_dns_question(pkt: &[u8]) -> Option<(String, u16)> {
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

pub fn extract_dns_a_records(pkt: &[u8]) -> Vec<Ipv4Addr> {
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

pub fn build_dns_empty_noerror(query: &[u8]) -> Vec<u8> {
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

pub fn build_dns_servfail(query: &[u8]) -> Vec<u8> {
    let mut out = build_dns_empty_noerror(query);
    if out.len() >= 12 {
        out[3] = 0x82; // RA=1, RCODE=2 (SERVFAIL)
    }
    out
}

pub fn build_dns_nxdomain(query: &[u8]) -> Vec<u8> {
    let mut out = build_dns_empty_noerror(query);
    if out.len() >= 12 {
        out[3] = 0x83; // RA=1, RCODE=3 (NXDOMAIN)
    }
    out
}

/// Synthesizes a valid truncated (`TC=1`) DNS header + question response when a UDP DNS reply
/// exceeds the MTU / 1232-byte EDNS0 budget, instructing OS stub resolvers to retry cleanly over
/// TCP/53.
pub fn build_dns_truncated(query: &[u8], orig_resp: &[u8]) -> Vec<u8> {
    let rcode = if orig_resp.len() >= 4 {
        orig_resp[3] & 0x0F
    } else {
        0
    };
    let mut out = build_dns_empty_noerror(query);
    if out.len() >= 12 {
        out[2] |= 0x02; // TC=1 (truncated)
        out[3] = 0x80 | rcode;
        return out;
    }
    if query.len() >= 2 {
        return vec![query[0], query[1], 0x83, 0x80 | rcode, 0, 0, 0, 0, 0, 0, 0, 0];
    }
    Vec::new()
}

/// Caps a UDP DNS response to `min(mtu - ip_udp_hdr, 1232)`. Oversized replies become `TC=1`
/// truncated stubs so the OS retries over TCP/53.
pub fn cap_dns_udp_response(query: &[u8], resp: Vec<u8>, mtu: u16, is_ipv6: bool) -> Vec<u8> {
    let ip_udp_hdr = if is_ipv6 { 48 } else { 28 };
    let max_dns_udp = (mtu as usize).saturating_sub(ip_udp_hdr).min(1232);
    if resp.len() <= max_dns_udp {
        return resp;
    }
    let truncated = build_dns_truncated(query, &resp);
    if truncated.len() <= max_dns_udp {
        truncated
    } else if query.len() >= 2 {
        vec![query[0], query[1], 0x83, 0x80, 0, 0, 0, 0, 0, 0, 0, 0]
    } else {
        Vec::new()
    }
}

pub fn build_dns_a_response(query: &[u8], ip: Ipv4Addr, ttl: u32) -> Vec<u8> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn build_query(tx_id: [u8; 2], domain: &str, qtype: u16) -> Vec<u8> {
        let mut q = vec![
            tx_id[0], tx_id[1], 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        for label in domain.split('.') {
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.push(0);
        q.extend_from_slice(&qtype.to_be_bytes());
        q.extend_from_slice(&1u16.to_be_bytes()); // IN
        q
    }

    #[tokio::test]
    async fn dns_server_serves_mesh_domains_localhost_aaaa_and_fail_closed_over_udp_and_tcp() {
        let peer_ep = crate::SecretKey::from_bytes(&[9u8; 32]).public();
        let peer_ip = Ipv4Addr::new(10, 123, 45, 17);
        let self_ip = Ipv4Addr::new(10, 123, 45, 1);

        let mut router = ExitProxyRouter {
            bypass: ExitBypassPolicy::from_lines(true, true, &[]).unwrap(),
            ..ExitProxyRouter::default()
        };
        router.peer_names.insert("server-214".to_owned(), peer_ep);
        let router = Arc::new(StdRwLock::new(router));

        let resolver = Arc::new(MeshDnsResolver::new(Arc::clone(&router), None));
        resolver.update_peers(&[(peer_ep, peer_ip)]);
        resolver.set_self_record(Some("home-server".to_owned()), Some(self_ip));

        let server = MeshDnsServer::start("127.0.0.1:0", Arc::clone(&resolver))
            .await
            .expect("bind dns server");
        let addr = server.local_addr();
        assert!(server.is_alive());

        // 1. UDP query for remote peer `<name>.astmora`
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let q_peer = build_query([0x11, 0x22], "server-214.astmora", 1);
        udp.send_to(&q_peer, addr).await.unwrap();
        let mut buf = vec![0u8; 512];
        let n = tokio::time::timeout(Duration::from_secs(2), udp.recv(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert!(is_valid_dns_response_for_query(&q_peer, &buf[..n]));
        assert_eq!(extract_dns_a_records(&buf[..n]), vec![peer_ip]);

        // 2. UDP query for self `<name>.astmora`
        let q_self = build_query([0x22, 0x33], "home-server.astmora", 1);
        udp.send_to(&q_self, addr).await.unwrap();
        let n = tokio::time::timeout(Duration::from_secs(2), udp.recv(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(extract_dns_a_records(&buf[..n]), vec![self_ip]);

        // 3. UDP query for unknown `.astmora` -> NXDOMAIN
        let q_missing = build_query([0x33, 0x44], "ghost.astmora", 1);
        udp.send_to(&q_missing, addr).await.unwrap();
        let _n = tokio::time::timeout(Duration::from_secs(2), udp.recv(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(buf[3] & 0x0F, 3); // NXDOMAIN

        // 4. UDP query for AAAA -> instant empty NOERROR
        let q_aaaa = build_query([0x44, 0x55], "www.google.com", 28);
        udp.send_to(&q_aaaa, addr).await.unwrap();
        let n = tokio::time::timeout(Duration::from_secs(2), udp.recv(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(buf[3] & 0x0F, 0);
        assert!(extract_dns_a_records(&buf[..n]).is_empty());

        // 5. Force-exit domain without exit node -> fail-closed SERVFAIL (never leaks to ISP)
        let q_google = build_query([0x55, 0x66], "www.google.com", 1);
        udp.send_to(&q_google, addr).await.unwrap();
        let _n = tokio::time::timeout(Duration::from_secs(2), udp.recv(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(buf[3] & 0x0F, 2); // SERVFAIL

        // 6. TCP RFC 1035 query for `<peer>.astmora`
        let mut tcp = TcpStream::connect(addr).await.unwrap();
        let q_tcp = build_query([0x66, 0x77], "server-214.astmora", 1);
        let mut framed = Vec::with_capacity(2 + q_tcp.len());
        framed.extend_from_slice(&(q_tcp.len() as u16).to_be_bytes());
        framed.extend_from_slice(&q_tcp);
        tcp.write_all(&framed).await.unwrap();
        let mut rlen = [0u8; 2];
        tokio::time::timeout(Duration::from_secs(2), tcp.read_exact(&mut rlen))
            .await
            .unwrap()
            .unwrap();
        let mut rbody = vec![0u8; u16::from_be_bytes(rlen) as usize];
        tcp.read_exact(&mut rbody).await.unwrap();
        assert!(is_valid_dns_response_for_query(&q_tcp, &rbody));
        assert_eq!(extract_dns_a_records(&rbody), vec![peer_ip]);

        let stats = resolver.stats_snapshot();
        assert_eq!(stats.queries_total, 6);
        assert_eq!(stats.mesh_domain_queries, 4);
        assert_eq!(stats.errors, 1);

        server.shutdown().await;
    }

    #[tokio::test]
    async fn wildcard_personal_and_hubnet_private_domains_resolve_locally_and_never_leak() {
        let peer_ep = crate::SecretKey::from_bytes(&[11u8; 32]).public();
        let peer_ip = Ipv4Addr::new(10, 123, 45, 22);
        let self_ip = Ipv4Addr::new(10, 123, 45, 2);

        let mut router = ExitProxyRouter {
            bypass: ExitBypassPolicy::from_lines(true, true, &[]).unwrap(),
            ..ExitProxyRouter::default()
        };
        router.peer_names.insert("las-test".to_owned(), peer_ep);
        let router = Arc::new(StdRwLock::new(router));

        let resolver = Arc::new(MeshDnsResolver::new(Arc::clone(&router), None));
        resolver.update_peers(&[(peer_ep, peer_ip)]);
        resolver.set_self_record(Some("home-server".to_owned()), Some(self_ip));
        resolver.set_self_domain(Some("home".to_owned()), Some(self_ip));
        resolver.update_peer_domains(&[("nas-dev".to_owned(), peer_ip)]);
        resolver.set_hubnet_config(HubNetConfig {
            enabled: true,
            domain_suffix: "mora".to_owned(),
            allow_self_claim_domain: true,
        });

        // Personal Mesh wildcard (`*.las-test.astmora` & `*.home.astmora`)
        for (qname, expected) in [
            ("las-test.astmora", peer_ip),
            ("api.las-test.astmora", peer_ip),
            ("a.b.las-test.astmora", peer_ip),
            ("nas-dev.astmora", peer_ip),
            ("panel.nas-dev.astmora", peer_ip),
            ("home.astmora", self_ip),
            ("minio.home.astmora", self_ip),
            // HubNet wildcard (`<slug>.mora` & `*.<slug>.mora`)
            ("nas-dev.mora", peer_ip),
            ("grafana.nas-dev.mora", peer_ip),
            ("a.b.nas-dev.mora", peer_ip),
            ("home.mora", self_ip),
            ("web.home.mora", self_ip),
        ] {
            let q = build_query([0x12, 0x34], qname, 1);
            let resp = resolver.handle_query(&q).await.expect("dns response");
            assert_eq!(
                extract_dns_a_records(&resp),
                vec![expected],
                "query {qname} should resolve to {expected}"
            );
        }

        // Unknown HubNet `.mora` domain must return NXDOMAIN (never leak to upstream DNS!)
        let q_unknown = build_query([0x77, 0x88], "does-not-exist.mora", 1);
        let resp = resolver.handle_query(&q_unknown).await.expect("nxdomain");
        assert_eq!(resp[3] & 0x0F, 3);
    }
}
