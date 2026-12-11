use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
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
    pub moralink_asset_id: Option<String>,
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
                require_remote_auth: false,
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
            })),
            store,
        }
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
        let (endpoints, moralink_asset_id) =
            collect_endpoints(guard.port, &guard.persisted.public_urls);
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
            moralink_asset_id,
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

    /// Stable per-device branch slug used for multi-branch Triad plugin auto-releases
    /// (e.g. `astmora-node-0cb26e23` -> branch `device/astmora-node-0cb26e23`).
    pub fn device_branch_slug(&self) -> String {
        let guard = self.inner.lock().expect("daemon mutex poisoned");
        crate::triad::plugin_release::build_device_branch_slug(
            &guard.persisted.name,
            &guard.persisted.daemon_id,
        )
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
            let (endpoints, _) = collect_endpoints(guard.port, &guard.persisted.public_urls);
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

        let (all_endpoints, _) = collect_endpoints(guard.port, &guard.persisted.public_urls);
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
        let mut guard = self.inner.lock().expect("daemon mutex poisoned");
        if !guard.persisted.require_remote_auth {
            return true;
        }
        let Some(token) = candidate else {
            return false;
        };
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

fn default_daemon_name() -> String {
    if let Ok(explicit) = std::env::var("ASTMORA_DAEMON_NAME") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Some(node) = read_local_moralink_node() {
        if let Some(name) = node.node_name.filter(|s| !s.trim().is_empty()) {
            return name;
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

#[derive(Deserialize)]
struct LocalMoraLinkNodeJson {
    #[serde(default)]
    node_name: Option<String>,
    #[serde(default)]
    virtual_ip: Option<String>,
    #[serde(default)]
    primary_asset_id: Option<String>,
}

fn read_local_moralink_node() -> Option<LocalMoraLinkNodeJson> {
    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        candidates.push(PathBuf::from(home).join(".local/share/astmora-link/node/node.json"));
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        candidates.push(PathBuf::from(xdg).join("astmora-link/node/node.json"));
    }
    if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local_app).join("astmora-link/node/node.json"));
    }
    for path in candidates {
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(parsed) = serde_json::from_str::<LocalMoraLinkNodeJson>(&raw) {
                return Some(parsed);
            }
        }
    }
    None
}

fn is_ignored_virtual_iface(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("docker")
        || lower.starts_with("br-")
        || lower.starts_with("veth")
        || lower.starts_with("virbr")
        || lower.starts_with("cni")
        || lower.starts_with("flannel")
        || lower.starts_with("podman")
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

pub fn collect_endpoints(
    port: u16,
    public_urls: &[String],
) -> (Vec<DaemonEndpointCandidate>, Option<String>) {
    let moralink_node = read_local_moralink_node();
    let moralink_vip = moralink_node
        .as_ref()
        .and_then(|n| n.virtual_ip.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let moralink_asset_id = moralink_node
        .as_ref()
        .and_then(|n| n.primary_asset_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut out = vec![DaemonEndpointCandidate {
        url: format!("http://127.0.0.1:{port}"),
        kind: "loopback".to_owned(),
        label: "本机".to_owned(),
    }];

    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        let mut net_entries: Vec<(Ipv4Addr, String)> = Vec::new();
        for iface in ifaces {
            if iface.is_loopback() || is_ignored_virtual_iface(&iface.name) {
                continue;
            }
            if let IpAddr::V4(v4) = iface.ip() {
                if v4.is_loopback() || v4.is_link_local() || v4.is_unspecified() {
                    continue;
                }
                if !net_entries.iter().any(|(existing, _)| *existing == v4) {
                    net_entries.push((v4, iface.name));
                }
            }
        }
        net_entries.sort_by_key(|(ip, _)| (ip_priority(*ip), *ip));

        for (ip, iface_name) in net_entries {
            let ip_str = ip.to_string();
            let is_mesh = moralink_vip.as_deref() == Some(ip_str.as_str())
                || iface_name.to_ascii_lowercase().contains("moralink")
                || ip_str.starts_with("10.123.45.");
            let (kind, label) = if is_mesh {
                ("mesh".to_owned(), "MoraLink".to_owned())
            } else {
                ("lan".to_owned(), "局域网".to_owned())
            };
            let url = format!("http://{ip_str}:{port}");
            if !out.iter().any(|e| e.url == url) {
                out.push(DaemonEndpointCandidate { url, kind, label });
            }
        }
    }

    if let Some(vip) = moralink_vip {
        let url = format!("http://{vip}:{port}");
        if !out.iter().any(|e| e.url == url) {
            out.push(DaemonEndpointCandidate {
                url,
                kind: "mesh".to_owned(),
                label: "MoraLink".to_owned(),
            });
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
    (out, moralink_asset_id)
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
}
