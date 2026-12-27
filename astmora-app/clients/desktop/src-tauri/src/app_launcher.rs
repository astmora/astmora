//! Native local desktop application discovery and launching for the `/apps` launchpad.
//! Works strictly from the hosted `main` workbench webview (verified via `panel_browser::workbench_caller`),
//! so remote-server Desktop sessions still discover and launch apps installed on the local machine.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use base64::Engine as _;
use serde::Serialize;
use tauri::Webview;

use crate::panel_browser;

const MAX_ICON_BYTES: usize = 256 * 1024;
const ALLOWED_URI_SCHEMES: &[&str] = &[
    "weixin",
    "wechat",
    "feishu",
    "lark",
    "dingtalk",
    "vscode",
    "vscode-insiders",
    "cursor",
    "obsidian",
    "notion",
    "slack",
    "tg",
    "discord",
    "raycast",
    "mailto",
    "http",
    "https",
];

#[derive(Clone, Debug, Serialize)]
pub struct DiscoveredLocalApp {
    pub id: String,
    pub name: String,
    pub subtitle: String,
    pub target: String,
    pub category: String,
    pub icon_data_url: String,
    pub os: String,
}

fn ensure_main_workbench(webview: &Webview) -> Result<(), String> {
    let caller = webview.url().map_err(|error| error.to_string())?;
    if !panel_browser::workbench_caller(webview.label(), &caller) {
        return Err("应用启动器命令来源不匹配".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn list_local_desktop_apps(webview: Webview) -> Result<Vec<DiscoveredLocalApp>, String> {
    ensure_main_workbench(&webview)?;
    tauri::async_runtime::spawn_blocking(discover_local_apps)
        .await
        .map_err(|error| format!("扫描本机应用失败：{error}"))
}

#[tauri::command]
pub async fn launch_local_app(webview: Webview, target: String) -> Result<String, String> {
    ensure_main_workbench(&webview)?;
    tauri::async_runtime::spawn_blocking(move || launch_local_target(&target))
        .await
        .map_err(|error| format!("启动本机应用失败：{error}"))?
}

#[tauri::command]
pub async fn open_external_url(webview: Webview, url: String) -> Result<(), String> {
    ensure_main_workbench(&webview)?;
    let parsed = panel_browser::parse_site(url.trim())?;
    let target = parsed.to_string();
    tauri::async_runtime::spawn_blocking(move || open_url_in_system_browser(&target))
        .await
        .map_err(|error| format!("打开外部浏览器失败：{error}"))?
}

fn open_url_in_system_browser(url: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        spawn_detached("xdg-open", &[url.to_owned()])?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        spawn_detached("open", &[url.to_owned()])?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        windows_shell_open(url)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = url;
        Err("当前系统暂不支持外部浏览器拉起".to_owned())
    }
}

#[cfg(target_os = "windows")]
fn windows_shell_open(target: &str) -> Result<(), String> {
    use std::ffi::c_void;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const SW_SHOWNORMAL: i32 = 1;

    let op: Vec<u16> = "open"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let file: Vec<u16> = target
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // Direct ShellExecuteW avoids cmd.exe, which splits URLs at `&` and mangles `%XX` escapes.
    let com_hr = unsafe {
        CoInitializeEx(
            std::ptr::null_mut(),
            COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
        )
    };
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if com_hr >= 0 {
        unsafe { CoUninitialize() };
    }
    if rc <= 32 {
        return Err(format!("ShellExecuteW 打开目标失败 (code={rc})"));
    }
    Ok(())
}

fn spawn_detached(program: &str, args: &[String]) -> Result<(), String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn()
        .map_err(|error| format!("启动 `{program}` 失败：{error}"))?;
    Ok(())
}

fn uri_scheme_prefix(target: &str) -> Option<&str> {
    let idx = target.find(':')?;
    if idx == 0 {
        return None;
    }
    let scheme = &target[..idx];
    if scheme
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
    {
        Some(scheme)
    } else {
        None
    }
}

fn is_allowed_uri_target(target: &str) -> bool {
    let Some(scheme) = uri_scheme_prefix(target) else {
        return false;
    };
    let lower = scheme.to_ascii_lowercase();
    if !ALLOWED_URI_SCHEMES.contains(&lower.as_str()) {
        return false;
    }
    // Avoid mistaking Windows drive paths (C:\...) for a URI scheme
    scheme.len() > 1
}

fn split_exec_args(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for ch in raw.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if ch.is_whitespace() && !in_single && !in_double {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(target_os = "linux")]
fn linux_desktop_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(".local/share/applications"));
        dirs.push(home.join(".local/share/flatpak/exports/share/applications"));
    }
    dirs.push(PathBuf::from("/usr/local/share/applications"));
    dirs.push(PathBuf::from("/usr/share/applications"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));
    dirs
}

#[cfg(target_os = "linux")]
struct ParsedDesktopEntry {
    file_name: String,
    name: String,
    comment: String,
    exec: String,
    icon: String,
    categories: String,
    no_display: bool,
    hidden: bool,
    entry_type: String,
}

#[cfg(target_os = "linux")]
fn parse_desktop_file(path: &Path) -> Option<ParsedDesktopEntry> {
    let content = std::fs::read_to_string(path).ok()?;
    let file_name = path.file_name()?.to_str()?.to_owned();
    let mut in_desktop_entry = false;
    let mut fields: HashMap<String, String> = HashMap::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if line == "[Desktop Entry]" {
                in_desktop_entry = true;
            } else if in_desktop_entry {
                break;
            }
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            fields
                .entry(key.trim().to_owned())
                .or_insert_with(|| val.trim().to_owned());
        }
    }

    let entry_type = fields
        .get("Type")
        .cloned()
        .unwrap_or_else(|| "Application".to_owned());
    let name = fields
        .get("Name[zh_CN]")
        .or_else(|| fields.get("Name[zh]"))
        .or_else(|| fields.get("Name"))
        .cloned()
        .unwrap_or_default();
    let comment = fields
        .get("Comment[zh_CN]")
        .or_else(|| fields.get("GenericName[zh_CN]"))
        .or_else(|| fields.get("Comment"))
        .or_else(|| fields.get("GenericName"))
        .cloned()
        .unwrap_or_default();
    let exec = fields.get("Exec").cloned().unwrap_or_default();
    let icon = fields.get("Icon").cloned().unwrap_or_default();
    let categories = fields.get("Categories").cloned().unwrap_or_default();
    let no_display = fields
        .get("NoDisplay")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let hidden = fields
        .get("Hidden")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));

    Some(ParsedDesktopEntry {
        file_name,
        name,
        comment,
        exec,
        icon,
        categories,
        no_display,
        hidden,
        entry_type,
    })
}

#[cfg(target_os = "linux")]
fn map_desktop_category(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("network")
        || lower.contains("chat")
        || lower.contains("instantmessaging")
        || lower.contains("email")
        || lower.contains("webbrowser")
    {
        "社交与网络".to_owned()
    } else if lower.contains("development") || lower.contains("ide") {
        "开发工具".to_owned()
    } else if lower.contains("office") || lower.contains("education") {
        "办公与文档".to_owned()
    } else if lower.contains("audiovideo")
        || lower.contains("graphics")
        || lower.contains("photography")
    {
        "影音与设计".to_owned()
    } else if lower.contains("system")
        || lower.contains("utility")
        || lower.contains("settings")
        || lower.contains("terminal")
    {
        "系统工具".to_owned()
    } else {
        "其他应用".to_owned()
    }
}

#[cfg(target_os = "linux")]
fn encode_icon_file(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        _ => return None,
    };
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() == 0 || meta.len() as usize > MAX_ICON_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!("data:{mime};base64,{b64}"))
}

#[cfg(target_os = "linux")]
fn resolve_linux_icon_data_url(icon: &str) -> String {
    let trimmed = icon.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let direct = Path::new(trimmed);
    if direct.is_absolute() && direct.is_file() {
        return encode_icon_file(direct).unwrap_or_default();
    }

    let mut search_roots = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        search_roots.push(home.join(".local/share/icons"));
        search_roots.push(home.join(".icons"));
    }
    search_roots.push(PathBuf::from("/usr/share/icons"));
    search_roots.push(PathBuf::from("/usr/local/share/icons"));

    let themes = ["hicolor", "Papirus", "breeze", "Adwaita", "gnome"];
    let sizes = ["128x128", "64x64", "48x48", "256x256", "512x512", "scalable", "32x32"];
    let exts = ["png", "svg"];

    for root in &search_roots {
        for theme in &themes {
            for size in &sizes {
                for ext in &exts {
                    let candidate = root
                        .join(theme)
                        .join(size)
                        .join("apps")
                        .join(format!("{trimmed}.{ext}"));
                    if candidate.is_file() {
                        if let Some(url) = encode_icon_file(&candidate) {
                            return url;
                        }
                    }
                }
            }
        }
    }

    for ext in &exts {
        let candidate = PathBuf::from("/usr/share/pixmaps").join(format!("{trimmed}.{ext}"));
        if candidate.is_file() {
            if let Some(url) = encode_icon_file(&candidate) {
                return url;
            }
        }
    }

    String::new()
}

#[cfg(target_os = "linux")]
fn strip_desktop_placeholders(exec: &str) -> Vec<String> {
    split_exec_args(exec)
        .into_iter()
        .filter(|tok| {
            !matches!(
                tok.as_str(),
                "%f" | "%F" | "%u" | "%U" | "%d" | "%D" | "%n" | "%N" | "%i" | "%c" | "%k" | "%v" | "%m"
            )
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn launch_desktop_entry(entry: &ParsedDesktopEntry) -> Result<String, String> {
    let tokens = strip_desktop_placeholders(&entry.exec);
    if tokens.is_empty() {
        return Err(format!("应用 `{}` 缺少可执行命令", entry.name));
    }
    let mut start = 0;
    let mut env_pairs: Vec<(String, String)> = Vec::new();
    if tokens[0] == "env" {
        start = 1;
        while start < tokens.len() && tokens[start].contains('=') {
            if let Some((k, v)) = tokens[start].split_once('=') {
                env_pairs.push((k.to_owned(), v.to_owned()));
            }
            start += 1;
        }
    }
    if start >= tokens.len() {
        return Err(format!("应用 `{}` 的启动命令无效", entry.name));
    }
    let program = &tokens[start];
    let args = &tokens[start + 1..];
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in env_pairs {
        cmd.env(k, v);
    }
    cmd.spawn()
        .map_err(|error| format!("启动 `{}` 失败：{error}", entry.name))?;
    Ok(if entry.name.is_empty() {
        entry.file_name.clone()
    } else {
        entry.name.clone()
    })
}

#[cfg(target_os = "linux")]
fn find_desktop_entry_by_file_or_alias(query: &str) -> Option<ParsedDesktopEntry> {
    let clean = query.trim();
    let lower = clean.to_ascii_lowercase();
    let wanted_file = clean.strip_prefix("desktop:").map(|s| s.trim().to_owned());

    let mut fallback_match: Option<ParsedDesktopEntry> = None;
    for dir in linux_desktop_dirs() {
        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in read_dir.flatten() {
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(entry) = parse_desktop_file(&path) else {
                continue;
            };
            if let Some(ref wf) = wanted_file {
                if entry.file_name == *wf {
                    return Some(entry);
                }
                continue;
            }
            let fname_lower = entry.file_name.to_ascii_lowercase();
            let stem = fname_lower.trim_end_matches(".desktop");
            let name_lower = entry.name.to_ascii_lowercase();
            if stem == lower || name_lower == lower {
                return Some(entry);
            }
            if fallback_match.is_none()
                && (stem.contains(&lower)
                    || name_lower.contains(&lower)
                    || (lower == "wechat" && (stem.contains("wechat") || entry.name.contains("微信"))))
            {
                fallback_match = Some(entry);
            }
        }
    }
    fallback_match
}

#[cfg(target_os = "linux")]
pub fn discover_local_apps() -> Vec<DiscoveredLocalApp> {
    let mut seen_files = HashSet::new();
    let mut apps = Vec::new();

    for dir in linux_desktop_dirs() {
        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in read_dir.flatten() {
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(entry) = parse_desktop_file(&path) else {
                continue;
            };
            if entry.entry_type != "Application"
                || entry.no_display
                || entry.hidden
                || entry.name.is_empty()
                || entry.exec.is_empty()
            {
                continue;
            }
            if !seen_files.insert(entry.file_name.clone()) {
                continue;
            }
            let icon_data_url = resolve_linux_icon_data_url(&entry.icon);
            let category = map_desktop_category(&entry.categories);
            let id = entry
                .file_name
                .trim_end_matches(".desktop")
                .to_ascii_lowercase();
            apps.push(DiscoveredLocalApp {
                id,
                name: entry.name,
                subtitle: entry.comment,
                target: format!("desktop:{}", entry.file_name),
                category,
                icon_data_url,
                os: "linux".to_owned(),
            });
        }
    }

    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}

#[cfg(target_os = "macos")]
fn resolve_macos_app_icon_data_url(app_path: &Path) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let contents = app_path.join("Contents");
    let resources = contents.join("Resources");
    let plist = contents.join("Info.plist");

    let mut icns_path: Option<PathBuf> = None;
    if plist.is_file() {
        for key in ["CFBundleIconFile", "CFBundleIconName"] {
            if let Ok(out) = Command::new("plutil")
                .args(["-extract", key, "raw", "-o", "-"])
                .arg(&plist)
                .output()
            {
                if out.status.success() {
                    let raw = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                    if !raw.is_empty() {
                        let direct = resources.join(&raw);
                        let with_ext = resources.join(format!("{raw}.icns"));
                        if direct.is_file() {
                            icns_path = Some(direct);
                            break;
                        }
                        if with_ext.is_file() {
                            icns_path = Some(with_ext);
                            break;
                        }
                    }
                }
            }
        }
    }
    if icns_path.is_none() {
        if let Ok(entries) = std::fs::read_dir(&resources) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("icns"))
                {
                    icns_path = Some(p);
                    break;
                }
            }
        }
    }
    let Some(icns) = icns_path else {
        return String::new();
    };

    let mtime = std::fs::metadata(&icns)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut hasher = DefaultHasher::new();
    icns.to_string_lossy().hash(&mut hasher);
    mtime.hash(&mut hasher);
    let cache_dir = std::env::temp_dir().join("astmora-app-icons");
    let _ = std::fs::create_dir_all(&cache_dir);
    let cache_png = cache_dir.join(format!("{:016x}.png", hasher.finish()));

    if !cache_png.is_file() {
        let ok = Command::new("sips")
            .args(["-s", "format", "png", "-z", "64", "64"])
            .arg(&icns)
            .arg("--out")
            .arg(&cache_png)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            let _ = std::fs::remove_file(&cache_png);
            return String::new();
        }
    }

    let Ok(bytes) = std::fs::read(&cache_png) else {
        return String::new();
    };
    if bytes.is_empty() || bytes.len() > MAX_ICON_BYTES {
        return String::new();
    }
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

#[cfg(target_os = "macos")]
pub fn discover_local_apps() -> Vec<DiscoveredLocalApp> {
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ];
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        roots.push(home.join("Applications"));
    }
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("app") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let key = stem.to_ascii_lowercase();
            if !seen.insert(key.clone()) {
                continue;
            }
            let icon_data_url = resolve_macos_app_icon_data_url(&path);
            apps.push(DiscoveredLocalApp {
                id: key,
                name: stem.to_owned(),
                subtitle: path.display().to_string(),
                target: path.display().to_string(),
                category: "macOS 应用".to_owned(),
                icon_data_url,
                os: "macos".to_owned(),
            });
        }
    }
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}

#[cfg(target_os = "windows")]
pub fn discover_local_apps() -> Vec<DiscoveredLocalApp> {
    let mut roots = Vec::new();
    if let Some(pd) = std::env::var_os("PROGRAMDATA").map(PathBuf::from) {
        roots.push(pd.join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Some(ad) = std::env::var_os("APPDATA").map(PathBuf::from) {
        roots.push(ad.join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for root in roots {
        collect_windows_shortcuts(&root, 0, &mut seen, &mut apps);
    }
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}

#[cfg(target_os = "windows")]
fn collect_windows_shortcuts(
    dir: &Path,
    depth: usize,
    seen: &mut HashSet<String>,
    out: &mut Vec<DiscoveredLocalApp>,
) {
    if depth > 3 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_windows_shortcuts(&path, depth + 1, seen, out);
            continue;
        }
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
        {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = stem.to_ascii_lowercase();
        if lower.contains("uninstall") || lower.contains("卸载") || !seen.insert(lower.clone()) {
            continue;
        }
        out.push(DiscoveredLocalApp {
            id: lower,
            name: stem.to_owned(),
            subtitle: path.display().to_string(),
            target: path.display().to_string(),
            category: "Windows 应用".to_owned(),
            icon_data_url: String::new(),
            os: "windows".to_owned(),
        });
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn discover_local_apps() -> Vec<DiscoveredLocalApp> {
    Vec::new()
}

pub fn launch_local_target(raw_target: &str) -> Result<String, String> {
    let target = raw_target.trim();
    if target.is_empty() || target.len() > 1024 || target.contains('\0') {
        return Err("应用启动目标无效".to_owned());
    }

    if is_allowed_uri_target(target) {
        #[cfg(target_os = "linux")]
        {
            spawn_detached("xdg-open", &[target.to_owned()])?;
            return Ok(target.to_owned());
        }
        #[cfg(target_os = "macos")]
        {
            spawn_detached("open", &[target.to_owned()])?;
            return Ok(target.to_owned());
        }
        #[cfg(target_os = "windows")]
        {
            windows_shell_open(target)?;
            return Ok(target.to_owned());
        }
    }

    #[cfg(target_os = "linux")]
    {
        if target.starts_with("desktop:") {
            let entry = find_desktop_entry_by_file_or_alias(target)
                .ok_or_else(|| format!("未找到本机桌面应用 `{target}`"))?;
            return launch_desktop_entry(&entry);
        }
        let tokens = split_exec_args(target);
        if tokens.len() == 1 {
            if let Some(entry) = find_desktop_entry_by_file_or_alias(&tokens[0]) {
                return launch_desktop_entry(&entry);
            }
        }
        if let Some((program, args)) = tokens.split_first() {
            spawn_detached(program, args)?;
            return Ok(program.clone());
        }
        Err("应用启动目标无效".to_owned())
    }

    #[cfg(target_os = "macos")]
    {
        if target.ends_with(".app") || Path::new(target).exists() {
            spawn_detached("open", &[target.to_owned()])?;
            return Ok(target.to_owned());
        }
        let mapped = match target.to_ascii_lowercase().as_str() {
            "wechat" | "weixin" => "WeChat",
            "feishu" | "lark" => "Lark",
            "dingtalk" => "DingTalk",
            _ => target,
        };
        spawn_detached("open", &["-a".into(), mapped.to_owned()])?;
        Ok(mapped.to_owned())
    }

    #[cfg(target_os = "windows")]
    {
        let target_path = Path::new(target);
        if target_path.exists() {
            spawn_detached(
                "cmd",
                &["/C".into(), "start".into(), String::new(), target.to_owned()],
            )?;
            return Ok(target.to_owned());
        }
        let discovered = discover_local_apps();
        let lower = target.to_ascii_lowercase();
        if let Some(found) = discovered.iter().find(|app| {
            let n = app.name.to_ascii_lowercase();
            n == lower
                || n.contains(&lower)
                || (lower == "wechat" && (n.contains("wechat") || app.name.contains("微信")))
        }) {
            spawn_detached(
                "cmd",
                &[
                    "/C".into(),
                    "start".into(),
                    String::new(),
                    found.target.clone(),
                ],
            )?;
            return Ok(found.name.clone());
        }
        let tokens = split_exec_args(target);
        if let Some((program, args)) = tokens.split_first() {
            spawn_detached(program, args)?;
            return Ok(program.clone());
        }
        Err(format!("未找到本机应用 `{target}`"))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Err("当前系统暂不支持本机应用拉起".to_owned())
    }
}
