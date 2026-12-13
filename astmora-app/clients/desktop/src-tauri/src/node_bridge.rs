use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::Duration,
};

use astmora_hands::{astmora_acp::AcpAgentInfo, NodeHost};
use serde::{Deserialize, Serialize};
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

struct BridgeInner {
    profile: DesktopProfile,
    node_stop: Option<watch::Sender<bool>>,
    local_server_child: Option<Child>,
    cached_acp_agents: Vec<AcpAgentInfo>,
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
                local_server_child: None,
                cached_acp_agents,
            }),
        }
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
    /// - `Local` (Host Mode): best-effort ensure local daemon is reachable on `local_url`.
    pub fn apply_runtime_services(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // Stop any previous background node task first.
        if let Some(stop_tx) = guard.node_stop.take() {
            let _ = stop_tx.send(true);
        }

        let profile = guard.profile.clone();
        match profile.mode {
            DesktopConnectionMode::Server => {
                // Tear down desktop-owned local server ONLY when switching to a direct remote URL.
                // When joining via Astmora Mesh loopback tunnel (`mesh_node_id` set on loopback URL),
                // keep the local server alive because its MeshManager hosts the loopback tunnel.
                let primary_url = profile.server_url.trim_end_matches('/').to_owned();
                let is_mesh_loopback =
                    profile.mesh_node_id.is_some() && is_loopback_endpoint("", &primary_url);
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
                let store = crate::hosts_store::load_store_at(
                    &crate::hosts_store::resolve_astmora_home(),
                );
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

    pub fn shutdown(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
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
