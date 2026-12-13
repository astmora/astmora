//! Unified Mesh Network Management:
//! - Exit Node (Exit Server advertisement + TUN-less SOCKS5/HTTP split proxy)
//! - SD-WAN Subnet Router (advertise local physical LAN subnets + auto-accept remote subnets via proxy)
//! - Persistent Jump Rules (TCP port forwards & dedicated per-node SOCKS5/HTTP LAN jump proxies)

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use astmora_mesh::proto::{DeviceCapabilitiesDto, NodeSummary, PeerRelation};
use astmora_mesh::{
    is_overlay_interface_name, mesh_forward_handler, parse_advertise_subnets, EndpointId,
    ExitBypassPolicy, ExitProxyRouter, ForwardDialFn, ForwardServerPolicy, ForwardStreamHandler,
    Ipv4Cidr, MixedProxyMode, MixedSocksHttpProxy, TcpForwardProxy, TrafficCounters,
    TrafficSnapshot, DEFAULT_EXIT_PROXY_PORT,
};
use chrono::Utc;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::config::ConfigStore;

const INTERNAL_MESH_NETWORK_KEY: &str = "__astmora.mesh_network";
const MAX_JUMP_RULES: usize = 64;

fn default_true() -> bool {
    true
}

fn default_local_bind() -> String {
    "127.0.0.1".to_owned()
}

fn default_exit_proxy_port() -> u16 {
    DEFAULT_EXIT_PROXY_PORT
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
    /// Enable this host's local TUN-less mixed SOCKS5 + HTTP Exit/Subnet proxy.
    #[serde(default)]
    pub exit_proxy_enabled: bool,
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
    /// Preferred primary Exit Node ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_node_id: Option<String>,
    /// Automatically fail over to another online advertised Exit Node if the preferred one drops.
    #[serde(default = "default_true")]
    pub auto_select_exit: bool,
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
            exit_proxy_enabled: false,
            tun_exit_enabled: false,
            exit_proxy_bind: default_local_bind(),
            exit_proxy_port: default_exit_proxy_port(),
            exit_node_id: None,
            auto_select_exit: true,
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
    pub exit_proxy_enabled: Option<bool>,
    #[serde(default)]
    pub tun_exit_enabled: Option<bool>,
    #[serde(default)]
    pub exit_proxy_bind: Option<String>,
    #[serde(default)]
    pub exit_proxy_port: Option<u16>,
    #[serde(default, deserialize_with = "deserialize_double_option_string")]
    pub exit_node_id: Option<Option<String>>,
    #[serde(default)]
    pub auto_select_exit: Option<bool>,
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

#[derive(Clone, Debug, Serialize)]
pub struct MeshNetworkStatusView {
    pub ok: bool,
    pub mesh_ready: bool,
    pub self_node_id: String,
    pub config: ExitNetworkConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_exit_node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_exit_node_name: Option<String>,
    pub proxy_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_addr: Option<String>,
    pub proxy_traffic: TrafficSnapshot,
    pub tun_exit_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tun_exit_error: Option<String>,
    pub tun_exit_traffic: TrafficSnapshot,
    pub inbound_traffic: TrafficSnapshot,
    pub local_physical_subnets: Vec<String>,
    pub available_exit_nodes: Vec<ExitNodeCandidateView>,
    pub active_subnet_routes: Vec<ActiveSubnetRouteView>,
    pub jump_rules: Vec<MeshJumpRuleView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

struct ActiveExitProxy {
    bind_host: String,
    preferred_port: u16,
    proxy: MixedSocksHttpProxy,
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
    exit_proxy: Mutex<Option<ActiveExitProxy>>,
    exit_last_error: RwLock<Option<String>>,
    jump_entries: Mutex<HashMap<String, ActiveJumpEntry>>,
    jump_start_errors: RwLock<HashMap<String, String>>,
    effective_exit: RwLock<Option<(String, String)>>,
    active_subnets: RwLock<Vec<ActiveSubnetRouteView>>,
    candidates: RwLock<Vec<ExitNodeCandidateView>>,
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

/// Detects non-overlay physical LAN IPv4 subnets on this machine (e.g. `192.168.31.0/24`).
pub fn detect_local_physical_subnets() -> Vec<Ipv4Cidr> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for iface in ifaces {
        if iface.is_loopback() || is_overlay_interface_name(&iface.name) {
            continue;
        }
        let if_addrs::IfAddr::V4(v4) = iface.addr else {
            continue;
        };
        let ip = v4.ip;
        let [a, b, _, _] = ip.octets();
        if ip.is_loopback()
            || ip.is_unspecified()
            || ip.is_link_local()
            || (a == 100 && (64..=127).contains(&b))
            || a >= 224
            || !ip.is_private()
        {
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
        }));
        let bypass = ExitBypassPolicy::from_lines(
            persisted.exit.bypass_lan,
            persisted.exit.bypass_china_ips,
            &persisted.exit.exclude_routes,
        )
        .unwrap_or_default();
        let exit_router = Arc::new(RwLock::new(ExitProxyRouter {
            bypass,
            ..Default::default()
        }));

        Self {
            store,
            persisted: RwLock::new(persisted),
            server_policy,
            inbound_counters: Arc::new(TrafficCounters::default()),
            tun_exit_counters: Arc::new(TrafficCounters::default()),
            exit_router,
            exit_proxy: Mutex::new(None),
            exit_last_error: RwLock::new(None),
            jump_entries: Mutex::new(HashMap::new()),
            jump_start_errors: RwLock::new(HashMap::new()),
            effective_exit: RwLock::new(None),
            active_subnets: RwLock::new(Vec::new()),
            candidates: RwLock::new(Vec::new()),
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
        if let Some(v) = patch.exit_proxy_enabled {
            next.exit_proxy_enabled = v;
        }
        if let Some(v) = patch.tun_exit_enabled {
            next.tun_exit_enabled = v;
        }
        if let Some(bind) = patch.exit_proxy_bind {
            next.exit_proxy_bind = normalize_bind_host(&bind)?;
        }
        if let Some(port) = patch.exit_proxy_port {
            next.exit_proxy_port = port;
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
                    clean
                        .parse::<EndpointId>()
                        .map_err(|_| format!("无效的出口节点 ID：{clean}"))?;
                    next.exit_node_id = Some(clean.to_owned());
                }
            } else {
                next.exit_node_id = None;
            }
        }
        if let Some(v) = patch.auto_select_exit {
            next.auto_select_exit = v;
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

        let adv_cidrs = parse_advertise_subnets(&next.advertise_routes).unwrap_or_default();
        {
            let mut pol = self.server_policy.write().unwrap_or_else(|e| e.into_inner());
            pol.advertise_exit = next.advertise_exit;
            pol.allow_jump_lan = next.allow_jump_lan;
            pol.advertise_routes = adv_cidrs;
        }

        guard.exit = next;
        self.save_persisted(&guard);
        Ok(caps_changed)
    }

    pub fn create_jump_rule(
        &self,
        req: CreateJumpRuleRequest,
        self_node_id: &str,
        nodes: &[NodeSummary],
    ) -> Result<MeshJumpRule, String> {
        let jump_id = req.jump_node_id.trim();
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
                    .find(|n| n.node_id == jump_id)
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
        if local_port > 0
            && guard
                .jump_rules
                .iter()
                .any(|r| r.enabled && r.local_port == local_port)
        {
            return Err(format!("本地端口 {local_port} 已被另一条已启用的跳板规则占用"));
        }

        let rule = MeshJumpRule {
            id: format!("jmp_{}", Uuid::new_v4().simple()),
            name,
            kind: req.kind,
            jump_node_id: jump_id.to_owned(),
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
            let clean = jump_id.trim();
            if clean.eq_ignore_ascii_case(self_node_id) {
                return Err("不能将本机设为跳板目标节点".to_owned());
            }
            clean
                .parse::<EndpointId>()
                .map_err(|_| format!("无效的跳板节点 ID：{clean}"))?;
            updated.jump_node_id = clean.to_owned();
            if let Some(found) = nodes.iter().find(|n| n.node_id == clean) {
                updated.jump_node_name = found.name.clone();
            }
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
        if updated.enabled
            && updated.local_port > 0
            && guard
                .jump_rules
                .iter()
                .any(|r| r.id != id && r.enabled && r.local_port == updated.local_port)
        {
            return Err(format!(
                "本地端口 {} 已被另一条已启用的跳板规则占用",
                updated.local_port
            ));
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
    pub async fn reconcile(
        &self,
        mesh_ready: bool,
        dial: Option<ForwardDialFn>,
        self_node_id: &str,
        nodes: &[NodeSummary],
    ) {
        let persisted = self
            .persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let cfg = &persisted.exit;
        let local_subnets = detect_local_physical_subnets();

        // 1. Build peer lookup, trusted exit candidates, and remote advertised subnet routes.
        let mut peer_names: HashMap<String, EndpointId> = HashMap::new();
        let mut raw_candidates: Vec<(NodeSummary, EndpointId, bool, bool, Vec<String>)> = Vec::new();
        let mut subnet_views: Vec<ActiveSubnetRouteView> = Vec::new();
        let mut active_subnet_pairs: Vec<(Ipv4Cidr, EndpointId)> = Vec::new();

        for node in nodes {
            if node.node_id == self_node_id {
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
            let adv_exit = node_advertise_exit(node);
            let allow_jump = node_allow_jump_lan(node);
            let adv_routes = node_advertise_routes(node);

            if node.online {
                for cidr_str in &adv_routes {
                    if let Ok(cidr) = cidr_str.parse::<Ipv4Cidr>() {
                        let conflict = local_subnets.iter().any(|l| l.overlaps(cidr));
                        let active = cfg.accept_routes && !conflict;
                        if active {
                            active_subnet_pairs.push((cidr, ep));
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

        // 2. Select effective Exit Node (pinned preferred -> auto-failover to any online Exit Node).
        let mut chosen_exit: Option<(String, String, EndpointId)> = None;
        let mut exit_err: Option<String> = None;

        if let Some(ref preferred) = cfg.exit_node_id {
            if let Some((n, ep, adv_exit, _, _)) =
                raw_candidates.iter().find(|(n, _, _, _, _)| &n.node_id == preferred)
            {
                if n.online && *adv_exit {
                    chosen_exit = Some((n.node_id.clone(), n.name.clone(), *ep));
                } else if !cfg.auto_select_exit {
                    exit_err = Some(if !n.online {
                        format!("所选出口节点「{}」当前离线", n.name)
                    } else {
                        format!("所选节点「{}」尚未开启「本机作为出口节点」", n.name)
                    });
                }
            } else if !cfg.auto_select_exit {
                exit_err = Some("所选出口节点不在当前 Mesh 节点列表中".to_owned());
            }
        }
        if chosen_exit.is_none() && cfg.auto_select_exit {
            if let Some((n, ep, _, _, _)) = raw_candidates
                .iter()
                .find(|(n, _, adv_exit, _, _)| n.online && *adv_exit)
            {
                chosen_exit = Some((n.node_id.clone(), n.name.clone(), *ep));
            } else if cfg.exit_proxy_enabled {
                exit_err = Some(
                    "暂无其他设备开启「本机作为出口节点」（请先在目标机器的「网络管理」中开启）"
                        .to_owned(),
                );
            }
        }

        let effective_id = chosen_exit.as_ref().map(|(id, _, _)| id.clone());
        let candidates_view: Vec<ExitNodeCandidateView> = raw_candidates
            .into_iter()
            .map(|(n, _, adv_exit, allow_jump, adv_routes)| {
                let active = effective_id.as_deref() == Some(n.node_id.as_str());
                ExitNodeCandidateView {
                    node_id: n.node_id,
                    name: n.name,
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

        // 3. Hot-update ExitProxyRouter without dropping active connections.
        let bypass = ExitBypassPolicy::from_lines(
            cfg.bypass_lan,
            cfg.bypass_china_ips,
            &cfg.exclude_routes,
        )
        .unwrap_or_default();
        {
            let mut r = self.exit_router.write().unwrap_or_else(|e| e.into_inner());
            r.exit_peer = chosen_exit.as_ref().map(|(_, _, ep)| *ep);
            r.peer_names = peer_names;
            r.set_subnet_routes(active_subnet_pairs);
            r.bypass = bypass;
        }
        *self.effective_exit.write().unwrap_or_else(|e| e.into_inner()) =
            chosen_exit.map(|(id, name, _)| (id, name));
        *self.active_subnets.write().unwrap_or_else(|e| e.into_inner()) = subnet_views;
        *self.candidates.write().unwrap_or_else(|e| e.into_inner()) = candidates_view;

        // 4. Reconcile local mixed Exit/Subnet Proxy listener.
        let want_proxy = mesh_ready && dial.is_some() && cfg.exit_proxy_enabled;
        {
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
                    match MixedSocksHttpProxy::start_with_fallback_ports(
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
        }
        *self
            .exit_last_error
            .write()
            .unwrap_or_else(|e| e.into_inner()) = exit_err;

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
                        TcpForwardProxy::start(
                            Arc::clone(dial_fn),
                            peer,
                            &bind_addr,
                            host,
                            port,
                        )
                        .await
                        .map(ActiveJumpHandle::Tcp)
                    }
                    JumpRuleKind::Proxy => MixedSocksHttpProxy::start(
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
    }

    pub async fn shutdown_all(&self) {
        if let Some(old) = self.exit_proxy.lock().await.take() {
            old.proxy.shutdown().await;
        }
        let mut entries = self.jump_entries.lock().await;
        for (_, old) in entries.drain() {
            old.handle.shutdown().await;
        }
        *self.effective_exit.write().unwrap_or_else(|e| e.into_inner()) = None;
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
        let start_errors = self
            .jump_start_errors
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let online_map: HashMap<&str, (bool, &str)> = nodes
            .iter()
            .map(|n| (n.node_id.as_str(), (n.online, n.name.as_str())))
            .collect();

        let entries = self.jump_entries.lock().await;
        let jump_rules: Vec<MeshJumpRuleView> = persisted
            .jump_rules
            .into_iter()
            .map(|mut rule| {
                let (jump_node_online, live_name) = online_map
                    .get(rule.jump_node_id.as_str())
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

        let tun_exit_traffic = self.tun_exit_counters.snapshot();
        let last_error = self
            .exit_last_error
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .or_else(|| proxy_traffic.last_error.clone());

        MeshNetworkStatusView {
            ok: true,
            mesh_ready,
            self_node_id: self_node_id.to_owned(),
            config: persisted.exit,
            effective_exit_node_id: effective.as_ref().map(|(id, _)| id.clone()),
            effective_exit_node_name: effective.map(|(_, name)| name),
            proxy_active,
            proxy_addr,
            proxy_traffic,
            tun_exit_active,
            tun_exit_error,
            tun_exit_traffic,
            inbound_traffic,
            local_physical_subnets,
            available_exit_nodes,
            active_subnet_routes,
            jump_rules,
            last_error,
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
    }
}
