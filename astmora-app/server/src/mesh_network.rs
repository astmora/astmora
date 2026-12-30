//! Unified Mesh Network Management:
//! - Exit Node (Exit Server advertisement + TUN-less SOCKS5/HTTP split proxy)
//! - SD-WAN Subnet Router (advertise local physical LAN subnets + auto-accept remote subnets via proxy)
//! - Persistent Jump Rules (TCP port forwards & dedicated per-node SOCKS5/HTTP LAN jump proxies)

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, RwLock};

use astmora_mesh::proto::{DeviceCapabilitiesDto, NodeSummary, PeerRelation};
#[cfg(target_os = "linux")]
use astmora_mesh::LINUX_EXIT_BYPASS_SOCKET_MARK;
use astmora_mesh::{
    is_overlay_interface_name, mesh_forward_handler, parse_advertise_subnets, DnsStatsSnapshot,
    EndpointId, ExitBypassPolicy, ExitProxyRouter, ForwardDialFn, ForwardDialWithRetireFn,
    ForwardRetireFn, ForwardServerPolicy, ForwardStreamHandler, Ipv4Cidr, MeshDnsResolver,
    MeshDnsServer, MeshNode, MixedProxyMode, MixedSocksHttpProxy, TcpForwardProxy, TrafficCounters,
    TrafficSnapshot, DEFAULT_DNS_PORT, DEFAULT_EXIT_PROXY_PORT,
};
use chrono::Utc;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::config::ConfigStore;
use crate::system_proxy::{HostNetworkCapabilities, SystemProxyController, SystemProxyTarget};

const INTERNAL_MESH_NETWORK_KEY: &str = "__astmora.mesh_network";
const MAX_JUMP_RULES: usize = 64;

/// How often the background prober pings the pinned / effective Exit Node.
pub const EXIT_PROBE_INTERVAL_SECS: u64 = 20;
/// Hard timeout for a single Exit Node health probe (Mesh ping may wait for hole-punching).
pub const EXIT_PROBE_TIMEOUT_SECS: u64 = 8;
/// Consecutive bad probes (failed or over the RTT threshold) required before degrading.
const EXIT_MIN_BAD_PROBES: u32 = 3;
/// A bad streak must also last at least this long before the pinned node is degraded.
const EXIT_SUSTAIN_SECS: i64 = 45;
/// Consecutive good probes required before a degraded pinned node is restored.
const EXIT_RECOVER_GOOD_PROBES: u32 = 3;
/// Minimum time a degraded pinned node stays degraded (anti-flap hysteresis).
const EXIT_COOLDOWN_SECS: i64 = 180;
const EXIT_RTT_THRESHOLD_MIN_MS: u64 = 100;
const EXIT_RTT_THRESHOLD_MAX_MS: u64 = 60_000;

/// Linux Netlink transparent-exit policy routing installs at most 16 unique remote advertised
/// subnets (`astmora-mesh` `tun.rs`). Never report more than that as active, otherwise the status
/// view claims a route the kernel never got.
pub const MAX_ACTIVE_REMOTE_SUBNETS: usize = 16;

/// Port the local `astmora-server` management daemon listens on (`ASTMORA_NEXT_BIND` /
/// `ASTMORA_DAEMON_PORT`, injected into the env by the config center; falls back to the built-in
/// default). Binding the Exit Proxy or a jump rule to it would break the management API itself.
pub(crate) fn local_daemon_port() -> u16 {
    if let Some(port) = std::env::var("ASTMORA_NEXT_BIND").ok().and_then(|raw| {
        raw.trim()
            .rsplit(':')
            .next()
            .and_then(|port| port.parse::<u16>().ok())
    }) {
        return port;
    }
    if let Some(port) = std::env::var("ASTMORA_DAEMON_PORT")
        .ok()
        .and_then(|raw| raw.trim().parse::<u16>().ok())
    {
        return port;
    }
    8000
}

fn default_true() -> bool {
    true
}

fn default_exit_rtt_threshold_ms() -> u64 {
    1500
}

fn default_local_bind() -> String {
    "127.0.0.1".to_owned()
}

fn default_exit_proxy_port() -> u16 {
    DEFAULT_EXIT_PROXY_PORT
}

fn default_dns_port() -> u16 {
    DEFAULT_DNS_PORT
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitNetworkConfig {
    /// Advertise THIS host as a public Exit Node for trusted same-account/same-group peers.
    #[serde(default)]
    pub advertise_exit: bool,
    /// Local LAN IPv4 CIDRs advertised by this host (e.g. `["192.168.2.0/24"]`).
    #[serde(default)]
    pub advertise_routes: Vec<String>,
    /// Automatically accept non-conflicting remote advertised LAN subnets inside the local proxy.
    #[serde(default = "default_true")]
    pub accept_routes: bool,
    /// Allow trusted same-account/same-group peers to use this host as a LAN jump node.
    #[serde(default = "default_true")]
    pub allow_jump_lan: bool,
    /// Allow cross-account HubNet peers to initiate unsolicited inbound L3 `ALPN_TUN` connections
    /// to this device's open service ports (defaults to `false` for personal desktop/mobile apps).
    #[serde(default)]
    pub hubnet_allow_inbound: bool,
    /// Enable this host's local TUN-less mixed SOCKS5 + HTTP Exit/Subnet proxy.
    #[serde(default)]
    pub exit_proxy_enabled: bool,
    /// Enable one-click Desktop OS System Proxy takeover pointing at the local mixed proxy.
    #[serde(default)]
    pub system_proxy_enabled: bool,
    /// Enable Root L3 TUN transparent smart-exit takeover (occupies zero Android VPN slots;
    /// uses `smoltcp` + anti-pollution Split DNS + Linux Netlink policy routing on `astmora0`).
    #[serde(default)]
    pub tun_exit_enabled: bool,
    /// Local bind host for the Exit Proxy (`127.0.0.1` or `0.0.0.0`).
    #[serde(default = "default_local_bind")]
    pub exit_proxy_bind: String,
    /// Preferred local port for the Exit Proxy (default `10890`).
    #[serde(default = "default_exit_proxy_port")]
    pub exit_proxy_port: u16,
    /// Enable the built-in unified Split-DNS server (UDP + TCP), resolving `*.astmora`,
    /// domestic direct, and overseas via Exit Node DNS-over-TCP without external dnsmasq.
    #[serde(default)]
    pub dns_enabled: bool,
    /// Local bind host for the built-in DNS server (`127.0.0.1` or `0.0.0.0`).
    #[serde(default = "default_local_bind")]
    pub dns_bind: String,
    /// Local port for the built-in DNS server (default `1053`; set `53` when
    /// `CAP_NET_BIND_SERVICE` / root is available to directly replace `astmora-dns.service`).
    #[serde(default = "default_dns_port")]
    pub dns_port: u16,
    /// Preferred primary Exit Node ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_node_id: Option<String>,
    /// Automatically fail over to another online advertised Exit Node if the preferred one drops.
    #[serde(default = "default_true")]
    pub auto_select_exit: bool,
    /// Also fail over when the preferred Exit Node stays unhealthy (probe failures / RTT over
    /// `exit_rtt_threshold_ms` for a sustained window). Requires `auto_select_exit`.
    #[serde(default = "default_true")]
    pub exit_health_failover: bool,
    /// Probe RTT above this threshold (ms) counts as "slow" for health-based failover.
    #[serde(default = "default_exit_rtt_threshold_ms")]
    pub exit_rtt_threshold_ms: u64,
    /// Bypass local private/LAN ranges directly (remote advertised subnets still route over Mesh).
    #[serde(default = "default_true")]
    pub bypass_lan: bool,
    /// Bypass mainland China IPv4 ranges (`geoip:cn`) and `.cn` domains directly via local ISP.
    #[serde(default = "default_true")]
    pub bypass_china_ips: bool,
    /// Custom direct-bypass lines (CIDR, `IP-CIDR,x,DIRECT`, `DOMAIN-SUFFIX,x,DIRECT`, `ip:x`, `domain:x`).
    #[serde(default)]
    pub exclude_routes: Vec<String>,
}

impl Default for ExitNetworkConfig {
    fn default() -> Self {
        Self {
            advertise_exit: false,
            advertise_routes: Vec::new(),
            accept_routes: true,
            allow_jump_lan: true,
            hubnet_allow_inbound: false,
            exit_proxy_enabled: false,
            system_proxy_enabled: false,
            tun_exit_enabled: false,
            exit_proxy_bind: default_local_bind(),
            exit_proxy_port: default_exit_proxy_port(),
            dns_enabled: false,
            dns_bind: default_local_bind(),
            dns_port: default_dns_port(),
            exit_node_id: None,
            auto_select_exit: true,
            exit_health_failover: true,
            exit_rtt_threshold_ms: default_exit_rtt_threshold_ms(),
            bypass_lan: true,
            bypass_china_ips: true,
            exclude_routes: Vec::new(),
        }
    }
}

fn deserialize_double_option_string<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ExitNetworkPatch {
    #[serde(default)]
    pub advertise_exit: Option<bool>,
    #[serde(default)]
    pub advertise_routes: Option<Vec<String>>,
    #[serde(default)]
    pub accept_routes: Option<bool>,
    #[serde(default)]
    pub allow_jump_lan: Option<bool>,
    #[serde(default)]
    pub hubnet_allow_inbound: Option<bool>,
    #[serde(default)]
    pub exit_proxy_enabled: Option<bool>,
    #[serde(default)]
    pub system_proxy_enabled: Option<bool>,
    #[serde(default)]
    pub tun_exit_enabled: Option<bool>,
    #[serde(default)]
    pub exit_proxy_bind: Option<String>,
    #[serde(default)]
    pub exit_proxy_port: Option<u16>,
    #[serde(default)]
    pub dns_enabled: Option<bool>,
    #[serde(default)]
    pub dns_bind: Option<String>,
    #[serde(default)]
    pub dns_port: Option<u16>,
    #[serde(default, deserialize_with = "deserialize_double_option_string")]
    pub exit_node_id: Option<Option<String>>,
    #[serde(default)]
    pub auto_select_exit: Option<bool>,
    #[serde(default)]
    pub exit_health_failover: Option<bool>,
    #[serde(default)]
    pub exit_rtt_threshold_ms: Option<u64>,
    #[serde(default)]
    pub bypass_lan: Option<bool>,
    #[serde(default)]
    pub bypass_china_ips: Option<bool>,
    #[serde(default)]
    pub exclude_routes: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JumpRuleKind {
    TcpForward,
    Proxy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshJumpRule {
    pub id: String,
    pub name: String,
    pub kind: JumpRuleKind,
    pub jump_node_id: String,
    #[serde(default)]
    pub jump_node_name: String,
    #[serde(default = "default_local_bind")]
    pub local_bind: String,
    #[serde(default)]
    pub local_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_port: Option<u16>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CreateJumpRuleRequest {
    #[serde(default)]
    pub name: String,
    pub kind: JumpRuleKind,
    pub jump_node_id: String,
    #[serde(default)]
    pub jump_node_name: Option<String>,
    #[serde(default)]
    pub local_bind: Option<String>,
    #[serde(default)]
    pub local_port: Option<u16>,
    #[serde(default)]
    pub remote_host: Option<String>,
    #[serde(default)]
    pub remote_port: Option<u16>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdateJumpRuleRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub jump_node_id: Option<String>,
    #[serde(default)]
    pub jump_node_name: Option<String>,
    #[serde(default)]
    pub local_bind: Option<String>,
    #[serde(default)]
    pub local_port: Option<u16>,
    #[serde(default)]
    pub remote_host: Option<String>,
    #[serde(default)]
    pub remote_port: Option<u16>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct MeshNetworkPersisted {
    #[serde(default)]
    exit: ExitNetworkConfig,
    #[serde(default)]
    jump_rules: Vec<MeshJumpRule>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExitNodeCandidateView {
    pub node_id: String,
    pub name: String,
    /// Virtual Mesh IPv4 assigned by Hub (`10.123.45.x`), when the node has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_ip: Option<String>,
    /// Globally unique private HubNet domain slug (e.g. `"las-test"` -> `las-test.mora`), if claimed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_domain: Option<String>,
    pub os: String,
    pub arch: String,
    pub online: bool,
    pub advertise_exit: bool,
    pub allow_jump_lan: bool,
    pub advertise_routes: Vec<String>,
    pub active: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ActiveSubnetRouteView {
    pub cidr: String,
    pub node_id: String,
    pub node_name: String,
    pub active: bool,
    pub skipped_local_conflict: bool,
}

/// Latest health-probe result for one Exit Node candidate.
#[derive(Clone, Debug, Serialize)]
pub struct ExitNodeHealthView {
    pub node_id: String,
    pub name: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub last_probe_at: String,
    pub consecutive_bad: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unhealthy_secs: Option<i64>,
}

/// Health-based Exit Node failover state exposed to the UI.
#[derive(Clone, Debug, Serialize)]
pub struct ExitHealthView {
    /// `auto_select_exit && exit_health_failover`.
    pub failover_enabled: bool,
    pub rtt_threshold_ms: u64,
    pub probe_interval_secs: u64,
    pub min_bad_probes: u32,
    pub sustain_secs: i64,
    pub recover_good_probes: u32,
    pub cooldown_secs: i64,
    pub degraded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub degraded_node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub degraded_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub degraded_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cooldown_until: Option<String>,
    pub nodes: Vec<ExitNodeHealthView>,
}

/// Outcome of a single Exit Node health probe.
#[derive(Clone, Debug)]
pub struct ExitProbeOutcome {
    pub ok: bool,
    pub rtt_ms: Option<u64>,
    pub path: Option<String>,
    pub error: Option<String>,
}

/// Transition flags returned by [`MeshNetworkManager::record_exit_probe`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExitHealthDecision {
    pub degraded_now: bool,
    pub recovered_now: bool,
    /// The effective Exit Node may have changed; callers should reconcile.
    pub reconcile_needed: bool,
}

#[derive(Clone, Debug)]
struct ExitNodeProbeState {
    name: String,
    ok: bool,
    rtt_ms: Option<u64>,
    path: Option<String>,
    error: Option<String>,
    last_probe_at: chrono::DateTime<Utc>,
    consecutive_bad: u32,
    consecutive_good: u32,
    unhealthy_since: Option<chrono::DateTime<Utc>>,
}

#[derive(Clone, Debug)]
struct ExitDegradedState {
    node_id: String,
    node_name: String,
    reason: String,
    at: chrono::DateTime<Utc>,
    cooldown_until: chrono::DateTime<Utc>,
}

#[derive(Clone, Debug, Default)]
struct ExitHealthState {
    nodes: HashMap<String, ExitNodeProbeState>,
    degraded: Option<ExitDegradedState>,
    /// Dedupe key so repeated reconciles do not spam identical selection logs.
    last_selection_log: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MeshJumpRuleView {
    #[serde(flatten)]
    pub rule: MeshJumpRule,
    pub jump_node_online: bool,
    pub active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bound_addr: Option<String>,
    pub traffic: TrafficSnapshot,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct MeshNetworkDiagnostics {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_exit_fwd_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_exit_fwd_age_secs: Option<u64>,
    pub retired_fwd_conns: u64,
    pub boot_reconnect_attempts: u64,
    pub network_changes_detected: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_network_change_at: Option<String>,
    pub netlink_reapply_count: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct MeshNetworkStatusView {
    pub ok: bool,
    pub mesh_ready: bool,
    pub self_node_id: String,
    pub host_os: String,
    pub is_desktop_host: bool,
    pub is_root: bool,
    pub system_proxy_supported: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_proxy_backend: Option<String>,
    pub system_proxy_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_proxy_error: Option<String>,
    pub tun_exit_supported: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tun_exit_unavailable_reason: Option<String>,
    pub config: ExitNetworkConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_exit_node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_exit_node_name: Option<String>,
    pub proxy_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_addr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_proxy_port: Option<u16>,
    pub proxy_traffic: TrafficSnapshot,
    pub dns_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_addr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_error: Option<String>,
    pub dns_stats: DnsStatsSnapshot,
    pub tun_exit_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tun_exit_error: Option<String>,
    pub tun_exit_traffic: TrafficSnapshot,
    pub inbound_traffic: TrafficSnapshot,
    pub local_physical_subnets: Vec<String>,
    pub available_exit_nodes: Vec<ExitNodeCandidateView>,
    pub exit_health: ExitHealthView,
    pub active_subnet_routes: Vec<ActiveSubnetRouteView>,
    /// More remote advertised subnets were accepted than Linux Netlink transparent-exit routing
    /// installs (see [`MAX_ACTIVE_REMOTE_SUBNETS`]); the surplus is reported inactive.
    pub remote_subnets_truncated: bool,
    pub jump_rules: Vec<MeshJumpRuleView>,
    /// Custom direct-bypass lines that could not be parsed and were dropped. Empty when every
    /// configured line is valid.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bypass_rule_errors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<MeshNetworkDiagnostics>,
}

struct ActiveExitProxy {
    bind_host: String,
    preferred_port: u16,
    proxy: MixedSocksHttpProxy,
}

struct ActiveDnsServer {
    bind_host: String,
    port: u16,
    server: MeshDnsServer,
}

enum ActiveJumpHandle {
    Tcp(TcpForwardProxy),
    Proxy(MixedSocksHttpProxy),
}

impl ActiveJumpHandle {
    fn local_addr(&self) -> String {
        match self {
            Self::Tcp(p) => p.local_addr().to_string(),
            Self::Proxy(p) => p.local_addr().to_string(),
        }
    }

    fn is_alive(&self) -> bool {
        match self {
            Self::Tcp(p) => p.is_alive(),
            Self::Proxy(p) => p.is_alive(),
        }
    }

    fn snapshot(&self) -> TrafficSnapshot {
        match self {
            Self::Tcp(p) => p.snapshot(),
            Self::Proxy(p) => p.snapshot(),
        }
    }

    async fn shutdown(self) {
        match self {
            Self::Tcp(p) => p.shutdown().await,
            Self::Proxy(p) => p.shutdown().await,
        }
    }
}

struct ActiveJumpEntry {
    signature: String,
    handle: ActiveJumpHandle,
}

pub struct MeshNetworkManager {
    store: ConfigStore,
    persisted: RwLock<MeshNetworkPersisted>,
    server_policy: Arc<RwLock<ForwardServerPolicy>>,
    inbound_counters: Arc<TrafficCounters>,
    tun_exit_counters: Arc<TrafficCounters>,
    exit_router: Arc<RwLock<ExitProxyRouter>>,
    dns_resolver: Arc<MeshDnsResolver>,
    dns_server: Mutex<Option<ActiveDnsServer>>,
    active_dns_port: AtomicU16,
    dns_last_error: RwLock<Option<String>>,
    exit_proxy: Mutex<Option<ActiveExitProxy>>,
    /// Actual bound port of the live Exit/Subnet mixed proxy (0 when stopped). May differ from
    /// `persisted.exit.exit_proxy_port` when `start_with_fallback_ports` fell back to another port.
    active_exit_proxy_port: AtomicU16,
    exit_last_error: RwLock<Option<String>>,
    /// Bypass/exclude lines that could not be parsed and were dropped when the persisted
    /// config was loaded. Surfaced in the status view so a rule the user believes is active
    /// is never silently ignored.
    bypass_rule_errors: RwLock<Vec<String>>,
    system_proxy: Arc<SystemProxyController>,
    /// Lock-free mirror of `system_proxy` state; see [`SystemProxyMirror`].
    system_proxy_mirror: Arc<SystemProxyMirror>,
    jump_entries: Mutex<HashMap<String, ActiveJumpEntry>>,
    jump_start_errors: RwLock<HashMap<String, String>>,
    effective_exit: RwLock<Option<(String, String)>>,
    active_subnets: RwLock<Vec<ActiveSubnetRouteView>>,
    /// True when more remote advertised subnets were accepted than Linux Netlink can install.
    remote_subnets_truncated: RwLock<bool>,
    candidates: RwLock<Vec<ExitNodeCandidateView>>,
    hubnet: RwLock<astmora_mesh::HubNetConfig>,
    exit_health: RwLock<ExitHealthState>,
    /// Serializes [`Self::reconcile`] so two concurrent reconciles (status GET + POST, or GET +
    /// health probe) can never interleave router / effective-exit / proxy-listener writes from
    /// different persisted-config snapshots.
    reconcile_lock: Mutex<()>,
}

/// Lock-free snapshot of the Desktop OS System Proxy state.
///
/// `SystemProxyController::sync()` holds a `std::sync::Mutex` across an OS call inside
/// `spawn_blocking`, so `status_view` must never touch that mutex from an async worker. This
/// mirror is refreshed right after every blocking `sync()` and read without blocking.
#[derive(Default)]
struct SystemProxyMirror {
    active: AtomicBool,
    last_error: RwLock<Option<String>>,
}

impl SystemProxyMirror {
    fn store_from(&self, ctrl: &SystemProxyController) {
        self.active.store(ctrl.is_active(), Ordering::Relaxed);
        if let Ok(mut guard) = self.last_error.write() {
            *guard = ctrl.last_error();
        }
    }

    fn active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    fn last_error(&self) -> Option<String> {
        // `try_read` keeps `status_view` non-blocking; a contended read reports "no error"
        // instead of parking an async worker behind the OS-level `sync()` call.
        self.last_error.try_read().ok().and_then(|g| g.clone())
    }
}

fn normalize_bind_host(raw: &str) -> Result<String, String> {
    let clean = raw.trim();
    if clean.is_empty() || clean == "127.0.0.1" || clean.eq_ignore_ascii_case("localhost") {
        Ok("127.0.0.1".to_owned())
    } else if clean == "0.0.0.0" {
        Ok("0.0.0.0".to_owned())
    } else {
        Err(format!(
            "本地监听地址仅支持 127.0.0.1（仅本机）或 0.0.0.0（允许局域网共享）：{clean}"
        ))
    }
}

fn node_advertise_exit(node: &NodeSummary) -> bool {
    node.capabilities
        .extra
        .get("advertise_exit")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Rejects pinning a node that reconcile can never make effective: a known peer that has not
/// enabled exit, or a peer whose relation is neither same-account nor same-mesh-group (reconcile
/// only considers those). Unknown ids are allowed through; reconcile then leaves the effective
/// exit empty and the data plane fails closed instead of leaking onto the physical NIC.
///
/// `node_id` is canonicalized to lowercase first: Hub node ids are lowercase hex, so an uppercase
/// pin would otherwise pass validation here and then silently never match during reconcile.
pub fn reject_non_exit_pin(nodes: &[NodeSummary], node_id: &str) -> Result<(), String> {
    let canonical = node_id.trim().to_ascii_lowercase();
    let Some(node) = nodes
        .iter()
        .find(|n| n.node_id.eq_ignore_ascii_case(&canonical))
    else {
        return Ok(());
    };
    if !matches!(
        node.relation,
        PeerRelation::SelfAccount | PeerRelation::MeshGroup
    ) {
        return Err(format!(
            "所选节点「{}」不在同一账号或同一 Mesh 分组内，不能设为首选出口",
            node.name
        ));
    }
    if node_advertise_exit(node) {
        return Ok(());
    }
    Err(format!(
        "所选节点「{}」尚未开启「本机作为出口节点」，不能设为首选出口",
        node.name
    ))
}

fn node_allow_jump_lan(node: &NodeSummary) -> bool {
    node.capabilities
        .extra
        .get("allow_jump_lan")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn node_advertise_routes(node: &NodeSummary) -> Vec<String> {
    let raw: Vec<String> = node
        .capabilities
        .extra
        .get("advertise_routes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    parse_advertise_subnets(&raw)
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.to_string())
        .collect()
}

fn is_excluded_physical_lan_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_link_local()
        || (a == 10 && b == 123 && c == 45)
        || (a == 100 && (64..=127).contains(&b))
        || a >= 224
        || !ip.is_private()
}

#[cfg(target_os = "linux")]
fn is_linux_tun_interface(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains('\0') {
        return false;
    }
    std::path::Path::new(&format!("/sys/class/net/{name}/tun_flags")).exists()
}

#[cfg(not(target_os = "linux"))]
fn is_linux_tun_interface(_name: &str) -> bool {
    false
}

/// Detects non-overlay physical LAN IPv4 subnets on this machine (e.g. `192.168.31.0/24`).
pub fn detect_local_physical_subnets() -> Vec<Ipv4Cidr> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for iface in ifaces {
        if iface.is_loopback()
            || is_overlay_interface_name(&iface.name)
            || is_linux_tun_interface(&iface.name)
        {
            continue;
        }
        let if_addrs::IfAddr::V4(v4) = iface.addr else {
            continue;
        };
        let ip = v4.ip;
        if is_excluded_physical_lan_ipv4(ip) {
            continue;
        }
        let pfx = u32::from(v4.netmask).count_ones() as u8;
        if !(8..=30).contains(&pfx) {
            continue;
        }
        if let Ok(cidr) = Ipv4Cidr::new(ip, pfx) {
            if !out.contains(&cidr) {
                out.push(cidr);
            }
        }
    }
    out.sort_unstable();
    out
}

/// Detects non-overlay physical host IPv4 addresses (excluding loopback, link-local,
/// multicast, and virtual/TUN/overlay interfaces) for change detection on desktop/Linux hosts.
pub fn detect_local_physical_ipv4s() -> Vec<std::net::Ipv4Addr> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for iface in ifaces {
        if iface.is_loopback()
            || is_overlay_interface_name(&iface.name)
            || is_linux_tun_interface(&iface.name)
        {
            continue;
        }
        let if_addrs::IfAddr::V4(v4) = iface.addr else {
            continue;
        };
        let ip = v4.ip;
        let [a, b, c, _] = ip.octets();
        if ip.is_loopback()
            || ip.is_unspecified()
            || ip.is_link_local()
            || (a == 10 && b == 123 && c == 45)
            || (a == 100 && (64..=127).contains(&b))
            || a >= 224
        {
            continue;
        }
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    out.sort_unstable();
    out
}

fn jump_rule_signature(rule: &MeshJumpRule) -> String {
    format!(
        "{:?}|{}|{}|{}|{}|{}",
        rule.kind,
        rule.jump_node_id,
        rule.local_bind,
        rule.local_port,
        rule.remote_host.as_deref().unwrap_or(""),
        rule.remote_port.unwrap_or(0)
    )
}

impl MeshNetworkManager {
    pub fn new(store: ConfigStore) -> Self {
        Self::new_inner(store, None)
    }

    pub fn new_with_state_dir(store: ConfigStore, state_dir: PathBuf) -> Self {
        Self::new_inner(store, Some(state_dir))
    }

    fn new_inner(store: ConfigStore, state_dir: Option<PathBuf>) -> Self {
        let mut persisted = store
            .load_internal_json::<MeshNetworkPersisted>(INTERNAL_MESH_NETWORK_KEY)
            .ok()
            .flatten()
            .unwrap_or_default();
        if let Ok(env_val) = std::env::var("ASTMORA_ADVERTISE_EXIT") {
            let trimmed = env_val.trim();
            if trimmed == "1" || trimmed.eq_ignore_ascii_case("true") {
                persisted.exit.advertise_exit = true;
            }
        }

        let advertise_cidrs =
            parse_advertise_subnets(&persisted.exit.advertise_routes).unwrap_or_default();
        let server_policy = Arc::new(RwLock::new(ForwardServerPolicy {
            advertise_exit: persisted.exit.advertise_exit,
            allow_jump_lan: persisted.exit.allow_jump_lan,
            advertise_routes: advertise_cidrs,
            web_ui_ingress_port: None,
            capture_proxy_port: None,
        }));
        let (bypass, bypass_rule_errors) = ExitBypassPolicy::from_lines_lenient(
            persisted.exit.bypass_lan,
            persisted.exit.bypass_china_ips,
            &persisted.exit.exclude_routes,
        );
        for err in &bypass_rule_errors {
            tracing::warn!("自定义直连排除规则无效，已忽略该行：{err}");
        }
        let exit_router = Arc::new(RwLock::new(ExitProxyRouter {
            bypass,
            ..Default::default()
        }));
        #[cfg(target_os = "linux")]
        let dns_bypass_mark = Some(LINUX_EXIT_BYPASS_SOCKET_MARK);
        #[cfg(not(target_os = "linux"))]
        let dns_bypass_mark = None;
        let dns_resolver = Arc::new(MeshDnsResolver::new(
            Arc::clone(&exit_router),
            dns_bypass_mark,
        ));

        let snapshot_path =
            state_dir.map(|dir| dir.join(crate::system_proxy::SYSTEM_PROXY_SNAPSHOT_FILENAME));
        let system_proxy = Arc::new(SystemProxyController::detect_with_snapshot_path(
            snapshot_path,
        ));
        let system_proxy_mirror = Arc::new(SystemProxyMirror::default());
        if system_proxy.has_persisted_snapshot() && !persisted.exit.system_proxy_enabled {
            system_proxy.recover_orphaned_snapshot();
            system_proxy_mirror.store_from(&system_proxy);
        }

        Self {
            store,
            persisted: RwLock::new(persisted),
            server_policy,
            inbound_counters: Arc::new(TrafficCounters::default()),
            tun_exit_counters: Arc::new(TrafficCounters::default()),
            exit_router,
            dns_resolver,
            dns_server: Mutex::new(None),
            active_dns_port: AtomicU16::new(0),
            dns_last_error: RwLock::new(None),
            exit_proxy: Mutex::new(None),
            active_exit_proxy_port: AtomicU16::new(0),
            exit_last_error: RwLock::new(None),
            bypass_rule_errors: RwLock::new(bypass_rule_errors),
            system_proxy,
            system_proxy_mirror,
            jump_entries: Mutex::new(HashMap::new()),
            jump_start_errors: RwLock::new(HashMap::new()),
            effective_exit: RwLock::new(None),
            active_subnets: RwLock::new(Vec::new()),
            remote_subnets_truncated: RwLock::new(false),
            candidates: RwLock::new(Vec::new()),
            hubnet: RwLock::new(astmora_mesh::HubNetConfig::default()),
            exit_health: RwLock::new(ExitHealthState::default()),
            reconcile_lock: Mutex::new(()),
        }
    }

    fn save_persisted(&self, data: &MeshNetworkPersisted) {
        if let Err(err) = self.store.save_internal_json(
            INTERNAL_MESH_NETWORK_KEY,
            "Mesh exit node, subnet router, and jump-host forwarding config",
            data,
        ) {
            tracing::warn!(%err, "failed to persist mesh network config");
        }
    }

    fn health_failover_active(cfg: &ExitNetworkConfig) -> bool {
        cfg.auto_select_exit && cfg.exit_health_failover
    }

    /// Nodes the background prober should ping: the pinned preferred node plus whatever node is
    /// currently carrying exit traffic (they differ while a health failover is in effect).
    pub fn exit_probe_targets(&self) -> Vec<String> {
        let pinned = self
            .persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .exit
            .exit_node_id
            .clone();
        let effective = self
            .effective_exit
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut out: Vec<String> = Vec::new();
        if let Some(pin) = pinned.filter(|id| !id.trim().is_empty()) {
            out.push(pin);
        }
        if let Some((id, _)) = effective {
            if !out.iter().any(|existing| existing == &id) {
                out.push(id);
            }
        }
        out
    }

    /// Best-known display name for a node from the last reconcile.
    pub fn candidate_name(&self, node_id: &str) -> String {
        self.candidates
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|c| c.node_id == node_id)
            .map(|c| c.name.clone())
            .unwrap_or_else(|| node_id.chars().take(12).collect())
    }

    /// True when the last reconcile saw at least one OTHER online exit candidate, i.e. re-ranking
    /// can actually move the effective exit node somewhere else.
    fn has_other_online_exit_candidate(&self, node_id: &str) -> bool {
        self.candidates
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|c| c.node_id != node_id && c.online && c.advertise_exit)
    }

    /// Clears probe history and any active degradation (used when the pinned node changes).
    pub fn reset_exit_health(&self, why: &str) {
        let mut guard = self.exit_health.write().unwrap_or_else(|e| e.into_inner());
        if guard.degraded.is_some() || !guard.nodes.is_empty() {
            tracing::info!(reason = why, "resetting exit node health state");
        }
        guard.nodes.clear();
        guard.degraded = None;
        guard.last_selection_log = None;
    }

    /// Records one Exit Node probe result and evaluates degrade / recover transitions.
    pub fn record_exit_probe(
        &self,
        node_id: &str,
        name: &str,
        outcome: ExitProbeOutcome,
    ) -> ExitHealthDecision {
        self.record_exit_probe_at(node_id, name, outcome, Utc::now())
    }

    /// Same as [`Self::record_exit_probe`] with an injectable clock (used by unit tests).
    pub fn record_exit_probe_at(
        &self,
        node_id: &str,
        name: &str,
        outcome: ExitProbeOutcome,
        now: chrono::DateTime<Utc>,
    ) -> ExitHealthDecision {
        let cfg = self
            .persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .exit
            .clone();
        let threshold = cfg.exit_rtt_threshold_ms;
        let failover_active = Self::health_failover_active(&cfg);
        let preferred = cfg.exit_node_id.clone();

        let mut guard = self.exit_health.write().unwrap_or_else(|e| e.into_inner());
        // Drop stale degradation when the pinned node changed underneath us.
        if guard
            .degraded
            .as_ref()
            .is_some_and(|deg| preferred.as_deref() != Some(deg.node_id.as_str()))
        {
            guard.degraded = None;
        }

        let slow = outcome.ok && outcome.rtt_ms.is_some_and(|rtt| rtt > threshold);
        let bad = !outcome.ok || slow;
        // Health of this node BEFORE this probe, so a non-preferred node that flips
        // (healthy <-> bad) can ask for a re-rank of the fallback candidates.
        let prev_bad = guard.nodes.get(node_id).is_some_and(|state| {
            !state.ok || state.rtt_ms.is_some_and(|rtt| rtt > threshold)
        });
        let flipped = bad != prev_bad;
        let (consecutive_bad, consecutive_good, unhealthy_secs, node_name, last_error, last_rtt) = {
            let entry = guard
                .nodes
                .entry(node_id.to_owned())
                .or_insert_with(|| ExitNodeProbeState {
                    name: name.to_owned(),
                    ok: true,
                    rtt_ms: None,
                    path: None,
                    error: None,
                    last_probe_at: now,
                    consecutive_bad: 0,
                    consecutive_good: 0,
                    unhealthy_since: None,
                });
            if !name.trim().is_empty() {
                entry.name = name.to_owned();
            }
            entry.ok = outcome.ok;
            entry.rtt_ms = outcome.rtt_ms;
            entry.path = outcome.path.clone();
            entry.error = outcome.error.clone();
            entry.last_probe_at = now;
            if bad {
                entry.consecutive_bad = entry.consecutive_bad.saturating_add(1);
                entry.consecutive_good = 0;
                if entry.unhealthy_since.is_none() {
                    entry.unhealthy_since = Some(now);
                }
            } else {
                entry.consecutive_good = entry.consecutive_good.saturating_add(1);
                entry.consecutive_bad = 0;
                entry.unhealthy_since = None;
            }
            (
                entry.consecutive_bad,
                entry.consecutive_good,
                entry
                    .unhealthy_since
                    .map(|since| (now - since).num_seconds().max(0)),
                entry.name.clone(),
                entry.error.clone(),
                entry.rtt_ms,
            )
        };

        let is_preferred = preferred.as_deref() == Some(node_id);
        if bad {
            tracing::warn!(
                node_id,
                node = %node_name,
                preferred = is_preferred,
                rtt_ms = last_rtt,
                threshold_ms = threshold,
                consecutive_bad,
                unhealthy_secs,
                error = last_error.as_deref().unwrap_or(""),
                "exit node health probe degraded"
            );
        } else if is_preferred {
            tracing::info!(
                node_id,
                node = %node_name,
                rtt_ms = last_rtt,
                threshold_ms = threshold,
                consecutive_good,
                "preferred exit node health probe ok"
            );
        } else {
            tracing::debug!(
                node_id,
                node = %node_name,
                rtt_ms = last_rtt,
                "exit node health probe ok"
            );
        }

        let mut decision = ExitHealthDecision::default();
        if !is_preferred {
            // A NON-preferred node (typically the fallback currently carrying exit traffic) flipped
            // health: ask for a reconcile so the ranking re-runs and an unhealthy fallback is
            // replaced by another online exit instead of silently serving dead traffic.
            drop(guard);
            if flipped && cfg.auto_select_exit && self.has_other_online_exit_candidate(node_id) {
                tracing::info!(
                    node_id,
                    node = %node_name,
                    bad,
                    "non-preferred exit candidate health flipped; re-ranking fallback exit nodes"
                );
                decision.reconcile_needed = true;
            }
            return decision;
        }
        if !failover_active {
            return decision;
        }
        match guard.degraded.clone() {
            None => {
                if consecutive_bad >= EXIT_MIN_BAD_PROBES
                    && unhealthy_secs.is_some_and(|secs| secs >= EXIT_SUSTAIN_SECS)
                {
                    let reason = if last_error.is_some() {
                        format!(
                            "首选出口节点「{node_name}」连续 {consecutive_bad} 次健康探测失败（最近一次：{}）",
                            last_error.clone().unwrap_or_default()
                        )
                    } else {
                        format!(
                            "首选出口节点「{node_name}」RTT 持续 {}s 超过阈值 {threshold}ms（最近 {}ms）",
                            unhealthy_secs.unwrap_or_default(),
                            last_rtt.unwrap_or_default()
                        )
                    };
                    tracing::warn!(
                        node_id,
                        node = %node_name,
                        reason = %reason,
                        cooldown_secs = EXIT_COOLDOWN_SECS,
                        "preferred exit node marked unhealthy; failing over to another online exit node"
                    );
                    guard.degraded = Some(ExitDegradedState {
                        node_id: node_id.to_owned(),
                        node_name,
                        reason,
                        at: now,
                        cooldown_until: now + chrono::Duration::seconds(EXIT_COOLDOWN_SECS),
                    });
                    decision.degraded_now = true;
                    decision.reconcile_needed = true;
                }
            }
            Some(deg) => {
                if consecutive_good >= EXIT_RECOVER_GOOD_PROBES && now >= deg.cooldown_until {
                    tracing::info!(
                        node_id,
                        node = %deg.node_name,
                        degraded_secs = (now - deg.at).num_seconds().max(0),
                        "preferred exit node recovered; restoring pinned exit node"
                    );
                    guard.degraded = None;
                    decision.recovered_now = true;
                    decision.reconcile_needed = true;
                }
            }
        }
        decision
    }

    fn exit_health_view(&self, cfg: &ExitNetworkConfig) -> ExitHealthView {
        let now = Utc::now();
        let guard = self.exit_health.read().unwrap_or_else(|e| e.into_inner());
        let mut nodes: Vec<ExitNodeHealthView> = guard
            .nodes
            .iter()
            .map(|(node_id, state)| ExitNodeHealthView {
                node_id: node_id.clone(),
                name: state.name.clone(),
                ok: state.ok,
                rtt_ms: state.rtt_ms,
                path: state.path.clone(),
                error: state.error.clone(),
                last_probe_at: state.last_probe_at.to_rfc3339(),
                consecutive_bad: state.consecutive_bad,
                unhealthy_secs: state
                    .unhealthy_since
                    .map(|since| (now - since).num_seconds().max(0)),
            })
            .collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.node_id.cmp(&b.node_id)));
        ExitHealthView {
            failover_enabled: Self::health_failover_active(cfg),
            rtt_threshold_ms: cfg.exit_rtt_threshold_ms,
            probe_interval_secs: EXIT_PROBE_INTERVAL_SECS,
            min_bad_probes: EXIT_MIN_BAD_PROBES,
            sustain_secs: EXIT_SUSTAIN_SECS,
            recover_good_probes: EXIT_RECOVER_GOOD_PROBES,
            cooldown_secs: EXIT_COOLDOWN_SECS,
            degraded: guard.degraded.is_some(),
            degraded_node_id: guard.degraded.as_ref().map(|d| d.node_id.clone()),
            degraded_reason: guard.degraded.as_ref().map(|d| d.reason.clone()),
            degraded_at: guard.degraded.as_ref().map(|d| d.at.to_rfc3339()),
            cooldown_until: guard.degraded.as_ref().map(|d| d.cooldown_until.to_rfc3339()),
            nodes,
        }
    }

    /// Returns the `/astmora/fwd/1` handler backed by this manager's live server policy & counters.
    pub fn forward_handler(&self) -> ForwardStreamHandler {
        mesh_forward_handler(
            Arc::clone(&self.server_policy),
            Arc::clone(&self.inbound_counters),
        )
    }

    pub fn exit_router(&self) -> Arc<RwLock<ExitProxyRouter>> {
        Arc::clone(&self.exit_router)
    }

    pub fn host_capabilities(&self) -> &HostNetworkCapabilities {
        self.system_proxy.capabilities()
    }

    pub fn system_proxy_enabled(&self) -> bool {
        self.persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .exit
            .system_proxy_enabled
    }

    pub fn set_system_proxy_enabled_persisted(&self, enabled: bool) {
        let mut guard = self.persisted.write().unwrap_or_else(|e| e.into_inner());
        if guard.exit.system_proxy_enabled != enabled {
            guard.exit.system_proxy_enabled = enabled;
            self.save_persisted(&guard);
        }
    }

    pub fn mark_system_proxy_force_clear(&self) {
        self.system_proxy.mark_force_clear();
    }

    pub fn tun_exit_enabled(&self) -> bool {
        self.persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .exit
            .tun_exit_enabled
    }

    pub fn set_tun_exit_enabled_persisted(&self, enabled: bool) {
        let mut guard = self.persisted.write().unwrap_or_else(|e| e.into_inner());
        if guard.exit.tun_exit_enabled != enabled {
            guard.exit.tun_exit_enabled = enabled;
            self.save_persisted(&guard);
        }
    }

    pub fn tun_exit_counters(&self) -> Arc<TrafficCounters> {
        Arc::clone(&self.tun_exit_counters)
    }

    pub fn local_physical_cidrs(&self) -> Vec<Ipv4Cidr> {
        detect_local_physical_subnets()
    }

    pub fn dns_resolver(&self) -> Arc<MeshDnsResolver> {
        Arc::clone(&self.dns_resolver)
    }

    pub fn set_dns_node(&self, node: Option<Arc<MeshNode>>) {
        self.dns_resolver.set_node(node);
    }

    pub fn set_hubnet_config(&self, cfg: astmora_mesh::HubNetConfig) {
        self.dns_resolver.set_hubnet_config(cfg.clone());
        {
            let mut r = self.exit_router.write().unwrap_or_else(|e| e.into_inner());
            r.hubnet_domain_suffix = cfg.enabled.then(|| cfg.domain_suffix.clone());
        }
        *self.hubnet.write().unwrap_or_else(|e| e.into_inner()) = cfg;
    }

    pub fn hubnet_config(&self) -> astmora_mesh::HubNetConfig {
        self.hubnet
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn hubnet_allow_inbound(&self) -> bool {
        self.persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .exit
            .hubnet_allow_inbound
    }

    /// Updates the local loopback port of the token-protected `ServerWebAccess` Web UI listener
    /// for incoming `ForwardPurpose::Ingress` streams (`None` fails closed).
    pub fn set_web_ui_ingress_port(&self, port: Option<u16>) {
        let mut pol = self.server_policy.write().unwrap_or_else(|e| e.into_inner());
        pol.web_ui_ingress_port = port;
    }

    /// Updates the runtime-only local packet-capture proxy port for inbound `ForwardPurpose::Exit`
    /// streams (e.g. mobile/remote Mesh peer capture in `net-studio`). Never persisted across restarts.
    pub fn set_capture_proxy_port(&self, port: Option<u16>) {
        let mut pol = self.server_policy.write().unwrap_or_else(|e| e.into_inner());
        pol.capture_proxy_port = port.filter(|&p| p > 0);
    }

    pub fn capture_proxy_port(&self) -> Option<u16> {
        let pol = self.server_policy.read().unwrap_or_else(|e| e.into_inner());
        pol.capture_proxy_port.filter(|&p| p > 0)
    }

    pub fn clear_dns_cache(&self) {
        self.dns_resolver.clear_cache();
    }

    pub fn dns_enabled(&self) -> bool {
        self.persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .exit
            .dns_enabled
    }

    /// Reconciles ONLY the built-in DNS UDP/TCP listener against persisted config so local DNS
    /// (`127.0.0.1:53` / `1053`) comes up immediately on server boot before Mesh finishes dialing.
    pub async fn ensure_dns_server(&self) {
        let _serialize = self.reconcile_lock.lock().await;
        let cfg = self
            .persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .exit
            .clone();
        self.reconcile_dns_server_for(&cfg).await;
    }

    async fn reconcile_dns_server_for(&self, cfg: &ExitNetworkConfig) {
        let want_dns = cfg.dns_enabled;
        let mut dns_err: Option<String> = None;
        let live_dns_port = {
            let mut dns_guard = self.dns_server.lock().await;
            let need_restart = match dns_guard.as_ref() {
                Some(active) => {
                    !want_dns
                        || !active.server.is_alive()
                        || active.bind_host != cfg.dns_bind
                        || active.port != cfg.dns_port
                }
                None => false,
            };
            if need_restart {
                if let Some(old) = dns_guard.take() {
                    old.server.shutdown().await;
                }
            }
            if want_dns && dns_guard.is_none() {
                let bind_addr = format!("{}:{}", cfg.dns_bind, cfg.dns_port);
                match MeshDnsServer::start(&bind_addr, Arc::clone(&self.dns_resolver)).await {
                    Ok(server) => {
                        *dns_guard = Some(ActiveDnsServer {
                            bind_host: cfg.dns_bind.clone(),
                            port: cfg.dns_port,
                            server,
                        });
                    }
                    Err(err) => {
                        tracing::warn!(%err, bind_addr = %bind_addr, "failed to start built-in unified DNS server");
                        dns_err = Some(err);
                    }
                }
            }
            dns_guard
                .as_ref()
                .filter(|active| active.server.is_alive())
                .map(|active| active.server.local_addr().port())
        };
        self.active_dns_port
            .store(live_dns_port.unwrap_or(0), Ordering::Relaxed);
        *self
            .dns_last_error
            .write()
            .unwrap_or_else(|e| e.into_inner()) = dns_err;
    }

    pub fn exit_bypass_lan_and_cidrs(&self) -> (bool, Vec<Ipv4Cidr>) {
        let cfg = self
            .persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .exit
            .clone();
        let (policy, _) = ExitBypassPolicy::from_lines_lenient(
            cfg.bypass_lan,
            cfg.bypass_china_ips,
            &cfg.exclude_routes,
        );
        (cfg.bypass_lan, policy.exclude_cidrs)
    }

    /// Active (accepted, non-conflicting) remote advertised LAN subnets currently routed via Mesh
    /// peers. Used by Linux transparent exit to install `/32`-style remote subnet rules BEFORE the
    /// LAN bypass rules so remote SD-WAN subnets are never swallowed by local LAN bypass.
    pub fn active_remote_subnets(&self) -> Vec<Ipv4Cidr> {
        self.active_subnets
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|view| view.active)
            .filter_map(|view| view.cidr.parse::<Ipv4Cidr>().ok())
            .collect()
    }

    /// Populates `DeviceCapabilitiesDto.extra` with live exit-node and subnet-router flags.
    pub fn apply_capabilities(&self, caps: &mut DeviceCapabilitiesDto) {
        let cfg = self
            .persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .exit
            .clone();
        caps.extra
            .insert("advertise_exit".to_owned(), Value::Bool(cfg.advertise_exit));
        caps.extra
            .insert("allow_jump_lan".to_owned(), Value::Bool(cfg.allow_jump_lan));
        caps.extra.insert(
            "hubnet_allow_inbound".to_owned(),
            Value::Bool(cfg.hubnet_allow_inbound),
        );
        let clean_routes: Vec<Value> = parse_advertise_subnets(&cfg.advertise_routes)
            .unwrap_or_default()
            .into_iter()
            .map(|c| Value::String(c.to_string()))
            .collect();
        if clean_routes.is_empty() {
            caps.extra.remove("advertise_routes");
        } else {
            caps.extra
                .insert("advertise_routes".to_owned(), Value::Array(clean_routes));
        }
    }

    /// Updates Exit Node / Subnet Router / Bypass config, returns whether Mesh capabilities changed.
    pub fn update_exit_config(&self, patch: ExitNetworkPatch, self_node_id: &str) -> Result<bool, String> {
        if patch.system_proxy_enabled == Some(true) && patch.exit_proxy_enabled == Some(false) {
            return Err("开启桌面系统代理需要先启用本地混合代理".to_owned());
        }
        let mut guard = self.persisted.write().unwrap_or_else(|e| e.into_inner());
        let mut next = guard.exit.clone();
        let mut caps_changed = false;

        if let Some(v) = patch.advertise_exit {
            if next.advertise_exit != v {
                next.advertise_exit = v;
                caps_changed = true;
            }
        }
        if let Some(routes) = patch.advertise_routes {
            let parsed = parse_advertise_subnets(&routes)?;
            let canonical: Vec<String> = parsed.into_iter().map(|c| c.to_string()).collect();
            if next.advertise_routes != canonical {
                next.advertise_routes = canonical;
                caps_changed = true;
            }
        }
        if let Some(v) = patch.accept_routes {
            next.accept_routes = v;
        }
        if let Some(v) = patch.allow_jump_lan {
            if next.allow_jump_lan != v {
                next.allow_jump_lan = v;
                caps_changed = true;
            }
        }
        if let Some(v) = patch.hubnet_allow_inbound {
            if next.hubnet_allow_inbound != v {
                next.hubnet_allow_inbound = v;
                caps_changed = true;
            }
        }
        let effective_tun_exit = patch.tun_exit_enabled.unwrap_or(next.tun_exit_enabled);
        if let Some(v) = patch.exit_proxy_enabled {
            next.exit_proxy_enabled = v;
            if !v {
                next.system_proxy_enabled = false;
            }
        }
        if let Some(v) = patch.system_proxy_enabled {
            if v && effective_tun_exit {
                next.system_proxy_enabled = false;
            } else {
                next.system_proxy_enabled = v;
                if v {
                    next.exit_proxy_enabled = true;
                }
            }
        }
        if let Some(v) = patch.tun_exit_enabled {
            next.tun_exit_enabled = v;
            if v {
                next.system_proxy_enabled = false;
            }
        }
        if let Some(bind) = patch.exit_proxy_bind {
            next.exit_proxy_bind = normalize_bind_host(&bind)?;
        }
        if let Some(port) = patch.exit_proxy_port {
            if port == 0 {
                return Err("本地混合代理端口必须为 1~65535".to_owned());
            }
            if port == local_daemon_port() {
                return Err(format!(
                    "本地混合代理端口 {port} 与本机管理服务端口冲突，请更换其他端口"
                ));
            }
            if guard
                .jump_rules
                .iter()
                .any(|r| r.enabled && r.local_port == port)
            {
                return Err(format!("本地端口 {port} 已被一条已启用的跳板规则占用"));
            }
            next.exit_proxy_port = port;
        }
        if let Some(v) = patch.dns_enabled {
            next.dns_enabled = v;
        }
        if let Some(bind) = patch.dns_bind {
            next.dns_bind = normalize_bind_host(&bind)?;
        }
        if let Some(port) = patch.dns_port {
            if port == 0 {
                return Err("内置 DNS 端口必须为 1~65535".to_owned());
            }
            if port == local_daemon_port() {
                return Err(format!(
                    "内置 DNS 端口 {port} 与本机管理服务端口冲突，请更换其他端口"
                ));
            }
            if guard
                .jump_rules
                .iter()
                .any(|r| r.enabled && r.local_port == port)
            {
                return Err(format!("内置 DNS 端口 {port} 已被一条已启用的跳板规则占用"));
            }
            next.dns_port = port;
        }
        if next.dns_enabled && next.exit_proxy_enabled && next.dns_port == next.exit_proxy_port {
            return Err(format!(
                "内置 DNS 端口 {} 不能与本地混合代理端口相同",
                next.dns_port
            ));
        }
        if let Some(exit_opt) = patch.exit_node_id {
            if let Some(ref id) = exit_opt {
                let clean = id.trim();
                if clean.is_empty() {
                    next.exit_node_id = None;
                } else {
                    if clean.eq_ignore_ascii_case(self_node_id) {
                        return Err("不能将本机设为自身的出口节点".to_owned());
                    }
                    // Hub node ids are lowercase hex; canonicalize so reconcile / the pin guard
                    // compare against the same form instead of silently falling back to another
                    // exit node.
                    let canonical = clean.to_ascii_lowercase();
                    canonical
                        .parse::<EndpointId>()
                        .map_err(|_| format!("无效的出口节点 ID：{clean}"))?;
                    next.exit_node_id = Some(canonical);
                }
            } else {
                next.exit_node_id = None;
            }
        }
        if let Some(v) = patch.auto_select_exit {
            next.auto_select_exit = v;
        }
        if let Some(v) = patch.exit_health_failover {
            next.exit_health_failover = v;
        }
        if let Some(v) = patch.exit_rtt_threshold_ms {
            if !(EXIT_RTT_THRESHOLD_MIN_MS..=EXIT_RTT_THRESHOLD_MAX_MS).contains(&v) {
                return Err(format!(
                    "出口健康探测 RTT 阈值需在 {EXIT_RTT_THRESHOLD_MIN_MS}~{EXIT_RTT_THRESHOLD_MAX_MS} ms 之间：{v}"
                ));
            }
            next.exit_rtt_threshold_ms = v;
        }
        if let Some(v) = patch.bypass_lan {
            next.bypass_lan = v;
        }
        if let Some(v) = patch.bypass_china_ips {
            next.bypass_china_ips = v;
        }
        if let Some(lines) = patch.exclude_routes {
            // Validate before saving.
            let _ = ExitBypassPolicy::from_lines(next.bypass_lan, next.bypass_china_ips, &lines)?;
            next.exclude_routes = lines;
        } else {
            let _ = ExitBypassPolicy::from_lines(
                next.bypass_lan,
                next.bypass_china_ips,
                &next.exclude_routes,
            )?;
        }

        // Transparent TUN exit and the Desktop OS system proxy are mutually exclusive: force the
        // system proxy off whenever the RESULTING config has TUN exit on, not only when this patch
        // is the one that toggles it (the other flag may be flipped by a different patch).
        if next.tun_exit_enabled {
            next.system_proxy_enabled = false;
        }

        let adv_cidrs = parse_advertise_subnets(&next.advertise_routes).unwrap_or_default();
        {
            let mut pol = self.server_policy.write().unwrap_or_else(|e| e.into_inner());
            pol.advertise_exit = next.advertise_exit;
            pol.allow_jump_lan = next.allow_jump_lan;
            pol.advertise_routes = adv_cidrs;
        }

        let pin_changed = guard.exit.exit_node_id != next.exit_node_id;
        let dns_rules_changed = pin_changed
            || guard.exit.bypass_lan != next.bypass_lan
            || guard.exit.bypass_china_ips != next.bypass_china_ips
            || guard.exit.exclude_routes != next.exclude_routes;
        guard.exit = next;
        self.save_persisted(&guard);
        drop(guard);
        if pin_changed {
            self.reset_exit_health("pinned exit node changed");
        }
        if dns_rules_changed {
            self.dns_resolver.clear_cache();
        }
        Ok(caps_changed)
    }

    pub fn create_jump_rule(
        &self,
        req: CreateJumpRuleRequest,
        self_node_id: &str,
        nodes: &[NodeSummary],
    ) -> Result<MeshJumpRule, String> {
        let jump_id = req.jump_node_id.trim().to_ascii_lowercase();
        if jump_id.is_empty() {
            return Err("请选择跳板节点".to_owned());
        }
        if jump_id.eq_ignore_ascii_case(self_node_id) {
            return Err("不能将本机设为跳板目标节点".to_owned());
        }
        jump_id
            .parse::<EndpointId>()
            .map_err(|_| format!("无效的跳板节点 ID：{jump_id}"))?;

        let local_bind = normalize_bind_host(req.local_bind.as_deref().unwrap_or("127.0.0.1"))?;
        let local_port = req.local_port.unwrap_or(0);

        let (remote_host, remote_port) = match req.kind {
            JumpRuleKind::TcpForward => {
                let h = req
                    .remote_host
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "TCP 端口转发必须填写远端目标地址（如 192.168.2.50 或 127.0.0.1）".to_owned())?
                    .to_owned();
                let p = req
                    .remote_port
                    .filter(|&p| p > 0)
                    .ok_or_else(|| "TCP 端口转发必须填写有效的远端端口（1~65535）".to_owned())?;
                (Some(h), Some(p))
            }
            JumpRuleKind::Proxy => (None, None),
        };

        let resolved_node_name = req
            .jump_node_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                nodes
                    .iter()
                    .find(|n| n.node_id.eq_ignore_ascii_case(&jump_id))
                    .map(|n| n.name.clone())
            })
            .unwrap_or_else(|| jump_id.chars().take(12).collect());

        let clean_name = req.name.trim();
        let name = if clean_name.is_empty() {
            match req.kind {
                JumpRuleKind::TcpForward => format!(
                    "{} → {}:{}",
                    resolved_node_name,
                    remote_host.as_deref().unwrap_or(""),
                    remote_port.unwrap_or(0)
                ),
                JumpRuleKind::Proxy => format!("{} 内网跳板代理", resolved_node_name),
            }
        } else {
            clean_name.chars().take(64).collect()
        };

        let mut guard = self.persisted.write().unwrap_or_else(|e| e.into_inner());
        if guard.jump_rules.len() >= MAX_JUMP_RULES {
            return Err(format!("最多允许保存 {MAX_JUMP_RULES} 条跳板规则"));
        }
        if local_port > 0 {
            if local_port == local_daemon_port() {
                return Err(format!(
                    "本地端口 {local_port} 与本机管理服务端口冲突，请更换其他端口"
                ));
            }
            let active_exit_port = self.active_exit_proxy_port.load(Ordering::Relaxed);
            if local_port == guard.exit.exit_proxy_port
                || (active_exit_port > 0 && local_port == active_exit_port)
            {
                return Err(format!(
                    "本地端口 {local_port} 已被本地混合代理（出口/子网代理）占用"
                ));
            }
            let active_dns_port = self.active_dns_port.load(Ordering::Relaxed);
            if (guard.exit.dns_enabled && local_port == guard.exit.dns_port)
                || (active_dns_port > 0 && local_port == active_dns_port)
            {
                return Err(format!("本地端口 {local_port} 已被内置 DNS 服务占用"));
            }
            if guard
                .jump_rules
                .iter()
                .any(|r| r.enabled && r.local_port == local_port)
            {
                return Err(format!("本地端口 {local_port} 已被另一条已启用的跳板规则占用"));
            }
        }

        let rule = MeshJumpRule {
            id: format!("jmp_{}", Uuid::new_v4().simple()),
            name,
            kind: req.kind,
            jump_node_id: jump_id,
            jump_node_name: resolved_node_name,
            local_bind,
            local_port,
            remote_host,
            remote_port,
            enabled: req.enabled.unwrap_or(true),
            created_at: Utc::now().to_rfc3339(),
        };
        guard.jump_rules.push(rule.clone());
        self.save_persisted(&guard);
        Ok(rule)
    }

    pub fn update_jump_rule(
        &self,
        id: &str,
        req: UpdateJumpRuleRequest,
        self_node_id: &str,
        nodes: &[NodeSummary],
    ) -> Result<MeshJumpRule, String> {
        let mut guard = self.persisted.write().unwrap_or_else(|e| e.into_inner());
        let idx = guard
            .jump_rules
            .iter()
            .position(|r| r.id == id)
            .ok_or_else(|| "未找到指定的跳板规则".to_owned())?;
        let mut updated = guard.jump_rules[idx].clone();

        if let Some(name) = req.name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                updated.name = trimmed.chars().take(64).collect();
            }
        }
        if let Some(jump_id) = req.jump_node_id {
            let clean = jump_id.trim().to_ascii_lowercase();
            if clean.eq_ignore_ascii_case(self_node_id) {
                return Err("不能将本机设为跳板目标节点".to_owned());
            }
            clean
                .parse::<EndpointId>()
                .map_err(|_| format!("无效的跳板节点 ID：{clean}"))?;
            if let Some(found) = nodes.iter().find(|n| n.node_id.eq_ignore_ascii_case(&clean)) {
                updated.jump_node_name = found.name.clone();
            }
            updated.jump_node_id = clean;
        }
        if let Some(name) = req.jump_node_name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                updated.jump_node_name = trimmed.to_owned();
            }
        }
        if let Some(bind) = req.local_bind {
            updated.local_bind = normalize_bind_host(&bind)?;
        }
        if let Some(port) = req.local_port {
            updated.local_port = port;
        }
        if updated.kind == JumpRuleKind::TcpForward {
            if let Some(host) = req.remote_host {
                let h = host.trim();
                if h.is_empty() {
                    return Err("远端目标地址不能为空".to_owned());
                }
                updated.remote_host = Some(h.to_owned());
            }
            if let Some(port) = req.remote_port {
                if port == 0 {
                    return Err("远端目标端口不能为 0".to_owned());
                }
                updated.remote_port = Some(port);
            }
        }
        if let Some(enabled) = req.enabled {
            updated.enabled = enabled;
        }
        if updated.enabled && updated.local_port > 0 {
            if updated.local_port == local_daemon_port() {
                return Err(format!(
                    "本地端口 {} 与本机管理服务端口冲突，请更换其他端口",
                    updated.local_port
                ));
            }
            let active_exit_port = self.active_exit_proxy_port.load(Ordering::Relaxed);
            if updated.local_port == guard.exit.exit_proxy_port
                || (active_exit_port > 0 && updated.local_port == active_exit_port)
            {
                return Err(format!(
                    "本地端口 {} 已被本地混合代理（出口/子网代理）占用",
                    updated.local_port
                ));
            }
            let active_dns_port = self.active_dns_port.load(Ordering::Relaxed);
            if (guard.exit.dns_enabled && updated.local_port == guard.exit.dns_port)
                || (active_dns_port > 0 && updated.local_port == active_dns_port)
            {
                return Err(format!(
                    "本地端口 {} 已被内置 DNS 服务占用",
                    updated.local_port
                ));
            }
            if guard
                .jump_rules
                .iter()
                .any(|r| r.id != id && r.enabled && r.local_port == updated.local_port)
            {
                return Err(format!(
                    "本地端口 {} 已被另一条已启用的跳板规则占用",
                    updated.local_port
                ));
            }
        }

        guard.jump_rules[idx] = updated.clone();
        self.save_persisted(&guard);
        Ok(updated)
    }

    pub fn delete_jump_rule(&self, id: &str) -> bool {
        let mut guard = self.persisted.write().unwrap_or_else(|e| e.into_inner());
        let before = guard.jump_rules.len();
        guard.jump_rules.retain(|r| r.id != id);
        let removed = guard.jump_rules.len() != before;
        if removed {
            self.save_persisted(&guard);
        }
        removed
    }

    /// Reconciles live routing table, Exit/Subnet mixed proxy listener, and all Jump Rule listeners.
    /// Returns `(exit_changed, effective_exit_ep)` so callers can flush L3 Split-DNS caches and
    /// pre-warm pooled `/astmora/fwd/1` QUIC connections whenever the effective Exit Node changes.
    pub async fn reconcile(
        &self,
        mesh_ready: bool,
        dial: Option<ForwardDialFn>,
        self_node_id: &str,
        nodes: &[NodeSummary],
    ) -> (bool, Option<EndpointId>) {
        let wrapped = dial.map(|d| -> ForwardDialWithRetireFn {
            Arc::new(move |peer: EndpointId| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let (send, recv) = (d)(peer).await?;
                    let noop: ForwardRetireFn = Box::new(|| {});
                    Ok((send, recv, noop))
                })
            })
        });
        self.reconcile_with_retire(mesh_ready, wrapped, self_node_id, nodes)
            .await
    }

    /// Same as [`Self::reconcile`], accepting a [`ForwardDialWithRetireFn`] so the Exit Proxy and
    /// Jump Rule proxies can immediately retire a silently stalled pooled `/astmora/fwd/1` QUIC
    /// connection on handshake timeout without waiting for periodic health probes.
    pub async fn reconcile_with_retire(
        &self,
        mesh_ready: bool,
        dial: Option<ForwardDialWithRetireFn>,
        self_node_id: &str,
        nodes: &[NodeSummary],
    ) -> (bool, Option<EndpointId>) {
        // Serialize reconciles and read the persisted config INSIDE the lock: two concurrent
        // reconciles used to snapshot the config first and then interleave router / effective-exit
        // / proxy-listener writes, which could leave the proxy stopped while the config said
        // enabled (or publish an older `exit_peer`).
        let _serialize = self.reconcile_lock.lock().await;
        let persisted = self
            .persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let cfg = &persisted.exit;
        let local_subnets = detect_local_physical_subnets();

        // 1. Build peer lookup, trusted exit candidates, and remote advertised subnet routes.
        let mut peer_names: HashMap<String, EndpointId> = HashMap::new();
        let mut dns_peer_ips: Vec<(EndpointId, std::net::Ipv4Addr)> = Vec::new();
        let mut dns_peer_domains: Vec<(String, std::net::Ipv4Addr)> = Vec::new();
        let mut self_dns_record: Option<(String, Option<String>, Option<std::net::Ipv4Addr>)> = None;
        let mut raw_candidates: Vec<(NodeSummary, EndpointId, bool, bool, Vec<String>)> = Vec::new();
        let mut subnet_views: Vec<ActiveSubnetRouteView> = Vec::new();
        let mut active_subnet_pairs: Vec<(Ipv4Cidr, EndpointId)> = Vec::new();
        // Mirrors the `astmora-mesh` Netlink installer, which de-duplicates by `(network, prefix)`
        // and installs at most `MAX_ACTIVE_REMOTE_SUBNETS` rules.
        let mut seen_remote_subnets: Vec<(std::net::Ipv4Addr, u8)> = Vec::new();
        let mut subnets_truncated = false;

        for node in nodes {
            if node.node_id.eq_ignore_ascii_case(self_node_id) {
                let ip = node
                    .mesh_ip
                    .as_deref()
                    .and_then(|s| s.parse::<std::net::Ipv4Addr>().ok());
                self_dns_record = Some((node.name.clone(), node.mesh_domain.clone(), ip));
                continue;
            }
            if !matches!(
                node.relation,
                PeerRelation::SelfAccount | PeerRelation::MeshGroup
            ) {
                continue;
            }
            let Ok(ep) = node.node_id.parse::<EndpointId>() else {
                continue;
            };
            let name_lc = node.name.trim().to_ascii_lowercase();
            if !name_lc.is_empty() {
                peer_names.insert(name_lc, ep);
            }
            if let Some(ip) = node
                .mesh_ip
                .as_deref()
                .and_then(|s| s.parse::<std::net::Ipv4Addr>().ok())
            {
                dns_peer_ips.push((ep, ip));
                if let Some(dom) = node
                    .mesh_domain
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let dom_lc = dom.to_ascii_lowercase();
                    peer_names.insert(dom_lc.clone(), ep);
                    dns_peer_domains.push((dom_lc, ip));
                }
            }
            let adv_exit = node_advertise_exit(node);
            let allow_jump = node_allow_jump_lan(node);
            let adv_routes = node_advertise_routes(node);

            if node.online {
                for cidr_str in &adv_routes {
                    if let Ok(cidr) = cidr_str.parse::<Ipv4Cidr>() {
                        let conflict = local_subnets.iter().any(|l| l.overlaps(cidr));
                        let mut active = cfg.accept_routes && !conflict;
                        if active {
                            let pair = (cidr.network, cidr.prefix_len);
                            if !seen_remote_subnets.contains(&pair) {
                                seen_remote_subnets.push(pair);
                            }
                            if seen_remote_subnets.len() > MAX_ACTIVE_REMOTE_SUBNETS {
                                // Linux Netlink only installs the first 16 unique subnets; report
                                // the rest as inactive instead of claiming a route that is missing.
                                active = false;
                                subnets_truncated = true;
                            } else {
                                active_subnet_pairs.push((cidr, ep));
                            }
                        }
                        subnet_views.push(ActiveSubnetRouteView {
                            cidr: cidr.to_string(),
                            node_id: node.node_id.clone(),
                            node_name: node.name.clone(),
                            active,
                            skipped_local_conflict: conflict,
                        });
                    }
                }
            }
            raw_candidates.push((node.clone(), ep, adv_exit, allow_jump, adv_routes));
        }

        // 2. Select effective Exit Node (pinned preferred -> health / offline failover -> auto).
        let failover_active = Self::health_failover_active(cfg);
        let prev_effective_for_prune = self
            .effective_exit
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(id, _)| id.clone());
        let (degraded, health_snapshot) = {
            let now = Utc::now();
            let stale_cutoff = now - chrono::Duration::seconds(EXIT_COOLDOWN_SECS);
            let mut guard = self.exit_health.write().unwrap_or_else(|e| e.into_inner());
            if !failover_active && guard.degraded.is_some() {
                tracing::info!("exit health failover disabled; clearing pinned exit node degradation");
                guard.degraded = None;
            }
            // Expire stale probe entries for non-pinned, non-effective fallback nodes so a
            // fallback that had a transient failure hours ago is not permanently penalized or
            // surfaced with stale errors once traffic moved elsewhere.
            guard.nodes.retain(|id, state| {
                let is_pinned = cfg
                    .exit_node_id
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(id));
                let is_effective = prev_effective_for_prune
                    .as_deref()
                    .is_some_and(|e| e.eq_ignore_ascii_case(id));
                is_pinned || is_effective || state.last_probe_at >= stale_cutoff
            });
            let snapshot: HashMap<String, (bool, Option<u64>)> = guard
                .nodes
                .iter()
                .map(|(id, state)| (id.clone(), (state.ok, state.rtt_ms)))
                .collect();
            (guard.degraded.clone(), snapshot)
        };
        let degraded_preferred = degraded
            .as_ref()
            .filter(|_| failover_active)
            .map(|deg| deg.node_id.clone());

        let mut chosen_exit: Option<(String, String, EndpointId)> = None;
        let mut exit_err: Option<String> = None;
        let mut selection_reason = "no_exit_node".to_owned();
        let mut preferred_blocked: Option<String> = None;

        if let Some(ref preferred) = cfg.exit_node_id {
            match raw_candidates
                .iter()
                .find(|(n, _, _, _, _)| n.node_id.eq_ignore_ascii_case(preferred))
            {
                Some((n, ep, adv_exit, _, _)) => {
                    if !n.online {
                        preferred_blocked = Some(format!("所选出口节点「{}」当前离线", n.name));
                    } else if !*adv_exit {
                        preferred_blocked =
                            Some(format!("所选节点「{}」尚未开启「本机作为出口节点」", n.name));
                    } else if degraded_preferred
                        .as_deref()
                        .is_some_and(|d| d.eq_ignore_ascii_case(preferred))
                    {
                        preferred_blocked = degraded.as_ref().map(|deg| deg.reason.clone());
                    } else {
                        chosen_exit = Some((n.node_id.clone(), n.name.clone(), *ep));
                        selection_reason = "preferred".to_owned();
                    }
                }
                None => {
                    preferred_blocked = Some("所选出口节点不在当前 Mesh 节点列表中".to_owned());
                }
            }
        }
        if chosen_exit.is_none() && !cfg.auto_select_exit {
            exit_err = preferred_blocked.clone();
        }
        if chosen_exit.is_none() && cfg.auto_select_exit {
            // Prefer a fallback that recently probed healthy with the lowest RTT; unknown nodes
            // beat nodes whose last probe failed or exceeded the threshold.
            let mut ranked: Vec<(u8, u64, usize)> = raw_candidates
                .iter()
                .enumerate()
                .filter(|(_, (n, _, adv_exit, _, _))| n.online && *adv_exit)
                .filter(|(_, (n, _, _, _, _))| {
                    !degraded_preferred
                        .as_deref()
                        .is_some_and(|d| d.eq_ignore_ascii_case(&n.node_id))
                })
                .map(|(idx, (n, _, _, _, _))| {
                    let (rank, rtt) = match health_snapshot.get(&n.node_id) {
                        Some((true, Some(rtt))) if *rtt <= cfg.exit_rtt_threshold_ms => (0u8, *rtt),
                        Some(_) => (2u8, 0),
                        None => (1u8, 0),
                    };
                    (rank, rtt, idx)
                })
                .collect();
            ranked.sort_by_key(|(rank, rtt, _)| (*rank, *rtt));
            if let Some((_, _, idx)) = ranked.first() {
                let (n, ep, _, _, _) = &raw_candidates[*idx];
                chosen_exit = Some((n.node_id.clone(), n.name.clone(), *ep));
                selection_reason = if degraded_preferred.is_some() {
                    "health_failover".to_owned()
                } else {
                    "auto_select".to_owned()
                };
            } else if let Some(reason) = degraded.as_ref().map(|deg| deg.reason.clone()) {
                exit_err = Some(format!("{reason}；且暂无其他在线出口节点可切换"));
            } else {
                // Always report why no exit node is effective. Leaving this unset made the
                // status view fall back to the mixed proxy's dial error, which reads like
                // "the exit node failed to connect" instead of "no exit node is available".
                exit_err = Some(
                    "暂无其他设备开启「本机作为出口节点」（请先在目标机器的「网络管理」中开启）"
                        .to_owned(),
                );
            }
        }

        let effective_id = chosen_exit.as_ref().map(|(id, _, _)| id.clone());
        let effective_name = chosen_exit.as_ref().map(|(_, name, _)| name.clone());
        let pinned_id = cfg.exit_node_id.clone();
        let pinned_mismatch = match (&pinned_id, &effective_id) {
            (Some(pinned), Some(effective)) => !pinned.eq_ignore_ascii_case(effective),
            (Some(_), None) => true,
            _ => false,
        };
        let log_key = format!(
            "{}|{}|{}|{}",
            pinned_id.as_deref().unwrap_or("-"),
            effective_id.as_deref().unwrap_or("-"),
            selection_reason,
            pinned_mismatch
        );
        let prev_effective_id = self
            .effective_exit
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(id, _)| id.clone());
        let should_log = {
            let mut guard = self.exit_health.write().unwrap_or_else(|e| e.into_inner());
            let changed = guard.last_selection_log.as_deref() != Some(log_key.as_str());
            if changed {
                guard.last_selection_log = Some(log_key.clone());
            }
            changed
        };
        if should_log {
            if prev_effective_id != effective_id {
                tracing::info!(
                    previous = prev_effective_id.as_deref().unwrap_or("-"),
                    effective = effective_id.as_deref().unwrap_or("-"),
                    effective_name = effective_name.as_deref().unwrap_or("-"),
                    pinned = pinned_id.as_deref().unwrap_or("-"),
                    reason = %selection_reason,
                    "effective exit node changed"
                );
            } else if pinned_mismatch {
                tracing::warn!(
                    pinned = pinned_id.as_deref().unwrap_or("-"),
                    effective = effective_id.as_deref().unwrap_or("-"),
                    effective_name = effective_name.as_deref().unwrap_or("-"),
                    reason = %selection_reason,
                    "pinned exit node is not the effective exit node"
                );
            } else {
                tracing::info!(
                    effective = effective_id.as_deref().unwrap_or("-"),
                    pinned = pinned_id.as_deref().unwrap_or("-"),
                    reason = %selection_reason,
                    "exit node selection state updated"
                );
            }
            if let Some(ref err) = exit_err {
                tracing::warn!(error = %err, "exit node selection has no usable node");
            }
        }

        let candidates_view: Vec<ExitNodeCandidateView> = raw_candidates
            .into_iter()
            .map(|(n, _, adv_exit, allow_jump, adv_routes)| {
                let active = effective_id
                    .as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&n.node_id));
                ExitNodeCandidateView {
                    node_id: n.node_id,
                    name: n.name,
                    mesh_ip: n.mesh_ip,
                    mesh_domain: n.mesh_domain,
                    os: n.os,
                    arch: n.arch,
                    online: n.online,
                    advertise_exit: adv_exit,
                    allow_jump_lan: allow_jump,
                    advertise_routes: adv_routes,
                    active,
                }
            })
            .collect();
        {
            let mut guard = self.exit_health.write().unwrap_or_else(|e| e.into_inner());
            for cand in &candidates_view {
                if let Some(state) = guard.nodes.get_mut(&cand.node_id) {
                    state.name = cand.name.clone();
                }
            }
        }

        // 3. Hot-update ExitProxyRouter without dropping active connections.
        //    Parse leniently: an unsupported legacy line must drop only that line, never the
        //    whole DIRECT policy (the previous behaviour silently reset it to the default,
        //    re-routing the user's excluded traffic through the Exit Node).
        let (bypass, bypass_rule_errors) = ExitBypassPolicy::from_lines_lenient(
            cfg.bypass_lan,
            cfg.bypass_china_ips,
            &cfg.exclude_routes,
        );
        for err in &bypass_rule_errors {
            tracing::warn!("自定义直连排除规则无效，已忽略该行：{err}");
        }
        *self
            .bypass_rule_errors
            .write()
            .unwrap_or_else(|e| e.into_inner()) = bypass_rule_errors;
        let effective_ep = chosen_exit.as_ref().map(|(_, _, ep)| *ep);
        let exit_changed = prev_effective_id != effective_id;
        {
            let mut r = self.exit_router.write().unwrap_or_else(|e| e.into_inner());
            r.exit_peer = effective_ep;
            r.peer_names = peer_names;
            r.set_subnet_routes(active_subnet_pairs);
            r.bypass = bypass;
        }
        self.dns_resolver.update_peers(&dns_peer_ips);
        self.dns_resolver.update_peer_domains(&dns_peer_domains);
        if let Some((self_name, self_domain, self_ip)) = self_dns_record {
            self.dns_resolver.set_self_record(Some(self_name), self_ip);
            self.dns_resolver.set_self_domain(self_domain, self_ip);
        }
        if exit_changed {
            self.dns_resolver.clear_cache();
        }
        *self.effective_exit.write().unwrap_or_else(|e| e.into_inner()) =
            chosen_exit.map(|(id, name, _)| (id, name));
        *self.active_subnets.write().unwrap_or_else(|e| e.into_inner()) = subnet_views;
        *self
            .remote_subnets_truncated
            .write()
            .unwrap_or_else(|e| e.into_inner()) = subnets_truncated;
        *self.candidates.write().unwrap_or_else(|e| e.into_inner()) = candidates_view;

        // 4. Reconcile local mixed Exit/Subnet Proxy listener.
        let want_proxy = mesh_ready && dial.is_some() && cfg.exit_proxy_enabled;
        let live_proxy_port = {
            let mut proxy_guard = self.exit_proxy.lock().await;
            let need_restart = match proxy_guard.as_ref() {
                Some(active) => {
                    !want_proxy
                        || !active.proxy.is_alive()
                        || active.bind_host != cfg.exit_proxy_bind
                        || active.preferred_port != cfg.exit_proxy_port
                }
                None => false,
            };
            if need_restart {
                if let Some(old) = proxy_guard.take() {
                    old.proxy.shutdown().await;
                }
            }
            if want_proxy && proxy_guard.is_none() {
                if let Some(ref dial_fn) = dial {
                    match MixedSocksHttpProxy::start_with_fallback_ports_with_retire(
                        Arc::clone(dial_fn),
                        &cfg.exit_proxy_bind,
                        cfg.exit_proxy_port,
                        MixedProxyMode::SmartExit {
                            router: Arc::clone(&self.exit_router),
                        },
                    )
                    .await
                    {
                        Ok(proxy) => {
                            *proxy_guard = Some(ActiveExitProxy {
                                bind_host: cfg.exit_proxy_bind.clone(),
                                preferred_port: cfg.exit_proxy_port,
                                proxy,
                            });
                        }
                        Err(err) => {
                            exit_err = Some(err);
                        }
                    }
                }
            }
            proxy_guard
                .as_ref()
                .filter(|active| active.proxy.is_alive())
                .map(|active| active.proxy.local_addr().port())
        };
        self.active_exit_proxy_port
            .store(live_proxy_port.unwrap_or(0), Ordering::Relaxed);
        *self
            .exit_last_error
            .write()
            .unwrap_or_else(|e| e.into_inner()) = exit_err;

        // 4b. Reconcile Desktop OS System Proxy takeover.
        let sys_proxy_target = if cfg.system_proxy_enabled {
            live_proxy_port.map(SystemProxyTarget::local)
        } else {
            None
        };
        if self.system_proxy.needs_sync(sys_proxy_target.as_ref()) {
            let ctrl = Arc::clone(&self.system_proxy);
            let mirror = Arc::clone(&self.system_proxy_mirror);
            let _ = tokio::task::spawn_blocking(move || {
                ctrl.sync(sys_proxy_target);
                mirror.store_from(&ctrl);
            })
            .await;
        }

        // 4c. Reconcile built-in unified Split-DNS server (independent of `mesh_ready` so local
        //     domestic & `.astmora` DNS stay alive across brief Mesh reconnects).
        self.reconcile_dns_server_for(cfg).await;

        // 5. Reconcile persistent Jump Rules (TCP port forwards & dedicated node jump proxies).
        let mut entries = self.jump_entries.lock().await;
        let desired_ids: HashMap<String, MeshJumpRule> = persisted
            .jump_rules
            .iter()
            .filter(|r| r.enabled && mesh_ready && dial.is_some())
            .map(|r| (r.id.clone(), r.clone()))
            .collect();

        // Stop removed, disabled, or modified entries.
        let stale_keys: Vec<String> = entries
            .iter()
            .filter_map(|(id, entry)| match desired_ids.get(id) {
                Some(rule)
                    if entry.handle.is_alive() && entry.signature == jump_rule_signature(rule) =>
                {
                    None
                }
                _ => Some(id.clone()),
            })
            .collect();
        for key in stale_keys {
            if let Some(old) = entries.remove(&key) {
                old.handle.shutdown().await;
            }
        }

        // Start newly enabled/modified jump rules.
        let mut next_errors: HashMap<String, String> = HashMap::new();
        if let Some(ref dial_fn) = dial {
            for (id, rule) in &desired_ids {
                if entries.contains_key(id) {
                    continue;
                }
                let Ok(peer) = rule.jump_node_id.parse::<EndpointId>() else {
                    next_errors.insert(id.clone(), "跳板节点 ID 无效".to_owned());
                    continue;
                };
                let bind_addr = format!("{}:{}", rule.local_bind, rule.local_port);
                let start_res = match rule.kind {
                    JumpRuleKind::TcpForward => {
                        let host = rule.remote_host.clone().unwrap_or_default();
                        let port = rule.remote_port.unwrap_or(0);
                        TcpForwardProxy::start_with_retire(
                            Arc::clone(dial_fn),
                            peer,
                            &bind_addr,
                            host,
                            port,
                        )
                        .await
                        .map(ActiveJumpHandle::Tcp)
                    }
                    JumpRuleKind::Proxy => MixedSocksHttpProxy::start_with_retire(
                        Arc::clone(dial_fn),
                        &bind_addr,
                        MixedProxyMode::DirectJump { peer },
                    )
                    .await
                    .map(ActiveJumpHandle::Proxy),
                };
                match start_res {
                    Ok(handle) => {
                        entries.insert(
                            id.clone(),
                            ActiveJumpEntry {
                                signature: jump_rule_signature(rule),
                                handle,
                            },
                        );
                    }
                    Err(err) => {
                        next_errors.insert(id.clone(), err);
                    }
                }
            }
        }
        *self
            .jump_start_errors
            .write()
            .unwrap_or_else(|e| e.into_inner()) = next_errors;
        (exit_changed, effective_ep)
    }

    pub async fn shutdown_all(&self) {
        if self.system_proxy.needs_sync(None) {
            let ctrl = Arc::clone(&self.system_proxy);
            let mirror = Arc::clone(&self.system_proxy_mirror);
            let _ = tokio::task::spawn_blocking(move || {
                ctrl.sync(None);
                mirror.store_from(&ctrl);
            })
            .await;
        }
        if let Some(old) = self.exit_proxy.lock().await.take() {
            old.proxy.shutdown().await;
        }
        self.active_exit_proxy_port.store(0, Ordering::Relaxed);
        if let Some(old) = self.dns_server.lock().await.take() {
            old.server.shutdown().await;
        }
        self.active_dns_port.store(0, Ordering::Relaxed);
        self.dns_resolver.set_node(None);
        self.dns_resolver.update_peers(&[]);
        self.dns_resolver.set_self_record(None, None);
        self.dns_resolver.clear_cache();
        *self
            .dns_last_error
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let mut entries = self.jump_entries.lock().await;
        for (_, old) in entries.drain() {
            old.handle.shutdown().await;
        }
        self.jump_start_errors
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.reset_exit_health("mesh network shutdown");
        *self.effective_exit.write().unwrap_or_else(|e| e.into_inner()) = None;
        // Drop every trace of the previous session: a re-login must not start the TUN / proxy
        // against the old account's exit peer, subnet routes, or stale error.
        {
            let mut r = self.exit_router.write().unwrap_or_else(|e| e.into_inner());
            r.exit_peer = None;
            r.peer_names.clear();
            r.set_subnet_routes(Vec::new());
            r.bypass = ExitBypassPolicy::default();
        }
        *self.candidates.write().unwrap_or_else(|e| e.into_inner()) = Vec::new();
        *self.active_subnets.write().unwrap_or_else(|e| e.into_inner()) = Vec::new();
        *self
            .remote_subnets_truncated
            .write()
            .unwrap_or_else(|e| e.into_inner()) = false;
        *self
            .exit_last_error
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub async fn status_view(
        &self,
        mesh_ready: bool,
        self_node_id: &str,
        nodes: &[NodeSummary],
        tun_exit_active: bool,
        tun_exit_error: Option<String>,
    ) -> MeshNetworkStatusView {
        let persisted = self
            .persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let effective = self
            .effective_exit
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (proxy_active, proxy_addr, proxy_traffic) = {
            let guard = self.exit_proxy.lock().await;
            match guard.as_ref() {
                Some(active) if active.proxy.is_alive() => (
                    true,
                    Some(active.proxy.local_addr().to_string()),
                    active.proxy.snapshot(),
                ),
                _ => (false, None, TrafficSnapshot::default()),
            }
        };
        let (dns_active, dns_addr) = {
            let guard = self.dns_server.lock().await;
            match guard.as_ref() {
                Some(active) if active.server.is_alive() => (
                    true,
                    Some(active.server.local_addr().to_string()),
                ),
                _ => (false, None),
            }
        };
        let dns_error = self
            .dns_last_error
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let dns_stats = self.dns_resolver.stats_snapshot();
        let inbound_traffic = self.inbound_counters.snapshot();
        let local_physical_subnets: Vec<String> = detect_local_physical_subnets()
            .into_iter()
            .map(|c| c.to_string())
            .collect();
        let available_exit_nodes = self
            .candidates
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let active_subnet_routes = self
            .active_subnets
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let remote_subnets_truncated = *self
            .remote_subnets_truncated
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let start_errors = self
            .jump_start_errors
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let online_map: HashMap<String, (bool, &str)> = nodes
            .iter()
            .map(|n| (n.node_id.to_ascii_lowercase(), (n.online, n.name.as_str())))
            .collect();

        let entries = self.jump_entries.lock().await;
        let jump_rules: Vec<MeshJumpRuleView> = persisted
            .jump_rules
            .into_iter()
            .map(|mut rule| {
                let (jump_node_online, live_name) = online_map
                    .get(&rule.jump_node_id.to_ascii_lowercase())
                    .copied()
                    .unwrap_or((false, ""));
                if !live_name.is_empty() {
                    rule.jump_node_name = live_name.to_owned();
                }
                let (active, bound_addr, traffic) = match entries.get(&rule.id) {
                    Some(entry) if entry.handle.is_alive() => (
                        true,
                        Some(entry.handle.local_addr()),
                        entry.handle.snapshot(),
                    ),
                    _ => (false, None, TrafficSnapshot::default()),
                };
                let start_error = start_errors.get(&rule.id).cloned();
                MeshJumpRuleView {
                    rule,
                    jump_node_online,
                    active,
                    bound_addr,
                    traffic,
                    start_error,
                }
            })
            .collect();

        let caps = self.system_proxy.capabilities();
        // Never touch `SystemProxyController`'s std mutex from an async worker: `sync()` holds it
        // across an OS call inside `spawn_blocking`. Read the lock-free mirror instead.
        // Always surface `last_error` even while `system_proxy_active == true` so a failed
        // restore() is never silently hidden from the UI or diagnostics.
        let system_proxy_active = self.system_proxy_mirror.active();
        let system_proxy_error = self.system_proxy_mirror.last_error();
        let tun_exit_traffic = self.tun_exit_counters.snapshot();
        let last_error = self
            .exit_last_error
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .or_else(|| proxy_traffic.last_error.clone());
        let exit_health = self.exit_health_view(&persisted.exit);
        let bypass_rule_errors = self
            .bypass_rule_errors
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        MeshNetworkStatusView {
            ok: true,
            mesh_ready,
            self_node_id: self_node_id.to_owned(),
            host_os: caps.host_os.clone(),
            is_desktop_host: caps.is_desktop_host,
            is_root: caps.is_root,
            system_proxy_supported: caps.system_proxy_supported,
            system_proxy_backend: caps.system_proxy_backend.clone(),
            system_proxy_active,
            system_proxy_error,
            tun_exit_supported: caps.tun_exit_supported,
            tun_exit_unavailable_reason: caps.tun_exit_unavailable_reason.clone(),
            config: persisted.exit,
            effective_exit_node_id: effective.as_ref().map(|(id, _)| id.clone()),
            effective_exit_node_name: effective.map(|(_, name)| name),
            proxy_active,
            proxy_addr,
            capture_proxy_port: self.capture_proxy_port(),
            proxy_traffic,
            dns_active,
            dns_addr,
            dns_error,
            dns_stats,
            tun_exit_active,
            tun_exit_error,
            tun_exit_traffic,
            inbound_traffic,
            local_physical_subnets,
            available_exit_nodes,
            exit_health,
            active_subnet_routes,
            remote_subnets_truncated,
            jump_rules,
            bypass_rule_errors,
            last_error,
            diagnostics: None,
        }
    }
}

/// Convenience helper for diagnostic logs / JSON responses.
pub fn format_probe_summary(rtt_ms: u64, resolved: Option<String>) -> Value {
    json!({
        "ok": true,
        "rtt_ms": rtt_ms,
        "resolved_addr": resolved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{open_shared_sqlite, DataPaths};

    #[test]
    fn exit_config_patch_validates_self_loop_and_subnets() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join(".data");
        let paths = DataPaths::new(data_dir.clone(), data_dir.join("test.db"));
        let shared = open_shared_sqlite(paths.db_path()).unwrap();
        let store = ConfigStore::from_shared(shared).unwrap();
        let mgr = MeshNetworkManager::new(store);
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();

        // Reject setting self as exit node
        let err = mgr
            .update_exit_config(
                ExitNetworkPatch {
                    exit_node_id: Some(Some(self_id.clone())),
                    ..Default::default()
                },
                &self_id,
            )
            .unwrap_err();
        assert!(err.contains("不能将本机设为自身的出口节点"));

        // Accept valid exit server & subnet advertisement
        let changed = mgr
            .update_exit_config(
                ExitNetworkPatch {
                    advertise_exit: Some(true),
                    advertise_routes: Some(vec!["192.168.2.15/24".to_owned()]),
                    ..Default::default()
                },
                &self_id,
            )
            .unwrap();
        assert!(changed);

        let mut caps = DeviceCapabilitiesDto::default();
        mgr.apply_capabilities(&mut caps);
        assert_eq!(caps.extra.get("advertise_exit"), Some(&Value::Bool(true)));
        assert_eq!(
            caps.extra.get("advertise_routes"),
            Some(&json!(["192.168.2.0/24"]))
        );

        // Toggle Root transparent TUN exit mode cleanly without mutating hub capabilities
        assert!(!mgr.tun_exit_enabled());
        let caps_changed = mgr
            .update_exit_config(
                ExitNetworkPatch {
                    tun_exit_enabled: Some(true),
                    ..Default::default()
                },
                &self_id,
            )
            .unwrap();
        assert!(!caps_changed);
        assert!(mgr.tun_exit_enabled());

        mgr.set_tun_exit_enabled_persisted(false);
        assert!(!mgr.tun_exit_enabled());

        // Reject enabling system proxy while explicitly disabling local mixed proxy
        let conflict_err = mgr
            .update_exit_config(
                ExitNetworkPatch {
                    exit_proxy_enabled: Some(false),
                    system_proxy_enabled: Some(true),
                    ..Default::default()
                },
                &self_id,
            )
            .unwrap_err();
        assert!(conflict_err.contains("本地混合代理"));

        // Enabling system proxy auto-enables local mixed proxy
        mgr.update_exit_config(
            ExitNetworkPatch {
                system_proxy_enabled: Some(true),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        assert!(mgr.system_proxy_enabled());
        assert!(mgr.persisted.read().unwrap().exit.exit_proxy_enabled);

        // Enabling tun_exit clears system_proxy_enabled to prevent double-proxying
        mgr.update_exit_config(
            ExitNetworkPatch {
                tun_exit_enabled: Some(true),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        assert!(!mgr.system_proxy_enabled());
        mgr.set_tun_exit_enabled_persisted(false);

        // Re-enable system proxy then disable exit_proxy -> auto-disables system proxy
        mgr.update_exit_config(
            ExitNetworkPatch {
                system_proxy_enabled: Some(true),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        mgr.update_exit_config(
            ExitNetworkPatch {
                exit_proxy_enabled: Some(false),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        assert!(!mgr.system_proxy_enabled());
    }

    #[tokio::test]
    async fn status_view_and_reconcile_apply_and_restore_system_proxy() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join(".data");
        let paths = DataPaths::new(data_dir.clone(), data_dir.join("test.db"));
        let shared = open_shared_sqlite(paths.db_path()).unwrap();
        let store = ConfigStore::from_shared(shared).unwrap();
        let mgr = MeshNetworkManager::new(store);
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();

        let initial_view = mgr.status_view(false, &self_id, &[], false, None).await;
        assert_eq!(initial_view.host_os, astmora_control::host_platform());
        assert!(!initial_view.system_proxy_active);
        if initial_view.is_desktop_host {
            assert!(initial_view.system_proxy_supported);
            assert_eq!(initial_view.system_proxy_backend.as_deref(), Some("mock"));
        }

        // Enable system proxy + reconcile with a dummy dial fn and a free high port.
        mgr.update_exit_config(
            ExitNetworkPatch {
                system_proxy_enabled: Some(true),
                exit_proxy_port: Some(45123),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        let dummy_dial: ForwardDialFn = Arc::new(|_peer| {
            Box::pin(async { Err("unused in unit test".to_owned()) })
        });
        mgr.reconcile(true, Some(dummy_dial), &self_id, &[]).await;

        let active_view = mgr.status_view(true, &self_id, &[], false, None).await;
        assert!(active_view.proxy_active);
        assert!(active_view.system_proxy_active);
        assert_eq!(active_view.system_proxy_error, None);

        // Shutdown cleanly restores system proxy before stopping the mixed proxy
        mgr.shutdown_all().await;
        let stopped_view = mgr.status_view(false, &self_id, &[], false, None).await;
        assert!(!stopped_view.proxy_active);
        assert!(!stopped_view.system_proxy_active);
    }

    fn new_test_manager() -> (tempfile::TempDir, MeshNetworkManager) {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join(".data");
        let paths = DataPaths::new(data_dir.clone(), data_dir.join("test.db"));
        let shared = open_shared_sqlite(paths.db_path()).unwrap();
        let store = ConfigStore::from_shared(shared).unwrap();
        (dir, MeshNetworkManager::new(store))
    }

    fn test_node(name: &str, online: bool, advertise_exit: bool) -> NodeSummary {
        let mut caps = DeviceCapabilitiesDto::default();
        caps.extra
            .insert("advertise_exit".to_owned(), Value::Bool(advertise_exit));
        NodeSummary {
            node_id: astmora_mesh::DeviceKeypair::generate(name).node_id_str(),
            account_id: "acct".to_owned(),
            account_handle: None,
            account_display_name: None,
            account_avatar_url: None,
            name: name.to_owned(),
            mesh_ip: None,
            mesh_domain: None,
            direct_addrs: Vec::new(),
            relay_url: None,
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            online,
            last_seen_at: Utc::now().to_rfc3339(),
            capabilities: caps,
            relation: PeerRelation::SelfAccount,
            scopes: Vec::new(),
            mesh_group_ids: Vec::new(),
        }
    }

    fn probe_ok(rtt_ms: u64) -> ExitProbeOutcome {
        ExitProbeOutcome {
            ok: true,
            rtt_ms: Some(rtt_ms),
            path: Some("direct:203.0.113.9:16993".to_owned()),
            error: None,
        }
    }

    fn probe_failed() -> ExitProbeOutcome {
        ExitProbeOutcome {
            ok: false,
            rtt_ms: None,
            path: None,
            error: Some("Mesh Ping 超时（8s）".to_owned()),
        }
    }

    fn health_view(mgr: &MeshNetworkManager) -> ExitHealthView {
        let cfg = mgr
            .persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .exit
            .clone();
        mgr.exit_health_view(&cfg)
    }

    #[test]
    fn reject_non_exit_pin_blocks_known_peers_that_do_not_advertise_exit() {
        let exit = test_node("server-184", true, true);
        let plain = test_node("relay-54", true, false);
        assert!(reject_non_exit_pin(&[exit.clone(), plain.clone()], &exit.node_id).is_ok());
        let err = reject_non_exit_pin(&[exit, plain.clone()], &plain.node_id).unwrap_err();
        assert!(err.contains("relay-54"));
        assert!(err.contains("尚未开启"));
        assert!(reject_non_exit_pin(&[], "deadbeef").is_ok());
    }

    #[test]
    fn exit_health_degrades_after_sustained_failures_and_recovers_after_cooldown() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let pinned = astmora_mesh::DeviceKeypair::generate("pinned").node_id_str();
        mgr.update_exit_config(
            ExitNetworkPatch {
                exit_node_id: Some(Some(pinned.clone())),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();

        let t0 = Utc::now();
        let at = |secs: i64| t0 + chrono::Duration::seconds(secs);

        // A healthy probe never degrades.
        let decision = mgr.record_exit_probe_at(&pinned, "relay-130", probe_ok(120), at(0));
        assert!(!decision.degraded_now && !decision.reconcile_needed);

        // Two failures are not enough (min bad probes + sustain window).
        assert!(!mgr
            .record_exit_probe_at(&pinned, "relay-130", probe_failed(), at(20))
            .degraded_now);
        assert!(!mgr
            .record_exit_probe_at(&pinned, "relay-130", probe_failed(), at(40))
            .degraded_now);
        // Third failure, but the bad streak only started at t+20s (40s < 45s sustain window).
        assert!(!mgr
            .record_exit_probe_at(&pinned, "relay-130", probe_failed(), at(60))
            .degraded_now);

        // Fourth failure past the sustain window degrades the pinned node.
        let decision = mgr.record_exit_probe_at(&pinned, "relay-130", probe_failed(), at(80));
        assert!(decision.degraded_now && decision.reconcile_needed);
        let view = health_view(&mgr);
        assert!(view.degraded);
        assert_eq!(view.degraded_node_id.as_deref(), Some(pinned.as_str()));
        assert!(view
            .degraded_reason
            .as_deref()
            .unwrap_or_default()
            .contains("连续 4 次健康探测失败"));
        assert!(view.nodes.iter().any(|n| n.node_id == pinned && !n.ok));

        // Healthy probes inside the cooldown window must not restore the pinned node.
        for secs in [100, 120, 140] {
            let decision = mgr.record_exit_probe_at(&pinned, "relay-130", probe_ok(120), at(secs));
            assert!(!decision.recovered_now, "must not recover inside cooldown");
        }
        assert!(health_view(&mgr).degraded);

        // A single bad probe resets the recovery streak.
        assert!(!mgr
            .record_exit_probe_at(&pinned, "relay-130", probe_failed(), at(160))
            .recovered_now);
        for secs in [180, 200, 220, 240] {
            assert!(!mgr
                .record_exit_probe_at(&pinned, "relay-130", probe_ok(120), at(secs))
                .recovered_now);
        }

        // After the cooldown, a healthy streak restores the pinned node.
        let decision = mgr.record_exit_probe_at(&pinned, "relay-130", probe_ok(120), at(270));
        assert!(decision.recovered_now && decision.reconcile_needed);
        let view = health_view(&mgr);
        assert!(!view.degraded);
        assert!(view.degraded_reason.is_none());
    }

    #[test]
    fn exit_health_degrades_on_sustained_slow_rtt() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let pinned = astmora_mesh::DeviceKeypair::generate("pinned").node_id_str();
        mgr.update_exit_config(
            ExitNetworkPatch {
                exit_node_id: Some(Some(pinned.clone())),
                exit_rtt_threshold_ms: Some(1000),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();

        let t0 = Utc::now();
        let at = |secs: i64| t0 + chrono::Duration::seconds(secs);

        // Under the threshold is healthy.
        assert!(!mgr
            .record_exit_probe_at(&pinned, "relay-130", probe_ok(900), at(0))
            .degraded_now);
        // A single spike does not degrade (streak restarts on the next healthy probe).
        assert!(!mgr
            .record_exit_probe_at(&pinned, "relay-130", probe_ok(6705), at(20))
            .degraded_now);
        assert!(!mgr
            .record_exit_probe_at(&pinned, "relay-130", probe_ok(200), at(40))
            .degraded_now);

        // Sustained slow probes degrade with an RTT reason.
        assert!(!mgr
            .record_exit_probe_at(&pinned, "relay-130", probe_ok(2500), at(60))
            .degraded_now);
        assert!(!mgr
            .record_exit_probe_at(&pinned, "relay-130", probe_ok(2500), at(80))
            .degraded_now);
        let decision = mgr.record_exit_probe_at(&pinned, "relay-130", probe_ok(2500), at(110));
        assert!(decision.degraded_now);
        let view = health_view(&mgr);
        assert!(view.degraded);
        assert!(view
            .degraded_reason
            .as_deref()
            .unwrap_or_default()
            .contains("超过阈值 1000ms"));
        assert_eq!(view.rtt_threshold_ms, 1000);
    }

    #[test]
    fn exit_health_failover_respects_switches_and_threshold_validation() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let pinned = astmora_mesh::DeviceKeypair::generate("pinned").node_id_str();

        // Out-of-range RTT thresholds are rejected.
        let err = mgr
            .update_exit_config(
                ExitNetworkPatch {
                    exit_rtt_threshold_ms: Some(10),
                    ..Default::default()
                },
                &self_id,
            )
            .unwrap_err();
        assert!(err.contains("RTT 阈值"));

        // `auto_select_exit = false` disables health failover entirely.
        mgr.update_exit_config(
            ExitNetworkPatch {
                exit_node_id: Some(Some(pinned.clone())),
                auto_select_exit: Some(false),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        let t0 = Utc::now();
        let mut degraded = false;
        for secs in [0, 30, 60, 90, 120] {
            degraded |= mgr
                .record_exit_probe_at(
                    &pinned,
                    "relay-130",
                    probe_failed(),
                    t0 + chrono::Duration::seconds(secs),
                )
                .degraded_now;
        }
        assert!(!degraded);
        assert!(!health_view(&mgr).failover_enabled);

        // `exit_health_failover = false` keeps auto-select but never degrades on health.
        mgr.update_exit_config(
            ExitNetworkPatch {
                auto_select_exit: Some(true),
                exit_health_failover: Some(false),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        let mut degraded = false;
        for secs in [150, 180, 210, 240, 270] {
            degraded |= mgr
                .record_exit_probe_at(
                    &pinned,
                    "relay-130",
                    probe_failed(),
                    t0 + chrono::Duration::seconds(secs),
                )
                .degraded_now;
        }
        assert!(!degraded);
        assert!(!health_view(&mgr).degraded);
    }

    #[test]
    fn changing_pinned_exit_node_resets_health_state() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let first = astmora_mesh::DeviceKeypair::generate("first").node_id_str();
        let second = astmora_mesh::DeviceKeypair::generate("second").node_id_str();
        mgr.update_exit_config(
            ExitNetworkPatch {
                exit_node_id: Some(Some(first.clone())),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();

        let t0 = Utc::now();
        for secs in [0, 30, 60] {
            mgr.record_exit_probe_at(
                &first,
                "relay-130",
                probe_failed(),
                t0 + chrono::Duration::seconds(secs),
            );
        }
        assert!(health_view(&mgr).degraded);

        mgr.update_exit_config(
            ExitNetworkPatch {
                exit_node_id: Some(Some(second.clone())),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        let view = health_view(&mgr);
        assert!(!view.degraded);
        assert!(view.nodes.is_empty());
    }

    #[tokio::test]
    async fn reconcile_fails_over_to_healthy_exit_and_restores_pinned() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let pinned = test_node("relay-130", true, true);
        let fallback = test_node("server-184", true, true);
        let nodes = vec![pinned.clone(), fallback.clone()];
        mgr.update_exit_config(
            ExitNetworkPatch {
                exit_node_id: Some(Some(pinned.node_id.clone())),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();

        mgr.reconcile(false, None, &self_id, &nodes).await;
        let view = mgr.status_view(false, &self_id, &nodes, false, None).await;
        assert_eq!(
            view.effective_exit_node_id.as_deref(),
            Some(pinned.node_id.as_str())
        );
        assert!(!view.exit_health.degraded);

        // Degrade the pinned node.
        let t0 = Utc::now();
        let at = |secs: i64| t0 + chrono::Duration::seconds(secs);
        mgr.record_exit_probe_at(&pinned.node_id, &pinned.name, probe_failed(), at(0));
        mgr.record_exit_probe_at(&pinned.node_id, &pinned.name, probe_failed(), at(20));
        assert!(
            mgr.record_exit_probe_at(&pinned.node_id, &pinned.name, probe_failed(), at(60))
                .degraded_now
        );

        mgr.reconcile(false, None, &self_id, &nodes).await;
        let view = mgr.status_view(false, &self_id, &nodes, false, None).await;
        assert_eq!(
            view.effective_exit_node_id.as_deref(),
            Some(fallback.node_id.as_str())
        );
        assert_eq!(
            view.effective_exit_node_name.as_deref(),
            Some("server-184")
        );
        // The pin itself is untouched; only the effective node moved.
        assert_eq!(
            view.config.exit_node_id.as_deref(),
            Some(pinned.node_id.as_str())
        );
        assert!(view.exit_health.degraded);
        assert!(view
            .exit_health
            .degraded_reason
            .as_deref()
            .unwrap_or_default()
            .contains("relay-130"));
        assert!(view
            .available_exit_nodes
            .iter()
            .any(|c| c.node_id == fallback.node_id && c.active));
        assert!(view
            .available_exit_nodes
            .iter()
            .any(|c| c.node_id == pinned.node_id && !c.active));

        // Recovery after the cooldown restores the pinned node.
        let mut recovered = false;
        for secs in [80, 100, 120, 250] {
            recovered |= mgr
                .record_exit_probe_at(&pinned.node_id, &pinned.name, probe_ok(150), at(secs))
                .recovered_now;
        }
        assert!(recovered);

        mgr.reconcile(false, None, &self_id, &nodes).await;
        let view = mgr.status_view(false, &self_id, &nodes, false, None).await;
        assert_eq!(
            view.effective_exit_node_id.as_deref(),
            Some(pinned.node_id.as_str())
        );
        assert!(!view.exit_health.degraded);
    }

    #[tokio::test]
    async fn reconcile_prefers_healthy_fallback_and_reports_missing_fallback() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let pinned = test_node("relay-130", true, true);
        let slow = test_node("slow-exit", true, true);
        let healthy = test_node("fast-exit", true, true);
        let nodes = vec![pinned.clone(), slow.clone(), healthy.clone()];
        mgr.update_exit_config(
            ExitNetworkPatch {
                exit_node_id: Some(Some(pinned.node_id.clone())),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();

        // Prime fallback health: `slow` is over the threshold, `healthy` is fast.
        let t0 = Utc::now();
        mgr.record_exit_probe_at(&slow.node_id, &slow.name, probe_ok(4000), t0);
        mgr.record_exit_probe_at(&healthy.node_id, &healthy.name, probe_ok(160), t0);

        for secs in [0, 20, 60] {
            mgr.record_exit_probe_at(
                &pinned.node_id,
                &pinned.name,
                probe_failed(),
                t0 + chrono::Duration::seconds(secs),
            );
        }
        mgr.reconcile(false, None, &self_id, &nodes).await;
        let view = mgr.status_view(false, &self_id, &nodes, false, None).await;
        assert_eq!(
            view.effective_exit_node_id.as_deref(),
            Some(healthy.node_id.as_str())
        );

        // With no other exit node available the degrade reason surfaces as an error.
        let solo = vec![pinned.clone()];
        mgr.reconcile(false, None, &self_id, &solo).await;
        let view = mgr.status_view(false, &self_id, &solo, false, None).await;
        assert!(view.effective_exit_node_id.is_none());
        assert!(view
            .last_error
            .as_deref()
            .unwrap_or_default()
            .contains("暂无其他在线出口节点可切换"));
    }

    #[tokio::test]
    async fn uppercase_pinned_exit_id_is_canonicalized_and_reconciles() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let exit = test_node("server-184", true, true);
        let plain = test_node("relay-54", true, false);
        let nodes = vec![exit.clone(), plain.clone()];

        // Hub ids are lowercase hex, so the uppercase form must be canonicalized rather than
        // stored verbatim (which used to silently fall back to a different exit node).
        let upper = exit.node_id.to_ascii_uppercase();
        assert_ne!(upper, exit.node_id, "test assumes lowercase hub node ids");
        assert!(reject_non_exit_pin(&nodes, &upper).is_ok());
        assert!(reject_non_exit_pin(&nodes, &plain.node_id.to_ascii_uppercase()).is_err());

        mgr.update_exit_config(
            ExitNetworkPatch {
                exit_node_id: Some(Some(upper)),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        assert_eq!(
            mgr.persisted
                .read()
                .unwrap()
                .exit
                .exit_node_id
                .as_deref(),
            Some(exit.node_id.as_str())
        );

        mgr.reconcile(false, None, &self_id, &nodes).await;
        let view = mgr.status_view(false, &self_id, &nodes, false, None).await;
        assert_eq!(
            view.effective_exit_node_id.as_deref(),
            Some(exit.node_id.as_str())
        );
    }

    #[test]
    fn reject_non_exit_pin_blocks_relations_reconcile_cannot_use() {
        let mut peer = test_node("peer-grant", true, true);
        peer.relation = PeerRelation::PeerGrant;
        let err = reject_non_exit_pin(&[peer.clone()], &peer.node_id).unwrap_err();
        assert!(err.contains("不在同一账号"), "{err}");

        let mut group_peer = test_node("group-peer", true, true);
        group_peer.relation = PeerRelation::GroupPeer;
        assert!(reject_non_exit_pin(&[group_peer.clone()], &group_peer.node_id).is_err());

        let mut group = test_node("same-group", true, true);
        group.relation = PeerRelation::MeshGroup;
        assert!(reject_non_exit_pin(&[group.clone()], &group.node_id).is_ok());
    }

    #[test]
    fn exit_proxy_and_jump_rule_ports_are_cross_checked() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let jump_node = test_node("jump-1", true, false);
        let nodes = vec![jump_node.clone()];

        // Port 0 can never be bound meaningfully.
        let err = mgr
            .update_exit_config(
                ExitNetworkPatch {
                    exit_proxy_port: Some(0),
                    ..Default::default()
                },
                &self_id,
            )
            .unwrap_err();
        assert!(err.contains("1~65535"), "{err}");

        // The management daemon's own port must stay free.
        let err = mgr
            .update_exit_config(
                ExitNetworkPatch {
                    exit_proxy_port: Some(local_daemon_port()),
                    ..Default::default()
                },
                &self_id,
            )
            .unwrap_err();
        assert!(err.contains("管理服务端口"), "{err}");

        let exit_proxy_port = mgr.persisted.read().unwrap().exit.exit_proxy_port;
        let make_req = |local_port: u16| CreateJumpRuleRequest {
            name: "jump".to_owned(),
            kind: JumpRuleKind::Proxy,
            jump_node_id: jump_node.node_id.clone(),
            jump_node_name: None,
            local_bind: Some("127.0.0.1".to_owned()),
            local_port: Some(local_port),
            remote_host: None,
            remote_port: None,
            enabled: Some(true),
        };

        // A jump rule may not steal the Exit Proxy port.
        let err = mgr
            .create_jump_rule(make_req(exit_proxy_port), &self_id, &nodes)
            .unwrap_err();
        assert!(err.contains("本地混合代理"), "{err}");

        // Two enabled jump rules may not share a port (create + update).
        let first = mgr
            .create_jump_rule(make_req(45124), &self_id, &nodes)
            .unwrap();
        let err = mgr
            .create_jump_rule(make_req(45124), &self_id, &nodes)
            .unwrap_err();
        assert!(err.contains("另一条已启用的跳板规则"), "{err}");

        let second = mgr
            .create_jump_rule(make_req(45125), &self_id, &nodes)
            .unwrap();
        let err = mgr
            .update_jump_rule(
                &second.id,
                UpdateJumpRuleRequest {
                    local_port: Some(45124),
                    ..Default::default()
                },
                &self_id,
                &nodes,
            )
            .unwrap_err();
        assert!(err.contains("另一条已启用的跳板规则"), "{err}");

        // ... nor may an update move a rule onto the Exit Proxy port.
        let err = mgr
            .update_jump_rule(
                &second.id,
                UpdateJumpRuleRequest {
                    local_port: Some(exit_proxy_port),
                    ..Default::default()
                },
                &self_id,
                &nodes,
            )
            .unwrap_err();
        assert!(err.contains("本地混合代理"), "{err}");

        // The Exit Proxy port may not be moved onto an enabled jump rule either.
        let err = mgr
            .update_exit_config(
                ExitNetworkPatch {
                    exit_proxy_port: Some(first.local_port),
                    ..Default::default()
                },
                &self_id,
            )
            .unwrap_err();
        assert!(err.contains("跳板规则"), "{err}");
    }

    #[test]
    fn tun_exit_forces_system_proxy_off_in_resulting_config() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();

        mgr.update_exit_config(
            ExitNetworkPatch {
                tun_exit_enabled: Some(true),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        assert!(mgr.tun_exit_enabled());

        // A later patch that only touches the system proxy must not leave both enabled.
        mgr.update_exit_config(
            ExitNetworkPatch {
                system_proxy_enabled: Some(true),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        assert!(mgr.tun_exit_enabled());
        assert!(!mgr.system_proxy_enabled());
        assert!(!mgr.persisted.read().unwrap().exit.system_proxy_enabled);
    }

    #[tokio::test]
    async fn unhealthy_fallback_flip_requests_reconcile() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let pinned = test_node("relay-130", true, true);
        let fallback = test_node("server-184", true, true);
        let nodes = vec![pinned.clone(), fallback.clone()];
        mgr.update_exit_config(
            ExitNetworkPatch {
                exit_node_id: Some(Some(pinned.node_id.clone())),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        // Candidates (and therefore "another online exit candidate") only exist after a reconcile.
        mgr.reconcile(false, None, &self_id, &nodes).await;

        let t0 = Utc::now();
        let at = |secs: i64| t0 + chrono::Duration::seconds(secs);

        // First healthy probe on the fallback is not a flip.
        assert!(!mgr
            .record_exit_probe_at(&fallback.node_id, &fallback.name, probe_ok(150), at(0))
            .reconcile_needed);
        // Flipping to bad must re-rank, otherwise an unhealthy fallback serves traffic forever.
        assert!(mgr
            .record_exit_probe_at(&fallback.node_id, &fallback.name, probe_failed(), at(20))
            .reconcile_needed);
        // Staying bad is not a flip.
        assert!(!mgr
            .record_exit_probe_at(&fallback.node_id, &fallback.name, probe_failed(), at(40))
            .reconcile_needed);
        // Recovering flips back and re-ranks again.
        assert!(mgr
            .record_exit_probe_at(&fallback.node_id, &fallback.name, probe_ok(150), at(60))
            .reconcile_needed);

        // With no OTHER online exit candidate there is nothing to re-rank to.
        let (_dir2, solo_mgr) = new_test_manager();
        solo_mgr
            .update_exit_config(
                ExitNetworkPatch {
                    exit_node_id: Some(Some(pinned.node_id.clone())),
                    ..Default::default()
                },
                &self_id,
            )
            .unwrap();
        solo_mgr
            .reconcile(false, None, &self_id, &[fallback.clone()])
            .await;
        assert!(!solo_mgr
            .record_exit_probe_at(&fallback.node_id, &fallback.name, probe_ok(150), at(0))
            .reconcile_needed);
        assert!(!solo_mgr
            .record_exit_probe_at(&fallback.node_id, &fallback.name, probe_failed(), at(20))
            .reconcile_needed);
    }

    #[tokio::test]
    async fn reconcile_reports_at_most_sixteen_active_remote_subnets() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let mut branch = test_node("branch-1", true, false);
        // 198.18.0.0/15 (RFC 2544 benchmarking range) avoids colliding with this host's LAN.
        let routes: Vec<String> = (1..=20).map(|i| format!("198.18.{i}.0/24")).collect();
        branch
            .capabilities
            .extra
            .insert("advertise_routes".to_owned(), json!(routes));
        let nodes = vec![branch.clone()];
        mgr.update_exit_config(
            ExitNetworkPatch {
                accept_routes: Some(true),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();

        mgr.reconcile(false, None, &self_id, &nodes).await;
        let view = mgr.status_view(false, &self_id, &nodes, false, None).await;
        assert_eq!(view.active_subnet_routes.len(), 20);
        assert_eq!(
            view.active_subnet_routes.iter().filter(|r| r.active).count(),
            MAX_ACTIVE_REMOTE_SUBNETS
        );
        assert!(view.remote_subnets_truncated);
    }

    #[tokio::test]
    async fn shutdown_all_clears_exit_router_and_session_state() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let mut exit = test_node("server-184", true, true);
        exit.capabilities
            .extra
            .insert("advertise_routes".to_owned(), json!(["198.18.9.0/24"]));
        let nodes = vec![exit.clone()];
        mgr.update_exit_config(
            ExitNetworkPatch {
                exit_node_id: Some(Some(exit.node_id.clone())),
                accept_routes: Some(true),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        mgr.reconcile(false, None, &self_id, &nodes).await;
        let view = mgr.status_view(false, &self_id, &nodes, false, None).await;
        assert!(view.effective_exit_node_id.is_some());
        assert!(!view.available_exit_nodes.is_empty());
        assert!(!view.active_subnet_routes.is_empty());

        mgr.shutdown_all().await;

        let view = mgr.status_view(false, &self_id, &nodes, false, None).await;
        assert!(view.effective_exit_node_id.is_none());
        assert!(view.available_exit_nodes.is_empty());
        assert!(view.active_subnet_routes.is_empty());
        assert!(!view.remote_subnets_truncated);
        assert!(view.last_error.is_none());
        let router = mgr.exit_router.read().unwrap();
        assert!(router.exit_peer.is_none());
        assert!(router.peer_names.is_empty());
        assert!(router.subnet_routes.is_empty());
        assert_eq!(router.bypass, ExitBypassPolicy::default());
    }

    #[tokio::test]
    async fn concurrent_reconciles_are_serialized() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let pinned = test_node("relay-130", true, true);

        // While one caller holds the serialization lock, a reconcile must wait instead of
        // interleaving its router / effective-exit / proxy writes with another one.
        let guard = mgr.reconcile_lock.lock().await;
        let nodes = [pinned.clone()];
        let mut fut = Box::pin(mgr.reconcile(false, None, &self_id, &nodes));
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut fut)
                .await
                .is_err(),
            "reconcile must wait for the serialization lock"
        );
        drop(guard);
        let _ = fut.await;

        // Smoke test: parallel reconciles all finish and leave a self-consistent state.
        let mgr = std::sync::Arc::new(mgr);
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let mgr = std::sync::Arc::clone(&mgr);
            let self_id = self_id.clone();
            let nodes = vec![pinned.clone()];
            tasks.push(tokio::spawn(async move {
                mgr.reconcile(false, None, &self_id, &nodes).await;
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        let view = mgr
            .status_view(false, &self_id, &[pinned.clone()], false, None)
            .await;
        assert_eq!(
            view.effective_exit_node_id.as_deref(),
            Some(pinned.node_id.as_str())
        );
        assert!(!view.proxy_active, "exit proxy stays disabled as configured");
    }

    #[test]
    fn jump_rules_reject_daemon_port_and_active_fallback_exit_proxy_port() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let peer = test_node("peer-1", true, false);
        let nodes = vec![peer.clone()];
        let daemon_port = local_daemon_port();

        let err = mgr
            .create_jump_rule(
                CreateJumpRuleRequest {
                    name: "daemon-collision".to_owned(),
                    kind: JumpRuleKind::Proxy,
                    jump_node_id: peer.node_id.clone(),
                    jump_node_name: None,
                    local_bind: None,
                    local_port: Some(daemon_port),
                    remote_host: None,
                    remote_port: None,
                    enabled: Some(true),
                },
                &self_id,
                &nodes,
            )
            .unwrap_err();
        assert!(err.contains("管理服务端口"), "{err}");

        let ok_rule = mgr
            .create_jump_rule(
                CreateJumpRuleRequest {
                    name: "valid-jump".to_owned(),
                    kind: JumpRuleKind::Proxy,
                    jump_node_id: peer.node_id.clone(),
                    jump_node_name: None,
                    local_bind: None,
                    local_port: Some(19201),
                    remote_host: None,
                    remote_port: None,
                    enabled: Some(true),
                },
                &self_id,
                &nodes,
            )
            .unwrap();

        let err = mgr
            .update_jump_rule(
                &ok_rule.id,
                UpdateJumpRuleRequest {
                    local_port: Some(daemon_port),
                    ..Default::default()
                },
                &self_id,
                &nodes,
            )
            .unwrap_err();
        assert!(err.contains("管理服务端口"), "{err}");

        // Simulate fallback exit proxy bound on port 10895 (different from configured 10890).
        mgr.active_exit_proxy_port.store(10895, Ordering::Relaxed);
        let err = mgr
            .create_jump_rule(
                CreateJumpRuleRequest {
                    name: "fallback-proxy-collision".to_owned(),
                    kind: JumpRuleKind::Proxy,
                    jump_node_id: peer.node_id.clone(),
                    jump_node_name: None,
                    local_bind: None,
                    local_port: Some(10895),
                    remote_host: None,
                    remote_port: None,
                    enabled: Some(true),
                },
                &self_id,
                &nodes,
            )
            .unwrap_err();
        assert!(err.contains("本地混合代理"), "{err}");
    }

    #[tokio::test]
    async fn jump_rule_canonicalizes_uppercase_node_id_and_matches_online_status() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let peer = test_node("office-box", true, false);
        let nodes = vec![peer.clone()];
        let upper_id = peer.node_id.to_ascii_uppercase();

        let rule = mgr
            .create_jump_rule(
                CreateJumpRuleRequest {
                    name: "upper-id".to_owned(),
                    kind: JumpRuleKind::Proxy,
                    jump_node_id: upper_id.clone(),
                    jump_node_name: None,
                    local_bind: None,
                    local_port: Some(19202),
                    remote_host: None,
                    remote_port: None,
                    enabled: Some(true),
                },
                &self_id,
                &nodes,
            )
            .unwrap();
        assert_eq!(rule.jump_node_id, peer.node_id);
        assert_eq!(rule.jump_node_name, "office-box");

        let updated = mgr
            .update_jump_rule(
                &rule.id,
                UpdateJumpRuleRequest {
                    jump_node_id: Some(upper_id),
                    ..Default::default()
                },
                &self_id,
                &nodes,
            )
            .unwrap();
        assert_eq!(updated.jump_node_id, peer.node_id);

        let view = mgr.status_view(false, &self_id, &nodes, false, None).await;
        assert_eq!(view.jump_rules.len(), 1);
        assert!(view.jump_rules[0].jump_node_online);
    }

    #[test]
    fn tun_exit_does_not_silently_enable_exit_proxy_when_system_proxy_requested() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();

        mgr.update_exit_config(
            ExitNetworkPatch {
                exit_proxy_enabled: Some(false),
                tun_exit_enabled: Some(true),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        assert!(mgr.tun_exit_enabled());
        assert!(!mgr.persisted.read().unwrap().exit.exit_proxy_enabled);

        mgr.update_exit_config(
            ExitNetworkPatch {
                system_proxy_enabled: Some(true),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();
        assert!(mgr.tun_exit_enabled());
        assert!(!mgr.system_proxy_enabled());
        assert!(
            !mgr.persisted.read().unwrap().exit.exit_proxy_enabled,
            "exit_proxy_enabled must not be silently mutated when TUN exit forces system proxy off"
        );
    }

    #[tokio::test]
    async fn status_view_surfaces_system_proxy_error_even_when_active() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();

        mgr.system_proxy_mirror
            .active
            .store(true, Ordering::Relaxed);
        *mgr.system_proxy_mirror.last_error.write().unwrap() =
            Some("restore failed: permission denied".to_owned());

        let view = mgr.status_view(false, &self_id, &[], false, None).await;
        assert!(view.system_proxy_active);
        assert_eq!(
            view.system_proxy_error.as_deref(),
            Some("restore failed: permission denied")
        );
    }

    #[tokio::test]
    async fn shutdown_all_clears_exit_health_and_jump_start_errors() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let exit = test_node("exit-1", true, true);
        let t0 = Utc::now();

        mgr.record_exit_probe_at(&exit.node_id, &exit.name, probe_ok(42), t0);
        mgr.jump_start_errors
            .write()
            .unwrap()
            .insert("jmp_test".to_owned(), "bind failed".to_owned());
        mgr.active_exit_proxy_port.store(10891, Ordering::Relaxed);

        mgr.shutdown_all().await;

        assert!(mgr.exit_health.read().unwrap().nodes.is_empty());
        assert!(mgr.jump_start_errors.read().unwrap().is_empty());
        assert_eq!(mgr.active_exit_proxy_port.load(Ordering::Relaxed), 0);
        let view = mgr.status_view(false, &self_id, &[], false, None).await;
        assert!(view.exit_health.nodes.is_empty());
    }

    #[test]
    fn physical_lan_filter_excludes_mesh_subnet_10_123_45() {
        assert!(is_excluded_physical_lan_ipv4(std::net::Ipv4Addr::new(
            10, 123, 45, 7
        )));
        assert!(is_excluded_physical_lan_ipv4(std::net::Ipv4Addr::new(
            100, 64, 1, 2
        )));
        assert!(!is_excluded_physical_lan_ipv4(std::net::Ipv4Addr::new(
            192, 168, 31, 10
        )));
        assert!(!is_excluded_physical_lan_ipv4(std::net::Ipv4Addr::new(
            10, 20, 30, 40
        )));
    }

    #[tokio::test]
    async fn reconcile_prunes_stale_non_pinned_non_effective_fallback_probe_records() {
        let (_dir, mgr) = new_test_manager();
        let self_id = astmora_mesh::DeviceKeypair::generate("self").node_id_str();
        let pinned = test_node("server-214", true, true);
        let fallback_old = test_node("relay-130", true, true);
        let fallback_active = test_node("server-184", true, true);
        let nodes = vec![pinned.clone(), fallback_old.clone(), fallback_active.clone()];
        mgr.update_exit_config(
            ExitNetworkPatch {
                exit_node_id: Some(Some(pinned.node_id.clone())),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();

        let old_ts = Utc::now() - chrono::Duration::seconds(EXIT_COOLDOWN_SECS + 60);
        mgr.record_exit_probe_at(
            &fallback_old.node_id,
            &fallback_old.name,
            probe_failed(),
            old_ts,
        );
        mgr.record_exit_probe_at(&pinned.node_id, &pinned.name, probe_ok(180), old_ts);

        mgr.reconcile(false, None, &self_id, &nodes).await;
        let view = mgr.status_view(false, &self_id, &nodes, false, None).await;
        assert!(
            view.exit_health
                .nodes
                .iter()
                .all(|n| n.node_id != fallback_old.node_id),
            "stale non-pinned non-effective fallback probe entry should be pruned"
        );
        assert!(
            view.exit_health
                .nodes
                .iter()
                .any(|n| n.node_id == pinned.node_id),
            "pinned node probe entry should be kept"
        );
    }

    #[test]
    fn cross_crate_mesh_timeout_budgets_do_not_invert() {
        let probe_budget = std::time::Duration::from_secs(EXIT_PROBE_TIMEOUT_SECS);
        assert!(
            astmora_mesh::CACHED_PING_IO_TIMEOUT + astmora_mesh::FRESH_PING_IO_TIMEOUT
                <= probe_budget,
            "cached ping ({:?}) + fresh ping ({:?}) must fit inside EXIT_PROBE_TIMEOUT_SECS ({:?})",
            astmora_mesh::CACHED_PING_IO_TIMEOUT,
            astmora_mesh::FRESH_PING_IO_TIMEOUT,
            probe_budget,
        );
        assert!(
            astmora_mesh::EXIT_DNS_TIMEOUT + astmora_mesh::EXIT_DIAL_BUDGET
                <= astmora_mesh::FWD_RESPONSE_TIMEOUT,
            "exit DNS + dial budget must fit inside client FWD_RESPONSE_TIMEOUT"
        );
    }

    #[tokio::test]
    async fn unified_dns_server_reconciles_serves_mesh_names_without_tun_and_cleans_up() {
        let (_tmp, mgr) = new_test_manager();
        let mut self_node = test_node("home-server", true, false);
        self_node.mesh_ip = Some("10.123.45.1".to_owned());
        let self_id = self_node.node_id.clone();
        let probe_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let free_port = probe_sock.local_addr().unwrap().port();
        drop(probe_sock);

        // Reject port collision when both exit_proxy and dns are enabled on the same port.
        let err = mgr
            .update_exit_config(
                ExitNetworkPatch {
                    exit_proxy_enabled: Some(true),
                    exit_proxy_port: Some(free_port),
                    dns_enabled: Some(true),
                    dns_port: Some(free_port),
                    ..Default::default()
                },
                &self_id,
            )
            .unwrap_err();
        assert!(err.contains("不能与本地混合代理端口相同"), "unexpected: {err}");

        mgr.update_exit_config(
            ExitNetworkPatch {
                dns_enabled: Some(true),
                dns_bind: Some("127.0.0.1".to_owned()),
                dns_port: Some(free_port),
                ..Default::default()
            },
            &self_id,
        )
        .unwrap();

        let mut peer = test_node("server-214", true, true);
        peer.mesh_ip = Some("10.123.45.17".to_owned());
        let nodes = vec![self_node, peer];

        // Even with mesh_ready=false (e.g. during reconnect), unified DNS server binds and
        // serves local `.astmora` names immediately.
        mgr.reconcile(false, None, &self_id, &nodes).await;
        let view = mgr.status_view(false, &self_id, &nodes, false, None).await;
        assert!(view.dns_active);
        assert_eq!(view.dns_addr.as_deref(), Some(format!("127.0.0.1:{free_port}").as_str()));
        assert!(view.dns_error.is_none());

        // Real UDP DNS query for `server-214.astmora` and `home-server.astmora`.
        let client = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr: std::net::SocketAddr = view.dns_addr.unwrap().parse().unwrap();
        for (tx_id, domain, expected_ip) in [
            ([0xAA, 0x01], "server-214.astmora", std::net::Ipv4Addr::new(10, 123, 45, 17)),
            ([0xAA, 0x02], "home-server.astmora", std::net::Ipv4Addr::new(10, 123, 45, 1)),
        ] {
            let mut q = vec![
                tx_id[0], tx_id[1], 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ];
            for label in domain.split('.') {
                q.push(label.len() as u8);
                q.extend_from_slice(label.as_bytes());
            }
            q.extend_from_slice(&[0x00, 0x00, 0x01, 0x00, 0x01]);
            client.send_to(&q, addr).await.unwrap();
            let mut buf = vec![0u8; 512];
            let n = tokio::time::timeout(std::time::Duration::from_secs(2), client.recv(&mut buf))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                astmora_mesh::dns::extract_dns_a_records(&buf[..n]),
                vec![expected_ip],
                "unexpected DNS A answer for {domain}"
            );
        }

        let after = mgr.status_view(false, &self_id, &nodes, false, None).await;
        assert_eq!(after.dns_stats.queries_total, 2);
        assert_eq!(after.dns_stats.mesh_domain_queries, 2);

        mgr.shutdown_all().await;
        let stopped = mgr.status_view(false, &self_id, &nodes, false, None).await;
        assert!(!stopped.dns_active);
        assert!(stopped.dns_addr.is_none());
    }
}
