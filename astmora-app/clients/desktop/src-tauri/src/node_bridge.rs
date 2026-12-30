use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopPetConfig {
    #[serde(default = "default_pet_enabled")]
    pub enabled: bool,
}

fn default_pet_enabled() -> bool {
    true
}

impl Default for DesktopPetConfig {
    fn default() -> Self {
        Self {
            enabled: default_pet_enabled(),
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
    #[serde(default)]
    pub pet: DesktopPetConfig,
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

fn detect_os_hostname() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        for key in ["ComputerName", "LocalHostName"] {
            if let Ok(out) = Command::new("scutil").args(["--get", key]).output() {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                    if !s.is_empty() {
                        return Some(s);
                    }
                }
            }
        }
    }
    #[cfg(unix)]
    {
        if let Ok(out) = Command::new("hostname").arg("-s").output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
        if let Ok(raw) = fs::read_to_string("/etc/hostname") {
            let s = raw.trim().to_owned();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

fn default_device_name() -> String {
    let host = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(detect_os_hostname)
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
            pet: DesktopPetConfig::default(),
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
    pub local_server_ready: bool,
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
    local_watch_stop: Option<watch::Sender<bool>>,
    local_server_child: Option<Child>,
    local_server_spawning: bool,
    local_server_ready: bool,
    cached_acp_agents: Vec<AcpAgentInfo>,
    app_handle: Option<AppHandle>,
}

pub struct DesktopNodeBridge {
    inner: Arc<Mutex<BridgeInner>>,
    local_server_ready_tx: Arc<watch::Sender<bool>>,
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
            if !identity.name.trim().is_empty() {
                profile.device_name = identity.name;
            }
        }
        let _ = save_profile(&profile);
        let (local_server_ready_tx, _) = watch::channel(false);
        // Defer PATH / ACP binary scanning to `apply_runtime_services_async()` off the GUI thread
        // so desktop startup never stalls before creating the native window / WebView2.
        Self {
            inner: Arc::new(Mutex::new(BridgeInner {
                profile,
                node_stop: None,
                heal_stop: None,
                local_watch_stop: None,
                local_server_child: None,
                local_server_spawning: false,
                local_server_ready: false,
                cached_acp_agents: Vec::new(),
                app_handle: None,
            })),
            local_server_ready_tx: Arc::new(local_server_ready_tx),
        }
    }

    pub fn expects_local_server(&self) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.profile.mode == DesktopConnectionMode::Local
            || is_loopback_endpoint("", &guard.profile.active_base_url())
    }

    pub async fn wait_local_server_ready(&self, timeout: Duration) -> bool {
        let mut rx = self.local_server_ready_tx.subscribe();
        if *rx.borrow() {
            return true;
        }
        tokio::time::timeout(timeout, rx.wait_for(|&ready| ready))
            .await
            .map(|res| res.is_ok())
            .unwrap_or(false)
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

    pub fn local_base_url(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .profile
            .local_url
            .trim_end_matches('/')
            .to_owned()
    }

    pub fn device_name(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .profile
            .device_name
            .trim()
            .to_owned()
    }

    pub fn set_device_name(&self, raw_name: &str) -> Result<DesktopConnectionStateView, String> {
        let clean = raw_name.trim();
        if clean.is_empty() {
            return Err("设备名称不能为空".into());
        }
        if clean.chars().count() > 64 {
            return Err("设备名称长度不能超过 64 个字符".into());
        }
        if clean.chars().any(char::is_control) {
            return Err("设备名称不能包含控制字符".into());
        }
        let clean_owned = clean.to_owned();
        let should_restart_services = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let changed = guard.profile.device_name != clean_owned;
            guard.profile.device_name = clean_owned.clone();
            save_profile(&guard.profile)?;
            changed && guard.profile.mode == DesktopConnectionMode::Server
        };
        if let Ok(mut identity) = astmora_mesh::identity::load_or_create(None) {
            if identity.name != clean_owned {
                identity.name = clean_owned;
                let home = astmora_mesh::identity::resolve_astmora_home(None);
                let _ = astmora_mesh::identity::save_device_keypair(
                    &astmora_mesh::identity::device_key_path(&home),
                    &identity,
                );
            }
        }
        if should_restart_services {
            self.apply_runtime_services_async();
        }
        Ok(self.state_view())
    }

    pub fn is_remote_server_mode(&self) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.profile.mode != DesktopConnectionMode::Server {
            return false;
        }
        let active = guard.profile.active_base_url().to_ascii_lowercase();
        !active.contains("127.0.0.1")
            && !active.contains("localhost")
            && !active.contains("[::1]")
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

    pub fn pet_config(&self) -> DesktopPetConfig {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .profile
            .pet
            .clone()
    }

    pub fn save_pet_config(&self, config: DesktopPetConfig) -> Result<(), String> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.profile.pet = config;
        save_profile(&guard.profile)
    }

    pub fn state_view(&self) -> DesktopConnectionStateView {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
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
            local_server_ready: guard.local_server_ready,
            local_acp_agents: guard.cached_acp_agents.clone(),
        }
    }

    /// Non-blocking version of `apply_runtime_services` for startup and UI commands so
    /// spawning/polling the local server never stalls the Win32 / macOS / GTK GUI thread.
    pub fn apply_runtime_services_async(&self) {
        let inner = Arc::clone(&self.inner);
        let ready_tx = Arc::clone(&self.local_server_ready_tx);
        std::thread::spawn(move || {
            apply_runtime_services_inner(&inner, &ready_tx);
        });
    }

    /// Start whichever background helper matches the current mode:
    /// - `Server` (Join Mode): connect `astmora-hands` to Host A so this machine exposes full-disk Hands + local ACP.
    ///   When joining via a Mesh loopback tunnel whose ephemeral port died across app reinstall/restart,
    ///   automatically re-open the tunnel via the local daemon, persist the fresh URL, and notify the WebView.
    /// - `Local` (Host Mode): best-effort ensure local daemon is reachable on `local_url`.
    pub fn apply_runtime_services(&self) {
        apply_runtime_services_inner(&self.inner, &self.local_server_ready_tx);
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
                let normalized = url.trim_end_matches('/').to_owned();
                if guard.profile.local_url != normalized {
                    guard.profile.local_url = normalized;
                    guard.local_server_ready = false;
                    let _ = self.local_server_ready_tx.send(false);
                }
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
                let server_is_mesh_loopback = !guard.profile.server_url.is_empty()
                    && is_loopback_endpoint("", &guard.profile.server_url)
                    && !guard
                        .profile
                        .server_url
                        .eq_ignore_ascii_case(&guard.profile.local_url);
                if let Some(node_id) = input.mesh_node_id {
                    let clean = node_id.trim().to_owned();
                    guard.profile.mesh_node_id = if clean.is_empty() { None } else { Some(clean) };
                } else if !server_is_mesh_loopback {
                    // Switching to a direct LAN/VPN/WAN `server_url` without an explicit Mesh
                    // node id must clear any stale `mesh_node_id` so UI & plugin sync never
                    // misattribute a direct host (e.g. workstation) to an earlier Mesh peer.
                    guard.profile.mesh_node_id = None;
                }
                if let Some(hub) = input.mesh_hub_url {
                    let clean = hub.trim().trim_end_matches('/').to_owned();
                    guard.profile.mesh_hub_url = if clean.is_empty() { None } else { Some(clean) };
                } else if !server_is_mesh_loopback {
                    guard.profile.mesh_hub_url = None;
                }
            }
            save_profile(&guard.profile)?;
        }
        self.apply_runtime_services_async();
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
        if let Some(stop_tx) = guard.local_watch_stop.take() {
            let _ = stop_tx.send(true);
        }
        guard.local_server_ready = false;
        let _ = self.local_server_ready_tx.send(false);
        if let Some(child) = guard.local_server_child.take() {
            terminate_child_gracefully(child);
        }
    }
}

fn terminate_child_gracefully(mut child: Child) {
    #[cfg(unix)]
    {
        let pid = child.id().to_string();
        let signaled = Command::new("kill")
            .args(["-TERM", &pid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if signaled {
            let deadline = std::time::Instant::now() + Duration::from_millis(1500);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) => {
                        if std::time::Instant::now() >= deadline {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => break,
                }
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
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
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return false;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let Ok(parsed) = reqwest::Url::parse(&with_scheme) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let clean = host.trim_start_matches('[').trim_end_matches(']');
    if clean.eq_ignore_ascii_case("localhost") {
        return true;
    }
    clean
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn parse_local_socket_addr(url: &str) -> Option<(std::net::SocketAddr, bool)> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = reqwest::Url::parse(&with_scheme).ok()?;
    let host = parsed.host_str()?;
    let port = parsed.port_or_known_default()?;
    let clean_host = host.trim_start_matches('[').trim_end_matches(']');
    if clean_host.eq_ignore_ascii_case("localhost") {
        return Some((std::net::SocketAddr::from(([127, 0, 0, 1], port)), true));
    }
    let ip: std::net::IpAddr = clean_host.parse().ok()?;
    Some((std::net::SocketAddr::new(ip, port), false))
}

fn mark_local_server_ready(
    inner: &Arc<Mutex<BridgeInner>>,
    ready_tx: &Arc<watch::Sender<bool>>,
    app_handle: Option<&AppHandle>,
) {
    {
        let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.local_server_ready = true;
    }
    let _ = ready_tx.send(true);
    if let Some(handle) = app_handle {
        let _ = handle.emit("desktop://local-server-ready", ());
    }
}

fn spawn_local_server_readiness_watcher(
    inner: Arc<Mutex<BridgeInner>>,
    ready_tx: Arc<watch::Sender<bool>>,
    local_url: String,
    app_handle: Option<AppHandle>,
) {
    let (stop_tx, stop_rx) = watch::channel(false);
    {
        let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = guard.local_watch_stop.replace(stop_tx) {
            let _ = prev.send(true);
        }
    }
    std::thread::spawn(move || {
        // Keep watching up to 90s for cold starts after reinstall (e.g. Windows Defender scanning
        // a newly-extracted binary) so `desktop://local-server-ready` is never silently dropped.
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        while std::time::Instant::now() < deadline {
            if *stop_rx.borrow() {
                return;
            }
            if probe_local_server(&local_url) == LocalProbe::Ready {
                mark_local_server_ready(&inner, &ready_tx, app_handle.as_ref());
                return;
            }
            // If we own the child and it already exited while the port is still closed, stop spinning.
            let child_exited = {
                let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(child) = guard.local_server_child.as_mut() {
                    if matches!(child.try_wait(), Ok(Some(_))) {
                        guard.local_server_child = None;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if child_exited && probe_local_server(&local_url) == LocalProbe::Closed {
                return;
            }
            std::thread::sleep(Duration::from_millis(120));
        }
    });
}

fn ensure_local_server_running_unlocked(
    inner: &Arc<Mutex<BridgeInner>>,
    ready_tx: &Arc<watch::Sender<bool>>,
    local_url: &str,
    workspace: Option<&str>,
    app_handle: Option<&AppHandle>,
) {
    let (should_spawn, has_live_child) = {
        let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(child) = guard.local_server_child.as_mut() {
            if matches!(child.try_wait(), Ok(Some(_))) {
                guard.local_server_child = None;
                guard.local_server_ready = false;
                let _ = ready_tx.send(false);
            }
        }
        if guard.local_server_spawning {
            (false, false)
        } else if guard.local_server_child.is_some() {
            (false, true)
        } else {
            guard.local_server_spawning = true;
            (true, false)
        }
    };
    if !should_spawn {
        if has_live_child && probe_local_server(local_url) == LocalProbe::Ready {
            mark_local_server_ready(inner, ready_tx, app_handle);
        }
        return;
    }

    // Single-pass TCP + HTTP /health probe avoids double-hitting a closed loopback port on Windows.
    let initial_probe = probe_local_server(local_url);
    let mut ready_now = initial_probe == LocalProbe::Ready;
    let spawned = match initial_probe {
        LocalProbe::Ready => None,
        LocalProbe::PortOpenNotReady => {
            for _ in 0..80 {
                if probe_local_server(local_url) == LocalProbe::Ready {
                    ready_now = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            None
        }
        LocalProbe::Closed => {
            let (child, child_ready) = try_spawn_local_server(local_url, workspace);
            ready_now = child_ready || probe_local_server(local_url) == LocalProbe::Ready;
            child
        }
    };

    {
        let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.local_server_spawning = false;
        if let Some(child) = spawned {
            if let Some(prev) = guard.local_server_child.replace(child) {
                terminate_child_gracefully(prev);
            }
        }
    }

    if ready_now {
        mark_local_server_ready(inner, ready_tx, app_handle);
    } else {
        spawn_local_server_readiness_watcher(
            Arc::clone(inner),
            Arc::clone(ready_tx),
            local_url.to_owned(),
            app_handle.cloned(),
        );
    }
}

fn apply_runtime_services_inner(
    inner: &Arc<Mutex<BridgeInner>>,
    ready_tx: &Arc<watch::Sender<bool>>,
) {
    let (profile, app_handle) = {
        let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(stop_tx) = guard.node_stop.take() {
            let _ = stop_tx.send(true);
        }
        if let Some(stop_tx) = guard.heal_stop.take() {
            let _ = stop_tx.send(true);
        }
        (guard.profile.clone(), guard.app_handle.clone())
    };

    match profile.mode {
        DesktopConnectionMode::Server => {
            let primary_url = profile.server_url.trim_end_matches('/').to_owned();
            let store =
                crate::hosts_store::load_store_at(&crate::hosts_store::resolve_astmora_home());
            let mesh_target_node_id = resolve_mesh_loopback_target(&profile, &store);
            let is_mesh_loopback = mesh_target_node_id.is_some();
            let needs_local_server = is_mesh_loopback || is_loopback_endpoint("", &primary_url);
            if needs_local_server {
                ensure_local_server_running_unlocked(
                    inner,
                    ready_tx,
                    &profile.local_url,
                    profile.workspace.as_deref(),
                    app_handle.as_ref(),
                );
            } else {
                let old_child = {
                    let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(stop_tx) = guard.local_watch_stop.take() {
                        let _ = stop_tx.send(true);
                    }
                    // Direct non-loopback remote mode does not wait on a local daemon.
                    guard.local_server_ready = true;
                    let _ = ready_tx.send(true);
                    guard.local_server_child.take()
                };
                if let Some(child) = old_child {
                    terminate_child_gracefully(child);
                }
            }

            let tunnel_port_open = !is_mesh_loopback
                || (!primary_url.is_empty() && is_local_port_open(&primary_url));

            if let Some(target_node_id) = mesh_target_node_id {
                if let Some(handle) = app_handle.clone() {
                    let (heal_tx, mut heal_rx) = watch::channel(false);
                    {
                        let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
                        guard.heal_stop = Some(heal_tx);
                    }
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
                                        handle
                                            .state::<DesktopNodeBridge>()
                                            .apply_runtime_services_async();
                                    }
                                    break;
                                }
                                Err(()) => {
                                    if !needs_immediate_heal && attempt >= 2 {
                                        break;
                                    }
                                    let wait_ms =
                                        backoffs_ms[attempt.min(backoffs_ms.len() - 1)];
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
            let local_acps = host.local_acp_agents();
            let (stop_tx, stop_rx) = watch::channel(false);
            {
                let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.cached_acp_agents = local_acps;
                guard.node_stop = Some(stop_tx);
            }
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
                        if is_loopback_endpoint(&ep.kind, &ep.url) {
                            // Never recycle other stale ephemeral loopback ports from `hosts.json`.
                            continue;
                        }
                        if primary_is_loopback && is_mesh_loopback {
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
            ensure_local_server_running_unlocked(
                inner,
                ready_tx,
                &profile.local_url,
                profile.workspace.as_deref(),
                app_handle.as_ref(),
            );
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
            let local_acps = probe_host.local_acp_agents();
            let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.cached_acp_agents = local_acps;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalProbe {
    Ready,
    PortOpenNotReady,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum WindowsTaskState {
    Running,
    Stopped,
    Unknown,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_schtasks_csv_state(output: &str) -> WindowsTaskState {
    let lower = output.to_ascii_lowercase();
    if lower.contains("running") || output.contains("正在运行") || output.contains("執行中") {
        return WindowsTaskState::Running;
    }
    if lower.contains("ready")
        || lower.contains("disabled")
        || output.contains("就绪")
        || output.contains("已禁用")
        || output.contains("就緒")
        || output.contains("已停用")
    {
        return WindowsTaskState::Stopped;
    }
    WindowsTaskState::Unknown
}

fn is_local_port_open(url: &str) -> bool {
    let Some((addr, is_localhost)) = parse_local_socket_addr(url) else {
        return false;
    };
    if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(60)).is_ok() {
        return true;
    }
    if is_localhost {
        let v6 = std::net::SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, addr.port()));
        return std::net::TcpStream::connect_timeout(&v6, Duration::from_millis(60)).is_ok();
    }
    false
}

fn probe_health_over_tcp_detailed(addr: &std::net::SocketAddr) -> LocalProbe {
    use std::io::{Read, Write};
    // Loopback SYN+ACK when listening is <1ms; keep connect timeout tight (150ms) to avoid
    // multi-second closed-port stalls while allowing up to 1s for the first cold /health reply
    // under Windows Defender startup CPU load.
    let Ok(mut stream) = std::net::TcpStream::connect_timeout(addr, Duration::from_millis(150))
    else {
        return LocalProbe::Closed;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1000)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
    let req = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return LocalProbe::PortOpenNotReady;
    }
    let mut buf = [0u8; 64];
    let Ok(n) = stream.read(&mut buf) else {
        return LocalProbe::PortOpenNotReady;
    };
    let head = String::from_utf8_lossy(&buf[..n]);
    if head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200") {
        LocalProbe::Ready
    } else {
        LocalProbe::PortOpenNotReady
    }
}

fn probe_local_server(url: &str) -> LocalProbe {
    let Some((addr, is_localhost)) = parse_local_socket_addr(url) else {
        return LocalProbe::Closed;
    };
    let v4 = probe_health_over_tcp_detailed(&addr);
    if v4 == LocalProbe::Ready {
        return LocalProbe::Ready;
    }
    if is_localhost {
        let v6_addr = std::net::SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, addr.port()));
        let v6 = probe_health_over_tcp_detailed(&v6_addr);
        if v6 == LocalProbe::Ready {
            return LocalProbe::Ready;
        }
        if v4 == LocalProbe::PortOpenNotReady || v6 == LocalProbe::PortOpenNotReady {
            return LocalProbe::PortOpenNotReady;
        }
        return LocalProbe::Closed;
    }
    v4
}

/// Returns `true` only after the local server is actively serving HTTP `/health` (200 OK),
/// avoiding premature WebView navigation into a bound-but-unaccepted socket backlog.
fn is_local_http_ready(url: &str) -> bool {
    probe_local_server(url) == LocalProbe::Ready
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
fn decode_windows_console_bytes(bytes: &[u8]) -> String {
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.to_owned();
    }
    unsafe extern "system" {
        fn MultiByteToWideChar(
            code_page: u32,
            dw_flags: u32,
            lp_multi_byte_str: *const u8,
            cb_multi_byte: i32,
            lp_wide_char_str: *mut u16,
            cch_wide_char: i32,
        ) -> i32;
    }
    // `schtasks.exe` emits OEM code page bytes (e.g. CP936/GBK on Simplified Chinese Windows)
    // rather than UTF-8. Decode via CP_OEMCP (1) then CP_ACP (0) so localized states match.
    for cp in [1u32, 0u32] {
        let len = i32::try_from(bytes.len()).unwrap_or(i32::MAX);
        if len <= 0 {
            return String::new();
        }
        let needed =
            unsafe { MultiByteToWideChar(cp, 0, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };
        if needed > 0 {
            let mut wide = vec![0u16; needed as usize];
            let written = unsafe {
                MultiByteToWideChar(cp, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), needed)
            };
            if written > 0 {
                return String::from_utf16_lossy(&wide[..written as usize]);
            }
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(windows)]
fn query_windows_system_server_task_state() -> Option<WindowsTaskState> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const SYSTEM_TASK_NAME: &str = "AstmoraServer-System";

    let output = Command::new("schtasks.exe")
        .args(["/Query", "/TN", SYSTEM_TASK_NAME, "/FO", "CSV", "/NH"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = decode_windows_console_bytes(&output.stdout);
    Some(parse_schtasks_csv_state(&text))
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

    let Some(initial_state) = query_windows_system_server_task_state() else {
        return false;
    };

    // If the NSIS installer just started `AstmoraServer-System`, avoid a redundant `/Run`.
    if initial_state != WindowsTaskState::Running {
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
    }

    // Give the SYSTEM Session-0 broker a bounded window (up to 8s) to start and answer `/health`.
    // Re-check task state quickly (every 1.5s) and bail out immediately if it is no longer Running
    // so Desktop falls back to spawning its own local `astmora.exe` without stalling the UI.
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    let mut next_task_check = std::time::Instant::now() + Duration::from_millis(1500);
    while std::time::Instant::now() < deadline {
        if is_local_http_ready(local_url) {
            return true;
        }
        if std::time::Instant::now() >= next_task_check {
            if matches!(
                query_windows_system_server_task_state(),
                Some(WindowsTaskState::Stopped) | None
            ) {
                return is_local_http_ready(local_url);
            }
            next_task_check = std::time::Instant::now() + Duration::from_millis(1500);
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    false
}

fn try_spawn_local_server(local_url: &str, workspace: Option<&str>) -> (Option<Child>, bool) {
    let bind_addr = local_url
        .strip_prefix("http://")
        .or_else(|| local_url.strip_prefix("https://"))
        .unwrap_or("127.0.0.1:8000")
        .split('/')
        .next()
        .unwrap_or("127.0.0.1:8000");
    #[cfg(windows)]
    if try_start_windows_system_server_task(local_url, bind_addr) {
        return (None, true);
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
        #[cfg(target_os = "macos")]
        {
            // Self-exec the main app bundle executable (`CFBundleExecutable`) so macOS TCC
            // Accessibility (`AXIsProcessTrusted` / `CGEventPost`) and Screen Recording
            // permissions granted to `Astmora.app` apply directly without a separate helper binary.
            candidates.push((exe.clone(), vec!["--internal-serve", "--quiet"]));
        }
        if let Some(dir) = exe.parent() {
            candidates.push((dir.join(unified_bin), vec!["serve", "--quiet"]));
            candidates.push((dir.join(bin_name), vec![]));
        }
    }
    candidates.push((PathBuf::from(unified_bin), vec!["serve", "--quiet"]));
    candidates.push((PathBuf::from(bin_name), vec![]));
    let boot_log_path = data_dir.join("local-server-boot.log");
    for (bin, extra_args) in candidates {
        if bin.is_absolute() && !bin.is_file() {
            continue;
        }
        if is_local_http_ready(local_url) {
            return (None, true);
        }
        let stderr_cfg = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&boot_log_path)
            .map(Stdio::from)
            .unwrap_or_else(|_| Stdio::null());
        let mut cmd = Command::new(&bin);
        cmd.args(extra_args)
            .env("ASTMORA_NEXT_BIND", bind_addr)
            .env("ASTMORA_NEXT_DATA_DIR", &data_dir)
            .env("ASTMORA_NEXT_WORKSPACE_ROOT", &ws_root)
            .current_dir(&ws_root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr_cfg);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        if let Ok(mut child) = cmd.spawn() {
            // Poll aggressively at 60ms intervals (up to ~12s) so the UI wakes immediately once
            // `/health` responds; if Defender / cold init takes longer, the caller's background
            // readiness watcher keeps waiting and emits `desktop://local-server-ready` on arrival.
            let deadline = std::time::Instant::now() + Duration::from_secs(12);
            let mut exited_early = false;
            while std::time::Instant::now() < deadline {
                if is_local_http_ready(local_url) {
                    return (Some(child), true);
                }
                if let Ok(Some(_)) = child.try_wait() {
                    exited_early = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(60));
            }
            if is_local_http_ready(local_url) {
                return (if exited_early { None } else { Some(child) }, true);
            }
            if !exited_early {
                return (Some(child), false);
            }
        }
    }
    (None, is_local_http_ready(local_url))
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

#[tauri::command]
pub fn set_desktop_device_name(
    bridge: tauri::State<'_, DesktopNodeBridge>,
    name: String,
) -> Result<DesktopConnectionStateView, String> {
    bridge.set_device_name(&name)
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
            pet: DesktopPetConfig::default(),
        }
    }

    #[test]
    fn desktop_profile_backfills_pet_config_for_legacy_json() {
        let legacy = serde_json::json!({
            "mode": "server",
            "local_url": "http://127.0.0.1:8000",
            "server_url": "http://192.168.31.110:8000",
            "device_id": "dev-1",
            "device_name": "workstation"
        });
        let profile: DesktopProfile = serde_json::from_value(legacy).unwrap();
        assert_eq!(profile.pet.enabled, default_pet_enabled());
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

    #[test]
    fn is_local_port_open_resolves_localhost_and_never_falls_back_to_8000() {
        // Port 1 is closed; critically, `localhost:1` must resolve to 127.0.0.1:1 rather
        // than failing SocketAddr::parse and falling back to 127.0.0.1:8000.
        assert!(!is_local_port_open("http://localhost:1"));
        assert!(!is_local_port_open("http://not a valid url"));
        assert!(!is_local_port_open(""));

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(is_local_port_open(&format!("http://localhost:{port}")));
        assert!(is_local_port_open(&format!("http://127.0.0.1:{port}")));
        drop(listener);
    }

    #[test]
    fn parse_schtasks_csv_state_handles_english_and_chinese_windows_locales() {
        assert_eq!(
            parse_schtasks_csv_state(r#""\AstmoraServer-System","N/A","Running""#),
            WindowsTaskState::Running
        );
        assert_eq!(
            parse_schtasks_csv_state(r#""\AstmoraServer-System","N/A","正在运行""#),
            WindowsTaskState::Running
        );
        assert_eq!(
            parse_schtasks_csv_state(r#""\AstmoraServer-System","N/A","Ready""#),
            WindowsTaskState::Stopped
        );
        assert_eq!(
            parse_schtasks_csv_state(r#""\AstmoraServer-System","N/A","就绪""#),
            WindowsTaskState::Stopped
        );
        assert_eq!(
            parse_schtasks_csv_state(r#""\AstmoraServer-System","N/A","已禁用""#),
            WindowsTaskState::Stopped
        );
        assert_eq!(parse_schtasks_csv_state(""), WindowsTaskState::Unknown);
    }

    #[test]
    fn probe_local_server_distinguishes_closed_open_and_http_ready() {
        use std::io::{Read, Write};

        // Closed port
        assert_eq!(probe_local_server("http://127.0.0.1:1"), LocalProbe::Closed);

        // Open TCP port returning 200 OK on /health
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 256];
                let _ = stream.read(&mut buf);
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
            }
        });
        assert_eq!(
            probe_local_server(&format!("http://127.0.0.1:{port}")),
            LocalProbe::Ready
        );
        let _ = server.join();
    }

    #[tokio::test]
    async fn wait_local_server_ready_wakes_immediately_when_signaled() {
        let bridge = DesktopNodeBridge::new();
        assert!(!bridge.state_view().local_server_ready);
        let ready_tx = Arc::clone(&bridge.local_server_ready_tx);
        let inner = Arc::clone(&bridge.inner);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            mark_local_server_ready(&inner, &ready_tx, None);
        });
        let started = std::time::Instant::now();
        assert!(bridge.wait_local_server_ready(Duration::from_secs(2)).await);
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(bridge.state_view().local_server_ready);
    }
}
