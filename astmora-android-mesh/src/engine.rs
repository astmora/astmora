use std::{
    collections::{BTreeMap, HashMap},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use astmora_mesh::{
    mesh_forward_handler, parse_advertise_subnets, probe_forward_target,
    proto::{
        AuthResponse, CreateMeshGroupInviteRequest, CreatePairInviteRequest, DeviceCapabilitiesDto,
        EmailCodeLoginRequest, MeshGroupInviteView, MeshGroupView, NodeSummary, OAuthPollRequest,
        OAuthStartRequest, PeerRelation, RegisterAccountRequest, RegisterDeviceRequest,
        SendEmailCodeRequest,
    },
    EndpointId, ExitBypassPolicy, ExitProxyRouter, ForwardDialFn, ForwardPurpose,
    ForwardServerPolicy, HubClient, Ipv4Cidr, LoopbackTunnel, MeshNode, MeshNodeConfig,
    MeshPairUri, MixedProxyMode, MixedSocksHttpProxy, PairInviteMode, PingReport, TcpForwardProxy,
    TrafficCounters, TrafficSnapshot, TunStatusSnapshot, Url, ASTMORA_MESH_DEFAULT_TUN_NAME,
    ASTMORA_MESH_TUN_MTU, ASTMORA_MESH_VIRTUAL_NET_CIDR, DEFAULT_EXIT_PROXY_PORT,
};
#[cfg(unix)]
use crate::vpn_stack::{start_vpn_stack_with_raw_fd, VpnStackHandle};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{Mutex as AsyncMutex, RwLock, watch};
use tracing::{info, warn};
use uuid::Uuid;

pub const DEFAULT_EMBEDDED_HUB_URL: &str = astmora_mesh::DEFAULT_OFFICIAL_HUB_URL;
pub const DEFAULT_EMBEDDED_PORT: u16 = 18765;

const ANONYMOUS_MODE_DISABLED_MSG: &str =
    "已关闭免账号匿名模式，请先登录或注册 Astmora 账号后再使用";

fn extract_handle_from_account_group_name(name: &str) -> Option<String> {
    let trimmed = name.trim();
    for (open, close) in [("（@", '）'), ("(@", ')')] {
        if let Some(start) = trimmed.find(open) {
            let rest = &trimmed[start + open.len()..];
            if let Some(end) = rest.find(close) {
                let candidate = rest[..end].trim();
                if !candidate.is_empty() && !candidate.starts_with("anon_") {
                    return Some(candidate.to_owned());
                }
            }
        }
    }
    None
}

fn default_true() -> bool {
    true
}

fn default_local_bind() -> String {
    "127.0.0.1".to_owned()
}

fn default_exit_proxy_port() -> u16 {
    DEFAULT_EXIT_PROXY_PORT
}

fn default_exit_rtt_threshold_ms() -> u32 {
    1500
}

#[cfg(unix)]
pub(crate) struct RawFdGuard(Option<std::os::fd::RawFd>);

#[cfg(unix)]
impl RawFdGuard {
    pub(crate) fn new(fd: std::os::fd::RawFd) -> Self {
        if fd >= 0 {
            Self(Some(fd))
        } else {
            Self(None)
        }
    }

    pub(crate) fn take(&mut self) -> Option<std::os::fd::RawFd> {
        self.0.take()
    }
}

#[cfg(unix)]
impl Drop for RawFdGuard {
    fn drop(&mut self) {
        if let Some(fd) = self.0.take() {
            if fd >= 0 {
                unsafe {
                    libc::close(fd);
                }
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PersistedMeshState {
    #[serde(default)]
    pub hub_url: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub account_id: String,
    #[serde(default)]
    pub account_handle: String,
    #[serde(default)]
    pub account_email: String,
    #[serde(default)]
    pub account_display_name: String,
    #[serde(default)]
    pub account_avatar_url: String,
    #[serde(default)]
    pub auth_mode: String,
    #[serde(default)]
    pub session_token: String,
    #[serde(default)]
    pub access_key: String,
    #[serde(default)]
    pub mesh_ip: String,
}

impl Default for PersistedMeshState {
    fn default() -> Self {
        Self {
            hub_url: String::new(),
            device_name: "Android".to_owned(),
            account_id: String::new(),
            account_handle: String::new(),
            account_email: String::new(),
            account_display_name: String::new(),
            account_avatar_url: String::new(),
            auth_mode: "none".to_owned(),
            session_token: String::new(),
            access_key: String::new(),
            mesh_ip: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitNetworkConfig {
    #[serde(default)]
    pub advertise_exit: bool,
    #[serde(default)]
    pub advertise_routes: Vec<String>,
    #[serde(default = "default_true")]
    pub accept_routes: bool,
    #[serde(default = "default_true")]
    pub allow_jump_lan: bool,
    #[serde(default)]
    pub exit_proxy_enabled: bool,
    #[serde(default = "default_local_bind")]
    pub exit_proxy_bind: String,
    #[serde(default = "default_exit_proxy_port")]
    pub exit_proxy_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_node_id: Option<String>,
    #[serde(default = "default_true")]
    pub auto_select_exit: bool,
    #[serde(default = "default_true")]
    pub exit_health_failover: bool,
    #[serde(default = "default_exit_rtt_threshold_ms")]
    pub exit_rtt_threshold_ms: u32,
    #[serde(default = "default_true")]
    pub bypass_lan: bool,
    #[serde(default = "default_true")]
    pub bypass_china_ips: bool,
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
            exit_proxy_bind: default_local_bind(),
            exit_proxy_port: default_exit_proxy_port(),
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

fn deserialize_double_option<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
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
    pub exit_proxy_bind: Option<String>,
    #[serde(default)]
    pub exit_proxy_port: Option<u16>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub exit_node_id: Option<Option<String>>,
    #[serde(default)]
    pub auto_select_exit: Option<bool>,
    #[serde(default)]
    pub exit_health_failover: Option<bool>,
    #[serde(default)]
    pub exit_rtt_threshold_ms: Option<u32>,
    #[serde(default)]
    pub bypass_lan: Option<bool>,
    #[serde(default)]
    pub bypass_china_ips: Option<bool>,
    #[serde(default)]
    pub exclude_routes: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JumpRuleConfig {
    pub id: String,
    pub name: String,
    #[serde(default = "default_jump_kind")]
    pub kind: String,
    pub jump_node_id: String,
    #[serde(default)]
    pub jump_node_name: String,
    #[serde(default = "default_local_bind")]
    pub local_bind: String,
    pub local_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_port: Option<u16>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_jump_kind() -> String {
    "tcp_forward".to_owned()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PersistedNetworkState {
    #[serde(default)]
    exit: ExitNetworkConfig,
    #[serde(default)]
    jump_rules: Vec<JumpRuleConfig>,
}

struct ActiveTunnel {
    node_id: String,
    local_url: String,
    ws_url: String,
    opened_at: String,
    _handle: LoopbackTunnel,
}

enum JumpProxyRunner {
    Tcp(TcpForwardProxy),
    Socks(MixedSocksHttpProxy),
}

impl JumpProxyRunner {
    fn local_addr(&self) -> SocketAddr {
        match self {
            Self::Tcp(p) => p.local_addr(),
            Self::Socks(p) => p.local_addr(),
        }
    }
    fn snapshot(&self) -> TrafficSnapshot {
        match self {
            Self::Tcp(p) => p.snapshot(),
            Self::Socks(p) => p.snapshot(),
        }
    }
    fn is_alive(&self) -> bool {
        match self {
            Self::Tcp(p) => p.is_alive(),
            Self::Socks(p) => p.is_alive(),
        }
    }
    async fn shutdown(self) {
        match self {
            Self::Tcp(p) => p.shutdown().await,
            Self::Socks(p) => p.shutdown().await,
        }
    }
}

struct ActiveJumpProxy {
    signature: String,
    runner: JumpProxyRunner,
}

struct EngineRuntime {
    persisted: PersistedMeshState,
    network: PersistedNetworkState,
    status: String,
    last_error: String,
    /// Custom direct-bypass lines that could not be parsed and were dropped when the
    /// persisted config was loaded; surfaced so a rule the user believes is active is
    /// never silently ignored.
    bypass_rule_errors: Vec<String>,
    node: Option<Arc<MeshNode>>,
    #[cfg(unix)]
    tun: Option<VpnStackHandle>,
    tun_generation: u64,
    tun_interface_name: String,
    tun_last_error: String,
    tunnels: HashMap<String, ActiveTunnel>,
    cached_nodes: Vec<NodeSummary>,
    exit_proxy: Option<(String, MixedSocksHttpProxy)>,
    exit_proxy_error: String,
    jump_proxies: HashMap<String, ActiveJumpProxy>,
    jump_errors: HashMap<String, String>,
    effective_exit: Option<(String, String)>,
}

pub struct AndroidMeshEngine {
    data_dir: PathBuf,
    identity: astmora_mesh::DeviceKeypair,
    /// Strict lock acquisition order to prevent deadlocks:
    /// `node_lifecycle_lock` -> `tun_lock` -> `reconcile_lock` -> `runtime`.
    node_lifecycle_lock: AsyncMutex<()>,
    tun_lock: AsyncMutex<()>,
    reconcile_lock: AsyncMutex<()>,
    runtime: RwLock<EngineRuntime>,
    exit_router: Arc<std::sync::RwLock<ExitProxyRouter>>,
    forward_policy: Arc<std::sync::RwLock<ForwardServerPolicy>>,
    inbound_counters: Arc<TrafficCounters>,
    tun_exit_counters: Arc<TrafficCounters>,
}

pub struct EmbeddedServerHandle {
    pub engine: Arc<AndroidMeshEngine>,
    pub bound_addr: SocketAddr,
    pub(crate) auth_token: String,
    pub(crate) stop_tx: watch::Sender<bool>,
}

impl EmbeddedServerHandle {
    pub fn port(&self) -> u16 {
        self.bound_addr.port()
    }

    pub fn auth_token(&self) -> &str {
        &self.auth_token
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }
}

impl AndroidMeshEngine {
    pub fn open(data_dir: PathBuf, default_device_name: &str) -> Result<Arc<Self>, String> {
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| format!("failed to create mesh data dir {}: {e}", data_dir.display()))?;
        let identity = astmora_mesh::identity::load_or_create_at(&data_dir)
            .map_err(|e| format!("failed to load or create mesh identity: {e}"))?;

        let mut persisted = load_json::<PersistedMeshState>(&data_dir.join("mesh_state.json"))
            .unwrap_or_default();
        if persisted.device_name.trim().is_empty() || persisted.device_name == "Android" {
            let clean = default_device_name.trim();
            if !clean.is_empty() {
                persisted.device_name = clean.to_owned();
            }
        }
        let network = load_json::<PersistedNetworkState>(&data_dir.join("network_state.json"))
            .unwrap_or_default();

        let policy = build_forward_policy(&network.exit);
        // Parse leniently: one unsupported legacy line must drop only that line, never the
        // whole DIRECT policy (the previous behaviour silently reset it to the default,
        // re-routing the user's excluded traffic through the Exit Node).
        let (bypass, bypass_rule_errors) = ExitBypassPolicy::from_lines_lenient(
            network.exit.bypass_lan,
            network.exit.bypass_china_ips,
            &network.exit.exclude_routes,
        );
        for err in &bypass_rule_errors {
            warn!("自定义直连排除规则无效，已忽略该行：{err}");
        }
        let router = ExitProxyRouter {
            exit_peer: None,
            peer_names: HashMap::new(),
            subnet_routes: Vec::new(),
            bypass,
            ..ExitProxyRouter::default()
        };

        Ok(Arc::new(Self {
            data_dir,
            identity,
            node_lifecycle_lock: AsyncMutex::new(()),
            tun_lock: AsyncMutex::new(()),
            reconcile_lock: AsyncMutex::new(()),
            runtime: RwLock::new(EngineRuntime {
                persisted,
                network,
                status: "disabled".to_owned(),
                last_error: String::new(),
                bypass_rule_errors,
                node: None,
                #[cfg(unix)]
                tun: None,
                tun_generation: 0,
                tun_interface_name: ASTMORA_MESH_DEFAULT_TUN_NAME.to_owned(),
                tun_last_error: String::new(),
                tunnels: HashMap::new(),
                cached_nodes: Vec::new(),
                exit_proxy: None,
                exit_proxy_error: String::new(),
                jump_proxies: HashMap::new(),
                jump_errors: HashMap::new(),
                effective_exit: None,
            }),
            exit_router: Arc::new(std::sync::RwLock::new(router)),
            forward_policy: Arc::new(std::sync::RwLock::new(policy)),
            inbound_counters: Arc::new(TrafficCounters::default()),
            tun_exit_counters: Arc::new(TrafficCounters::default()),
        }))
    }

    pub fn node_id_string(&self) -> String {
        self.identity.secret_key.public().to_string()
    }

    pub async fn active_hub_url(&self) -> String {
        self.runtime.read().await.persisted.hub_url.clone()
    }

    pub fn spawn_background_loops(self: &Arc<Self>, mut stop_rx: watch::Receiver<bool>) {
        // 1. Auto-reconnect only when a Hub account was persisted earlier (or legacy
        // anonymous state needs a one-time self-heal / cleanup check against Hub).
        let this_boot = Arc::clone(self);
        tokio::spawn(async move {
            let should_connect = {
                let g = this_boot.runtime.read().await;
                let has_hub = !g.persisted.hub_url.trim().is_empty();
                let has_account = !g.persisted.session_token.trim().is_empty()
                    || !g.persisted.account_handle.trim().is_empty()
                    || g.persisted.auth_mode == "account";
                let is_legacy_anon = g.persisted.auth_mode == "anonymous";
                has_hub && (has_account || is_legacy_anon)
            };
            if should_connect {
                if let Err(err) = this_boot.reconnect_from_persisted().await {
                    warn!(error = %err, "embedded Android mesh auto-reconnect failed");
                }
            }
        });

        // 2. Periodic peer & route & TUN sync (15s).
        let this_sync = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(15));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = interval.tick() => {
                        let has_node = this_sync.runtime.read().await.node.is_some();
                        if has_node {
                            let _ = this_sync.refresh_peers_and_reconcile().await;
                        }
                    }
                }
            }
        });
    }

    fn save_persisted(&self, state: &PersistedMeshState) {
        let _ = save_json_atomic(&self.data_dir.join("mesh_state.json"), state);
    }

    fn save_network(&self, state: &PersistedNetworkState) {
        let _ = save_json_atomic(&self.data_dir.join("network_state.json"), state);
    }

    fn build_capabilities(cfg: &ExitNetworkConfig) -> DeviceCapabilitiesDto {
        let mut extra = BTreeMap::new();
        extra.insert("advertise_exit".to_owned(), Value::Bool(cfg.advertise_exit));
        extra.insert("allow_jump_lan".to_owned(), Value::Bool(cfg.allow_jump_lan));
        extra.insert(
            "advertise_routes".to_owned(),
            Value::Array(
                cfg.advertise_routes
                    .iter()
                    .map(|s| Value::String(s.clone()))
                    .collect(),
            ),
        );
        extra.insert("embedded_android".to_owned(), Value::Bool(true));
        DeviceCapabilitiesDto {
            hands: false,
            full_disk: false,
            acp_agents: Vec::new(),
            extra,
        }
    }

    async fn resolve_bound_password_handle(
        hub_client: &HubClient,
        dev: &astmora_mesh::proto::DeviceView,
        existing_account_id: Option<&str>,
        existing_account_handle: Option<&str>,
        is_legacy_migration: bool,
    ) -> Result<Option<String>, String> {
        match dev.account_auth_kind.as_deref() {
            Some("password" | "account" | "email" | "oauth") => {
                if let Some(h) = dev
                    .account_handle
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Ok(Some(h.to_owned()));
                }
                if let Some(h) = existing_account_handle
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Ok(Some(h.to_owned()));
                }
            }
            Some(_) => return Ok(None),
            None => {
                if !is_legacy_migration {
                    let same_account =
                        existing_account_id.is_none_or(|id| id == dev.account_id.as_str());
                    if same_account {
                        if let Some(h) = existing_account_handle
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            return Ok(Some(h.to_owned()));
                        }
                    }
                }
            }
        }
        let groups = hub_client
            .list_mesh_groups()
            .await
            .map_err(|e| format!("查询分组确认账号归属失败：{e}"))?
            .groups;
        if let Some(own_group) = groups
            .iter()
            .find(|g| g.is_account_default && g.owner_account_id == dev.account_id)
        {
            if let Some(h) = extract_handle_from_account_group_name(&own_group.name) {
                return Ok(Some(h));
            }
            if let Some(h) = existing_account_handle
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Ok(Some(h.to_owned()));
            }
        }
        Ok(None)
    }

    async fn clear_persisted_account_to_standalone(&self, err_msg: String) {
        let mut g = self.runtime.write().await;
        g.persisted.session_token.clear();
        g.persisted.account_id.clear();
        g.persisted.account_handle.clear();
        g.persisted.auth_mode = "none".to_owned();
        g.persisted.mesh_ip.clear();
        g.status = "disabled".to_owned();
        g.last_error = err_msg;
        g.cached_nodes.clear();
        g.effective_exit = None;
        self.save_persisted(&g.persisted);
    }

    async fn start_node_locked(
        self: &Arc<Self>,
        lifecycle_guard: &tokio::sync::MutexGuard<'_, ()>,
        hub_url_str: String,
        device_name: String,
        session_token: Option<String>,
        access_key: Option<String>,
        account_id_hint: Option<String>,
        account_handle_hint: Option<String>,
        allow_device_key_reconnect: bool,
        is_legacy_migration: bool,
    ) -> Result<Value, String> {
        let parsed_url = parse_hub_url(&hub_url_str)?;
        let clean_name = if device_name.trim().is_empty() {
            "Android".to_owned()
        } else {
            device_name.trim().to_owned()
        };

        // Tear down existing node & tunnels before starting fresh.
        self.stop_node_only_locked(lifecycle_guard).await;

        {
            let mut g = self.runtime.write().await;
            g.status = "connecting".to_owned();
            g.last_error.clear();
        }

        let net_cfg = self.runtime.read().await.network.exit.clone();
        let caps = Self::build_capabilities(&net_cfg);

        // 1. Register or refresh already-bound account device on Hub.
        let hub_client = HubClient::new(parsed_url.clone(), self.identity.secret_key.clone())
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        if let Some(ref key) = access_key {
            if !key.trim().is_empty() {
                hub_client.set_access_key(Some(key.trim().to_owned()));
            }
        }
        let clean_tok = session_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let reg_req = RegisterDeviceRequest {
            name: clean_name.clone(),
            legacy_device_id: self.identity.legacy_device_id.clone(),
            machine_id: None,
            os: "android".to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            app_version: "android-embedded".to_owned(),
            capabilities: caps.clone(),
        };

        let existing_id_hint = account_id_hint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let existing_handle_hint = account_handle_hint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let (device_view, effective_session_token, resolved_handle) = if let Some(tok) = clean_tok {
            hub_client.set_session_token(Some(tok.clone()));
            match hub_client.register_device(&reg_req).await {
                Ok(dev) => {
                    let handle = dev
                        .account_handle
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .or_else(|| existing_handle_hint.map(ToOwned::to_owned))
                        .unwrap_or_default();
                    (dev, Some(tok), handle)
                }
                Err(err) if allow_device_key_reconnect && err.is_unauthorized() => {
                    hub_client.set_session_token(None);
                    let dev = hub_client
                        .enroll_device(&reg_req)
                        .await
                        .map_err(|e| format!("重连已绑定设备到 Hub 失败：{e}"))?;
                    let Some(handle) = Self::resolve_bound_password_handle(
                        &hub_client,
                        &dev,
                        existing_id_hint,
                        existing_handle_hint,
                        false,
                    )
                    .await?
                    else {
                        self.clear_persisted_account_to_standalone(
                            "当前设备账号已解绑，请重新登录账号以开启组网".to_owned(),
                        )
                        .await;
                        return Ok(self.status_json().await);
                    };
                    (dev, None, handle)
                }
                Err(err) => {
                    return Err(format!("注册设备到 Hub 失败：{err}"));
                }
            }
        } else {
            if !allow_device_key_reconnect {
                return Err(ANONYMOUS_MODE_DISABLED_MSG.to_owned());
            }
            let dev = hub_client
                .enroll_device(&reg_req)
                .await
                .map_err(|e| format!("校验设备绑定状态失败：{e}"))?;
            let Some(handle) = Self::resolve_bound_password_handle(
                &hub_client,
                &dev,
                existing_id_hint,
                existing_handle_hint,
                is_legacy_migration,
            )
            .await?
            else {
                let err_msg = if is_legacy_migration {
                    String::new()
                } else {
                    "当前设备账号已解绑，请重新登录账号以开启组网".to_owned()
                };
                self.clear_persisted_account_to_standalone(err_msg).await;
                return Ok(self.status_json().await);
            };
            (dev, None, handle)
        };

        // 2. Start iroh-backed MeshNode.
        let xfer_dir = self.data_dir.join("xfer");
        let _ = std::fs::create_dir_all(&xfer_dir);
        let mut node_cfg = MeshNodeConfig::new(parsed_url.clone(), self.identity.clone(), xfer_dir);
        node_cfg.capabilities = caps;
        let node = MeshNode::start_with_session(node_cfg, effective_session_token.clone())
            .await
            .map_err(|e| format!("启动 Mesh P2P 节点失败：{e}"))?;
        let node = Arc::new(node);

        // Attach inbound forward handler (respecting forward_policy).
        let fwd_handler = mesh_forward_handler(
            Arc::clone(&self.forward_policy),
            Arc::clone(&self.inbound_counters),
        );
        node.set_forward_handler(Some(fwd_handler));

        let _ = node.sync_authorizations().await;
        let _ = node.publish_now().await;

        let mesh_ip = device_view.mesh_ip.clone().unwrap_or_default();
        let final_account_id = device_view.account_id.clone();

        {
            let mut g = self.runtime.write().await;
            g.persisted.hub_url = parsed_url.to_string().trim_end_matches('/').to_owned();
            g.persisted.device_name = clean_name;
            g.persisted.account_id = final_account_id;
            g.persisted.account_handle = resolved_handle;
            g.persisted.auth_mode = "account".to_owned();
            g.persisted.session_token = effective_session_token.unwrap_or_default();
            g.persisted.access_key = access_key.unwrap_or_default();
            g.persisted.mesh_ip = mesh_ip;
            g.status = "ready".to_owned();
            g.last_error.clear();
            g.node = Some(Arc::clone(&node));
            self.save_persisted(&g.persisted);
        }

        let _ = self.refresh_peers_and_reconcile().await;
        Ok(self.status_json().await)
    }

    async fn reconnect_from_persisted(self: &Arc<Self>) -> Result<Value, String> {
        let lifecycle_guard = self.node_lifecycle_lock.lock().await;
        // If another caller (e.g. fresh user login) already brought up a node while we waited,
        // never clobber it with stale persisted state.
        if self.runtime.read().await.node.is_some() {
            return Ok(self.status_json().await);
        }
        let p = self.runtime.read().await.persisted.clone();
        if p.hub_url.trim().is_empty() {
            return Err("未配置 Hub 地址".to_owned());
        }
        let tok = if p.session_token.trim().is_empty() {
            None
        } else {
            Some(p.session_token.clone())
        };
        let key = if p.access_key.trim().is_empty() {
            None
        } else {
            Some(p.access_key.clone())
        };
        let is_legacy_migration = p.auth_mode == "anonymous";
        let has_account = !is_legacy_migration
            && (tok.is_some()
                || !p.account_handle.trim().is_empty()
                || p.auth_mode == "account");
        if !has_account && !is_legacy_migration {
            return Ok(self.status_json().await);
        }
        let res = self
            .start_node_locked(
                &lifecycle_guard,
                p.hub_url,
                p.device_name,
                tok,
                key,
                Some(p.account_id),
                Some(p.account_handle),
                true,
                is_legacy_migration,
            )
            .await;
        if let Err(ref err) = res {
            let mut g = self.runtime.write().await;
            g.status = "error".to_owned();
            g.last_error = err.clone();
        }
        res
    }

    async fn stop_node_only_locked(&self, _lifecycle_guard: &tokio::sync::MutexGuard<'_, ()>) {
        // Lock order: node_lifecycle_lock (held) -> tun_lock -> reconcile_lock -> runtime.
        let _tun_guard = self.tun_lock.lock().await;
        let _reconcile_guard = self.reconcile_lock.lock().await;
        let (old_tun, old_node, old_tunnels, old_exit, old_jumps) = {
            let mut g = self.runtime.write().await;
            #[cfg(unix)]
            let tun = g.tun.take();
            #[cfg(not(unix))]
            let tun: Option<()> = None;
            if tun.is_some() {
                g.tun_generation = g.tun_generation.wrapping_add(1);
            }
            let node = g.node.take();
            let tunnels: Vec<ActiveTunnel> = g.tunnels.drain().map(|(_, v)| v).collect();
            let exit = g.exit_proxy.take();
            let jumps: Vec<ActiveJumpProxy> = g.jump_proxies.drain().map(|(_, v)| v).collect();
            (tun, node, tunnels, exit, jumps)
        };
        #[cfg(unix)]
        if let Some(tun) = old_tun {
            tun.shutdown().await;
        }
        if let Some((_, p)) = old_exit {
            p.shutdown().await;
        }
        for j in old_jumps {
            j.runner.shutdown().await;
        }
        drop(old_tunnels);
        if let Some(node) = old_node {
            tokio::spawn(async move {
                match Arc::try_unwrap(node) {
                    Ok(owned) => {
                        let _ = tokio::time::timeout(Duration::from_secs(5), owned.shutdown()).await;
                    }
                    Err(shared) => {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(2),
                            shared.raw_endpoint().close(),
                        )
                        .await;
                    }
                }
            });
        }
    }

    pub async fn connect_anonymous(
        self: &Arc<Self>,
        _hub_url: Option<String>,
        _device_name: Option<String>,
        _access_key: Option<String>,
    ) -> Result<Value, String> {
        Err(ANONYMOUS_MODE_DISABLED_MSG.to_owned())
    }

    async fn finish_auth_locked(
        self: &Arc<Self>,
        lifecycle_guard: &tokio::sync::MutexGuard<'_, ()>,
        target_hub: String,
        device_name: Option<String>,
        fallback_device_name: String,
        auth: AuthResponse,
    ) -> Result<Value, String> {
        let name = device_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback_device_name);
        let account_email = auth.email.clone().unwrap_or_default();
        let account_display_name = auth.display_name.clone().unwrap_or_default();
        let account_avatar_url = auth.avatar_url.clone().unwrap_or_default();
        let res = self
            .start_node_locked(
                lifecycle_guard,
                target_hub,
                name,
                Some(auth.session_token),
                None,
                Some(auth.account_id),
                Some(auth.handle),
                false,
                false,
            )
            .await?;
        {
            let mut g = self.runtime.write().await;
            g.persisted.account_email = account_email;
            g.persisted.account_display_name = account_display_name;
            g.persisted.account_avatar_url = account_avatar_url;
            self.save_persisted(&g.persisted);
        }
        let _ = res;
        Ok(self.status_json().await)
    }

    async fn resolve_target_hub(&self, hub_url: Option<String>) -> Result<(String, Url), String> {
        let prev = self.runtime.read().await.persisted.clone();
        let target_hub = hub_url
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                if !prev.hub_url.trim().is_empty() {
                    Some(prev.hub_url.clone())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| DEFAULT_EMBEDDED_HUB_URL.to_owned());
        let parsed_url = parse_hub_url(&target_hub)?;
        Ok((
            parsed_url.as_str().trim_end_matches('/').to_owned(),
            parsed_url,
        ))
    }

    pub async fn auth_status_json(&self) -> Value {
        let g = self.runtime.read().await;
        let authenticated = g.persisted.auth_mode == "account"
            && (!g.persisted.account_id.trim().is_empty()
                || !g.persisted.account_handle.trim().is_empty()
                || !g.persisted.session_token.trim().is_empty());
        let hub_url = if g.persisted.hub_url.trim().is_empty() {
            DEFAULT_EMBEDDED_HUB_URL.to_owned()
        } else {
            g.persisted.hub_url.clone()
        };
        json!({
            "require_auth": true,
            "authenticated": authenticated,
            "account_id": g.persisted.account_id,
            "account_handle": g.persisted.account_handle,
            "account_email": g.persisted.account_email,
            "account_display_name": g.persisted.account_display_name,
            "account_avatar_url": g.persisted.account_avatar_url,
            "hub_url": hub_url,
            "default_hub_url": DEFAULT_EMBEDDED_HUB_URL,
            "mesh_status": g.status,
            "node_id": self.node_id_string(),
            "device_name": g.persisted.device_name,
        })
    }

    pub async fn auth_providers_json(&self, hub_url: Option<String>) -> Value {
        match self.resolve_target_hub(hub_url).await {
            Ok((clean_hub, parsed_url)) => {
                match HubClient::new(parsed_url, self.identity.secret_key.clone()) {
                    Ok(client) => match client.hub_info().await {
                        Ok(info) => json!({
                            "hub_url": clean_hub,
                            "reachable": true,
                            "allow_register": info.allow_register,
                            "auth_providers": info.auth_providers,
                        }),
                        Err(e) => json!({
                            "hub_url": clean_hub,
                            "reachable": false,
                            "allow_register": true,
                            "auth_providers": {
                                "password": true,
                                "email_code": true,
                                "google": true,
                                "github": true,
                                "require_email_register": false,
                            },
                            "error": e.to_string(),
                        }),
                    },
                    Err(e) => json!({
                        "hub_url": clean_hub,
                        "reachable": false,
                        "allow_register": true,
                        "auth_providers": {
                            "password": true,
                            "email_code": true,
                            "google": true,
                            "github": true,
                            "require_email_register": false,
                        },
                        "error": e.to_string(),
                    }),
                }
            }
            Err(e) => json!({
                "hub_url": DEFAULT_EMBEDDED_HUB_URL,
                "reachable": false,
                "allow_register": true,
                "auth_providers": {
                    "password": true,
                    "email_code": true,
                    "google": true,
                    "github": true,
                    "require_email_register": false,
                },
                "error": e,
            }),
        }
    }

    pub async fn send_email_code(
        &self,
        hub_url: Option<String>,
        email: String,
        purpose: Option<String>,
    ) -> Result<Value, String> {
        let (_, parsed_url) = self.resolve_target_hub(hub_url).await?;
        let client = HubClient::new(parsed_url, self.identity.secret_key.clone())
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        let resp = client
            .send_email_code(&SendEmailCodeRequest { email, purpose })
            .await
            .map_err(|e| format!("{e}"))?;
        serde_json::to_value(resp).map_err(|e| format!("序列化响应失败：{e}"))
    }

    pub async fn login_with_email_code(
        self: &Arc<Self>,
        hub_url: Option<String>,
        email: String,
        code: String,
        handle: Option<String>,
        password: Option<String>,
        device_name: Option<String>,
    ) -> Result<Value, String> {
        let lifecycle_guard = self.node_lifecycle_lock.lock().await;
        let fallback_name = self.runtime.read().await.persisted.device_name.clone();
        let (target_hub, parsed_url) = self.resolve_target_hub(hub_url).await?;
        let client = HubClient::new(parsed_url, self.identity.secret_key.clone())
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        let auth = client
            .login_with_email_code(&EmailCodeLoginRequest {
                email,
                code,
                handle,
                password,
            })
            .await
            .map_err(|e| format!("邮箱验证码登录失败：{e}"))?;
        self.finish_auth_locked(&lifecycle_guard, target_hub, device_name, fallback_name, auth)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn register_account_ex(
        self: &Arc<Self>,
        hub_url: Option<String>,
        handle: Option<String>,
        email: Option<String>,
        code: Option<String>,
        password: String,
        display_name: Option<String>,
        device_name: Option<String>,
    ) -> Result<Value, String> {
        if password.len() < 6 {
            return Err("密码至少需要 6 位".to_owned());
        }
        let lifecycle_guard = self.node_lifecycle_lock.lock().await;
        let fallback_name = self.runtime.read().await.persisted.device_name.clone();
        let (target_hub, parsed_url) = self.resolve_target_hub(hub_url).await?;
        let client = HubClient::new(parsed_url, self.identity.secret_key.clone())
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        let auth = client
            .register_account_ex(&RegisterAccountRequest {
                handle,
                email,
                code,
                password,
                display_name,
            })
            .await
            .map_err(|e| format!("注册账号失败：{e}"))?;
        self.finish_auth_locked(&lifecycle_guard, target_hub, device_name, fallback_name, auth)
            .await
    }

    pub async fn oauth_start(
        &self,
        hub_url: Option<String>,
        provider: String,
        client_kind: Option<String>,
    ) -> Result<Value, String> {
        let (clean_hub, parsed_url) = self.resolve_target_hub(hub_url).await?;
        let client = HubClient::new(parsed_url, self.identity.secret_key.clone())
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        let started = client
            .start_oauth(&provider, &OAuthStartRequest { client_kind })
            .await
            .map_err(|e| format!("发起第三方登录失败：{e}"))?;
        Ok(json!({
            "hub_url": clean_hub,
            "provider": started.provider,
            "auth_url": started.auth_url,
            "poll_id": started.poll_id,
            "poll_secret": started.poll_secret,
            "expires_in_secs": started.expires_in_secs,
        }))
    }

    pub async fn oauth_poll(
        self: &Arc<Self>,
        hub_url: Option<String>,
        poll_id: String,
        poll_secret: String,
        device_name: Option<String>,
    ) -> Result<Value, String> {
        let (target_hub, parsed_url) = self.resolve_target_hub(hub_url).await?;
        let client = HubClient::new(parsed_url, self.identity.secret_key.clone())
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;
        let polled = client
            .poll_oauth(&OAuthPollRequest {
                poll_id,
                poll_secret,
            })
            .await
            .map_err(|e| format!("查询登录状态失败：{e}"))?;
        if polled.status == "completed" {
            if let Some(auth) = polled.auth {
                let lifecycle_guard = self.node_lifecycle_lock.lock().await;
                let fallback_name = self.runtime.read().await.persisted.device_name.clone();
                let mesh = self
                    .finish_auth_locked(
                        &lifecycle_guard,
                        target_hub,
                        device_name,
                        fallback_name,
                        auth,
                    )
                    .await?;
                return Ok(json!({
                    "status": "completed",
                    "mesh": mesh,
                }));
            }
        }
        Ok(json!({
            "status": polled.status,
            "error": polled.error,
        }))
    }

    pub async fn auth_account(
        self: &Arc<Self>,
        register: bool,
        hub_url: Option<String>,
        handle: String,
        password: String,
        device_name: Option<String>,
    ) -> Result<Value, String> {
        let clean_handle = handle.trim().to_owned();
        if clean_handle.is_empty() || password.is_empty() {
            return Err("账号与密码不能为空".to_owned());
        }
        let lifecycle_guard = self.node_lifecycle_lock.lock().await;
        let fallback_name = self.runtime.read().await.persisted.device_name.clone();
        let (target_hub, parsed_url) = self.resolve_target_hub(hub_url).await?;
        let hub_client = HubClient::new(parsed_url, self.identity.secret_key.clone())
            .map_err(|e| format!("初始化 Hub 客户端失败：{e}"))?;

        let auth = if register {
            hub_client
                .register_account(&clean_handle, &password)
                .await
                .map_err(|e| format!("注册账号失败：{e}"))?
        } else {
            hub_client
                .login(&clean_handle, &password)
                .await
                .map_err(|e| format!("登录账号失败：{e}"))?
        };

        self.finish_auth_locked(&lifecycle_guard, target_hub, device_name, fallback_name, auth)
            .await
    }

    pub async fn logout(self: &Arc<Self>) -> Result<Value, String> {
        let lifecycle_guard = self.node_lifecycle_lock.lock().await;
        let node = self.runtime.read().await.node.clone();
        if let Some(n) = node {
            let _ = n.hub_client().logout().await;
        }
        self.stop_node_only_locked(&lifecycle_guard).await;
        {
            let mut g = self.runtime.write().await;
            g.persisted.session_token.clear();
            g.persisted.account_id.clear();
            g.persisted.account_handle.clear();
            g.persisted.account_email.clear();
            g.persisted.account_display_name.clear();
            g.persisted.account_avatar_url.clear();
            g.persisted.auth_mode = "none".to_owned();
            g.persisted.hub_url.clear();
            g.persisted.mesh_ip.clear();
            g.status = "disabled".to_owned();
            g.last_error.clear();
            g.cached_nodes.clear();
            g.effective_exit = None;
            self.save_persisted(&g.persisted);
        }
        Ok(self.status_json().await)
    }

    pub async fn unbind_account(self: &Arc<Self>) -> Result<Value, String> {
        let lifecycle_guard = self.node_lifecycle_lock.lock().await;
        let node = self.require_node().await?;
        node.hub_client()
            .unbind_device()
            .await
            .map_err(|e| format!("解绑账号失败：{e}"))?;
        let _ = node.hub_client().logout().await;
        self.stop_node_only_locked(&lifecycle_guard).await;
        {
            let mut g = self.runtime.write().await;
            g.persisted.session_token.clear();
            g.persisted.account_id.clear();
            g.persisted.account_handle.clear();
            g.persisted.account_email.clear();
            g.persisted.account_display_name.clear();
            g.persisted.account_avatar_url.clear();
            g.persisted.auth_mode = "none".to_owned();
            g.persisted.mesh_ip.clear();
            g.status = "disabled".to_owned();
            g.last_error.clear();
            g.cached_nodes.clear();
            g.effective_exit = None;
            self.save_persisted(&g.persisted);
        }
        Ok(self.status_json().await)
    }

    async fn require_node(&self) -> Result<Arc<MeshNode>, String> {
        self.runtime
            .read()
            .await
            .node
            .clone()
            .ok_or_else(|| "Mesh 尚未连接，请先登录或注册账号以开启组网".to_owned())
    }

    pub async fn list_nodes(self: &Arc<Self>) -> Result<Vec<NodeSummary>, String> {
        let node = self.require_node().await?;
        let resp = node
            .hub_client()
            .list_nodes()
            .await
            .map_err(|e| format!("拉取组网节点失败：{e}"))?;
        self.apply_node_list(resp.nodes.clone()).await;
        Ok(resp.nodes)
    }

    pub async fn list_mesh_groups(self: &Arc<Self>) -> Result<Vec<MeshGroupView>, String> {
        let node = self.require_node().await?;
        let resp = node
            .hub_client()
            .list_mesh_groups()
            .await
            .map_err(|e| format!("拉取分组列表失败：{e}"))?;
        let _ = self.refresh_peers_and_reconcile().await;
        Ok(resp.groups)
    }

    pub async fn join_mesh_group(
        self: &Arc<Self>,
        code_or_uri: &str,
    ) -> Result<MeshGroupView, String> {
        let trimmed = code_or_uri.trim();
        if trimmed.is_empty() {
            return Err("请输入分组邀请码".to_owned());
        }
        let (code, _hub_opt) = parse_group_join_input(trimmed);
        let node = self
            .require_node()
            .await
            .map_err(|_| "请先登录或注册账号后再加入分组".to_owned())?;
        let group = node
            .hub_client()
            .join_mesh_group(&code)
            .await
            .map_err(|e| format!("加入分组失败：{e}"))?;
        let _ = node.sync_authorizations().await;
        let _ = self.refresh_peers_and_reconcile().await;
        Ok(group)
    }

    pub async fn rotate_group_invite(
        &self,
        group_id: &str,
        revoke_existing: bool,
    ) -> Result<MeshGroupInviteView, String> {
        let node = self.require_node().await?;
        let req = CreateMeshGroupInviteRequest {
            revoke_existing,
            ..Default::default()
        };
        node.hub_client()
            .create_mesh_group_invite(group_id, &req)
            .await
            .map_err(|e| format!("刷新邀请码失败：{e}"))
    }

    pub async fn remove_group_member(
        self: &Arc<Self>,
        group_id: &str,
        node_id: &str,
    ) -> Result<(), String> {
        let node = self.require_node().await?;
        node.hub_client()
            .remove_mesh_group_member(group_id, node_id)
            .await
            .map_err(|e| format!("移出成员失败：{e}"))?;
        let _ = node.sync_authorizations().await;
        let _ = self.refresh_peers_and_reconcile().await;
        Ok(())
    }

    pub async fn ping_node(&self, node_id: &str) -> Result<PingReport, String> {
        let node = self.require_node().await?;
        let peer: EndpointId = node_id
            .trim()
            .parse()
            .map_err(|_| format!("无效的节点 ID: {node_id}"))?;
        node.ping(peer)
            .await
            .map_err(|e| format!("Ping 失败：{e}"))
    }

    pub async fn create_pair_invite(
        &self,
        scopes: Vec<String>,
        ttl_secs: Option<u64>,
        mode: PairInviteMode,
    ) -> Result<Value, String> {
        let node = self.require_node().await?;
        let final_scopes = if scopes.is_empty() {
            vec!["workbench".to_owned(), "xfer".to_owned(), "group".to_owned()]
        } else {
            scopes
        };
        let req = CreatePairInviteRequest {
            scopes: final_scopes,
            ttl_secs,
            mode,
        };
        let resp = node
            .hub_client()
            .create_pair_invite(&req)
            .await
            .map_err(|e| format!("生成配对码失败：{e}"))?;
        let (hub_url, dev_name) = {
            let g = self.runtime.read().await;
            (g.persisted.hub_url.clone(), g.persisted.device_name.clone())
        };
        let pair_uri = MeshPairUri {
            code: resp.code.clone(),
            hub_url,
            node_id: self.node_id_string(),
            name: dev_name,
        }
        .to_uri()
        .unwrap_or_default();
        Ok(json!({
            "code": resp.code,
            "expires_at": resp.expires_at,
            "mode": resp.mode,
            "pair_uri": pair_uri,
        }))
    }

    pub async fn redeem_pair_invite(self: &Arc<Self>, code_or_uri: &str) -> Result<Value, String> {
        let trimmed = code_or_uri.trim();
        let (code, _hub_opt) = if let Ok(uri) = MeshPairUri::parse(trimmed) {
            (uri.code, Some(uri.hub_url))
        } else {
            (trimmed.to_owned(), None)
        };
        let node = self
            .require_node()
            .await
            .map_err(|_| "请先登录或注册账号后再兑换配对码".to_owned())?;
        let grant = node
            .hub_client()
            .redeem_pair_invite(&code)
            .await
            .map_err(|e| format!("配对失败：{e}"))?;
        let _ = node.sync_authorizations().await;
        let _ = self.refresh_peers_and_reconcile().await;
        serde_json::to_value(grant).map_err(|e| e.to_string())
    }

    pub async fn open_workbench_tunnel(&self, node_id: &str) -> Result<Value, String> {
        let clean = node_id.trim().to_owned();
        let stale_cached = {
            let g = self.runtime.read().await;
            if let Some(existing) = g.tunnels.get(&clean) {
                if existing._handle.is_alive() {
                    return Ok(json!({
                        "node_id": existing.node_id,
                        "local_url": existing.local_url,
                        "ws_url": existing.ws_url,
                        "opened_at": existing.opened_at,
                    }));
                }
                true
            } else {
                false
            }
        };
        if stale_cached {
            self.runtime.write().await.tunnels.remove(&clean);
        }
        let node = self.require_node().await?;
        let peer: EndpointId = clean
            .parse()
            .map_err(|_| format!("无效的节点 ID: {clean}"))?;
        let tunnel = node
            .open_workbench_tunnel(peer)
            .await
            .map_err(|e| format!("建立 Mesh 隧道失败：{e}"))?;
        let local_url = tunnel.base_url();
        let ws_url = tunnel.ws_url("/ws");
        let opened_at = Utc::now().to_rfc3339();
        let resp = json!({
            "node_id": clean,
            "local_url": local_url,
            "ws_url": ws_url,
            "opened_at": opened_at,
        });
        self.runtime.write().await.tunnels.insert(
            clean.clone(),
            ActiveTunnel {
                node_id: clean,
                local_url,
                ws_url,
                opened_at,
                _handle: tunnel,
            },
        );
        Ok(resp)
    }

    /// Adopts a raw TUN fd provided by Android `VpnService.Builder().establish().detachFd()`.
    #[cfg(unix)]
    pub async fn attach_tun_fd(
        self: &Arc<Self>,
        raw_fd: std::os::fd::RawFd,
        interface_name: String,
        mtu: u16,
    ) -> Result<TunStatusSnapshot, String> {
        // Immediately take RAII ownership of `raw_fd` so NO early return or cancellation can leak it.
        let mut fd_guard = RawFdGuard::new(raw_fd);
        if raw_fd < 0 {
            return Err(format!("无效的 TUN fd: {raw_fd}"));
        }
        let _tun_guard = self.tun_lock.lock().await;

        let _ = self.require_node().await?;
        let mesh_ip_str = {
            let cur = self.runtime.read().await.persisted.mesh_ip.clone();
            if cur.is_empty() {
                // Refresh once from Hub in case IP was just assigned.
                let _ = self.refresh_peers_and_reconcile().await;
                self.runtime.read().await.persisted.mesh_ip.clone()
            } else {
                cur
            }
        };
        let self_ip: Ipv4Addr = mesh_ip_str
            .parse()
            .map_err(|_| "本机尚未分配组网虚拟 IP（10.123.45.x），请先接入组网".to_owned())?;

        let if_name = if interface_name.trim().is_empty() {
            "tun0".to_owned()
        } else {
            interface_name.trim().to_owned()
        };

        // Shutdown any previous TUN handle cleanly before attaching the new fd.
        let prev_tun = {
            let mut g = self.runtime.write().await;
            let old = g.tun.take();
            if old.is_some() {
                g.tun_generation = g.tun_generation.wrapping_add(1);
            }
            old
        };
        if let Some(old) = prev_tun {
            old.shutdown().await;
        }

        let need_initial_sync = {
            let g = self.runtime.read().await;
            g.cached_nodes.is_empty() || g.effective_exit.is_none()
        };
        if need_initial_sync {
            let _ = self.refresh_peers_and_reconcile().await;
        }

        // Re-verify node is still active after async refresh before handing off fd.
        let node = self.require_node().await?;
        let peers = self.collect_tun_peers().await;
        let handed_fd = fd_guard
            .take()
            .ok_or_else(|| "TUN fd 已被释放".to_owned())?;
        // Ownership of `handed_fd` transfers to `start_vpn_stack_with_raw_fd` (`OwnedFd`), which
        // closes it on error or when the returned `VpnStackHandle` is dropped/shut down.
        let handle = unsafe {
            start_vpn_stack_with_raw_fd(
                node,
                Arc::clone(&self.exit_router),
                self_ip,
                handed_fd,
                if_name.clone(),
                mtu,
                &peers,
                Some(Arc::clone(&self.tun_exit_counters)),
            )
        }
        .map_err(|e| e.to_string())?;

        handle.update_peers(&peers).await;
        let snap = handle.status();

        {
            let mut g = self.runtime.write().await;
            g.tun = Some(handle);
            g.tun_generation = g.tun_generation.wrapping_add(1);
            g.tun_interface_name = if_name;
            g.tun_last_error.clear();
        }
        info!(mesh_ip = %self_ip, peer_count = peers.len(), "attached Android VpnService raw TUN fd");
        Ok(snap)
    }

    pub async fn detach_tun(&self) -> TunStatusSnapshot {
        let _tun_guard = self.tun_lock.lock().await;
        #[cfg(unix)]
        let old = {
            let mut g = self.runtime.write().await;
            let prev = g.tun.take();
            if prev.is_some() {
                g.tun_generation = g.tun_generation.wrapping_add(1);
            }
            prev
        };
        #[cfg(unix)]
        if let Some(handle) = old {
            handle.shutdown().await;
        }
        self.tun_status_snapshot().await
    }

    pub async fn tun_status_snapshot(&self) -> TunStatusSnapshot {
        let g = self.runtime.read().await;
        if let Some(ref handle) = g.tun {
            return handle.status();
        }
        TunStatusSnapshot {
            enabled: false,
            running: false,
            interface_name: g.tun_interface_name.clone(),
            mesh_ip: if g.persisted.mesh_ip.is_empty() {
                None
            } else {
                Some(g.persisted.mesh_ip.clone())
            },
            cidr: ASTMORA_MESH_VIRTUAL_NET_CIDR.to_owned(),
            mtu: ASTMORA_MESH_TUN_MTU,
            peer_count: 0,
            tx_packets: 0,
            rx_packets: 0,
            tx_bytes: 0,
            rx_bytes: 0,
            last_error: if g.tun_last_error.is_empty() {
                None
            } else {
                Some(g.tun_last_error.clone())
            },
        }
    }

    async fn collect_tun_peers(&self) -> Vec<(EndpointId, Ipv4Addr)> {
        let self_id = self.node_id_string();
        let g = self.runtime.read().await;
        let mut peers = Vec::new();
        for n in &g.cached_nodes {
            if n.node_id == self_id || !n.online {
                continue;
            }
            if !matches!(
                n.relation,
                PeerRelation::SelfAccount | PeerRelation::MeshGroup
            ) {
                continue;
            }
            let Some(ip_str) = n.mesh_ip.as_deref() else {
                continue;
            };
            if let (Ok(ep), Ok(ip)) = (n.node_id.parse::<EndpointId>(), ip_str.parse::<Ipv4Addr>())
            {
                peers.push((ep, ip));
            }
        }
        peers
    }

    async fn apply_node_list(self: &Arc<Self>, nodes: Vec<NodeSummary>) {
        let self_id = self.node_id_string();
        let mut self_ip_update: Option<String> = None;
        for n in &nodes {
            if n.node_id == self_id {
                if let Some(ref ip) = n.mesh_ip {
                    if !ip.trim().is_empty() {
                        self_ip_update = Some(ip.trim().to_owned());
                    }
                }
            }
        }

        {
            let mut g = self.runtime.write().await;
            g.cached_nodes = nodes;
            if let Some(ip) = self_ip_update {
                if g.persisted.mesh_ip != ip {
                    g.persisted.mesh_ip = ip;
                    self.save_persisted(&g.persisted);
                }
            }
        }

        // Sync TUN peer routing table if TUN is running.
        let peers = self.collect_tun_peers().await;
        {
            let g = self.runtime.read().await;
            if let Some(ref tun) = g.tun {
                tun.update_peers(&peers).await;
            }
        }

        self.reconcile_network().await;
    }

    /// Triggered by Android `ConnectivityManager.NetworkCallback` when the underlying physical
    /// network switches (e.g. WiFi <-> 5G/Cellular) or recovers from Doze.
    pub async fn notify_network_change(self: &Arc<Self>) {
        let node_opt = self.runtime.read().await.node.clone();
        if let Some(node) = node_opt {
            info!("Android underlying network changed; refreshing iroh endpoint and exit paths");
            node.notify_network_change().await;
            #[cfg(unix)]
            {
                if let Some(ref tun) = self.runtime.read().await.tun {
                    tun.clear_dns_cache();
                }
            }
            let _ = self.refresh_peers_and_reconcile().await;
            let exit_ep = self
                .exit_router
                .read()
                .ok()
                .and_then(|r| r.exit_peer);
            if let Some(ep) = exit_ep {
                tokio::spawn(async move {
                    let _ = node.warm_forward_connection(ep).await;
                });
            }
            return;
        }
        let should_retry_connect = {
            let g = self.runtime.read().await;
            !g.persisted.hub_url.trim().is_empty() && g.status == "error"
        };
        if should_retry_connect {
            info!("Android network recovered while engine was in error state; retrying persisted Hub reconnect");
            let _ = self.reconnect_from_persisted().await;
        }
    }

    pub async fn refresh_peers_and_reconcile(self: &Arc<Self>) -> Result<(), String> {
        let Some(node) = self.runtime.read().await.node.clone() else {
            return Ok(());
        };
        let _ = node.sync_authorizations().await;
        if let Ok(resp) = node.hub_client().list_nodes().await {
            self.apply_node_list(resp.nodes).await;
        } else {
            self.reconcile_network().await;
        }
        Ok(())
    }

    pub async fn status_json(&self) -> Value {
        let tun = self.tun_status_snapshot().await;
        let g = self.runtime.read().await;
        let relay_url = g
            .node
            .as_ref()
            .map(|n| n.relay_url().to_string())
            .unwrap_or_default();
        let active_tunnels: Vec<Value> = g
            .tunnels
            .values()
            .filter(|t| t._handle.is_alive())
            .map(|t| {
                json!({
                    "node_id": t.node_id,
                    "local_url": t.local_url,
                    "ws_url": t.ws_url,
                    "opened_at": t.opened_at,
                })
            })
            .collect();

        let tun_active = tun.running;
        let mut obj = json!({
            "node_id": self.node_id_string(),
            "device_name": g.persisted.device_name,
            "hub_url": g.persisted.hub_url,
            "account_id": g.persisted.account_id,
            "account_handle": g.persisted.account_handle,
            "account_email": g.persisted.account_email,
            "account_display_name": g.persisted.account_display_name,
            "account_avatar_url": g.persisted.account_avatar_url,
            "auth_mode": g.persisted.auth_mode,
            "status": g.status,
            "relay_url": relay_url,
            "active_tunnels": active_tunnels,
            "tun": tun,
            "tun_active": tun_active,
            "tun_generation": g.tun_generation,
            "embedded_android": true,
        });
        if !g.persisted.mesh_ip.is_empty() {
            obj["mesh_ip"] = Value::String(g.persisted.mesh_ip.clone());
        }
        if !g.last_error.is_empty() {
            obj["last_error"] = Value::String(g.last_error.clone());
        }
        obj
    }

    fn make_dial_fn(node: Arc<MeshNode>) -> ForwardDialFn {
        Arc::new(move |peer| {
            let node_c = Arc::clone(&node);
            Box::pin(async move {
                node_c
                    .open_forward_stream(peer)
                    .await
                    .map_err(|e| format!("打开 Mesh 转发流失败：{e}"))
            })
        })
    }

    pub async fn reconcile_network(&self) {
        let _reconcile_guard = self.reconcile_lock.lock().await;
        let (node_opt, net_cfg, jump_rules, nodes) = {
            let g = self.runtime.read().await;
            (
                g.node.clone(),
                g.network.exit.clone(),
                g.network.jump_rules.clone(),
                g.cached_nodes.clone(),
            )
        };

        // Update inbound forward policy.
        if let Ok(mut pol) = self.forward_policy.write() {
            *pol = build_forward_policy(&net_cfg);
        }

        let self_id = self.node_id_string();
        let mut peer_names: HashMap<String, EndpointId> = HashMap::new();
        let mut subnet_pairs: Vec<(Ipv4Cidr, EndpointId)> = Vec::new();
        let mut exit_candidates: Vec<(String, String, EndpointId)> = Vec::new();

        for n in &nodes {
            if n.node_id == self_id || !n.online {
                continue;
            }
            if !matches!(
                n.relation,
                PeerRelation::SelfAccount | PeerRelation::MeshGroup
            ) {
                continue;
            }
            let Ok(ep) = n.node_id.parse::<EndpointId>() else {
                continue;
            };
            let lc = n.name.trim().to_ascii_lowercase();
            if !lc.is_empty() {
                peer_names.insert(lc, ep);
            }
            if node_advertise_exit(n) {
                exit_candidates.push((n.node_id.clone(), n.name.clone(), ep));
            }
            if net_cfg.accept_routes {
                for cidr_s in node_advertise_routes(n) {
                    if let Ok(cidr) = cidr_s.parse::<Ipv4Cidr>() {
                        subnet_pairs.push((cidr, ep));
                    }
                }
            }
        }

        let effective = select_effective_exit(
            net_cfg.exit_node_id.as_deref(),
            net_cfg.auto_select_exit,
            &exit_candidates,
        );

        let (bypass, bypass_rule_errors) = ExitBypassPolicy::from_lines_lenient(
            net_cfg.bypass_lan,
            net_cfg.bypass_china_ips,
            &net_cfg.exclude_routes,
        );
        for err in &bypass_rule_errors {
            warn!("自定义直连排除规则无效，已忽略该行：{err}");
        }
        {
            let mut g = self.runtime.write().await;
            g.bypass_rule_errors = bypass_rule_errors;
        }

        let effective_ep = effective.as_ref().map(|(_, _, ep)| *ep);
        if let Ok(mut router) = self.exit_router.write() {
            router.exit_peer = effective_ep;
            router.peer_names = peer_names;
            router.set_subnet_routes(subnet_pairs);
            router.bypass = bypass;
        }

        let effective_pair = effective.map(|(id, name, _)| (id, name));
        let prev_effective = {
            let mut g = self.runtime.write().await;
            let prev = g.effective_exit.clone();
            g.effective_exit = effective_pair.clone();
            prev
        };

        if prev_effective != effective_pair {
            // Flush Split-DNS cache whenever the effective Exit Node changes (e.g. initial boot
            // `None -> Some(...)`, failover, or recovery) so poisoned/stale answers never linger.
            #[cfg(unix)]
            {
                if let Some(ref tun) = self.runtime.read().await.tun {
                    tun.clear_dns_cache();
                }
            }
            // Pre-warm the pooled BBRv3 `/astmora/fwd/1` QUIC connection whenever an Exit Node is
            // selected or changed so the very first DNS query and HTTPS request open at 0-RTT.
            if let (Some(node), Some(ep)) = (node_opt.clone(), effective_ep) {
                tokio::spawn(async move {
                    let _ = node.warm_forward_connection(ep).await;
                });
            }
        }

        // Reconcile Exit mixed proxy listener.
        let want_proxy = node_opt.is_some() && net_cfg.exit_proxy_enabled;
        let bind_addr = format!("{}:{}", net_cfg.exit_proxy_bind, net_cfg.exit_proxy_port);

        let need_restart_proxy = {
            let g = self.runtime.read().await;
            match (&g.exit_proxy, want_proxy) {
                (Some((sig, p)), true) => sig != &bind_addr || !p.is_alive(),
                (Some(_), false) => true,
                (None, true) => true,
                (None, false) => false,
            }
        };

        if need_restart_proxy {
            let old = self.runtime.write().await.exit_proxy.take();
            if let Some((_, p)) = old {
                p.shutdown().await;
            }
            if want_proxy {
                if let Some(ref node) = node_opt {
                    let dial = Self::make_dial_fn(Arc::clone(node));
                    match MixedSocksHttpProxy::start(
                        dial,
                        &bind_addr,
                        MixedProxyMode::SmartExit {
                            router: Arc::clone(&self.exit_router),
                        },
                    )
                    .await
                    {
                        Ok(proxy) => {
                            let mut g = self.runtime.write().await;
                            g.exit_proxy = Some((bind_addr, proxy));
                            g.exit_proxy_error.clear();
                        }
                        Err(err) => {
                            self.runtime.write().await.exit_proxy_error = err;
                        }
                    }
                }
            } else {
                self.runtime.write().await.exit_proxy_error.clear();
            }
        }

        // Reconcile Jump rules.
        let desired_ids: HashMap<String, JumpRuleConfig> = jump_rules
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();

        // Remove stale or disabled jump proxies.
        let stale: Vec<ActiveJumpProxy> = {
            let mut g = self.runtime.write().await;
            let to_remove: Vec<String> = g
                .jump_proxies
                .iter()
                .filter_map(|(id, active)| {
                    let Some(rule) = desired_ids.get(id) else {
                        return Some(id.clone());
                    };
                    if !rule.enabled || node_opt.is_none() || !active.runner.is_alive() {
                        return Some(id.clone());
                    }
                    let sig = jump_signature(rule);
                    if active.signature != sig {
                        return Some(id.clone());
                    }
                    None
                })
                .collect();
            let mut removed = Vec::new();
            for id in to_remove {
                if let Some(p) = g.jump_proxies.remove(&id) {
                    removed.push(p);
                }
            }
            removed
        };
        for p in stale {
            p.runner.shutdown().await;
        }

        if let Some(ref node) = node_opt {
            for (id, rule) in &desired_ids {
                if !rule.enabled {
                    self.runtime.write().await.jump_errors.remove(id);
                    continue;
                }
                if self.runtime.read().await.jump_proxies.contains_key(id) {
                    continue;
                }
                let Ok(peer) = rule.jump_node_id.parse::<EndpointId>() else {
                    self.runtime
                        .write()
                        .await
                        .jump_errors
                        .insert(id.clone(), "无效的跳板节点 ID".to_owned());
                    continue;
                };
                let dial = Self::make_dial_fn(Arc::clone(node));
                let bind = format!("{}:{}", rule.local_bind, rule.local_port);
                let started = if is_proxy_jump_kind(&rule.kind) {
                    MixedSocksHttpProxy::start(dial, &bind, MixedProxyMode::DirectJump { peer })
                        .await
                        .map(JumpProxyRunner::Socks)
                } else {
                    let rhost = rule.remote_host.clone().unwrap_or_default();
                    let rport = rule.remote_port.unwrap_or(0);
                    TcpForwardProxy::start(dial, peer, &bind, rhost, rport)
                        .await
                        .map(JumpProxyRunner::Tcp)
                };
                match started {
                    Ok(runner) => {
                        let mut g = self.runtime.write().await;
                        g.jump_proxies.insert(
                            id.clone(),
                            ActiveJumpProxy {
                                signature: jump_signature(rule),
                                runner,
                            },
                        );
                        g.jump_errors.remove(id);
                    }
                    Err(err) => {
                        self.runtime
                            .write()
                            .await
                            .jump_errors
                            .insert(id.clone(), err);
                    }
                }
            }
        }
    }

    pub async fn network_status_json(&self) -> Value {
        let g = self.runtime.read().await;
        let self_id = self.node_id_string();
        let mesh_ready = g.node.is_some() && g.status == "ready";
        let effective_id = g.effective_exit.as_ref().map(|(id, _)| id.clone());
        let effective_name = g.effective_exit.as_ref().map(|(_, n)| n.clone());

        let mut candidates = Vec::new();
        let mut active_routes = Vec::new();
        let mut online_map: HashMap<String, (String, bool)> = HashMap::new();

        for n in &g.cached_nodes {
            if n.node_id == self_id {
                continue;
            }
            if !matches!(
                n.relation,
                PeerRelation::SelfAccount | PeerRelation::MeshGroup
            ) {
                continue;
            }
            online_map.insert(n.node_id.clone(), (n.name.clone(), n.online));
            let adv_exit = node_advertise_exit(n);
            let allow_jump = node_allow_jump_lan(n);
            let adv_routes = node_advertise_routes(n);
            if n.online {
                for cidr in &adv_routes {
                    active_routes.push(json!({
                        "cidr": cidr,
                        "node_id": n.node_id,
                        "node_name": n.name,
                        "active": g.network.exit.accept_routes,
                        "skipped_local_conflict": false,
                    }));
                }
            }
            candidates.push(json!({
                "node_id": n.node_id,
                "name": n.name,
                "mesh_ip": n.mesh_ip,
                "os": n.os,
                "arch": n.arch,
                "online": n.online,
                "advertise_exit": adv_exit,
                "allow_jump_lan": allow_jump,
                "advertise_routes": adv_routes,
                "active": effective_id.as_deref() == Some(n.node_id.as_str()),
            }));
        }

        let (proxy_active, proxy_addr, proxy_traffic) = match &g.exit_proxy {
            Some((_, p)) => (p.is_alive(), p.local_addr().to_string(), p.snapshot()),
            None => (false, String::new(), TrafficSnapshot::default()),
        };

        let jump_rules: Vec<Value> = g
            .network
            .jump_rules
            .iter()
            .map(|r| {
                let (peer_name, peer_online) = online_map
                    .get(&r.jump_node_id)
                    .cloned()
                    .unwrap_or_else(|| (r.jump_node_name.clone(), false));
                let (active, bound_addr, traffic) = match g.jump_proxies.get(&r.id) {
                    Some(p) => (
                        p.runner.is_alive(),
                        p.runner.local_addr().to_string(),
                        p.runner.snapshot(),
                    ),
                    None => (false, String::new(), TrafficSnapshot::default()),
                };
                let start_error = g.jump_errors.get(&r.id).cloned().unwrap_or_default();
                json!({
                    "id": r.id,
                    "name": r.name,
                    "kind": r.kind,
                    "jump_node_id": r.jump_node_id,
                    "jump_node_name": peer_name,
                    "local_bind": r.local_bind,
                    "local_port": r.local_port,
                    "remote_host": r.remote_host.clone().unwrap_or_default(),
                    "remote_port": r.remote_port.unwrap_or(0),
                    "enabled": r.enabled,
                    "jump_node_online": peer_online,
                    "active": active,
                    "bound_addr": bound_addr,
                    "traffic": traffic,
                    "start_error": start_error,
                })
            })
            .collect();

        #[cfg(unix)]
        let tun_exit_active = g.tun.as_ref().is_some_and(|t| t.status().running);
        #[cfg(not(unix))]
        let tun_exit_active = false;

        json!({
            "ok": true,
            "mesh_ready": mesh_ready,
            "self_node_id": self_id,
            "config": g.network.exit,
            "effective_exit_node_id": effective_id.unwrap_or_default(),
            "effective_exit_node_name": effective_name.unwrap_or_default(),
            "proxy_active": proxy_active,
            "proxy_addr": proxy_addr,
            "proxy_traffic": proxy_traffic,
            "tun_exit_active": tun_exit_active,
            "tun_exit_traffic": self.tun_exit_counters.snapshot(),
            "inbound_traffic": self.inbound_counters.snapshot(),
            "local_physical_subnets": Vec::<String>::new(),
            "available_exit_nodes": candidates,
            "active_subnet_routes": active_routes,
            "jump_rules": jump_rules,
            "bypass_rule_errors": g.bypass_rule_errors,
            "last_error": g.exit_proxy_error,
        })
    }

    pub async fn patch_exit_network(
        self: &Arc<Self>,
        patch: ExitNetworkPatch,
    ) -> Result<Value, String> {
        let mut caps_changed = false;
        let updated_cfg = {
            let mut g = self.runtime.write().await;
            let cfg = &mut g.network.exit;
            if let Some(v) = patch.advertise_exit {
                if cfg.advertise_exit != v {
                    cfg.advertise_exit = v;
                    caps_changed = true;
                }
            }
            if let Some(routes) = patch.advertise_routes {
                let parsed = parse_advertise_subnets(&routes)?;
                let norm: Vec<String> = parsed.into_iter().map(|c| c.to_string()).collect();
                if cfg.advertise_routes != norm {
                    cfg.advertise_routes = norm;
                    caps_changed = true;
                }
            }
            if let Some(v) = patch.accept_routes {
                cfg.accept_routes = v;
            }
            if let Some(v) = patch.allow_jump_lan {
                if cfg.allow_jump_lan != v {
                    cfg.allow_jump_lan = v;
                    caps_changed = true;
                }
            }
            if let Some(v) = patch.exit_proxy_enabled {
                cfg.exit_proxy_enabled = v;
            }
            if let Some(bind) = patch.exit_proxy_bind {
                let clean = bind.trim();
                if clean == "127.0.0.1" || clean == "0.0.0.0" {
                    cfg.exit_proxy_bind = clean.to_owned();
                } else {
                    return Err("监听地址仅支持 127.0.0.1 或 0.0.0.0".to_owned());
                }
            }
            if let Some(port) = patch.exit_proxy_port {
                cfg.exit_proxy_port = port;
            }
            if let Some(exit_opt) = patch.exit_node_id {
                cfg.exit_node_id = exit_opt
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
            }
            if let Some(v) = patch.auto_select_exit {
                cfg.auto_select_exit = v;
            }
            if let Some(v) = patch.exit_health_failover {
                cfg.exit_health_failover = v;
            }
            if let Some(ms) = patch.exit_rtt_threshold_ms {
                cfg.exit_rtt_threshold_ms = ms.clamp(200, 30_000);
            }
            if let Some(v) = patch.bypass_lan {
                cfg.bypass_lan = v;
            }
            if let Some(v) = patch.bypass_china_ips {
                cfg.bypass_china_ips = v;
            }
            if let Some(lines) = patch.exclude_routes {
                // Validate bypass lines before saving.
                let _ = ExitBypassPolicy::from_lines(cfg.bypass_lan, cfg.bypass_china_ips, &lines)?;
                cfg.exclude_routes = lines;
            }
            let clone = cfg.clone();
            self.save_network(&g.network);
            clone
        };

        if caps_changed {
            if let Some(node) = self.runtime.read().await.node.clone() {
                node.set_capabilities(Self::build_capabilities(&updated_cfg));
                let _ = node.publish_now().await;
            }
        }
        self.reconcile_network().await;
        #[cfg(unix)]
        {
            if let Some(ref tun) = self.runtime.read().await.tun {
                tun.clear_dns_cache();
            }
        }
        Ok(self.network_status_json().await)
    }

    pub async fn create_jump_rule(
        &self,
        name: Option<String>,
        kind: String,
        jump_node_id: String,
        jump_node_name: Option<String>,
        local_bind: Option<String>,
        local_port: u16,
        remote_host: Option<String>,
        remote_port: Option<u16>,
        enabled: Option<bool>,
    ) -> Result<Value, String> {
        let clean_kind = if is_proxy_jump_kind(&kind) {
            "proxy".to_owned()
        } else {
            "tcp_forward".to_owned()
        };
        let clean_peer = jump_node_id.trim().to_owned();
        if clean_peer.parse::<EndpointId>().is_err() {
            return Err("无效的跳板节点 ID".to_owned());
        }
        let bind = match local_bind.as_deref().map(str::trim) {
            Some("0.0.0.0") => "0.0.0.0".to_owned(),
            _ => "127.0.0.1".to_owned(),
        };
        if clean_kind == "tcp_forward" {
            if remote_host.as_deref().map(str::trim).unwrap_or("").is_empty() {
                return Err("目标地址不能为空".to_owned());
            }
            if remote_port.unwrap_or(0) == 0 {
                return Err("目标端口必须在 1..=65535".to_owned());
            }
        }
        let rule = JumpRuleConfig {
            id: format!("jr_{}", &Uuid::new_v4().simple().to_string()[..12]),
            name: name
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if clean_kind == "proxy" {
                        "跳板代理".to_owned()
                    } else {
                        format!(
                            "{}:{}",
                            remote_host.as_deref().unwrap_or(""),
                            remote_port.unwrap_or(0)
                        )
                    }
                }),
            kind: clean_kind,
            jump_node_id: clean_peer,
            jump_node_name: jump_node_name.unwrap_or_default(),
            local_bind: bind,
            local_port,
            remote_host,
            remote_port,
            enabled: enabled.unwrap_or(true),
        };
        {
            let mut g = self.runtime.write().await;
            g.network.jump_rules.push(rule);
            self.save_network(&g.network);
        }
        self.reconcile_network().await;
        #[cfg(unix)]
        {
            if let Some(ref tun) = self.runtime.read().await.tun {
                tun.clear_dns_cache();
            }
        }
        Ok(self.network_status_json().await)
    }

    pub async fn update_jump_rule(
        &self,
        id: &str,
        enabled: Option<bool>,
    ) -> Result<Value, String> {
        {
            let mut g = self.runtime.write().await;
            let Some(rule) = g.network.jump_rules.iter_mut().find(|r| r.id == id) else {
                return Err("未找到指定跳板规则".to_owned());
            };
            if let Some(v) = enabled {
                rule.enabled = v;
            }
            self.save_network(&g.network);
        }
        self.reconcile_network().await;
        #[cfg(unix)]
        {
            if let Some(ref tun) = self.runtime.read().await.tun {
                tun.clear_dns_cache();
            }
        }
        Ok(self.network_status_json().await)
    }

    pub async fn delete_jump_rule(&self, id: &str) -> Result<Value, String> {
        {
            let mut g = self.runtime.write().await;
            g.network.jump_rules.retain(|r| r.id != id);
            self.save_network(&g.network);
        }
        self.reconcile_network().await;
        #[cfg(unix)]
        {
            if let Some(ref tun) = self.runtime.read().await.tun {
                tun.clear_dns_cache();
            }
        }
        Ok(self.network_status_json().await)
    }

    pub async fn probe_target(
        &self,
        jump_node_id: &str,
        host: String,
        port: u16,
        purpose: Option<String>,
    ) -> Result<Value, String> {
        let node = self.require_node().await?;
        let peer: EndpointId = jump_node_id
            .trim()
            .parse()
            .map_err(|_| "无效的跳板节点 ID".to_owned())?;
        let purpose = match purpose.as_deref() {
            Some("exit") => ForwardPurpose::Exit,
            _ => ForwardPurpose::Jump,
        };
        let (rtt_ms, resolved) =
            probe_forward_target(&node, peer, &host, port, purpose).await?;
        Ok(json!({
            "ok": true,
            "rtt_ms": rtt_ms,
            "resolved_addr": resolved.unwrap_or_default(),
        }))
    }
}

fn is_proxy_jump_kind(kind: &str) -> bool {
    matches!(kind.trim(), "proxy" | "socks_proxy")
}

fn is_disallowed_hub_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_unspecified()
        || ip == Ipv4Addr::new(169, 254, 169, 254)
        || ip == Ipv4Addr::new(169, 254, 170, 2)
}

fn is_disallowed_hub_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_unspecified() || ip == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254) {
        return true;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_disallowed_hub_ipv4(v4);
    }
    false
}

fn parse_hub_url(raw: &str) -> Result<Url, String> {
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("Hub 地址包含非法控制字符".to_owned());
    }
    let clean = raw.trim();
    if clean.is_empty() {
        return Err("Hub 地址不能为空".to_owned());
    }
    let with_scheme = if clean.contains("://") {
        clean.to_owned()
    } else {
        format!("http://{clean}")
    };
    let parsed = Url::parse(&with_scheme).map_err(|e| format!("无效的 Hub 地址 {raw}: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "Hub 地址仅支持 http:// 或 https:// 协议：{}",
            parsed.scheme()
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Hub 地址不允许包含账号或密码凭据".to_owned());
    }
    let Some(host) = parsed.host() else {
        return Err("Hub 地址缺少主机名".to_owned());
    };
    match host {
        url::Host::Ipv4(v4) => {
            if is_disallowed_hub_ipv4(v4) {
                return Err(format!("不允许将 {v4} 作为 Hub 地址"));
            }
        }
        url::Host::Ipv6(v6) => {
            if is_disallowed_hub_ipv6(v6) {
                return Err(format!("不允许将 {v6} 作为 Hub 地址"));
            }
        }
        url::Host::Domain(domain) => {
            let lower = domain.trim_end_matches('.').to_ascii_lowercase();
            if lower.is_empty()
                || lower == "metadata.google.internal"
                || lower == "metadata.goog"
                || lower == "169.254.169.254"
                || lower == "0.0.0.0"
            {
                return Err(format!("不允许将 {domain} 作为 Hub 地址"));
            }
        }
    }
    Ok(parsed)
}

fn parse_group_join_input(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    if let Ok(parsed) = Url::parse(trimmed) {
        if parsed.scheme().eq_ignore_ascii_case("astmora") {
            let mut code = String::new();
            let mut hub = None;
            for (k, v) in parsed.query_pairs() {
                if k == "code" {
                    code = v.trim().to_owned();
                } else if k == "hub" && !v.trim().is_empty() {
                    hub = Some(v.trim().to_owned());
                }
            }
            if !code.is_empty() {
                return (code, hub);
            }
        }
    }
    (trimmed.to_owned(), None)
}

fn build_forward_policy(cfg: &ExitNetworkConfig) -> ForwardServerPolicy {
    ForwardServerPolicy {
        advertise_exit: cfg.advertise_exit,
        allow_jump_lan: cfg.allow_jump_lan,
        advertise_routes: parse_advertise_subnets(&cfg.advertise_routes).unwrap_or_default(),
        web_ui_ingress_port: None,
        capture_proxy_port: None,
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

fn jump_signature(r: &JumpRuleConfig) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}",
        r.kind,
        r.jump_node_id,
        r.local_bind,
        r.local_port,
        r.remote_host.as_deref().unwrap_or(""),
        r.remote_port.unwrap_or(0)
    )
}

fn select_effective_exit(
    preferred_id: Option<&str>,
    auto_select_exit: bool,
    exit_candidates: &[(String, String, EndpointId)],
) -> Option<(String, String, EndpointId)> {
    if let Some(pref) = preferred_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = exit_candidates.iter().find(|(id, _, _)| id == pref) {
            return Some(found.clone());
        }
        if auto_select_exit {
            return exit_candidates.first().cloned();
        }
        return None;
    }
    if auto_select_exit {
        return exit_candidates.first().cloned();
    }
    None
}

fn load_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn save_json_atomic<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_vec_pretty(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(&tmp, data)?;
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use astmora_mesh::SecretKey;

    fn sample_ep(seed: u8) -> EndpointId {
        SecretKey::from_bytes(&[seed; 32]).public()
    }

    #[test]
    fn select_effective_exit_respects_pinned_and_auto_failover() {
        let ep_a = sample_ep(1);
        let ep_b = sample_ep(2);
        let candidates = vec![
            (ep_a.to_string(), "relay-a".to_owned(), ep_a),
            (ep_b.to_string(), "relay-b".to_owned(), ep_b),
        ];

        // Pinned online candidate is chosen even when it is not first.
        let picked = select_effective_exit(Some(&ep_b.to_string()), false, &candidates)
            .expect("pinned online exit should be selected");
        assert_eq!(picked.0, ep_b.to_string());

        // Offline pinned candidate falls back to first online candidate when auto_select_exit is enabled.
        let offline_id = sample_ep(9).to_string();
        let fallback = select_effective_exit(Some(&offline_id), true, &candidates)
            .expect("auto_select_exit should fall back when pinned exit is offline");
        assert_eq!(fallback.0, ep_a.to_string());

        // Offline pinned candidate returns None when auto_select_exit is disabled.
        assert!(select_effective_exit(Some(&offline_id), false, &candidates).is_none());

        // Unpinned with auto_select_exit chooses first candidate; disabled chooses None.
        let auto = select_effective_exit(None, true, &candidates)
            .expect("auto_select_exit should select first candidate");
        assert_eq!(auto.0, ep_a.to_string());
        assert!(select_effective_exit(None, false, &candidates).is_none());
    }

    #[test]
    fn parse_hub_url_rejects_metadata_zero_userinfo_and_control_chars() {
        assert!(parse_hub_url("http://169.254.169.254/latest/meta-data").is_err());
        assert!(parse_hub_url("http://metadata.google.internal/computeMetadata/v1/").is_err());
        assert!(parse_hub_url("http://0.0.0.0:16990").is_err());
        assert!(parse_hub_url("http://[::]:16990").is_err());
        assert!(parse_hub_url("http://user:pass@144.225.124.184:16990").is_err());
        assert!(parse_hub_url("http://144.225.124.184:16990\r\nX-Injected: 1").is_err());
        assert!(parse_hub_url("file:///etc/passwd").is_err());

        // Loopback, LAN, and public HTTP/HTTPS remain allowed.
        assert!(parse_hub_url("http://127.0.0.1:16990").is_ok());
        assert!(parse_hub_url("http://192.168.31.10:16990").is_ok());
        assert!(parse_hub_url("https://hub.example.com").is_ok());
        assert!(parse_hub_url("144.225.124.184:16990").is_ok());
    }

    #[tokio::test]
    async fn create_jump_rule_accepts_proxy_and_socks_proxy_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let engine = AndroidMeshEngine::open(dir.path().to_path_buf(), "TestPhone").unwrap();
        let peer_id = sample_ep(7).to_string();

        let status_after_proxy = engine
            .create_jump_rule(
                Some("定向代理A".to_owned()),
                "proxy".to_owned(),
                peer_id.clone(),
                Some("node-a".to_owned()),
                Some("127.0.0.1".to_owned()),
                10990,
                None,
                None,
                Some(true),
            )
            .await
            .expect("kind=proxy jump rule should succeed without remote_host/remote_port");

        let rules = status_after_proxy["jump_rules"].as_array().unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0]["kind"], "proxy");
        assert_eq!(rules[0]["name"], "定向代理A");

        let status_after_legacy = engine
            .create_jump_rule(
                None,
                "socks_proxy".to_owned(),
                peer_id,
                None,
                None,
                10991,
                None,
                None,
                Some(true),
            )
            .await
            .expect("legacy kind=socks_proxy should also succeed and normalize to proxy");

        let rules = status_after_legacy["jump_rules"].as_array().unwrap();
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[1]["kind"], "proxy");
    }

    #[tokio::test]
    async fn patch_exit_network_persists_exit_health_failover() {
        let dir = tempfile::tempdir().unwrap();
        let engine = AndroidMeshEngine::open(dir.path().to_path_buf(), "TestPhone").unwrap();

        let initial = engine.network_status_json().await;
        assert_eq!(initial["config"]["exit_health_failover"], true);
        assert_eq!(initial["config"]["exit_rtt_threshold_ms"], 1500);

        let updated = engine
            .patch_exit_network(ExitNetworkPatch {
                exit_health_failover: Some(false),
                exit_rtt_threshold_ms: Some(2200),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(updated["config"]["exit_health_failover"], false);
        assert_eq!(updated["config"]["exit_rtt_threshold_ms"], 2200);

        // Reload from disk to ensure persistence across restarts.
        let reloaded = AndroidMeshEngine::open(dir.path().to_path_buf(), "TestPhone").unwrap();
        let reloaded_net = reloaded.network_status_json().await;
        assert_eq!(reloaded_net["config"]["exit_health_failover"], false);
        assert_eq!(reloaded_net["config"]["exit_rtt_threshold_ms"], 2200);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn attach_tun_fd_closes_raw_fd_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let engine = AndroidMeshEngine::open(dir.path().to_path_buf(), "TestPhone").unwrap();

        let mut fds = [-1i32; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let read_fd = fds[0];
        let write_fd = fds[1];

        // Node is not connected yet, so attach_tun_fd fails early on require_node().
        let err = engine
            .attach_tun_fd(read_fd, "tun0".to_owned(), 1380)
            .await
            .expect_err("attach_tun_fd should fail when mesh node is not connected");
        assert!(!err.is_empty());

        // `read_fd` MUST have been closed by RawFdGuard rather than leaked.
        let fd_flags = unsafe { libc::fcntl(read_fd, libc::F_GETFD) };
        assert_eq!(fd_flags, -1, "raw_fd should be closed on attach_tun_fd error");

        unsafe {
            libc::close(write_fd);
        }
    }
}
