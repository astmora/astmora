use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::Duration,
};

use astmora_hands::{astmora_acp::AcpAgentInfo, NodeHost};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::watch;
use uuid::Uuid;

const DEFAULT_LOCAL_URL: &str = "http://127.0.0.1:8000";
const DEFAULT_SERVER_URL: &str = "http://127.0.0.1:8100";
pub const DEFAULT_WEB_ACCESS_PORT: u16 = 3000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebAccessConfig {
    /// Web access is disabled by default; users must opt in from the Linux/Windows native app.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_web_access_port")]
    pub port: u16,
    /// When enabled, bind `0.0.0.0` (LAN / Mesh + localhost) instead of `127.0.0.1` only.
    #[serde(default = "default_true")]
    pub allow_lan: bool,
    #[serde(default)]
    pub require_token: bool,
    #[serde(default)]
    pub access_token: String,
}

fn default_web_access_port() -> u16 {
    DEFAULT_WEB_ACCESS_PORT
}

fn default_true() -> bool {
    true
}

impl Default for WebAccessConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_WEB_ACCESS_PORT,
            allow_lan: true,
            require_token: false,
            access_token: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopConnectionMode {
    Local,
    Server,
}

impl Default for DesktopConnectionMode {
    fn default() -> Self {
        Self::Local
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DesktopProfile {
    #[serde(default)]
    pub mode: DesktopConnectionMode,
    #[serde(default = "default_local_url")]
    pub local_url: String,
    #[serde(default = "default_server_url")]
    pub server_url: String,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default = "default_true")]
    pub full_disk: bool,
    #[serde(default = "default_device_id")]
    pub device_id: String,
    #[serde(default = "default_device_name")]
    pub device_name: String,
    #[serde(default)]
    pub mesh_node_id: Option<String>,
    #[serde(default)]
    pub mesh_hub_url: Option<String>,
    #[serde(default)]
    pub web_access: WebAccessConfig,
}

fn default_local_url() -> String {
    std::env::var("ASTMORA_DESKTOP_LOCAL_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .unwrap_or_else(|| DEFAULT_LOCAL_URL.to_owned())
}

fn default_server_url() -> String {
    std::env::var("ASTMORA_DESKTOP_SERVER_URL")
        .or_else(|_| std::env::var("ASTMORA_DESKTOP_API_BASE_URL"))
        .or_else(|_| std::env::var("AWB_DESKTOP_API_BASE_URL"))
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .unwrap_or_else(|| DEFAULT_SERVER_URL.to_owned())
}

fn default_device_id() -> String {
    format!("desktop-{}", &Uuid::new_v4().simple().to_string()[..12])
}

fn default_device_name() -> String {
    let host = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Desktop".to_owned());
    format!("{host} 桌面端")
}

impl Default for DesktopProfile {
    fn default() -> Self {
        let env_api = std::env::var("ASTMORA_DESKTOP_API_BASE_URL")
            .or_else(|_| std::env::var("AWB_DESKTOP_API_BASE_URL"))
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_owned())
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"));
        let local_url = default_local_url();
        let (mode, server_url) = match env_api {
            Some(url) if url != local_url => (DesktopConnectionMode::Server, url),
            _ => (DesktopConnectionMode::Local, default_server_url()),
        };
        let workspace = default_user_workspace();
        Self {
            mode,
            local_url,
            server_url,
            workspace,
            read_only: false,
            full_disk: true,
            device_id: default_device_id(),
            device_name: default_device_name(),
            mesh_node_id: None,
            mesh_hub_url: None,
            web_access: WebAccessConfig::default(),
        }
    }
}

impl DesktopProfile {
    pub fn active_base_url(&self) -> String {
        match self.mode {
            DesktopConnectionMode::Local => self.local_url.trim_end_matches('/').to_owned(),
            DesktopConnectionMode::Server => self.server_url.trim_end_matches('/').to_owned(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct DesktopConnectionStateView {
    pub mode: DesktopConnectionMode,
    pub active_base_url: String,
    pub local_url: String,
    pub server_url: String,
    pub workspace: Option<String>,
    pub read_only: bool,
    pub full_disk: bool,
    pub device_id: String,
    pub device_name: String,
    pub mesh_node_id: Option<String>,
    pub mesh_hub_url: Option<String>,
    pub node_running: bool,
    pub local_acp_agents: Vec<AcpAgentInfo>,
}

#[derive(Debug, Deserialize)]
pub struct SwitchDesktopModeInput {
    pub mode: DesktopConnectionMode,
    #[serde(default)]
    pub server_url: Option<String>,
    #[serde(default)]
    pub local_url: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub read_only: Option<bool>,
    #[serde(default)]
    pub full_disk: Option<bool>,
    #[serde(default)]
    pub mesh_node_id: Option<String>,
    #[serde(default)]
    pub mesh_hub_url: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
struct MeshTunnelHealedEvent {
    node_id: String,
    server_url: String,
}

struct BridgeInner {
    profile: DesktopProfile,
    node_stop: Option<watch::Sender<bool>>,
    heal_stop: Option<watch::Sender<bool>>,
    local_server_child: Option<Child>,
    cached_acp_agents: Vec<AcpAgentInfo>,
    app_handle: Option<AppHandle>,
}

pub struct DesktopNodeBridge {
    inner: Mutex<BridgeInner>,
}

impl Default for DesktopNodeBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopNodeBridge {
    pub fn new() -> Self {
        let mut profile = load_profile().unwrap_or_default();
        if let Ok(identity) = astmora_mesh::identity::load_or_create(None) {
            profile.device_id = identity.stable_device_id();
            if profile.device_name.trim().is_empty() {
                profile.device_name = identity.name;
            }
        }
        let _ = save_profile(&profile);
        let probe_host = if profile.full_disk {
            NodeHost::new_full_disk(
                profile.workspace.as_deref().map(PathBuf::from),
                profile.read_only,
            )
        } else {
            NodeHost::new(
                profile.workspace.as_deref().map(PathBuf::from),
                profile.read_only,
            )
        };
        let cached_acp_agents = probe_host.local_acp_agents();
        Self {
            inner: Mutex::new(BridgeInner {
                profile,
                node_stop: None,
                heal_stop: None,
                local_server_child: None,
                cached_acp_agents,
                app_handle: None,
            }),
        }
    }

    pub fn attach_app_handle(&self, handle: AppHandle) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.app_handle = Some(handle);
    }

    pub fn active_base_url(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .profile
            .active_base_url()
    }

    pub fn web_access_config(&self) -> WebAccessConfig {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .profile
            .web_access
            .clone()
    }

    pub fn save_web_access_config(&self, config: WebAccessConfig) -> Result<(), String> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.profile.web_access = config;
        save_profile(&guard.profile)
    }

    pub fn state_view(&self) -> DesktopConnectionStateView {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.cached_acp_agents = astmora_hands::astmora_acp::AcpCatalog::from_env().list();
        DesktopConnectionStateView {
            mode: guard.profile.mode,
            active_base_url: guard.profile.active_base_url(),
            local_url: guard.profile.local_url.clone(),
            server_url: guard.profile.server_url.clone(),
            workspace: guard.profile.workspace.clone(),
            read_only: guard.profile.read_only,
            full_disk: guard.profile.full_disk,
            device_id: guard.profile.device_id.clone(),
            device_name: guard.profile.device_name.clone(),
            mesh_node_id: guard.profile.mesh_node_id.clone(),
            mesh_hub_url: guard.profile.mesh_hub_url.clone(),
            node_running: guard.node_stop.is_some(),
            local_acp_agents: guard.cached_acp_agents.clone(),
        }
    }

    /// Start whichever background helper matches the current mode:
    /// - `Server` (Join Mode): connect `astmora-hands` to Host A so this machine exposes full-disk Hands + local ACP.
    ///   When joining via a Mesh loopback tunnel whose ephemeral port died across app reinstall/restart,
    ///   automatically re-open the tunnel via the local daemon, persist the fresh URL, and notify the WebView.
    /// - `Local` (Host Mode): best-effort ensure local daemon is reachable on `local_url`.
    pub fn apply_runtime_services(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // Stop any previous background node / tunnel-heal tasks first.
        if let Some(stop_tx) = guard.node_stop.take() {
            let _ = stop_tx.send(true);
        }
        if let Some(stop_tx) = guard.heal_stop.take() {
            let _ = stop_tx.send(true);
        }

        let profile = guard.profile.clone();
        let app_handle = guard.app_handle.clone();
        match profile.mode {
            DesktopConnectionMode::Server => {
                // Tear down desktop-owned local server ONLY when switching to a direct remote URL.
                // When joining via Astmora Mesh loopback tunnel (`mesh_node_id` set on loopback URL),
                // keep the local server alive because its MeshManager hosts the loopback tunnel.
                let primary_url = profile.server_url.trim_end_matches('/').to_owned();
                let store = crate::hosts_store::load_store_at(
                    &crate::hosts_store::resolve_astmora_home(),
                );
                let mesh_target_node_id = resolve_mesh_loopback_target(&profile, &store);
                let is_mesh_loopback = mesh_target_node_id.is_some();
                if is_mesh_loopback {
                    if guard.local_server_child.is_none() && !is_local_port_open(&profile.local_url) {
                        guard.local_server_child = try_spawn_local_server(
                            &profile.local_url,
                            profile.workspace.as_deref(),
                        );
                    }
                } else if let Some(mut child) = guard.local_server_child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }

                let tunnel_port_open =
                    !is_mesh_loopback || (!primary_url.is_empty() && is_local_port_open(&primary_url));

                if let Some(target_node_id) = mesh_target_node_id {
                    if let Some(handle) = app_handle {
                        let (heal_tx, mut heal_rx) = watch::channel(false);
                        guard.heal_stop = Some(heal_tx);
                        let local_url = profile.local_url.trim_end_matches('/').to_owned();
                        let current_url = primary_url.clone();
                        let needs_immediate_heal = !tunnel_port_open;
                        tauri::async_runtime::spawn(async move {
                            let backoffs_ms: &[u64] = &[250, 500, 1000, 1500, 2000, 3000, 5000];
                            let mut attempt: usize = 0;
                            loop {
                                if *heal_rx.borrow() {
                                    break;
                                }
                                match request_live_mesh_tunnel(
                                    &local_url,
                                    &target_node_id,
                                    &current_url,
                                )
                                .await
                                {
                                    Ok(Some(new_url)) => {
                                        handle
                                            .state::<DesktopNodeBridge>()
                                            .apply_healed_mesh_tunnel(&target_node_id, &new_url);
                                        break;
                                    }
                                    Ok(None) => {
                                        if needs_immediate_heal {
                                            // Same port came back live; ensure hands bridge starts.
                                            handle
                                                .state::<DesktopNodeBridge>()
                                                .apply_runtime_services();
                                        }
                                        break;
                                    }
                                    Err(()) => {
                                        if !needs_immediate_heal && attempt >= 2 {
                                            // Port was already open and local daemon isn't ready; stop polling.
                                            break;
                                        }
                                        let wait_ms = backoffs_ms
                                            [attempt.min(backoffs_ms.len() - 1)];
                                        attempt = attempt.saturating_add(1);
                                        tokio::select! {
                                            _ = heal_rx.changed() => break,
                                            _ = tokio::time::sleep(Duration::from_millis(wait_ms)) => {}
                                        }
                                    }
                                }
                            }
                        });
                    }
                }

                // If this is a Mesh loopback tunnel whose ephemeral port died across restart/install,
                // wait for the heal task above to re-open the tunnel and invoke `apply_runtime_services`
                // with the live URL instead of hammering the dead loopback port.
                if !tunnel_port_open {
                    return;
                }

                let ws_path = profile
                    .workspace
                    .as_deref()
                    .and_then(|s| astmora_hands::resolve_workspace(Some(Path::new(s))))
                    .or_else(|| astmora_hands::resolve_workspace(None));
                let host = if profile.full_disk {
                    NodeHost::new_full_disk(ws_path, profile.read_only)
                } else {
                    NodeHost::new(ws_path, profile.read_only)
                };
                guard.cached_acp_agents = host.local_acp_agents();
                let (stop_tx, stop_rx) = watch::channel(false);
                guard.node_stop = Some(stop_tx);
                let mut candidate_urls = vec![primary_url.clone()];
                let mut device_token: Option<String> = None;
                for saved in &store.hosts {
                    let matches_url = saved
                        .last_working_url
                        .as_deref()
                        .map(|u| u.trim_end_matches('/'))
                        == Some(primary_url.as_str())
                        || saved
                            .endpoints
                            .iter()
                            .any(|e| e.url.trim_end_matches('/') == primary_url.as_str());
                    if matches_url {
                        if let Some(tok) = saved
                            .device_token
                            .as_deref()
                            .filter(|t| !t.trim().is_empty())
                        {
                            device_token = Some(tok.to_owned());
                        }
                        let primary_is_loopback = is_loopback_endpoint("", &primary_url);
                        for ep in &saved.endpoints {
                            if !primary_is_loopback && is_loopback_endpoint(&ep.kind, &ep.url) {
                                continue;
                            }
                            let clean = ep.url.trim_end_matches('/').to_owned();
                            if !clean.is_empty() && !candidate_urls.contains(&clean) {
                                candidate_urls.push(clean);
                            }
                        }
                        break;
                    }
                }
                let device_id = profile.device_id.clone();
                let device_name = profile.device_name.clone();
                tauri::async_runtime::spawn(async move {
                    astmora_hands::run_headless_node_with_options(
                        candidate_urls,
                        device_token,
                        device_id,
                        "desktop".into(),
                        device_name,
                        host,
                        stop_rx,
                    )
                    .await;
                });
            }
            DesktopConnectionMode::Local => {
                let local_url = profile.local_url.clone();
                if guard.local_server_child.is_none() && !is_local_port_open(&local_url) {
                    guard.local_server_child =
                        try_spawn_local_server(&local_url, profile.workspace.as_deref());
                }
                let probe_host = if profile.full_disk {
                    NodeHost::new_full_disk(
                        profile.workspace.as_deref().map(PathBuf::from),
                        profile.read_only,
                    )
                } else {
                    NodeHost::new(
                        profile.workspace.as_deref().map(PathBuf::from),
                        profile.read_only,
                    )
                };
                guard.cached_acp_agents = probe_host.local_acp_agents();
            }
        }
    }

    pub fn switch_mode(
        &self,
        input: SwitchDesktopModeInput,
    ) -> Result<DesktopConnectionStateView, String> {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.profile.mode = input.mode;
            if let Some(url) = input
                .server_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    return Err("中心服务地址必须以 http:// 或 https:// 开头".into());
                }
                guard.profile.server_url = url.trim_end_matches('/').to_owned();
            }
            if let Some(url) = input
                .local_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    return Err("本地服务地址必须以 http:// 或 https:// 开头".into());
                }
                guard.profile.local_url = url.trim_end_matches('/').to_owned();
            }
            if let Some(ws) = input.workspace {
                let trimmed = ws.trim();
                if trimmed.is_empty() {
                    guard.profile.workspace = None;
                } else {
                    let canonical = astmora_hands::hands::canonicalize_workspace(Path::new(trimmed))?;
                    guard.profile.workspace = Some(canonical.display().to_string());
                }
            }
            if let Some(ro) = input.read_only {
                guard.profile.read_only = ro;
            }
            if let Some(fd) = input.full_disk {
                guard.profile.full_disk = fd;
            }
            if input.mode == DesktopConnectionMode::Local {
                guard.profile.mesh_node_id = None;
                guard.profile.mesh_hub_url = None;
            } else {
                if let Some(node_id) = input.mesh_node_id {
                    let clean = node_id.trim().to_owned();
                    guard.profile.mesh_node_id = if clean.is_empty() { None } else { Some(clean) };
                }
                if let Some(hub) = input.mesh_hub_url {
                    let clean = hub.trim().trim_end_matches('/').to_owned();
                    guard.profile.mesh_hub_url = if clean.is_empty() { None } else { Some(clean) };
                }
            }
            save_profile(&guard.profile)?;
        }
        self.apply_runtime_services();
        Ok(self.state_view())
    }

    pub fn apply_healed_mesh_tunnel(&self, node_id: &str, new_url: &str) -> bool {
        let clean_node = node_id.trim();
        let clean_url = new_url.trim().trim_end_matches('/');
        if clean_node.is_empty()
            || (!clean_url.starts_with("http://") && !clean_url.starts_with("https://"))
        {
            return false;
        }
        let home = crate::hosts_store::resolve_astmora_home();
        let app_handle = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut store = crate::hosts_store::load_store_at(&home);
            let current_target = resolve_mesh_loopback_target(&guard.profile, &store);
            if !current_target
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(clean_node))
            {
                return false;
            }
            let same_url = guard
                .profile
                .server_url
                .trim_end_matches('/')
                .eq_ignore_ascii_case(clean_url);
            if same_url && guard.node_stop.is_some() {
                return false;
            }
            guard.profile.server_url = clean_url.to_owned();
            guard.profile.mesh_node_id = Some(clean_node.to_owned());
            let _ = save_profile(&guard.profile);

            let mut host_updated = false;
            for saved in &mut store.hosts {
                let matches = saved
                    .node_id
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(clean_node))
                    || saved.daemon_id.eq_ignore_ascii_case(clean_node)
                    || saved.id.eq_ignore_ascii_case(clean_node);
                if matches {
                    saved.last_working_url = Some(clean_url.to_owned());
                    saved.updated_at = chrono::Utc::now().to_rfc3339();
                    host_updated = true;
                }
            }
            if host_updated {
                let _ = crate::hosts_store::save_store_at(&home, &store);
            }
            guard.app_handle.clone()
        };
        self.apply_runtime_services();
        if let Some(handle) = app_handle {
            let _ = handle.emit(
                "desktop://mesh-tunnel-healed",
                MeshTunnelHealedEvent {
                    node_id: clean_node.to_owned(),
                    server_url: clean_url.to_owned(),
                },
            );
        }
        true
    }

    pub fn shutdown(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(stop_tx) = guard.heal_stop.take() {
            let _ = stop_tx.send(true);
        }
        if let Some(stop_tx) = guard.node_stop.take() {
            let _ = stop_tx.send(true);
        }
        if let Some(mut child) = guard.local_server_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for DesktopNodeBridge {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn profile_path() -> Result<PathBuf, String> {
    let base = directories::BaseDirs::new()
        .ok_or_else(|| "无法定位本地配置目录".to_owned())?;
    Ok(base.config_dir().join("astmora").join("desktop-profile.json"))
}

fn load_profile() -> Option<DesktopProfile> {
    let path = profile_path().ok()?;
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_profile(profile: &DesktopProfile) -> Result<(), String> {
    let path = profile_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建桌面配置目录失败：{e}"))?;
    }
    let body = serde_json::to_string_pretty(profile)
        .map_err(|e| format!("序列化桌面配置失败：{e}"))?;
    fs::write(&path, body).map_err(|e| format!("写入桌面配置失败：{e}"))
}

fn resolve_mesh_loopback_target(
    profile: &DesktopProfile,
    store: &crate::hosts_store::SharedHostStore,
) -> Option<String> {
    if profile.mode != DesktopConnectionMode::Server {
        return None;
    }
    let primary_url = profile.server_url.trim().trim_end_matches('/');
    let local_url = profile.local_url.trim().trim_end_matches('/');
    let is_non_local_loopback = primary_url.is_empty()
        || (is_loopback_endpoint("", primary_url) && !primary_url.eq_ignore_ascii_case(local_url));
    if !is_non_local_loopback {
        return None;
    }
    if let Some(node_id) = profile
        .mesh_node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(node_id.to_owned());
    }
    for saved in &store.hosts {
        let matches_url = !primary_url.is_empty()
            && saved
                .last_working_url
                .as_deref()
                .map(|u| u.trim().trim_end_matches('/'))
                .is_some_and(|u| u.eq_ignore_ascii_case(primary_url));
        let matches_active = store.active_host.as_deref().is_some_and(|active| {
            let clean = active.trim();
            !clean.is_empty()
                && (saved.daemon_id.eq_ignore_ascii_case(clean)
                    || saved.id.eq_ignore_ascii_case(clean)
                    || saved
                        .node_id
                        .as_deref()
                        .is_some_and(|nid| nid.eq_ignore_ascii_case(clean)))
        });
        if matches_url || matches_active {
            if let Some(nid) = saved
                .node_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(nid.to_owned());
            }
        }
    }
    None
}

async fn request_live_mesh_tunnel(
    local_url: &str,
    node_id: &str,
    current_tunnel_url: &str,
) -> Result<Option<String>, ()> {
    let base = local_url.trim().trim_end_matches('/');
    if base.is_empty() || node_id.trim().is_empty() {
        return Err(());
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|_| ())?;
    let status_resp = client
        .get(format!("{base}/api/mesh/status"))
        .send()
        .await
        .map_err(|_| ())?;
    if !status_resp.status().is_success() {
        return Err(());
    }
    let status_json: serde_json::Value = status_resp.json().await.map_err(|_| ())?;
    if status_json.get("status").and_then(|v| v.as_str()) != Some("ready") {
        return Err(());
    }
    if let Some(tunnels) = status_json
        .get("active_tunnels")
        .and_then(|v| v.as_array())
    {
        for entry in tunnels {
            let entry_node = entry
                .get("node_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if entry_node.eq_ignore_ascii_case(node_id) {
                let live_url = entry
                    .get("local_url")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().trim_end_matches('/'))
                    .unwrap_or_default();
                if (live_url.starts_with("http://") || live_url.starts_with("https://"))
                    && is_local_port_open(live_url)
                {
                    if live_url.eq_ignore_ascii_case(current_tunnel_url.trim().trim_end_matches('/'))
                    {
                        return Ok(None);
                    }
                    return Ok(Some(live_url.to_owned()));
                }
            }
        }
    }

    let open_resp = client
        .post(format!("{base}/api/mesh/tunnels/open"))
        .json(&serde_json::json!({ "node_id": node_id }))
        .send()
        .await
        .map_err(|_| ())?;
    if !open_resp.status().is_success() {
        return Err(());
    }
    let open_json: serde_json::Value = open_resp.json().await.map_err(|_| ())?;
    let opened_url = open_json
        .get("local_url")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().trim_end_matches('/'))
        .unwrap_or_default();
    if opened_url.starts_with("http://") || opened_url.starts_with("https://") {
        if opened_url.eq_ignore_ascii_case(current_tunnel_url.trim().trim_end_matches('/')) {
            Ok(None)
        } else {
            Ok(Some(opened_url.to_owned()))
        }
    } else {
        Err(())
    }
}

fn is_loopback_endpoint(kind: &str, url: &str) -> bool {
    if kind.eq_ignore_ascii_case("loopback") {
        return true;
    }
    let stripped = url
        .trim()
        .strip_prefix("http://")
        .or_else(|| url.trim().strip_prefix("https://"))
        .unwrap_or(url.trim());
    let host_part = stripped.split('/').next().unwrap_or("");
    let host_only = if host_part.starts_with('[') {
        host_part
            .split(']')
            .next()
            .unwrap_or("")
            .trim_start_matches('[')
    } else {
        host_part.split(':').next().unwrap_or(host_part)
    };
    let lower = host_only.to_ascii_lowercase();
    lower == "localhost" || lower == "::1" || lower.starts_with("127.")
}

fn is_local_port_open(url: &str) -> bool {
    let stripped = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url);
    let host_port = stripped.split('/').next().unwrap_or("127.0.0.1:8000");
    std::net::TcpStream::connect_timeout(
        &host_port
            .parse()
            .unwrap_or_else(|_| "127.0.0.1:8000".parse().unwrap()),
        Duration::from_millis(250),
    )
    .is_ok()
}

fn default_user_workspace() -> Option<String> {
    let candidate = if let Ok(root) = std::env::var("ASTMORA_ROOT") {
        let trimmed = root.trim();
        if !trimmed.is_empty() {
            Some(PathBuf::from(trimmed).join("workspace"))
        } else {
            None
        }
    } else {
        None
    }
    .or_else(|| {
        let user_dirs = directories::UserDirs::new()?;
        #[cfg(windows)]
        {
            Some(
                user_dirs
                    .document_dir()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| user_dirs.home_dir().join("Documents"))
                    .join("Astmora"),
            )
        }
        #[cfg(not(windows))]
        {
            Some(user_dirs.home_dir().join("workspace"))
        }
    });

    if let Some(dir) = candidate {
        let _ = fs::create_dir_all(&dir);
        if let Ok(canon) = astmora_hands::hands::canonicalize_workspace(&dir) {
            return Some(canon.display().to_string());
        }
        return Some(dir.display().to_string());
    }
    astmora_hands::resolve_workspace(None).map(|p| p.display().to_string())
}

fn local_server_data_dir() -> PathBuf {
    if let Ok(root) = std::env::var("ASTMORA_ROOT") {
        let trimmed = root.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(".astmora").join("data");
        }
    }
    if let Some(base) = directories::BaseDirs::new() {
        return base.data_local_dir().join("astmora").join("data");
    }
    PathBuf::from(".data")
}

#[cfg(windows)]
fn try_start_windows_system_server_task(local_url: &str, bind_addr: &str) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const SYSTEM_TASK_NAME: &str = "AstmoraServer-System";

    if std::env::var("ASTMORA_ROOT")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
    {
        return false;
    }
    if !matches!(bind_addr, "127.0.0.1:8000" | "localhost:8000") {
        return false;
    }

    let exists = Command::new("schtasks.exe")
        .args(["/Query", "/TN", SYSTEM_TASK_NAME])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !exists {
        return false;
    }

    let started = Command::new("schtasks.exe")
        .args(["/Run", "/TN", SYSTEM_TASK_NAME])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !started {
        return false;
    }

    // Wait for the SYSTEM Session-0 broker to spawn the Session-1 worker and bind :8000
    // so Desktop does not race to spawn a non-SYSTEM child process that blocks UAC/LockScreen input.
    for _ in 0..64 {
        if is_local_port_open(local_url) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(125));
    }
    false
}

fn try_spawn_local_server(local_url: &str, workspace: Option<&str>) -> Option<Child> {
    let bind_addr = local_url
        .strip_prefix("http://")
        .or_else(|| local_url.strip_prefix("https://"))
        .unwrap_or("127.0.0.1:8000")
        .split('/')
        .next()
        .unwrap_or("127.0.0.1:8000");
    #[cfg(windows)]
    if try_start_windows_system_server_task(local_url, bind_addr) {
        return None;
    }
    let bin_name = if cfg!(windows) {
        "astmora-server.exe"
    } else {
        "astmora-server"
    };
    let unified_bin = if cfg!(windows) {
        "astmora.exe"
    } else {
        "astmora"
    };
    let data_dir = local_server_data_dir();
    let _ = fs::create_dir_all(&data_dir);
    let ws_root = workspace
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| default_user_workspace().map(PathBuf::from))
        .unwrap_or_else(|| data_dir.clone());

    let mut candidates: Vec<(PathBuf, Vec<&'static str>)> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push((dir.join(unified_bin), vec!["serve", "--quiet"]));
            candidates.push((dir.join(bin_name), vec![]));
        }
    }
    candidates.push((PathBuf::from(unified_bin), vec!["serve", "--quiet"]));
    candidates.push((PathBuf::from(bin_name), vec![]));
    for (bin, extra_args) in candidates {
        let mut cmd = Command::new(&bin);
        cmd.args(extra_args)
            .env("ASTMORA_NEXT_BIND", bind_addr)
            .env("ASTMORA_NEXT_DATA_DIR", &data_dir)
            .env("ASTMORA_NEXT_WORKSPACE_ROOT", &ws_root)
            .current_dir(&ws_root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        if let Ok(mut child) = cmd.spawn() {
            // Wait briefly so the WebView finds 127.0.0.1:8000 listening immediately.
            let mut exited_early = false;
            for _ in 0..60 {
                if is_local_port_open(local_url) {
                    return Some(child);
                }
                if let Ok(Some(_)) = child.try_wait() {
                    exited_early = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(125));
            }
            if !exited_early {
                return Some(child);
            }
        }
    }
    None
}

#[tauri::command]
pub fn get_desktop_connection_state(
    bridge: tauri::State<'_, DesktopNodeBridge>,
) -> DesktopConnectionStateView {
    bridge.state_view()
}

#[tauri::command]
pub fn switch_desktop_connection_mode(
    bridge: tauri::State<'_, DesktopNodeBridge>,
    input: SwitchDesktopModeInput,
) -> Result<DesktopConnectionStateView, String> {
    bridge.switch_mode(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosts_store::{SharedHost, SharedHostStore};

    fn base_profile() -> DesktopProfile {
        DesktopProfile {
            mode: DesktopConnectionMode::Server,
            local_url: "http://127.0.0.1:8000".into(),
            server_url: "http://127.0.0.1:54321".into(),
            workspace: None,
            read_only: false,
            full_disk: true,
            device_id: "desktop-test".into(),
            device_name: "Test Desktop".into(),
            mesh_node_id: Some("node-home-server".into()),
            mesh_hub_url: None,
            web_access: WebAccessConfig::default(),
        }
    }

    #[test]
    fn resolves_mesh_loopback_target_from_profile() {
        let profile = base_profile();
        let store = SharedHostStore::default();
        assert_eq!(
            resolve_mesh_loopback_target(&profile, &store).as_deref(),
            Some("node-home-server")
        );
    }

    #[test]
    fn skips_local_mode_and_direct_lan_hosts() {
        let store = SharedHostStore::default();
        let mut local_profile = base_profile();
        local_profile.mode = DesktopConnectionMode::Local;
        assert_eq!(resolve_mesh_loopback_target(&local_profile, &store), None);

        let mut lan_profile = base_profile();
        lan_profile.server_url = "http://192.168.31.110:8000".into();
        assert_eq!(resolve_mesh_loopback_target(&lan_profile, &store), None);

        let mut same_as_local = base_profile();
        same_as_local.server_url = "http://127.0.0.1:8000".into();
        assert_eq!(resolve_mesh_loopback_target(&same_as_local, &store), None);
    }

    #[test]
    fn recovers_mesh_node_id_from_shared_hosts_store_when_profile_omits_it() {
        let mut profile = base_profile();
        profile.mesh_node_id = None;
        let store = SharedHostStore {
            active_host: Some("home-server".into()),
            hosts: vec![SharedHost {
                id: "home-server".into(),
                daemon_id: "home-server".into(),
                name: "home-server".into(),
                endpoints: vec![],
                device_id: None,
                device_token: None,
                last_working_url: Some("http://127.0.0.1:54321".into()),
                node_id: Some("node-from-store".into()),
                hub_url: None,
                transport: Some("mesh".into()),
                last_path_kind: None,
                last_rtt_ms: None,
                updated_at: String::new(),
            }],
        };
        assert_eq!(
            resolve_mesh_loopback_target(&profile, &store).as_deref(),
            Some("node-from-store")
        );
    }
}
