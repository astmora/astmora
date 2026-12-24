//! Cross-platform host network capabilities & Desktop System Proxy controller.
//!
//! Provides:
//! - Accurate host platform (`linux` / `windows` / `macos` / `android` / `harmonyos`) & privilege
//!   (`UID 0`) detection so Desktop and Android/Root UIs never leak incompatible controls or copy.
//! - One-click root-free Desktop System Proxy takeover (GNOME `gsettings`, KDE `kwriteconfig5/6`,
//!   Windows `HKCU\...\Internet Settings` + `wininet.dll` refresh, macOS `networksetup`) with
//!   snapshot-before-apply and clean restoration on toggle-off or daemon shutdown.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::process::Command;

use serde::{Deserialize, Serialize};

pub const SYSTEM_PROXY_SNAPSHOT_FILENAME: &str = "system_proxy_snapshot.json";

#[allow(dead_code)]
const GNOME_BYPASS_HOSTS: &str =
    "['localhost', '127.0.0.0/8', '::1', '169.254.0.0/16', '10.123.45.0/24']";
#[allow(dead_code)]
const KDE_BYPASS_HOSTS: &str = "localhost,127.0.0.0/8,::1,169.254.0.0/16,10.123.45.0/24";
#[allow(dead_code)]
const WINDOWS_BYPASS_HOSTS: &str = "localhost;127.*;169.254.*;10.123.45.*;10.123.45.0/24;[::1]";
#[allow(dead_code)]
const MACOS_BYPASS_DOMAINS: [&str; 6] = [
    "localhost",
    "127.0.0.1",
    "127.0.0.0/8",
    "::1",
    "169.254.0.0/16",
    "10.123.45.0/24",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostNetworkCapabilities {
    pub host_os: String,
    pub is_desktop_host: bool,
    pub is_root: bool,
    pub system_proxy_supported: bool,
    pub system_proxy_backend: Option<String>,
    pub system_proxy_unavailable_reason: Option<String>,
    pub tun_exit_supported: bool,
    pub tun_exit_unavailable_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemProxyTarget {
    pub host: String,
    pub port: u16,
}

impl SystemProxyTarget {
    pub fn local(port: u16) -> Self {
        Self {
            host: "127.0.0.1".to_owned(),
            port,
        }
    }

    pub fn normalized(host: &str, port: u16) -> Self {
        let clean = host.trim();
        let host = if clean.is_empty() || clean == "0.0.0.0" || clean == "::" || clean == "[::]" {
            "127.0.0.1".to_owned()
        } else {
            clean.to_owned()
        };
        Self { host, port }
    }
}

fn detect_is_root() -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn os_system_proxy_disabled_by_env() -> bool {
    std::env::var("ASTMORA_DISABLE_OS_SYSTEM_PROXY")
        .is_ok_and(|v| v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"))
}

fn compute_tun_exit_support(host_os: &str, is_root: bool) -> (bool, Option<String>) {
    #[cfg(target_os = "linux")]
    {
        if is_root {
            return (true, None);
        }
        if matches!(host_os, "android" | "harmonyos") {
            return (
                false,
                Some(
                    "Android 非 Root 环境无法安装策略路由，请使用 Android 系统 VPN 模式或本地混合代理"
                        .to_owned(),
                ),
            );
        }
        // Desktop Linux does NOT need root: `astmora-mesh` only requires effective `CAP_NET_ADMIN`
        // (`sudo setcap cap_net_admin+ep <astmora>` or systemd `AmbientCapabilities`) and switches
        // from UID isolation to port/IP-based underlay exemptions when running non-root.
        if astmora_mesh::has_linux_cap_net_admin() {
            return (true, None);
        }
        let exe_hint = std::env::current_exe()
            .ok()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "astmora".to_owned());
        return (
            false,
            Some(format!(
                "Linux 桌面端开启 TUN 透明出口需要 CAP_NET_ADMIN 权限（无需 root 运行），可执行一次：sudo setcap cap_net_admin+ep {exe_hint} 并重启服务；或直接使用免权限的「一键开启系统代理」"
            )),
        );
    }

    #[cfg(target_os = "windows")]
    {
        let _ = (host_os, is_root);
        (
            false,
            Some(
                "Windows 桌面端不支持 Linux Root 策略路由透明出口，请使用「一键开启系统代理」或本地混合代理"
                    .to_owned(),
            ),
        )
    }

    #[cfg(target_os = "macos")]
    {
        let _ = (host_os, is_root);
        (
            false,
            Some(
                "macOS 桌面端不支持 Linux Root 策略路由透明出口，请使用「一键开启系统代理」或本地混合代理"
                    .to_owned(),
            ),
        )
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = (host_os, is_root);
        (
            false,
            Some("当前平台不支持 Linux Root 策略路由透明出口，请使用本地混合代理".to_owned()),
        )
    }
}

// ============================================================================
// Pure Cross-Platform Parsers / Formatters (always compiled for unit tests)
// ============================================================================

#[cfg(any(target_os = "linux", test))]
fn format_gvariant_string(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
    format!("'{escaped}'")
}

#[cfg(any(target_os = "windows", test))]
fn parse_reg_query_value(stdout: &str, value_name: &str) -> Option<(String, String)> {
    for raw_line in stdout.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("HKEY_") {
            continue;
        }
        let mut parts = trimmed.splitn(3, char::is_whitespace);
        let name = parts.next()?.trim();
        if !name.eq_ignore_ascii_case(value_name) {
            continue;
        }
        let rest = trimmed[name.len()..].trim_start();
        let mut type_and_val = rest.splitn(2, char::is_whitespace);
        let reg_type = type_and_val.next()?.trim();
        let reg_val = type_and_val.next().unwrap_or("").trim();
        if !reg_type.starts_with("REG_") {
            continue;
        }
        return Some((reg_type.to_owned(), reg_val.to_owned()));
    }
    None
}

#[cfg(any(target_os = "windows", test))]
fn parse_reg_dword_u32(raw: &str) -> Option<u32> {
    let clean = raw.trim();
    if let Some(hex) = clean.strip_prefix("0x").or_else(|| clean.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        clean.parse::<u32>().ok()
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct MacosServiceProxyState {
    enabled: bool,
    server: String,
    port: String,
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_network_services(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with('*')
                && !line.starts_with("An asterisk")
        })
        .map(str::to_owned)
        .collect()
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_proxy_info(stdout: &str) -> MacosServiceProxyState {
    let mut enabled = false;
    let mut server = String::new();
    let mut port = String::new();
    for line in stdout.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.eq_ignore_ascii_case("Enabled") {
            enabled = val.eq_ignore_ascii_case("Yes") || val.eq_ignore_ascii_case("true");
        } else if key.eq_ignore_ascii_case("Server") {
            server = val.to_owned();
        } else if key.eq_ignore_ascii_case("Port") {
            port = val.to_owned();
        }
    }
    MacosServiceProxyState {
        enabled,
        server,
        port,
    }
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_bypass_domains(stdout: &str) -> Vec<String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty()
        || trimmed.contains("There aren't any bypass domains")
    {
        return Vec::new();
    }
    trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

// ============================================================================
// Platform Drivers
// ============================================================================

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedSystemProxyState {
    version: u32,
    active_target: SystemProxyTarget,
    driver_snapshot: PersistedDriverSnapshot,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum PersistedDriverSnapshot {
    Mock {
        initial_snapshot: Option<SystemProxyTarget>,
    },
    #[cfg(target_os = "linux")]
    Linux {
        gnome: Option<GnomeProxySnapshot>,
        kde: Option<KdeProxySnapshot>,
    },
    #[cfg(target_os = "windows")]
    Windows {
        snapshot: Option<WindowsProxySnapshot>,
    },
    #[cfg(target_os = "macos")]
    Macos {
        snapshots: Option<Vec<MacosServiceSnapshot>>,
    },
}

fn save_persisted_snapshot(path: &Path, state: &PersistedSystemProxyState) -> Result<(), String> {
    astmora_core::domain::atomic_write_json(path, state)
        .map_err(|e| format!("write {}: {e}", path.display()))
}

fn load_persisted_snapshot(path: &Path) -> Option<PersistedSystemProxyState> {
    let raw = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<PersistedSystemProxyState>(&raw) {
        Ok(parsed) => Some(parsed),
        Err(err) => {
            tracing::warn!(%err, path = %path.display(), "ignoring malformed system proxy snapshot file");
            None
        }
    }
}

#[derive(Clone, Debug, Default)]
struct MockProxyState {
    initial_snapshot: Option<SystemProxyTarget>,
    snapshot_captured: bool,
    current: Option<SystemProxyTarget>,
    apply_count: usize,
    restore_count: usize,
    restore_hook: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
    fail_apply: Option<String>,
    fail_restore: Option<String>,
}

enum SystemProxyDriver {
    Unsupported,
    Mock(MockProxyState),
    #[cfg(target_os = "linux")]
    Linux(LinuxProxyDriver),
    #[cfg(target_os = "windows")]
    Windows(WindowsProxyDriver),
    #[cfg(target_os = "macos")]
    Macos(MacosProxyDriver),
}

impl SystemProxyDriver {
    fn capture_snapshot_if_missing(&mut self) -> Result<(), String> {
        match self {
            Self::Unsupported => Ok(()),
            Self::Mock(mock) => {
                if !mock.snapshot_captured {
                    mock.initial_snapshot = mock.current.clone();
                    mock.snapshot_captured = true;
                }
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Self::Linux(drv) => {
                drv.capture_snapshot_if_missing();
                Ok(())
            }
            #[cfg(target_os = "windows")]
            Self::Windows(drv) => {
                drv.capture_snapshot_if_missing();
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Self::Macos(drv) => drv.capture_snapshot_if_missing(),
        }
    }

    fn export_snapshot(&self) -> Option<PersistedDriverSnapshot> {
        match self {
            Self::Unsupported => None,
            Self::Mock(mock) => Some(PersistedDriverSnapshot::Mock {
                initial_snapshot: mock.initial_snapshot.clone(),
            }),
            #[cfg(target_os = "linux")]
            Self::Linux(drv) => Some(PersistedDriverSnapshot::Linux {
                gnome: drv.gnome_snapshot.clone(),
                kde: drv.kde_snapshot.clone(),
            }),
            #[cfg(target_os = "windows")]
            Self::Windows(drv) => Some(PersistedDriverSnapshot::Windows {
                snapshot: drv.snapshot.clone(),
            }),
            #[cfg(target_os = "macos")]
            Self::Macos(drv) => Some(PersistedDriverSnapshot::Macos {
                snapshots: drv.snapshots.clone(),
            }),
        }
    }

    fn load_persisted_snapshot(&mut self, snap: PersistedDriverSnapshot) {
        match (self, snap) {
            (Self::Mock(mock), PersistedDriverSnapshot::Mock { initial_snapshot }) => {
                mock.initial_snapshot = initial_snapshot;
                mock.snapshot_captured = true;
            }
            #[cfg(target_os = "linux")]
            (Self::Linux(drv), PersistedDriverSnapshot::Linux { gnome, kde }) => {
                if drv.use_gnome && gnome.is_some() {
                    drv.gnome_snapshot = gnome;
                }
                if drv.kde_tools.is_some() && kde.is_some() {
                    drv.kde_snapshot = kde;
                }
            }
            #[cfg(target_os = "windows")]
            (Self::Windows(drv), PersistedDriverSnapshot::Windows { snapshot }) => {
                if snapshot.is_some() {
                    drv.snapshot = snapshot;
                }
            }
            #[cfg(target_os = "macos")]
            (Self::Macos(drv), PersistedDriverSnapshot::Macos { snapshots }) => {
                if snapshots.is_some() {
                    drv.snapshots = snapshots;
                }
            }
            _ => {}
        }
    }

    fn apply(&mut self, target: &SystemProxyTarget) -> Result<(), String> {
        match self {
            Self::Unsupported => Err("当前环境不支持桌面系统代理".to_owned()),
            Self::Mock(mock) => {
                if let Some(ref err) = mock.fail_apply {
                    return Err(err.clone());
                }
                if !mock.snapshot_captured {
                    mock.initial_snapshot = mock.current.clone();
                    mock.snapshot_captured = true;
                }
                mock.current = Some(target.clone());
                mock.apply_count += 1;
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Self::Linux(drv) => drv.apply(target),
            #[cfg(target_os = "windows")]
            Self::Windows(drv) => drv.apply(target),
            #[cfg(target_os = "macos")]
            Self::Macos(drv) => drv.apply(target),
        }
    }

    fn restore(&mut self) -> Result<(), String> {
        match self {
            Self::Unsupported => Ok(()),
            Self::Mock(mock) => {
                if let Some(ref err) = mock.fail_restore {
                    return Err(err.clone());
                }
                mock.current = mock.initial_snapshot.take();
                mock.snapshot_captured = false;
                mock.restore_count += 1;
                if let Some(ref hook) = mock.restore_hook {
                    hook.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Self::Linux(drv) => drv.restore(),
            #[cfg(target_os = "windows")]
            Self::Windows(drv) => drv.restore(),
            #[cfg(target_os = "macos")]
            Self::Macos(drv) => drv.restore(),
        }
    }
}

// ----------------------------------------------------------------------------
// Linux Desktop Driver (GNOME gsettings / KDE kwriteconfig5/6)
// ----------------------------------------------------------------------------

#[cfg(target_os = "linux")]
fn linux_euid() -> u32 {
    unsafe { libc::geteuid() }
}

#[cfg(target_os = "linux")]
fn which_binary(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn has_linux_desktop_session(euid: u32) -> bool {
    for var in [
        "DBUS_SESSION_BUS_ADDRESS",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_CURRENT_DESKTOP",
        "KDE_FULL_SESSION",
    ] {
        if std::env::var(var).is_ok_and(|v| !v.trim().is_empty()) {
            return true;
        }
    }
    if euid != 0 {
        let bus_path = format!("/run/user/{euid}/bus");
        if std::path::Path::new(&bus_path).exists() {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn linux_desktop_cmd(program: &str) -> Command {
    let mut cmd = Command::new(program);
    let euid = linux_euid();
    let has_dbus = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .is_ok_and(|v| !v.trim().is_empty());
    if !has_dbus {
        let bus_path = format!("/run/user/{euid}/bus");
        if std::path::Path::new(&bus_path).exists() {
            cmd.env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={bus_path}"));
        }
    }
    let has_runtime = std::env::var("XDG_RUNTIME_DIR")
        .is_ok_and(|v| !v.trim().is_empty());
    if !has_runtime {
        let runtime_dir = format!("/run/user/{euid}");
        if std::path::Path::new(&runtime_dir).exists() {
            cmd.env("XDG_RUNTIME_DIR", runtime_dir);
        }
    }
    cmd
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Serialize, Deserialize)]
struct GnomeProxySnapshot {
    mode: Option<String>,
    ignore_hosts: Option<String>,
    http_host: Option<String>,
    http_port: Option<String>,
    https_host: Option<String>,
    https_port: Option<String>,
    socks_host: Option<String>,
    socks_port: Option<String>,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
struct KdeTools {
    write_bin: PathBuf,
    read_bin: Option<PathBuf>,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Serialize, Deserialize)]
struct KdeProxySnapshot {
    proxy_type: Option<String>,
    http_proxy: Option<String>,
    https_proxy: Option<String>,
    socks_proxy: Option<String>,
    no_proxy_for: Option<String>,
}

#[cfg(target_os = "linux")]
struct LinuxProxyDriver {
    use_gnome: bool,
    gnome_snapshot: Option<GnomeProxySnapshot>,
    kde_tools: Option<KdeTools>,
    kde_snapshot: Option<KdeProxySnapshot>,
}

#[cfg(target_os = "linux")]
impl LinuxProxyDriver {
    fn probe() -> Result<(&'static str, Self), String> {
        let euid = linux_euid();
        if !has_linux_desktop_session(euid) {
            return Err(
                "未检测到图形桌面会话（无 DBUS/DISPLAY/WAYLAND），请使用本地混合代理地址或终端 export 命令"
                    .to_owned(),
            );
        }

        let has_gnome = linux_desktop_cmd("gsettings")
            .args(["get", "org.gnome.system.proxy", "mode"])
            .output()
            .is_ok_and(|o| o.status.success());

        let desktop_lc = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let is_kde_env = desktop_lc.contains("kde")
            || std::env::var("KDE_FULL_SESSION").is_ok_and(|v| !v.trim().is_empty());

        let found_kde_tools = if let Some(w6) = which_binary("kwriteconfig6") {
            Some(KdeTools {
                write_bin: w6,
                read_bin: which_binary("kreadconfig6"),
            })
        } else if let Some(w5) = which_binary("kwriteconfig5") {
            Some(KdeTools {
                write_bin: w5,
                read_bin: which_binary("kreadconfig5"),
            })
        } else {
            None
        };

        let kde_tools = if is_kde_env || !has_gnome {
            found_kde_tools
        } else {
            None
        };

        let backend = match (has_gnome, kde_tools.is_some()) {
            (true, true) => "kde+gnome",
            (true, false) => "gnome",
            (false, true) => "kde",
            (false, false) => {
                return Err(
                    "未检测到可用的 Linux 桌面系统代理服务（GNOME gsettings / KDE kwriteconfig），请使用本地混合代理地址或终端 export 命令"
                        .to_owned(),
                );
            }
        };

        Ok((
            backend,
            Self {
                use_gnome: has_gnome,
                gnome_snapshot: None,
                kde_tools,
                kde_snapshot: None,
            },
        ))
    }

    fn gsettings_get(schema: &str, key: &str) -> Option<String> {
        let out = linux_desktop_cmd("gsettings")
            .args(["get", schema, key])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let val = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if val.is_empty() {
            None
        } else {
            Some(val)
        }
    }

    fn gsettings_set(schema: &str, key: &str, value: &str) -> Result<(), String> {
        let out = linux_desktop_cmd("gsettings")
            .args(["set", schema, key, value])
            .output()
            .map_err(|e| format!("执行 gsettings set {schema} {key} 失败：{e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(format!("gsettings set {schema} {key} 失败：{stderr}"));
        }
        Ok(())
    }

    fn snapshot_gnome() -> GnomeProxySnapshot {
        GnomeProxySnapshot {
            mode: Self::gsettings_get("org.gnome.system.proxy", "mode"),
            ignore_hosts: Self::gsettings_get("org.gnome.system.proxy", "ignore-hosts"),
            http_host: Self::gsettings_get("org.gnome.system.proxy.http", "host"),
            http_port: Self::gsettings_get("org.gnome.system.proxy.http", "port"),
            https_host: Self::gsettings_get("org.gnome.system.proxy.https", "host"),
            https_port: Self::gsettings_get("org.gnome.system.proxy.https", "port"),
            socks_host: Self::gsettings_get("org.gnome.system.proxy.socks", "host"),
            socks_port: Self::gsettings_get("org.gnome.system.proxy.socks", "port"),
        }
    }

    fn capture_snapshot_if_missing(&mut self) {
        if self.use_gnome && self.gnome_snapshot.is_none() {
            self.gnome_snapshot = Some(Self::snapshot_gnome());
        }
        if let Some(ref tools) = self.kde_tools {
            if self.kde_snapshot.is_none() {
                self.kde_snapshot = Some(Self::snapshot_kde(tools));
            }
        }
    }

    fn apply_gnome(&mut self, target: &SystemProxyTarget) -> Result<(), String> {
        if self.gnome_snapshot.is_none() {
            self.gnome_snapshot = Some(Self::snapshot_gnome());
        }
        let host_gv = format_gvariant_string(&target.host);
        let port_str = target.port.to_string();
        let ignore_gv = GNOME_BYPASS_HOSTS;

        let res = (|| {
            Self::gsettings_set("org.gnome.system.proxy.http", "host", &host_gv)?;
            Self::gsettings_set("org.gnome.system.proxy.http", "port", &port_str)?;
            Self::gsettings_set("org.gnome.system.proxy.https", "host", &host_gv)?;
            Self::gsettings_set("org.gnome.system.proxy.https", "port", &port_str)?;
            Self::gsettings_set("org.gnome.system.proxy.socks", "host", &host_gv)?;
            Self::gsettings_set("org.gnome.system.proxy.socks", "port", &port_str)?;
            Self::gsettings_set("org.gnome.system.proxy", "ignore-hosts", ignore_gv)?;
            Self::gsettings_set("org.gnome.system.proxy", "mode", "'manual'")?;
            Ok(())
        })();

        if res.is_err() {
            let _ = self.restore_gnome();
        }
        res
    }

    fn restore_gnome(&mut self) -> Result<(), String> {
        if let Some(snap) = self.gnome_snapshot.as_ref() {
            if let Some(ref mode) = snap.mode {
                if mode.contains("none") {
                    Self::gsettings_set("org.gnome.system.proxy", "mode", mode)?;
                }
            }
            if let Some(ref v) = snap.http_host {
                let _ = Self::gsettings_set("org.gnome.system.proxy.http", "host", v);
            }
            if let Some(ref v) = snap.http_port {
                let _ = Self::gsettings_set("org.gnome.system.proxy.http", "port", v);
            }
            if let Some(ref v) = snap.https_host {
                let _ = Self::gsettings_set("org.gnome.system.proxy.https", "host", v);
            }
            if let Some(ref v) = snap.https_port {
                let _ = Self::gsettings_set("org.gnome.system.proxy.https", "port", v);
            }
            if let Some(ref v) = snap.socks_host {
                let _ = Self::gsettings_set("org.gnome.system.proxy.socks", "host", v);
            }
            if let Some(ref v) = snap.socks_port {
                let _ = Self::gsettings_set("org.gnome.system.proxy.socks", "port", v);
            }
            if let Some(ref v) = snap.ignore_hosts {
                let _ = Self::gsettings_set("org.gnome.system.proxy", "ignore-hosts", v);
            }
            let target_mode = snap.mode.as_deref().unwrap_or("'none'");
            Self::gsettings_set("org.gnome.system.proxy", "mode", target_mode)?;
            self.gnome_snapshot = None;
            Ok(())
        } else {
            Self::gsettings_set("org.gnome.system.proxy", "mode", "'none'")
        }
    }

    fn kde_read(tools: &KdeTools, key: &str) -> Option<String> {
        let reader = tools.read_bin.as_ref()?;
        let out = linux_desktop_cmd(reader.to_string_lossy().as_ref())
            .args(["--file", "kioslaverc", "--group", "Proxy Settings", "--key", key])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let val = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if val.is_empty() {
            None
        } else {
            Some(val)
        }
    }

    fn kde_write(tools: &KdeTools, key: &str, value: Option<&str>) -> Result<(), String> {
        let mut cmd = linux_desktop_cmd(tools.write_bin.to_string_lossy().as_ref());
        cmd.args(["--file", "kioslaverc", "--group", "Proxy Settings", "--key", key]);
        match value {
            Some(v) => {
                cmd.arg(v);
            }
            None => {
                cmd.arg("--delete");
            }
        }
        let out = cmd
            .output()
            .map_err(|e| format!("执行 KDE kwriteconfig ({key}) 失败：{e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(format!("KDE kwriteconfig ({key}) 失败：{stderr}"));
        }
        Ok(())
    }

    fn kde_notify_reparse() {
        let _ = linux_desktop_cmd("dbus-send")
            .args([
                "--type=signal",
                "/KIO/Scheduler",
                "org.kde.KIO.Scheduler.reparseSlaveConfiguration",
                "string:",
            ])
            .output();
    }

    fn snapshot_kde(tools: &KdeTools) -> KdeProxySnapshot {
        KdeProxySnapshot {
            proxy_type: Self::kde_read(tools, "ProxyType"),
            http_proxy: Self::kde_read(tools, "httpProxy"),
            https_proxy: Self::kde_read(tools, "httpsProxy"),
            socks_proxy: Self::kde_read(tools, "socksProxy"),
            no_proxy_for: Self::kde_read(tools, "NoProxyFor"),
        }
    }

    fn apply_kde(&mut self, target: &SystemProxyTarget) -> Result<(), String> {
        let Some(tools) = self.kde_tools.clone() else {
            return Ok(());
        };
        if self.kde_snapshot.is_none() {
            self.kde_snapshot = Some(Self::snapshot_kde(&tools));
        }
        let http_val = format!("http://{}:{}", target.host, target.port);
        let socks_val = format!("socks://{}:{}", target.host, target.port);
        let no_proxy = KDE_BYPASS_HOSTS;
        let res = (|| {
            Self::kde_write(&tools, "httpProxy", Some(&http_val))?;
            Self::kde_write(&tools, "httpsProxy", Some(&http_val))?;
            Self::kde_write(&tools, "socksProxy", Some(&socks_val))?;
            Self::kde_write(&tools, "NoProxyFor", Some(no_proxy))?;
            Self::kde_write(&tools, "ProxyType", Some("1"))?;
            Self::kde_notify_reparse();
            Ok(())
        })();
        if res.is_err() {
            let _ = self.restore_kde();
        }
        res
    }

    fn restore_kde(&mut self) -> Result<(), String> {
        let Some(tools) = self.kde_tools.clone() else {
            return Ok(());
        };
        if let Some(snap) = self.kde_snapshot.as_ref() {
            let _ = Self::kde_write(&tools, "httpProxy", snap.http_proxy.as_deref());
            let _ = Self::kde_write(&tools, "httpsProxy", snap.https_proxy.as_deref());
            let _ = Self::kde_write(&tools, "socksProxy", snap.socks_proxy.as_deref());
            let _ = Self::kde_write(&tools, "NoProxyFor", snap.no_proxy_for.as_deref());
            let pt = snap.proxy_type.as_deref().unwrap_or("0");
            Self::kde_write(&tools, "ProxyType", Some(pt))?;
            self.kde_snapshot = None;
        } else {
            Self::kde_write(&tools, "ProxyType", Some("0"))?;
        }
        Self::kde_notify_reparse();
        Ok(())
    }

    fn apply(&mut self, target: &SystemProxyTarget) -> Result<(), String> {
        if self.use_gnome {
            self.apply_gnome(target)?;
        }
        if self.kde_tools.is_some() {
            if let Err(err) = self.apply_kde(target) {
                if self.use_gnome {
                    let _ = self.restore_gnome();
                }
                return Err(err);
            }
        }
        Ok(())
    }

    fn restore(&mut self) -> Result<(), String> {
        let mut first_err: Option<String> = None;
        if self.use_gnome {
            if let Err(err) = self.restore_gnome() {
                first_err = Some(err);
            }
        }
        if self.kde_tools.is_some() {
            if let Err(err) = self.restore_kde() {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

// ----------------------------------------------------------------------------
// Windows Desktop Driver (HKCU Internet Settings + wininet.dll refresh)
// ----------------------------------------------------------------------------

#[cfg(target_os = "windows")]
#[derive(Clone, Debug, Serialize, Deserialize)]
struct WindowsProxySnapshot {
    proxy_enable: Option<u32>,
    proxy_server: Option<String>,
    proxy_override: Option<String>,
}

#[cfg(target_os = "windows")]
struct WindowsProxyDriver {
    snapshot: Option<WindowsProxySnapshot>,
}

#[cfg(target_os = "windows")]
impl WindowsProxyDriver {
    const REG_PATH: &'static str =
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";

    fn new() -> Self {
        Self { snapshot: None }
    }

    fn reg_cmd(args: &[&str]) -> Result<std::process::Output, String> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        Command::new("reg")
            .creation_flags(CREATE_NO_WINDOW)
            .args(args)
            .output()
            .map_err(|e| format!("执行 reg 命令失败：{e}"))
    }

    fn query_value(name: &str) -> Option<(String, String)> {
        let out = Self::reg_cmd(&["query", Self::REG_PATH, "/v", name]).ok()?;
        if !out.status.success() {
            return None;
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        parse_reg_query_value(&stdout, name)
    }

    fn reg_set_dword(name: &str, val: u32) -> Result<(), String> {
        let val_str = val.to_string();
        let out = Self::reg_cmd(&[
            "add",
            Self::REG_PATH,
            "/v",
            name,
            "/t",
            "REG_DWORD",
            "/d",
            &val_str,
            "/f",
        ])?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(format!("写入 Windows 注册表 {name} 失败：{err}"));
        }
        Ok(())
    }

    fn reg_set_sz(name: &str, val: &str) -> Result<(), String> {
        let out = Self::reg_cmd(&[
            "add",
            Self::REG_PATH,
            "/v",
            name,
            "/t",
            "REG_SZ",
            "/d",
            val,
            "/f",
        ])?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(format!("写入 Windows 注册表 {name} 失败：{err}"));
        }
        Ok(())
    }

    fn reg_delete_best_effort(name: &str) {
        let _ = Self::reg_cmd(&["delete", Self::REG_PATH, "/v", name, "/f"]);
    }

    fn refresh_wininet() {
        use std::ffi::{c_char, c_void};
        const INTERNET_OPTION_REFRESH: u32 = 37;
        const INTERNET_OPTION_SETTINGS_CHANGED: u32 = 39;

        type InternetSetOptionW =
            unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32;

        #[link(name = "kernel32")]
        extern "system" {
            fn LoadLibraryW(path: *const u16) -> *mut c_void;
            fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
            fn FreeLibrary(module: *mut c_void) -> i32;
        }

        let wide: Vec<u16> = "wininet.dll\0".encode_utf16().collect();
        unsafe {
            let module = LoadLibraryW(wide.as_ptr());
            if module.is_null() {
                return;
            }
            let sym = GetProcAddress(module, b"InternetSetOptionW\0".as_ptr().cast());
            if !sym.is_null() {
                let func: InternetSetOptionW = std::mem::transmute(sym);
                let _ = func(
                    std::ptr::null_mut(),
                    INTERNET_OPTION_SETTINGS_CHANGED,
                    std::ptr::null_mut(),
                    0,
                );
                let _ = func(
                    std::ptr::null_mut(),
                    INTERNET_OPTION_REFRESH,
                    std::ptr::null_mut(),
                    0,
                );
            }
            let _ = FreeLibrary(module);
        }
    }

    fn snapshot_current() -> WindowsProxySnapshot {
        let proxy_enable = Self::query_value("ProxyEnable")
            .and_then(|(_, raw)| parse_reg_dword_u32(&raw));
        let proxy_server = Self::query_value("ProxyServer").map(|(_, v)| v);
        let proxy_override = Self::query_value("ProxyOverride").map(|(_, v)| v);
        WindowsProxySnapshot {
            proxy_enable,
            proxy_server,
            proxy_override,
        }
    }

    fn capture_snapshot_if_missing(&mut self) {
        if self.snapshot.is_none() {
            self.snapshot = Some(Self::snapshot_current());
        }
    }

    fn apply(&mut self, target: &SystemProxyTarget) -> Result<(), String> {
        self.capture_snapshot_if_missing();
        let server = format!("{}:{}", target.host, target.port);
        let bypass = WINDOWS_BYPASS_HOSTS;
        let res = (|| {
            Self::reg_set_sz("ProxyServer", &server)?;
            Self::reg_set_sz("ProxyOverride", bypass)?;
            Self::reg_set_dword("ProxyEnable", 1)?;
            Self::refresh_wininet();
            Ok(())
        })();
        if res.is_err() {
            let _ = self.restore();
        }
        res
    }

    fn restore(&mut self) -> Result<(), String> {
        if let Some(snap) = self.snapshot.as_ref() {
            match snap.proxy_server {
                Some(ref s) => {
                    let _ = Self::reg_set_sz("ProxyServer", s);
                }
                None => Self::reg_delete_best_effort("ProxyServer"),
            }
            match snap.proxy_override {
                Some(ref o) => {
                    let _ = Self::reg_set_sz("ProxyOverride", o);
                }
                None => Self::reg_delete_best_effort("ProxyOverride"),
            }
            Self::reg_set_dword("ProxyEnable", snap.proxy_enable.unwrap_or(0))?;
            self.snapshot = None;
        } else {
            Self::reg_set_dword("ProxyEnable", 0)?;
        }
        Self::refresh_wininet();
        Ok(())
    }
}

// ----------------------------------------------------------------------------
// macOS Desktop Driver (/usr/sbin/networksetup)
// ----------------------------------------------------------------------------

#[cfg(target_os = "macos")]
#[derive(Clone, Debug, Serialize, Deserialize)]
struct MacosServiceSnapshot {
    service: String,
    web: MacosServiceProxyState,
    secure_web: MacosServiceProxyState,
    socks: MacosServiceProxyState,
    bypass_domains: Vec<String>,
}

#[cfg(target_os = "macos")]
struct MacosProxyDriver {
    snapshots: Option<Vec<MacosServiceSnapshot>>,
}

#[cfg(target_os = "macos")]
impl MacosProxyDriver {
    const NETWORKSETUP: &'static str = "/usr/sbin/networksetup";

    fn new() -> Self {
        Self { snapshots: None }
    }

    fn run(args: &[&str]) -> Result<String, String> {
        let out = Command::new(Self::NETWORKSETUP)
            .args(args)
            .output()
            .map_err(|e| format!("执行 networksetup 失败：{e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(format!("networksetup {args:?} 失败：{stderr}"));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn list_enabled_services() -> Result<Vec<String>, String> {
        let stdout = Self::run(&["-listallnetworkservices"])?;
        Ok(parse_macos_network_services(&stdout))
    }

    fn snapshot_all(services: &[String]) -> Vec<MacosServiceSnapshot> {
        services
            .iter()
            .map(|service| {
                let web = Self::run(&["-getwebproxy", service])
                    .map(|s| parse_macos_proxy_info(&s))
                    .unwrap_or(MacosServiceProxyState {
                        enabled: false,
                        server: String::new(),
                        port: String::new(),
                    });
                let secure_web = Self::run(&["-getsecurewebproxy", service])
                    .map(|s| parse_macos_proxy_info(&s))
                    .unwrap_or(MacosServiceProxyState {
                        enabled: false,
                        server: String::new(),
                        port: String::new(),
                    });
                let socks = Self::run(&["-getsocksfirewallproxy", service])
                    .map(|s| parse_macos_proxy_info(&s))
                    .unwrap_or(MacosServiceProxyState {
                        enabled: false,
                        server: String::new(),
                        port: String::new(),
                    });
                let bypass_domains = Self::run(&["-getproxybypassdomains", service])
                    .map(|s| parse_macos_bypass_domains(&s))
                    .unwrap_or_default();
                MacosServiceSnapshot {
                    service: service.clone(),
                    web,
                    secure_web,
                    socks,
                    bypass_domains,
                }
            })
            .collect()
    }

    fn capture_snapshot_if_missing(&mut self) -> Result<(), String> {
        if self.snapshots.is_none() {
            let services = Self::list_enabled_services()?;
            if services.is_empty() {
                return Err("未找到可用的 macOS 网络服务接口".to_owned());
            }
            self.snapshots = Some(Self::snapshot_all(&services));
        }
        Ok(())
    }

    fn apply(&mut self, target: &SystemProxyTarget) -> Result<(), String> {
        let services = Self::list_enabled_services()?;
        if services.is_empty() {
            return Err("未找到可用的 macOS 网络服务接口".to_owned());
        }
        if self.snapshots.is_none() {
            self.snapshots = Some(Self::snapshot_all(&services));
        }
        let port_str = target.port.to_string();
        let res = (|| {
            for service in &services {
                Self::run(&["-setwebproxy", service, &target.host, &port_str])?;
                Self::run(&["-setsecurewebproxy", service, &target.host, &port_str])?;
                Self::run(&["-setsocksfirewallproxy", service, &target.host, &port_str])?;
                Self::run(&["-setwebproxystate", service, "on"])?;
                Self::run(&["-setsecurewebproxystate", service, "on"])?;
                Self::run(&["-setsocksfirewallproxystate", service, "on"])?;
                let mut bypass_args = vec!["-setproxybypassdomains", service.as_str()];
                bypass_args.extend(MACOS_BYPASS_DOMAINS);
                Self::run(&bypass_args)?;
            }
            Ok(())
        })();
        if res.is_err() {
            let _ = self.restore();
        }
        res
    }

    fn restore_service_proxy(
        service: &str,
        set_cmd: &str,
        state_cmd: &str,
        saved: &MacosServiceProxyState,
    ) -> Result<(), String> {
        if !saved.server.is_empty() && !saved.port.is_empty() {
            let _ = Self::run(&[set_cmd, service, &saved.server, &saved.port]);
        }
        Self::run(&[state_cmd, service, if saved.enabled { "on" } else { "off" }])?;
        Ok(())
    }

    fn restore(&mut self) -> Result<(), String> {
        if let Some(snapshots) = self.snapshots.as_ref() {
            let mut first_err: Option<String> = None;
            for snap in snapshots {
                for res in [
                    Self::restore_service_proxy(
                        &snap.service,
                        "-setwebproxy",
                        "-setwebproxystate",
                        &snap.web,
                    ),
                    Self::restore_service_proxy(
                        &snap.service,
                        "-setsecurewebproxy",
                        "-setsecurewebproxystate",
                        &snap.secure_web,
                    ),
                    Self::restore_service_proxy(
                        &snap.service,
                        "-setsocksfirewallproxy",
                        "-setsocksfirewallproxystate",
                        &snap.socks,
                    ),
                ] {
                    if let Err(err) = res {
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                    }
                }
                if snap.bypass_domains.is_empty() {
                    let _ = Self::run(&["-setproxybypassdomains", &snap.service, "Empty"]);
                } else {
                    let mut args = vec!["-setproxybypassdomains", &snap.service];
                    for d in &snap.bypass_domains {
                        args.push(d.as_str());
                    }
                    let _ = Self::run(&args);
                }
            }
            if let Some(err) = first_err {
                return Err(err);
            }
            self.snapshots = None;
            Ok(())
        } else {
            let services = Self::list_enabled_services()?;
            for service in &services {
                Self::run(&["-setwebproxystate", service, "off"])?;
                Self::run(&["-setsecurewebproxystate", service, "off"])?;
                Self::run(&["-setsocksfirewallproxystate", service, "off"])?;
            }
            Ok(())
        }
    }
}

// ============================================================================
// Capability Detection & Controller
// ============================================================================

fn detect_capabilities_and_driver() -> (HostNetworkCapabilities, SystemProxyDriver) {
    let host_os = astmora_control::host_platform().to_owned();
    let is_desktop_host = matches!(host_os.as_str(), "linux" | "windows" | "macos");
    let is_root = detect_is_root();
    let (tun_exit_supported, tun_exit_unavailable_reason) =
        compute_tun_exit_support(&host_os, is_root);

    if matches!(host_os.as_str(), "android" | "harmonyos") || !is_desktop_host {
        return (
            HostNetworkCapabilities {
                host_os,
                is_desktop_host,
                is_root,
                system_proxy_supported: false,
                system_proxy_backend: None,
                system_proxy_unavailable_reason: Some(
                    "移动端不支持桌面系统代理，请使用系统 VPN 或 Root 透明出口".to_owned(),
                ),
                tun_exit_supported,
                tun_exit_unavailable_reason,
            },
            SystemProxyDriver::Unsupported,
        );
    }

    // Never mutate the host's real desktop proxy settings during unit tests or when explicitly disabled.
    if cfg!(test) || os_system_proxy_disabled_by_env() {
        return (
            HostNetworkCapabilities {
                host_os,
                is_desktop_host,
                is_root,
                system_proxy_supported: true,
                system_proxy_backend: Some("mock".to_owned()),
                system_proxy_unavailable_reason: None,
                tun_exit_supported,
                tun_exit_unavailable_reason,
            },
            SystemProxyDriver::Mock(MockProxyState::default()),
        );
    }

    #[cfg(target_os = "linux")]
    {
        match LinuxProxyDriver::probe() {
            Ok((backend, drv)) => (
                HostNetworkCapabilities {
                    host_os,
                    is_desktop_host,
                    is_root,
                    system_proxy_supported: true,
                    system_proxy_backend: Some(backend.to_owned()),
                    system_proxy_unavailable_reason: None,
                    tun_exit_supported,
                    tun_exit_unavailable_reason,
                },
                SystemProxyDriver::Linux(drv),
            ),
            Err(reason) => (
                HostNetworkCapabilities {
                    host_os,
                    is_desktop_host,
                    is_root,
                    system_proxy_supported: false,
                    system_proxy_backend: None,
                    system_proxy_unavailable_reason: Some(reason),
                    tun_exit_supported,
                    tun_exit_unavailable_reason,
                },
                SystemProxyDriver::Unsupported,
            ),
        }
    }

    #[cfg(target_os = "windows")]
    {
        (
            HostNetworkCapabilities {
                host_os,
                is_desktop_host,
                is_root,
                system_proxy_supported: true,
                system_proxy_backend: Some("windows".to_owned()),
                system_proxy_unavailable_reason: None,
                tun_exit_supported,
                tun_exit_unavailable_reason,
            },
            SystemProxyDriver::Windows(WindowsProxyDriver::new()),
        )
    }

    #[cfg(target_os = "macos")]
    {
        (
            HostNetworkCapabilities {
                host_os,
                is_desktop_host,
                is_root,
                system_proxy_supported: true,
                system_proxy_backend: Some("macos".to_owned()),
                system_proxy_unavailable_reason: None,
                tun_exit_supported,
                tun_exit_unavailable_reason,
            },
            SystemProxyDriver::Macos(MacosProxyDriver::new()),
        )
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        (
            HostNetworkCapabilities {
                host_os,
                is_desktop_host,
                is_root,
                system_proxy_supported: false,
                system_proxy_backend: None,
                system_proxy_unavailable_reason: Some(
                    "当前平台暂不支持一键设置系统代理，请使用本地混合代理地址".to_owned(),
                ),
                tun_exit_supported,
                tun_exit_unavailable_reason,
            },
            SystemProxyDriver::Unsupported,
        )
    }
}

struct ControllerState {
    driver: SystemProxyDriver,
    applied: Option<SystemProxyTarget>,
    force_clear: bool,
    has_persisted_snapshot: bool,
    snapshot_path: Option<PathBuf>,
    last_error: Option<String>,
}

pub struct SystemProxyController {
    capabilities: HostNetworkCapabilities,
    state: Mutex<ControllerState>,
}

impl SystemProxyController {
    pub fn detect() -> Self {
        Self::detect_with_snapshot_path(None)
    }

    pub fn detect_with_snapshot_path(snapshot_path: Option<PathBuf>) -> Self {
        let (capabilities, driver) = detect_capabilities_and_driver();
        Self::from_parts(capabilities, driver, snapshot_path)
    }

    fn from_parts(
        capabilities: HostNetworkCapabilities,
        mut driver: SystemProxyDriver,
        snapshot_path: Option<PathBuf>,
    ) -> Self {
        let mut has_persisted_snapshot = false;
        if let Some(ref path) = snapshot_path {
            if let Some(persisted) = load_persisted_snapshot(path) {
                tracing::info!(
                    path = %path.display(),
                    prev_target = %format!("{}:{}", persisted.active_target.host, persisted.active_target.port),
                    "loaded persisted pre-Astmora system proxy recovery snapshot from prior run"
                );
                driver.load_persisted_snapshot(persisted.driver_snapshot);
                has_persisted_snapshot = true;
            }
        }
        Self {
            capabilities,
            state: Mutex::new(ControllerState {
                driver,
                applied: None,
                force_clear: has_persisted_snapshot,
                has_persisted_snapshot,
                snapshot_path,
                last_error: None,
            }),
        }
    }

    #[cfg(test)]
    fn with_driver_for_test(capabilities: HostNetworkCapabilities, driver: SystemProxyDriver) -> Self {
        Self::from_parts(capabilities, driver, None)
    }

    #[cfg(test)]
    fn with_driver_and_snapshot_path_for_test(
        capabilities: HostNetworkCapabilities,
        driver: SystemProxyDriver,
        snapshot_path: PathBuf,
    ) -> Self {
        Self::from_parts(capabilities, driver, Some(snapshot_path))
    }

    pub fn capabilities(&self) -> &HostNetworkCapabilities {
        &self.capabilities
    }

    pub fn is_active(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .applied
            .is_some()
    }

    pub fn has_persisted_snapshot(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .has_persisted_snapshot
    }

    pub fn recover_orphaned_snapshot(&self) {
        if self.has_persisted_snapshot() {
            tracing::warn!(
                "found orphaned system proxy snapshot from a prior crash while system_proxy_enabled=false; restoring OS proxy settings"
            );
            self.sync(None);
        }
    }

    pub fn last_error(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_error
            .clone()
    }

    pub fn mark_force_clear(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.force_clear = true;
    }

    pub fn needs_sync(&self, target: Option<&SystemProxyTarget>) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let normalized = target.map(|t| SystemProxyTarget::normalized(&t.host, t.port));
        normalized != guard.applied
            || guard.force_clear
            || (normalized.is_none() && guard.has_persisted_snapshot)
    }

    pub fn sync(&self, target: Option<SystemProxyTarget>) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let target = target.map(|t| SystemProxyTarget::normalized(&t.host, t.port));

        if target == guard.applied
            && !guard.force_clear
            && !(target.is_none() && guard.has_persisted_snapshot)
        {
            return;
        }

        match target {
            Some(next) => {
                if !self.capabilities.system_proxy_supported {
                    guard.applied = None;
                    guard.force_clear = false;
                    guard.last_error = self
                        .capabilities
                        .system_proxy_unavailable_reason
                        .clone()
                        .or_else(|| Some("当前环境不支持桌面系统代理".to_owned()));
                    return;
                }
                let had_persisted_before = guard.has_persisted_snapshot;
                if let Err(err) = guard.driver.capture_snapshot_if_missing() {
                    guard.applied = None;
                    guard.force_clear = false;
                    guard.last_error = Some(err);
                    return;
                }
                if let Some(ref path) = guard.snapshot_path {
                    if let Some(driver_snapshot) = guard.driver.export_snapshot() {
                        let persisted = PersistedSystemProxyState {
                            version: 1,
                            active_target: next.clone(),
                            driver_snapshot,
                        };
                        if let Err(err) = save_persisted_snapshot(path, &persisted) {
                            tracing::warn!(
                                %err,
                                path = %path.display(),
                                "failed to persist system proxy recovery snapshot"
                            );
                        } else {
                            guard.has_persisted_snapshot = true;
                        }
                    }
                }
                match guard.driver.apply(&next) {
                    Ok(()) => {
                        guard.applied = Some(next);
                        guard.force_clear = false;
                        guard.last_error = None;
                    }
                    Err(err) => {
                        guard.applied = None;
                        guard.force_clear = false;
                        guard.last_error = Some(err);
                        if !had_persisted_before {
                            if let Some(ref path) = guard.snapshot_path {
                                let _ = std::fs::remove_file(path);
                            }
                            guard.has_persisted_snapshot = false;
                        }
                    }
                }
            }
            None => {
                if guard.applied.is_some() || guard.force_clear || guard.has_persisted_snapshot {
                    match guard.driver.restore() {
                        Ok(()) => {
                            if let Some(ref path) = guard.snapshot_path {
                                let _ = std::fs::remove_file(path);
                            }
                            guard.applied = None;
                            guard.force_clear = false;
                            guard.has_persisted_snapshot = false;
                            guard.last_error = None;
                        }
                        Err(err) => {
                            guard.force_clear = false;
                            guard.last_error = Some(err);
                        }
                    }
                }
            }
        }
    }
}

impl Drop for SystemProxyController {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.applied.is_some() && guard.driver.restore().is_ok() {
                if let Some(ref path) = guard.snapshot_path {
                    let _ = std::fs::remove_file(path);
                }
                guard.has_persisted_snapshot = false;
                guard.applied = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    #[test]
    fn target_normalizes_wildcard_hosts_to_loopback() {
        assert_eq!(
            SystemProxyTarget::normalized("0.0.0.0", 10890),
            SystemProxyTarget::local(10890)
        );
        assert_eq!(
            SystemProxyTarget::normalized("::", 10891),
            SystemProxyTarget::local(10891)
        );
        assert_eq!(
            SystemProxyTarget::normalized(" 127.0.0.1 ", 10890),
            SystemProxyTarget::local(10890)
        );
    }

    #[test]
    fn gvariant_string_formatting_escapes_quotes_and_backslashes() {
        assert_eq!(format_gvariant_string("127.0.0.1"), "'127.0.0.1'");
        assert_eq!(format_gvariant_string("manual"), "'manual'");
        assert_eq!(format_gvariant_string("a'b\\c"), "'a\\'b\\\\c'");
    }

    #[test]
    fn windows_reg_query_parser_extracts_types_and_values() {
        let sample = r#"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    ProxyEnable    REG_DWORD    0x1
    ProxyServer    REG_SZ    127.0.0.1:10890
    ProxyOverride    REG_SZ    localhost;127.*;<local>
"#;
        assert_eq!(
            parse_reg_query_value(sample, "ProxyEnable"),
            Some(("REG_DWORD".to_owned(), "0x1".to_owned()))
        );
        assert_eq!(
            parse_reg_query_value(sample, "ProxyServer"),
            Some(("REG_SZ".to_owned(), "127.0.0.1:10890".to_owned()))
        );
        assert_eq!(
            parse_reg_query_value(sample, "ProxyOverride"),
            Some(("REG_SZ".to_owned(), "localhost;127.*;<local>".to_owned()))
        );
        assert_eq!(parse_reg_query_value(sample, "MissingKey"), None);
        assert_eq!(parse_reg_dword_u32("0x1"), Some(1));
        assert_eq!(parse_reg_dword_u32("0x0"), Some(0));
        assert_eq!(parse_reg_dword_u32("1"), Some(1));
    }

    #[test]
    fn macos_networksetup_parsers_skip_disabled_services_and_parse_fields() {
        let services_out = "\
An asterisk (*) denotes that a network service is disabled.
Wi-Fi
*USB 10/100/1000 LAN
Thunderbolt Bridge
";
        assert_eq!(
            parse_macos_network_services(services_out),
            vec!["Wi-Fi".to_owned(), "Thunderbolt Bridge".to_owned()]
        );

        let proxy_out = "\
Enabled: Yes
Server: 127.0.0.1
Port: 10890
Authenticated Proxy Enabled: 0
";
        assert_eq!(
            parse_macos_proxy_info(proxy_out),
            MacosServiceProxyState {
                enabled: true,
                server: "127.0.0.1".to_owned(),
                port: "10890".to_owned(),
            }
        );

        let empty_bypass = "There aren't any bypass domains set on Wi-Fi.\n";
        assert!(parse_macos_bypass_domains(empty_bypass).is_empty());

        let bypass_list = "localhost\n127.0.0.1\n*.local\n";
        assert_eq!(
            parse_macos_bypass_domains(bypass_list),
            vec![
                "localhost".to_owned(),
                "127.0.0.1".to_owned(),
                "*.local".to_owned()
            ]
        );
    }

    #[test]
    fn controller_lifecycle_snapshots_dedups_restores_and_handles_force_clear() {
        let pre_existing = SystemProxyTarget::local(7890);
        let caps = HostNetworkCapabilities {
            host_os: "linux".to_owned(),
            is_desktop_host: true,
            is_root: false,
            system_proxy_supported: true,
            system_proxy_backend: Some("mock".to_owned()),
            system_proxy_unavailable_reason: None,
            tun_exit_supported: false,
            tun_exit_unavailable_reason: Some("non-root".to_owned()),
        };
        let mock = MockProxyState {
            current: Some(pre_existing.clone()),
            ..Default::default()
        };
        let ctrl = SystemProxyController::with_driver_for_test(caps, SystemProxyDriver::Mock(mock));

        assert!(!ctrl.is_active());
        assert!(!ctrl.needs_sync(None));

        // 1. Apply 10890 -> captures pre-existing 7890 snapshot
        ctrl.sync(Some(SystemProxyTarget::normalized("0.0.0.0", 10890)));
        assert!(ctrl.is_active());
        assert_eq!(ctrl.last_error(), None);
        assert!(!ctrl.needs_sync(Some(&SystemProxyTarget::local(10890))));

        // 2. Idempotent re-sync does not re-apply
        ctrl.sync(Some(SystemProxyTarget::local(10890)));
        {
            let guard = ctrl.state.lock().unwrap();
            let SystemProxyDriver::Mock(ref m) = guard.driver else {
                panic!("expected mock driver");
            };
            assert_eq!(m.apply_count, 1);
            assert_eq!(m.current, Some(SystemProxyTarget::local(10890)));
            assert_eq!(m.initial_snapshot, Some(pre_existing.clone()));
        }

        // 3. Port change updates target while preserving original snapshot
        ctrl.sync(Some(SystemProxyTarget::local(10891)));
        {
            let guard = ctrl.state.lock().unwrap();
            let SystemProxyDriver::Mock(ref m) = guard.driver else {
                panic!("expected mock driver");
            };
            assert_eq!(m.apply_count, 2);
            assert_eq!(m.current, Some(SystemProxyTarget::local(10891)));
            assert_eq!(m.initial_snapshot, Some(pre_existing.clone()));
        }

        // 4. Clear restores original pre-existing 7890 proxy
        ctrl.sync(None);
        assert!(!ctrl.is_active());
        {
            let guard = ctrl.state.lock().unwrap();
            let SystemProxyDriver::Mock(ref m) = guard.driver else {
                panic!("expected mock driver");
            };
            assert_eq!(m.restore_count, 1);
            assert_eq!(m.current, Some(pre_existing));
        }

        // 5. Force clear clears stale proxy even when `applied == None`
        ctrl.mark_force_clear();
        assert!(ctrl.needs_sync(None));
        ctrl.sync(None);
        assert!(!ctrl.needs_sync(None));
        {
            let guard = ctrl.state.lock().unwrap();
            let SystemProxyDriver::Mock(ref m) = guard.driver else {
                panic!("expected mock driver");
            };
            assert_eq!(m.restore_count, 2);
        }
    }

    #[test]
    fn controller_surfaces_errors_and_restores_on_drop() {
        let caps = HostNetworkCapabilities {
            host_os: "windows".to_owned(),
            is_desktop_host: true,
            is_root: false,
            system_proxy_supported: true,
            system_proxy_backend: Some("mock".to_owned()),
            system_proxy_unavailable_reason: None,
            tun_exit_supported: false,
            tun_exit_unavailable_reason: Some("windows".to_owned()),
        };

        // Failure on apply records error and leaves active = false
        let failing = MockProxyState {
            fail_apply: Some("mock apply failure".to_owned()),
            ..Default::default()
        };
        let fail_ctrl = SystemProxyController::with_driver_for_test(
            caps.clone(),
            SystemProxyDriver::Mock(failing),
        );
        fail_ctrl.sync(Some(SystemProxyTarget::local(10890)));
        assert!(!fail_ctrl.is_active());
        assert_eq!(fail_ctrl.last_error().as_deref(), Some("mock apply failure"));

        // Drop automatically restores if active
        let restore_hook = Arc::new(AtomicUsize::new(0));
        let ctrl = SystemProxyController::with_driver_for_test(
            caps,
            SystemProxyDriver::Mock(MockProxyState {
                restore_hook: Some(Arc::clone(&restore_hook)),
                ..Default::default()
            }),
        );
        ctrl.sync(Some(SystemProxyTarget::local(10890)));
        assert!(ctrl.is_active());
        drop(ctrl);
        assert_eq!(restore_hook.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn tun_exit_capabilities_distinguish_root_android_and_desktop() {
        let (supported_root, reason_root) = compute_tun_exit_support("linux", true);
        assert!(supported_root);
        assert!(reason_root.is_none());

        #[cfg(target_os = "linux")]
        {
            let (sup_desktop, reason_desktop) = compute_tun_exit_support("linux", false);
            assert!(!sup_desktop);
            assert!(reason_desktop.as_deref().unwrap().contains("系统代理"));

            let (sup_android, reason_android) = compute_tun_exit_support("android", false);
            assert!(!sup_android);
            assert!(reason_android.as_deref().unwrap().contains("Android 系统 VPN"));
        }
    }

    #[test]
    fn bypass_lists_include_mesh_subnet_and_macos_loopback_cidr() {
        assert!(GNOME_BYPASS_HOSTS.contains("10.123.45.0/24"));
        assert!(KDE_BYPASS_HOSTS.contains("10.123.45.0/24"));
        assert!(WINDOWS_BYPASS_HOSTS.contains("10.123.45.0/24"));
        assert!(MACOS_BYPASS_DOMAINS.contains(&"10.123.45.0/24"));
        assert!(MACOS_BYPASS_DOMAINS.contains(&"127.0.0.0/8"));
    }

    #[test]
    fn crash_recovery_persists_original_snapshot_reuses_it_and_retains_on_restore_failure() {
        let dir = tempfile::tempdir().unwrap();
        let snap_path = dir.path().join(SYSTEM_PROXY_SNAPSHOT_FILENAME);
        let pre_existing = SystemProxyTarget::local(7890);
        let caps = HostNetworkCapabilities {
            host_os: "linux".to_owned(),
            is_desktop_host: true,
            is_root: false,
            system_proxy_supported: true,
            system_proxy_backend: Some("mock".to_owned()),
            system_proxy_unavailable_reason: None,
            tun_exit_supported: false,
            tun_exit_unavailable_reason: None,
        };

        // 1. First process applies Astmora proxy 10890 over pre-existing 7890 and crashes (no Drop restore).
        {
            let mock = MockProxyState {
                current: Some(pre_existing.clone()),
                ..Default::default()
            };
            let ctrl = SystemProxyController::with_driver_and_snapshot_path_for_test(
                caps.clone(),
                SystemProxyDriver::Mock(mock),
                snap_path.clone(),
            );
            ctrl.sync(Some(SystemProxyTarget::local(10890)));
            assert!(ctrl.is_active());
            assert!(snap_path.is_file(), "snapshot file must be persisted on apply");
            // Simulate hard crash (SIGKILL): forget controller so Drop does not run.
            std::mem::forget(ctrl);
        }

        // 2. Restarted process sees dead 127.0.0.1:10890 in OS, loads original 7890 snapshot,
        // and applying 10891 MUST NOT overwrite the original 7890 snapshot with 10890.
        let restarted = SystemProxyController::with_driver_and_snapshot_path_for_test(
            caps.clone(),
            SystemProxyDriver::Mock(MockProxyState {
                current: Some(SystemProxyTarget::local(10890)),
                fail_restore: Some("simulated restore failure".to_owned()),
                ..Default::default()
            }),
            snap_path.clone(),
        );
        assert!(restarted.has_persisted_snapshot());
        restarted.sync(Some(SystemProxyTarget::local(10891)));
        assert!(restarted.is_active());

        // 3. Failed restore MUST keep both the snapshot file and the in-memory original snapshot,
        // and surface last_error while applied stays active.
        restarted.sync(None);
        assert!(restarted.is_active());
        assert_eq!(
            restarted.last_error().as_deref(),
            Some("simulated restore failure")
        );
        assert!(
            snap_path.is_file(),
            "snapshot file must remain when restore fails"
        );

        // 4. Retry restore succeeds -> restores original 7890 and deletes snapshot file!
        {
            let mut guard = restarted.state.lock().unwrap();
            let SystemProxyDriver::Mock(ref mut m) = guard.driver else {
                panic!("expected mock driver");
            };
            m.fail_restore = None;
        }
        restarted.sync(None);
        assert!(!restarted.is_active());
        assert_eq!(restarted.last_error(), None);
        assert!(!snap_path.exists(), "snapshot file must be deleted after successful restore");
        {
            let guard = restarted.state.lock().unwrap();
            let SystemProxyDriver::Mock(ref m) = guard.driver else {
                panic!("expected mock driver");
            };
            assert_eq!(m.current, Some(pre_existing.clone()));
        }

        // 5. Orphaned snapshot recovery on startup when system_proxy_enabled == false:
        let orphan_state = PersistedSystemProxyState {
            version: 1,
            active_target: SystemProxyTarget::local(10890),
            driver_snapshot: PersistedDriverSnapshot::Mock {
                initial_snapshot: Some(pre_existing.clone()),
            },
        };
        save_persisted_snapshot(&snap_path, &orphan_state).unwrap();
        let recovered = SystemProxyController::with_driver_and_snapshot_path_for_test(
            caps,
            SystemProxyDriver::Mock(MockProxyState {
                current: Some(SystemProxyTarget::local(10890)),
                ..Default::default()
            }),
            snap_path.clone(),
        );
        assert!(recovered.has_persisted_snapshot());
        recovered.recover_orphaned_snapshot();
        assert!(!recovered.has_persisted_snapshot());
        assert!(!snap_path.exists());
        {
            let guard = recovered.state.lock().unwrap();
            let SystemProxyDriver::Mock(ref m) = guard.driver else {
                panic!("expected mock driver");
            };
            assert_eq!(m.current, Some(pre_existing));
            assert_eq!(m.restore_count, 1);
        }
    }
}
