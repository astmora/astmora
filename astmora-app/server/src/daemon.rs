use std::{
    collections::{HashMap, VecDeque},
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};

use axum::http::{header, HeaderMap};
use base64::Engine;
use chrono::{DateTime, Duration, Utc};
use qrcode::{
    render::{svg, unicode},
    QrCode,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{config::ConfigStore, llm::AcpAgentInfo};

pub const INTERNAL_DAEMON_STATE_KEY: &str = "__astmora.daemon_state";
const DEFAULT_PAIR_TTL_SECS: u64 = 300;
const MAX_QR_URLS: usize = 6;
const PAIR_EXCHANGE_WINDOW_SECS: u64 = 60;
const PAIR_EXCHANGE_MAX_ATTEMPTS: usize = 15;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairedDeviceRecord {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub client_type: String,
    #[serde(default)]
    pub os: String,
    pub token_hash: String,
    pub created_at: String,
    #[serde(default)]
    pub last_seen_at: Option<String>,
    #[serde(default)]
    pub revoked: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DaemonPersistedState {
    pub daemon_id: String,
    pub name: String,
    #[serde(default)]
    pub public_urls: Vec<String>,
    #[serde(default)]
    pub require_remote_auth: bool,
    #[serde(default)]
    pub paired_devices: Vec<PairedDeviceRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonEndpointCandidate {
    pub url: String,
    pub kind: String,
    pub label: String,
}

fn default_env_name() -> String {
    "prod".to_owned()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DaemonInfoView {
    pub daemon_id: String,
    pub name: String,
    #[serde(default = "default_env_name")]
    pub env: String,
    pub version: String,
    pub os: String,
    pub arch: String,
    pub bind_addr: String,
    pub port: u16,
    pub workspace_root: String,
    pub endpoints: Vec<DaemonEndpointCandidate>,
    pub acp_agents: Vec<String>,
    pub web_access_running: bool,
    pub web_access_urls: Vec<String>,
    pub require_remote_auth: bool,
    pub paired_devices_count: usize,
    #[serde(default)]
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_handle: Option<String>,
    #[serde(default)]
    pub mesh_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_relay_url: Option<String>,
}

impl DaemonInfoView {
    pub fn apply_mesh_status(&mut self, mesh: &crate::mesh::MeshStatusView) {
        self.node_id = mesh.node_id.clone();
        self.hub_url = Some(mesh.hub_url.clone());
        self.account_handle = mesh.account_handle.clone();
        self.mesh_status = mesh.status.clone();
        self.mesh_relay_url = mesh.relay_url.clone();
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairedDevicePublicView {
    pub id: String,
    pub name: String,
    pub client_type: String,
    pub os: String,
    pub created_at: String,
    pub last_seen_at: Option<String>,
    pub revoked: bool,
}

impl From<&PairedDeviceRecord> for PairedDevicePublicView {
    fn from(r: &PairedDeviceRecord) -> Self {
        Self {
            id: r.id.clone(),
            name: r.name.clone(),
            client_type: r.client_type.clone(),
            os: r.os.clone(),
            created_at: r.created_at.clone(),
            last_seen_at: r.last_seen_at.clone(),
            revoked: r.revoked,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairingTicketView {
    pub daemon_id: String,
    pub name: String,
    pub code: String,
    pub expires_at: String,
    pub ttl_secs: u64,
    pub endpoints: Vec<DaemonEndpointCandidate>,
    pub pair_uri: String,
    pub qr_svg: String,
    pub qr_ascii: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PairExchangeRequest {
    pub code: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub client_type: String,
    #[serde(default)]
    pub os: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairExchangeResponse {
    pub daemon_id: String,
    pub daemon_name: String,
    pub device_id: String,
    pub device_token: String,
    pub endpoints: Vec<DaemonEndpointCandidate>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct UpdateDaemonAuthRequest {
    #[serde(default)]
    pub require_remote_auth: Option<bool>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub public_urls: Option<Vec<String>>,
}

struct PendingTicket {
    expires_at: DateTime<Utc>,
}

struct DaemonInner {
    persisted: DaemonPersistedState,
    workspace_root: PathBuf,
    bind_addr: String,
    port: u16,
    pending_tickets: HashMap<String, PendingTicket>,
    pair_exchange_attempts: HashMap<String, VecDeque<Instant>>,
}

#[derive(Clone)]
pub struct DaemonManager {
    inner: Arc<Mutex<DaemonInner>>,
    store: ConfigStore,
}

impl DaemonManager {
    pub fn new(store: ConfigStore, workspace_root: PathBuf, port: u16, bind_addr: String) -> Self {
        let mut persisted = store
            .load_internal_json::<DaemonPersistedState>(INTERNAL_DAEMON_STATE_KEY)
            .ok()
            .flatten()
            .unwrap_or_else(|| DaemonPersistedState {
                daemon_id: format!("dm_{}", &Uuid::new_v4().simple().to_string()[..16]),
                name: default_daemon_name(),
                public_urls: Vec::new(),
                require_remote_auth: true,
                paired_devices: Vec::new(),
            });

        let env_name = std::env::var("ASTMORA_DAEMON_NAME")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if let Some(name) = env_name {
            persisted.name = name;
        } else if persisted.name.trim().is_empty() {
            persisted.name = default_daemon_name();
        }
        if persisted.daemon_id.trim().is_empty() {
            persisted.daemon_id = format!("dm_{}", &Uuid::new_v4().simple().to_string()[..16]);
        }
        let env_public = env_public_urls();
        if !env_public.is_empty() {
            for u in env_public {
                if !persisted.public_urls.iter().any(|existing| existing == &u) {
                    persisted.public_urls.push(u);
                }
            }
        }
        let _ = store.save_internal_json(
            INTERNAL_DAEMON_STATE_KEY,
            "Persisted Daemon identity, endpoints and paired devices",
            &persisted,
        );

        Self {
            inner: Arc::new(Mutex::new(DaemonInner {
                persisted,
                workspace_root,
                bind_addr,
                port,
                pending_tickets: HashMap::new(),
                pair_exchange_attempts: HashMap::new(),
            })),
            store,
        }
    }

    pub fn check_pair_exchange_rate_limit(&self, client_key: &str) -> Result<(), String> {
        let now = Instant::now();
        let window = std::time::Duration::from_secs(PAIR_EXCHANGE_WINDOW_SECS);
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.pair_exchange_attempts.len() > 1024 {
            guard.pair_exchange_attempts.retain(|_, q| {
                while q.front().is_some_and(|t| now.duration_since(*t) > window) {
                    q.pop_front();
                }
                !q.is_empty()
            });
        }
        let q = guard
            .pair_exchange_attempts
            .entry(client_key.to_owned())
            .or_default();
        while q.front().is_some_and(|t| now.duration_since(*t) > window) {
            q.pop_front();
        }
        if q.len() >= PAIR_EXCHANGE_MAX_ATTEMPTS {
            return Err("配对尝试过于频繁，请 1 分钟后再试".into());
        }
        q.push_back(now);
        Ok(())
    }

    pub fn set_runtime_bind(&self, bind_addr: SocketAddr) {
        let mut guard = self.inner.lock().expect("daemon mutex poisoned");
        guard.bind_addr = bind_addr.to_string();
        guard.port = bind_addr.port();
    }

    pub fn loopback_port(&self) -> u16 {
        self.inner.lock().expect("daemon mutex poisoned").port
    }

    pub fn set_initial_overrides(&self, name: Option<String>, public_urls: Option<Vec<String>>) {
        let mut guard = self.inner.lock().expect("daemon mutex poisoned");
        let mut changed = false;
        if let Some(n) = name.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
            guard.persisted.name = n;
            changed = true;
        }
        if let Some(urls) = public_urls {
            let normalized = normalize_public_urls(urls);
            for u in normalized {
                if !guard.persisted.public_urls.contains(&u) {
                    guard.persisted.public_urls.push(u);
                    changed = true;
                }
            }
        }
        if changed {
            let _ = self.store.save_internal_json(
                INTERNAL_DAEMON_STATE_KEY,
                "Persisted Daemon identity, endpoints and paired devices",
                &guard.persisted,
            );
        }
    }

    pub fn info_view(
        &self,
        acp_agents: &[AcpAgentInfo],
        web_access_running: bool,
        web_access_urls: Vec<String>,
    ) -> DaemonInfoView {
        let guard = self.inner.lock().expect("daemon mutex poisoned");
        let endpoints = collect_endpoints(guard.port, &guard.persisted.public_urls);
        let available_acps: Vec<String> = acp_agents
            .iter()
            .filter(|a| a.available)
            .map(|a| a.id.clone())
            .collect();
        let active_devices = guard
            .persisted
            .paired_devices
            .iter()
            .filter(|d| !d.revoked)
            .count();

        DaemonInfoView {
            daemon_id: guard.persisted.daemon_id.clone(),
            name: guard.persisted.name.clone(),
            env: crate::launcher::resolve_runtime_env(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            os: astmora_control::host_platform().to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            bind_addr: guard.bind_addr.clone(),
            port: guard.port,
            workspace_root: guard.workspace_root.display().to_string(),
            endpoints,
            acp_agents: available_acps,
            web_access_running,
            web_access_urls,
            require_remote_auth: guard.persisted.require_remote_auth,
            paired_devices_count: active_devices,
            node_id: String::new(),
            hub_url: None,
            account_handle: None,
            mesh_status: "disabled".to_owned(),
            mesh_relay_url: None,
        }
    }

    pub fn create_pairing_ticket(
        &self,
        ttl_secs: Option<u64>,
    ) -> Result<PairingTicketView, String> {
        let ttl = ttl_secs.unwrap_or(DEFAULT_PAIR_TTL_SECS).clamp(30, 3600);
        let now = Utc::now();
        let expires_at = now + Duration::seconds(ttl as i64);
        let code = generate_pairing_code();

        let (daemon_id, name, endpoints) = {
            let mut guard = self.inner.lock().expect("daemon mutex poisoned");
            guard
                .pending_tickets
                .retain(|_, ticket| ticket.expires_at > now);
            guard
                .pending_tickets
                .insert(code.clone(), PendingTicket { expires_at });
            let endpoints = collect_endpoints(guard.port, &guard.persisted.public_urls);
            (
                guard.persisted.daemon_id.clone(),
                guard.persisted.name.clone(),
                endpoints,
            )
        };

        let mut qr_urls: Vec<String> = endpoints
            .iter()
            .filter(|e| e.kind != "loopback")
            .map(|e| e.url.clone())
            .take(MAX_QR_URLS)
            .collect();
        if qr_urls.is_empty() {
            qr_urls = endpoints
                .iter()
                .map(|e| e.url.clone())
                .take(MAX_QR_URLS)
                .collect();
        }
        let urls_json =
            serde_json::to_string(&qr_urls).map_err(|e| format!("serialize pairing urls: {e}"))?;
        let urls_b64 =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(urls_json.as_bytes());
        let pair_uri = format!(
            "astmora://pair?v=1&id={}&name={}&code={}&urls={}",
            percent_encode(&daemon_id),
            percent_encode(&name),
            percent_encode(&code),
            urls_b64
        );

        let qr = QrCode::new(pair_uri.as_bytes()).map_err(|e| format!("generate QR code: {e}"))?;
        let qr_svg = qr
            .render::<svg::Color<'_>>()
            .min_dimensions(220, 220)
            .dark_color(svg::Color("#111827"))
            .light_color(svg::Color("#ffffff"))
            .build();
        let qr_ascii = qr
            .render::<unicode::Dense1x2>()
            .dark_color(unicode::Dense1x2::Light)
            .light_color(unicode::Dense1x2::Dark)
            .quiet_zone(true)
            .build();

        Ok(PairingTicketView {
            daemon_id,
            name,
            code,
            expires_at: expires_at.to_rfc3339(),
            ttl_secs: ttl,
            endpoints,
            pair_uri,
            qr_svg,
            qr_ascii,
        })
    }

    pub fn exchange_pairing_code(
        &self,
        req: PairExchangeRequest,
    ) -> Result<PairExchangeResponse, String> {
        let code = req.code.trim().to_ascii_uppercase();
        if code.is_empty() {
            return Err("配对码不能为空".into());
        }
        let now = Utc::now();

        let mut guard = self.inner.lock().expect("daemon mutex poisoned");
        guard
            .pending_tickets
            .retain(|_, ticket| ticket.expires_at > now);
        let Some(ticket) = guard.pending_tickets.remove(&code) else {
            return Err("配对码无效或已使用".into());
        };
        if ticket.expires_at < now {
            return Err("配对码已过期，请重新生成".into());
        }

        let device_id = format!("dev_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let device_token = format!(
            "astm_dev_{}{}",
            Uuid::new_v4().simple(),
            &Uuid::new_v4().simple().to_string()[..16]
        );
        let token_hash = sha256_hex(&device_token);
        let device_name = {
            let trimmed = req.device_name.trim();
            if trimmed.is_empty() {
                "已配对设备".to_owned()
            } else {
                trimmed.chars().take(64).collect()
            }
        };
        let now_str = now.to_rfc3339();
        guard.persisted.paired_devices.push(PairedDeviceRecord {
            id: device_id.clone(),
            name: device_name,
            client_type: req.client_type.trim().to_owned(),
            os: req.os.trim().to_owned(),
            token_hash,
            created_at: now_str.clone(),
            last_seen_at: Some(now_str),
            revoked: false,
        });
        self.store
            .save_internal_json(
                INTERNAL_DAEMON_STATE_KEY,
                "Persisted Daemon identity, endpoints and paired devices",
                &guard.persisted,
            )
            .map_err(|e| format!("保存配对设备失败：{e}"))?;

        let all_endpoints = collect_endpoints(guard.port, &guard.persisted.public_urls);
        let mut endpoints: Vec<DaemonEndpointCandidate> = all_endpoints
            .iter()
            .filter(|e| e.kind != "loopback")
            .cloned()
            .collect();
        if endpoints.is_empty() {
            endpoints = all_endpoints;
        }
        Ok(PairExchangeResponse {
            daemon_id: guard.persisted.daemon_id.clone(),
            daemon_name: guard.persisted.name.clone(),
            device_id,
            device_token,
            endpoints,
        })
    }

    pub fn list_paired_devices(&self) -> (bool, Vec<PairedDevicePublicView>) {
        let guard = self.inner.lock().expect("daemon mutex poisoned");
        let list = guard
            .persisted
            .paired_devices
            .iter()
            .map(PairedDevicePublicView::from)
            .collect();
        (guard.persisted.require_remote_auth, list)
    }

    pub fn revoke_device(&self, id: &str) -> Result<bool, String> {
        let trimmed = id.trim();
        let mut guard = self.inner.lock().expect("daemon mutex poisoned");
        let before = guard.persisted.paired_devices.len();
        guard.persisted.paired_devices.retain(|d| d.id != trimmed);
        let removed = guard.persisted.paired_devices.len() < before;
        if removed {
            self.store
                .save_internal_json(
                    INTERNAL_DAEMON_STATE_KEY,
                    "Persisted Daemon identity, endpoints and paired devices",
                    &guard.persisted,
                )
                .map_err(|e| format!("保存设备列表失败：{e}"))?;
        }
        Ok(removed)
    }

    pub fn update_settings(
        &self,
        req: UpdateDaemonAuthRequest,
    ) -> Result<DaemonPersistedState, String> {
        let mut guard = self.inner.lock().expect("daemon mutex poisoned");
        if let Some(require) = req.require_remote_auth {
            guard.persisted.require_remote_auth = require;
        }
        if let Some(name) = req.name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                guard.persisted.name = trimmed.chars().take(64).collect();
            }
        }
        if let Some(urls) = req.public_urls {
            guard.persisted.public_urls = normalize_public_urls(urls);
        }
        self.store
            .save_internal_json(
                INTERNAL_DAEMON_STATE_KEY,
                "Persisted Daemon identity, endpoints and paired devices",
                &guard.persisted,
            )
            .map_err(|e| format!("保存 Daemon 配置失败：{e}"))?;
        Ok(guard.persisted.clone())
    }

    pub fn lan_http_origins(&self) -> Vec<String> {
        let guard = self.inner.lock().expect("daemon mutex poisoned");
        let bind = guard.bind_addr.trim();
        if bind.starts_with("127.") || bind.starts_with("[::1]") || bind.starts_with("localhost:") {
            return Vec::new();
        }
        collect_endpoints(guard.port, &[])
            .into_iter()
            .filter(|ep| ep.kind == "lan")
            .map(|ep| ep.url)
            .collect()
    }

    /// Strictly checks whether the request carries a valid, non-revoked paired `device_token`
    /// or the configured `ASTMORA_TOKEN` (regardless of `require_remote_auth`). Used by L1
    /// management endpoints to permit paired remote Attach clients while blocking unauthenticated
    /// LAN scanners.
    pub fn has_valid_paired_device_token(
        &self,
        headers: &HeaderMap,
        query: Option<&str>,
    ) -> bool {
        let Some(token) = extract_device_token(headers, query) else {
            return false;
        };
        if has_valid_static_api_token(&token) {
            return true;
        }
        let digest = sha256_hex(&token);
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .persisted
            .paired_devices
            .iter()
            .any(|dev| !dev.revoked && constant_time_eq(&dev.token_hash, &digest))
    }

    pub fn is_remote_authorized(
        &self,
        peer: Option<SocketAddr>,
        headers: &HeaderMap,
        query: Option<&str>,
    ) -> bool {
        if let Some(addr) = peer {
            if addr.ip().is_loopback() {
                return true;
            }
        } else {
            // In-process oneshot tests / internal calls without TCP peer info stay open.
            return true;
        }

        let candidate = extract_device_token(headers, query);
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.persisted.require_remote_auth {
            return true;
        }
        let Some(token) = candidate else {
            return false;
        };
        if has_valid_static_api_token(&token) {
            return true;
        }
        let digest = sha256_hex(&token);
        let now_str = Utc::now().to_rfc3339();
        for dev in &mut guard.persisted.paired_devices {
            if !dev.revoked && constant_time_eq(&dev.token_hash, &digest) {
                dev.last_seen_at = Some(now_str);
                return true;
            }
        }
        false
    }
}

fn has_valid_static_api_token(candidate: &str) -> bool {
    let Ok(expected) = std::env::var("ASTMORA_TOKEN") else {
        return false;
    };
    let expected = expected.trim();
    if expected.is_empty() {
        return false;
    }
    constant_time_eq(expected, candidate.trim())
}

fn default_daemon_name() -> String {
    if let Ok(explicit) = std::env::var("ASTMORA_DAEMON_NAME") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(host) = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")) {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    #[cfg(target_os = "linux")]
    if let Ok(raw) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    "astmora-host".to_owned()
}

fn env_public_urls() -> Vec<String> {
    let raw = std::env::var("ASTMORA_PUBLIC_URLS").unwrap_or_default();
    normalize_public_urls(raw.split(',').map(str::to_owned).collect())
}

fn normalize_public_urls(urls: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for raw in urls {
        let clean = raw.trim().trim_end_matches('/').to_owned();
        if (clean.starts_with("http://") || clean.starts_with("https://")) && !out.contains(&clean)
        {
            out.push(clean);
        }
    }
    out
}

fn is_ignored_virtual_iface(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("astmora") {
        return false;
    }
    lower.starts_with("docker")
        || lower.starts_with("br-")
        || lower.starts_with("veth")
        || lower.starts_with("virbr")
        || lower.starts_with("cni")
        || lower.starts_with("flannel")
        || lower.starts_with("podman")
        || lower.starts_with("tun")
        || lower.starts_with("tap")
        || lower.starts_with("utun")
        || lower.starts_with("wg")
        || lower.starts_with("tailscale")
        || lower.starts_with("easytier")
        || lower.starts_with("zerotier")
        || lower.starts_with("zt")
        || lower.starts_with("clash")
        || lower.starts_with("mihomo")
        || lower.starts_with("singbox")
        || lower.starts_with("sing-box")
        || lower.starts_with("xray")
        || lower.starts_with("v2ray")
        || lower.starts_with("warp")
}

fn kind_rank(kind: &str) -> u8 {
    match kind {
        "loopback" => 0,
        "lan" => 1,
        "mesh" => 2,
        "public" => 3,
        _ => 4,
    }
}

fn ip_priority(ip: Ipv4Addr) -> u8 {
    let [a, b, _, _] = ip.octets();
    if a == 192 && b == 168 {
        0
    } else if a == 10 {
        1
    } else if a == 172 && (16..=31).contains(&b) {
        2
    } else {
        3
    }
}

fn iface_kind_rank(name: &str) -> u8 {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("eth")
        || lower.starts_with("enp")
        || lower.starts_with("eno")
        || lower.starts_with("ens")
        || lower.starts_with("enx")
        || lower.starts_with("em")
        || lower.starts_with("bond")
        || lower.starts_with("team")
        || lower.starts_with("br")
        || lower.contains("ethernet")
        || lower.contains("以太网")
    {
        0
    } else if lower.starts_with("wl")
        || lower.contains("wi-fi")
        || lower.contains("wifi")
        || lower.contains("wireless")
        || lower.contains("wlan")
    {
        2
    } else {
        1
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LinuxRouteEntry {
    iface: String,
    dest: u32,
    mask: u32,
    metric: u32,
}

#[derive(Clone, Debug)]
struct NetIfaceCandidate {
    ip: Ipv4Addr,
    netmask: Ipv4Addr,
    iface_name: String,
    is_down: bool,
}

fn parse_linux_proc_net_route(raw: &str) -> Vec<LinuxRouteEntry> {
    let mut routes = Vec::new();
    for line in raw.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 8 {
            continue;
        }
        let Ok(flags) = u32::from_str_radix(cols[3], 16) else {
            continue;
        };
        // RTF_UP = 0x1
        if (flags & 0x1) == 0 {
            continue;
        }
        let Ok(dest_raw) = u32::from_str_radix(cols[1], 16) else {
            continue;
        };
        let Ok(mask_raw) = u32::from_str_radix(cols[7], 16) else {
            continue;
        };
        let Ok(metric) = cols[6].parse::<u32>() else {
            continue;
        };
        let dest = u32::from(Ipv4Addr::from(dest_raw.to_ne_bytes()));
        let mask = u32::from(Ipv4Addr::from(mask_raw.to_ne_bytes()));
        routes.push(LinuxRouteEntry {
            iface: cols[0].to_owned(),
            dest,
            mask,
            metric,
        });
    }
    routes
}

fn read_linux_routes() -> Vec<LinuxRouteEntry> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(raw) = std::fs::read_to_string("/proc/net/route") {
            return parse_linux_proc_net_route(&raw);
        }
    }
    Vec::new()
}

fn is_linux_iface_down(iface_name: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        let path = format!("/sys/class/net/{iface_name}/operstate");
        if let Ok(state) = std::fs::read_to_string(path) {
            return matches!(
                state.trim().to_ascii_lowercase().as_str(),
                "down" | "dormant" | "notpresent" | "lowerlayerdown"
            );
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = iface_name;
    false
}

fn route_metric_for_candidate(
    iface_name: &str,
    ip: Ipv4Addr,
    routes: &[LinuxRouteEntry],
) -> u32 {
    let ip_u32 = u32::from(ip);
    let mut best_link: Option<(u32, u32)> = None;
    let mut best_default: Option<u32> = None;
    for r in routes {
        if r.iface != iface_name {
            continue;
        }
        if r.dest == 0 && r.mask == 0 {
            best_default = Some(best_default.map_or(r.metric, |cur| cur.min(r.metric)));
            continue;
        }
        if (ip_u32 & r.mask) == (r.dest & r.mask) {
            let prefix = r.mask.count_ones();
            best_link = match best_link {
                None => Some((prefix, r.metric)),
                Some((cur_p, cur_m)) if prefix > cur_p || (prefix == cur_p && r.metric < cur_m) => {
                    Some((prefix, r.metric))
                }
                existing => existing,
            };
        }
    }
    if let Some((_, metric)) = best_link {
        metric
    } else if let Some(metric) = best_default {
        metric
    } else {
        u32::MAX
    }
}

fn is_mesh_interface(ip: Ipv4Addr, iface_name: &str) -> bool {
    let ip_str = ip.to_string();
    iface_name.to_ascii_lowercase().starts_with("astmora")
        || ip_str.starts_with("10.123.45.")
        || ip_str.starts_with("100.88.")
}

fn select_net_endpoints(
    candidates: Vec<NetIfaceCandidate>,
    routes: &[LinuxRouteEntry],
    port: u16,
) -> Vec<DaemonEndpointCandidate> {
    let mut filtered: Vec<NetIfaceCandidate> = Vec::new();
    for c in candidates {
        if c.is_down
            || is_ignored_virtual_iface(&c.iface_name)
            || c.ip.is_loopback()
            || c.ip.is_link_local()
            || c.ip.is_unspecified()
        {
            continue;
        }
        if !filtered.iter().any(|existing| existing.ip == c.ip) {
            filtered.push(c);
        }
    }

    filtered.sort_by_key(|c| {
        let mesh = is_mesh_interface(c.ip, &c.iface_name);
        let metric = route_metric_for_candidate(&c.iface_name, c.ip, routes);
        (
            if mesh { 1u8 } else { 0u8 },
            ip_priority(c.ip),
            metric,
            iface_kind_rank(&c.iface_name),
            c.ip,
        )
    });

    // On multi-homed hosts (e.g. Ethernet enp6s0 metric 50 + Wi-Fi wlan0 metric 600 on the same
    // 192.168.31.0/24 subnet), reply traffic always leaves via the lowest-metric interface, making
    // the shadowed secondary IP asymmetric and prone to TCP SYN/101 stalls. Keep only the single
    // winning interface per LAN subnet.
    let mut kept_lan_subnets: Vec<(u32, u32)> = Vec::new();
    let mut out = Vec::new();
    for c in filtered {
        let is_mesh = is_mesh_interface(c.ip, &c.iface_name);
        if !is_mesh {
            let ip_u32 = u32::from(c.ip);
            let mask_u32 = {
                let m = u32::from(c.netmask);
                if m == 0 {
                    u32::from(Ipv4Addr::new(255, 255, 255, 0))
                } else {
                    m
                }
            };
            let shadowed = kept_lan_subnets
                .iter()
                .any(|&(kept_net, kept_mask)| (ip_u32 & kept_mask) == kept_net);
            if shadowed {
                continue;
            }
            kept_lan_subnets.push((ip_u32 & mask_u32, mask_u32));
        }

        let (kind, label) = if is_mesh {
            ("mesh".to_owned(), "Astmora Mesh".to_owned())
        } else {
            ("lan".to_owned(), "局域网".to_owned())
        };
        let url = format!("http://{}:{port}", c.ip);
        if !out.iter().any(|e: &DaemonEndpointCandidate| e.url == url) {
            out.push(DaemonEndpointCandidate { url, kind, label });
        }
    }
    out
}

pub fn collect_endpoints(port: u16, public_urls: &[String]) -> Vec<DaemonEndpointCandidate> {
    let mut out = vec![DaemonEndpointCandidate {
        url: format!("http://127.0.0.1:{port}"),
        kind: "loopback".to_owned(),
        label: "本机".to_owned(),
    }];

    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        let routes = read_linux_routes();
        let mut candidates = Vec::new();
        for iface in ifaces {
            if iface.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = iface.addr {
                let is_down = is_linux_iface_down(&iface.name);
                candidates.push(NetIfaceCandidate {
                    ip: v4.ip,
                    netmask: v4.netmask,
                    iface_name: iface.name,
                    is_down,
                });
            }
        }
        for ep in select_net_endpoints(candidates, &routes, port) {
            if !out.iter().any(|e| e.url == ep.url) {
                out.push(ep);
            }
        }
    }

    for pub_url in normalize_public_urls(public_urls.to_vec()) {
        if !out.iter().any(|e| e.url == pub_url) {
            out.push(DaemonEndpointCandidate {
                url: pub_url,
                kind: "public".to_owned(),
                label: "公网".to_owned(),
            });
        }
    }

    out.sort_by_key(|e| kind_rank(&e.kind));
    out
}

fn generate_pairing_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let bytes = Uuid::new_v4().into_bytes();
    let mut out = String::with_capacity(8);
    for b in bytes.iter().take(8) {
        let idx = (*b as usize) % ALPHABET.len();
        out.push(ALPHABET[idx] as char);
    }
    out
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn extract_device_token(headers: &HeaderMap, query: Option<&str>) -> Option<String> {
    if let Some(val) = headers
        .get("x-astmora-device-token")
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(bearer) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
        {
            let trimmed = bearer.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    if let Some(q) = query {
        for pair in q.split('&') {
            let mut iter = pair.splitn(2, '=');
            let k = iter.next().unwrap_or("");
            let v = iter.next().unwrap_or("");
            if (k == "device_token" || k == "token") && !v.trim().is_empty() {
                return Some(v.trim().to_owned());
            }
        }
    }
    if let Some(cookie_hdr) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
        for part in cookie_hdr.split(';') {
            let mut iter = part.trim().splitn(2, '=');
            let k = iter.next().unwrap_or("").trim();
            let v = iter.next().unwrap_or("").trim();
            if k == "astmora_device_token" && !v.is_empty() {
                return Some(v.to_owned());
            }
        }
    }
    None
}

/// Sanitized runtime discovery file written to `$ASTMORA_HOME/daemon.runtime.json` so local
/// `astmora-core attach` / `resume` CLI clients auto-discover the live daemon without secrets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonRuntimeInfo {
    pub pid: u32,
    pub origin: String,
    pub bind_addr: String,
    pub workspace_root: String,
    pub started_at: String,
    pub version: String,
    pub git_sha: String,
}

pub fn daemon_runtime_file_path(home: &std::path::Path) -> PathBuf {
    home.join("daemon.runtime.json")
}

pub fn write_daemon_runtime_info(
    home: &std::path::Path,
    info: &DaemonRuntimeInfo,
) -> Result<PathBuf, String> {
    let path = daemon_runtime_file_path(home);
    astmora_core::domain::atomic_write_json(&path, info)
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

pub fn read_daemon_runtime_info(home: &std::path::Path) -> Option<DaemonRuntimeInfo> {
    let raw = std::fs::read_to_string(daemon_runtime_file_path(home)).ok()?;
    serde_json::from_str::<DaemonRuntimeInfo>(&raw).ok()
}

pub fn remove_daemon_runtime_info_if_pid(home: &std::path::Path, pid: u32) {
    let path = daemon_runtime_file_path(home);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return;
    };
    if let Ok(info) = serde_json::from_str::<DaemonRuntimeInfo>(&raw) {
        if info.pid == pid {
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod runtime_discovery_tests {
    use super::*;

    #[test]
    fn daemon_runtime_info_roundtrips_without_secrets_and_cleans_by_pid() {
        let tmp = tempfile::tempdir().unwrap();
        let info = DaemonRuntimeInfo {
            pid: 4242,
            origin: "http://127.0.0.1:9455".into(),
            bind_addr: "127.0.0.1:9455".into(),
            workspace_root: "/tmp/ws".into(),
            started_at: Utc::now().to_rfc3339(),
            version: "0.1.0".into(),
            git_sha: "abc1234".into(),
        };
        let written = write_daemon_runtime_info(tmp.path(), &info).unwrap();
        let raw = std::fs::read_to_string(&written).unwrap();
        assert!(!raw.contains("token"));
        assert!(!raw.contains("secret"));
        let loaded = read_daemon_runtime_info(tmp.path()).unwrap();
        assert_eq!(loaded, info);

        remove_daemon_runtime_info_if_pid(tmp.path(), 9999);
        assert!(written.exists());
        remove_daemon_runtime_info_if_pid(tmp.path(), 4242);
        assert!(!written.exists());
    }

    #[test]
    fn select_net_endpoints_prefers_lowest_metric_wired_and_drops_asymmetric_same_subnet_wifi() {
        let proc_route = "\
Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT
enp6s0\t00000000\t011FA8C0\t0003\t0\t0\t50\t00000000\t0\t0\t0
wlan0\t00000000\t011FA8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0
enp6s0\t001FA8C0\t00000000\t0001\t0\t0\t50\t00FFFFFF\t0\t0\t0
wlan0\t001FA8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0
";
        let routes = parse_linux_proc_net_route(proc_route);
        let mask24 = Ipv4Addr::new(255, 255, 255, 0);
        let candidates = vec![
            NetIfaceCandidate {
                ip: Ipv4Addr::new(192, 168, 31, 5),
                netmask: mask24,
                iface_name: "wlan0".into(),
                is_down: false,
            },
            NetIfaceCandidate {
                ip: Ipv4Addr::new(192, 168, 31, 110),
                netmask: mask24,
                iface_name: "enp6s0".into(),
                is_down: false,
            },
            NetIfaceCandidate {
                ip: Ipv4Addr::new(10, 0, 0, 110),
                netmask: mask24,
                iface_name: "tun0".into(),
                is_down: false,
            },
            NetIfaceCandidate {
                ip: Ipv4Addr::new(172, 31, 254, 1),
                netmask: Ipv4Addr::new(255, 255, 255, 252),
                iface_name: "xray0".into(),
                is_down: false,
            },
            NetIfaceCandidate {
                ip: Ipv4Addr::new(10, 123, 45, 1),
                netmask: mask24,
                iface_name: "astmora0".into(),
                is_down: false,
            },
        ];

        let eps = select_net_endpoints(candidates, &routes, 8000);
        let lan: Vec<&str> = eps
            .iter()
            .filter(|e| e.kind == "lan")
            .map(|e| e.url.as_str())
            .collect();
        let mesh: Vec<&str> = eps
            .iter()
            .filter(|e| e.kind == "mesh")
            .map(|e| e.url.as_str())
            .collect();
        assert_eq!(lan, vec!["http://192.168.31.110:8000"]);
        assert_eq!(mesh, vec!["http://10.123.45.1:8000"]);
    }

    #[test]
    fn select_net_endpoints_keeps_distinct_subnets_and_skips_down_ethernet() {
        let mask24 = Ipv4Addr::new(255, 255, 255, 0);
        let candidates = vec![
            NetIfaceCandidate {
                ip: Ipv4Addr::new(192, 168, 31, 110),
                netmask: mask24,
                iface_name: "enp6s0".into(),
                is_down: true,
            },
            NetIfaceCandidate {
                ip: Ipv4Addr::new(192, 168, 31, 5),
                netmask: mask24,
                iface_name: "wlan0".into(),
                is_down: false,
            },
            NetIfaceCandidate {
                ip: Ipv4Addr::new(192, 168, 50, 10),
                netmask: mask24,
                iface_name: "eth1".into(),
                is_down: false,
            },
        ];

        let eps = select_net_endpoints(candidates, &[], 8000);
        let lan: Vec<&str> = eps
            .iter()
            .filter(|e| e.kind == "lan")
            .map(|e| e.url.as_str())
            .collect();
        assert_eq!(
            lan,
            vec!["http://192.168.50.10:8000", "http://192.168.31.5:8000"]
        );
    }
}
