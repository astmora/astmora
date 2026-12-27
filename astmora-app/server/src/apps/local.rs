use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use base64::Engine;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiscoveredLocalApp {
    pub id: String,
    pub name: String,
    pub comment: String,
    /// Stable launch target: e.g. "desktop:wechat.desktop", executable path, or .lnk path.
    pub target: String,
    pub exec_preview: String,
    pub category: String,
    /// Optional inline data URL (PNG/SVG) for crisp rendering in UI.
    pub icon_data_url: String,
    pub os: String,
}

const MAX_ICON_BYTES: usize = 256 * 1024;

fn read_icon_as_data_url(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() as usize > MAX_ICON_BYTES {
        return None;
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        _ => return None,
    };
    let bytes = std::fs::read(path).ok()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!("data:{mime};base64,{b64}"))
}

#[cfg(target_os = "linux")]
fn resolve_linux_icon(icon_name: &str) -> String {
    let icon = icon_name.trim();
    if icon.is_empty() {
        return String::new();
    }
    let direct = Path::new(icon);
    if direct.is_absolute() {
        return read_icon_as_data_url(direct).unwrap_or_default();
    }

    let home = std::env::var("HOME").unwrap_or_default();
    let mut bases = vec![
        PathBuf::from("/usr/share/icons"),
        PathBuf::from("/usr/local/share/icons"),
        PathBuf::from("/usr/share/pixmaps"),
        PathBuf::from("/var/lib/flatpak/exports/share/icons"),
    ];
    if !home.is_empty() {
        bases.insert(0, PathBuf::from(&home).join(".local/share/icons"));
        bases.push(PathBuf::from(&home).join(".local/share/flatpak/exports/share/icons"));
    }

    let themes = ["hicolor", "Papirus", "Papirus-Dark", "breeze", "Adwaita"];
    let sizes = [
        "128x128", "64x64", "48x48", "256x256", "512x512", "scalable", "32x32",
    ];
    let exts = ["png", "svg"];

    for base in &bases {
        if base.ends_with("pixmaps") {
            for ext in exts {
                let candidate = base.join(format!("{icon}.{ext}"));
                if let Some(url) = read_icon_as_data_url(&candidate) {
                    return url;
                }
            }
            let exact = base.join(icon);
            if let Some(url) = read_icon_as_data_url(&exact) {
                return url;
            }
            continue;
        }
        for theme in themes {
            for size in sizes {
                for ext in exts {
                    let candidate = base
                        .join(theme)
                        .join(size)
                        .join("apps")
                        .join(format!("{icon}.{ext}"));
                    if let Some(url) = read_icon_as_data_url(&candidate) {
                        return url;
                    }
                }
            }
        }
    }
    String::new()
}

#[cfg(target_os = "linux")]
fn parse_desktop_file(path: &Path) -> Option<DiscoveredLocalApp> {
    let raw = std::fs::read_to_string(path).ok()?;
    let mut in_main_section = false;
    let mut entry_type = String::new();
    let mut name = String::new();
    let mut name_zh_cn = String::new();
    let mut name_zh = String::new();
    let mut comment = String::new();
    let mut comment_zh_cn = String::new();
    let mut comment_zh = String::new();
    let mut exec_raw = String::new();
    let mut icon_raw = String::new();
    let mut categories = String::new();
    let mut no_display = false;
    let mut hidden = false;
    let mut terminal = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_main_section = trimmed == "[Desktop Entry]";
            continue;
        }
        if !in_main_section {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        match key {
            "Type" => entry_type = val.to_owned(),
            "Name" => name = val.to_owned(),
            "Name[zh_CN]" => name_zh_cn = val.to_owned(),
            "Name[zh]" => name_zh = val.to_owned(),
            "Comment" => comment = val.to_owned(),
            "Comment[zh_CN]" => comment_zh_cn = val.to_owned(),
            "Comment[zh]" => comment_zh = val.to_owned(),
            "Exec" => exec_raw = val.to_owned(),
            "Icon" => icon_raw = val.to_owned(),
            "Categories" => categories = val.to_owned(),
            "NoDisplay" => no_display = val.eq_ignore_ascii_case("true"),
            "Hidden" => hidden = val.eq_ignore_ascii_case("true"),
            "Terminal" => terminal = val.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }

    if entry_type != "Application" || no_display || hidden || terminal || exec_raw.is_empty() {
        return None;
    }

    let display_name = if !name_zh_cn.is_empty() {
        name_zh_cn
    } else if !name_zh.is_empty() {
        name_zh
    } else {
        name
    };
    if display_name.is_empty() {
        return None;
    }

    let display_comment = if !comment_zh_cn.is_empty() {
        comment_zh_cn
    } else if !comment_zh.is_empty() {
        comment_zh
    } else {
        comment
    };

    let file_name = path.file_name()?.to_str()?.to_owned();
    let stem = path.file_stem()?.to_str()?.to_owned();
    let category = primary_desktop_category(&categories);
    let icon_data_url = resolve_linux_icon(&icon_raw);
    let clean_exec = clean_exec_tokens(&exec_raw).join(" ");

    Some(DiscoveredLocalApp {
        id: stem,
        name: display_name,
        comment: display_comment,
        target: format!("desktop:{file_name}"),
        exec_preview: clean_exec,
        category,
        icon_data_url,
        os: "linux".to_owned(),
    })
}

#[cfg(target_os = "linux")]
fn primary_desktop_category(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("instantmessaging") || lower.contains("chat") {
        "通讯社交".to_owned()
    } else if lower.contains("webbrowser") || lower.contains("network") {
        "网络与浏览".to_owned()
    } else if lower.contains("development") || lower.contains("ide") {
        "开发工具".to_owned()
    } else if lower.contains("office") {
        "办公文档".to_owned()
    } else if lower.contains("audiovideo") || lower.contains("graphics") {
        "影音图像".to_owned()
    } else if lower.contains("terminal") || lower.contains("system") {
        "系统终端".to_owned()
    } else {
        "常用工具".to_owned()
    }
}

#[cfg(target_os = "linux")]
fn linux_desktop_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            dirs.push(PathBuf::from(&home).join(".local/share/applications"));
            dirs.push(PathBuf::from(&home).join(".local/share/flatpak/exports/share/applications"));
        }
    }
    dirs.push(PathBuf::from("/usr/local/share/applications"));
    dirs.push(PathBuf::from("/usr/share/applications"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));
    dirs
}

fn clean_exec_tokens(exec_line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escape = false;

    for ch in exec_line.chars() {
        if escape {
            cur.push(ch);
            escape = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escape = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            continue;
        }
        if ch.is_whitespace() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }

    // Strip XDG field codes like %u, %U, %f, %F, %i, %c, %k, @@u, @@
    tokens
        .into_iter()
        .filter(|tok| {
            let t = tok.trim();
            !t.is_empty()
                && !matches!(
                    t,
                    "%u" | "%U"
                        | "%f"
                        | "%F"
                        | "%d"
                        | "%D"
                        | "%n"
                        | "%N"
                        | "%i"
                        | "%c"
                        | "%k"
                        | "%v"
                        | "%m"
                        | "@@"
                        | "@@u"
                )
        })
        .collect()
}

/// Returns `true` when a matching `.desktop` launcher exists on this machine for `name`
/// (same matching semantics as `launch_local_target`'s smart-alias fallback). Non-Linux
/// platforms conservatively return `true` (never web-fallback, avoid false regressions).
pub fn has_local_desktop_client(name: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        let needle = name.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return false;
        }
        // Single discovery pass: reuse launch_local_target's matching semantics.
        discover_local_apps().iter().any(|app| {
            let exec_base = app
                .exec_preview
                .split_whitespace()
                .next()
                .and_then(|p| Path::new(p).file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            app.id.to_ascii_lowercase() == needle
                || app.name.to_ascii_lowercase() == needle
                || exec_base == needle
                || app.id.to_ascii_lowercase().contains(&needle)
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = name;
        true
    }
}

pub fn discover_local_apps() -> Vec<DiscoveredLocalApp> {
    #[cfg(target_os = "linux")]
    {
        let mut by_file: HashMap<String, DiscoveredLocalApp> = HashMap::new();
        let mut seen_names: HashSet<String> = HashSet::new();
        for dir in linux_desktop_dirs() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                    continue;
                }
                let Some(fname) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned)
                else {
                    continue;
                };
                if by_file.contains_key(&fname) {
                    continue;
                }
                if let Some(app) = parse_desktop_file(&path) {
                    let norm_name = app.name.to_ascii_lowercase();
                    if seen_names.insert(norm_name) {
                        by_file.insert(fname, app);
                    }
                }
            }
        }
        let mut apps: Vec<DiscoveredLocalApp> = by_file.into_values().collect();
        apps.sort_by(|a, b| {
            priority_rank(&a.id, &a.name)
                .cmp(&priority_rank(&b.id, &b.name))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        apps
    }

    #[cfg(target_os = "windows")]
    {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut roots = Vec::new();
        if let Ok(appdata) = std::env::var("APPDATA") {
            roots.push(PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs"));
        }
        if let Ok(progdata) = std::env::var("PROGRAMDATA") {
            roots.push(PathBuf::from(progdata).join(r"Microsoft\Windows\Start Menu\Programs"));
        }
        for root in roots {
            walk_windows_shortcuts(&root, 0, &mut seen, &mut out);
        }
        out.sort_by(|a, b| {
            priority_rank(&a.id, &a.name)
                .cmp(&priority_rank(&b.id, &b.name))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        out
    }

    #[cfg(target_os = "macos")]
    {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut roots = vec![
            PathBuf::from("/Applications"),
            PathBuf::from("/System/Applications"),
        ];
        if let Ok(home) = std::env::var("HOME") {
            roots.push(PathBuf::from(home).join("Applications"));
        }
        for root in roots {
            if let Ok(entries) = std::fs::read_dir(root) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("app") {
                        continue;
                    }
                    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    if !seen.insert(stem.to_ascii_lowercase()) {
                        continue;
                    }
                    let icon_data_url = resolve_macos_icon(&path);
                    out.push(DiscoveredLocalApp {
                        id: stem.to_ascii_lowercase().replace(' ', "-"),
                        name: stem.to_owned(),
                        comment: "macOS 应用程序".to_owned(),
                        target: path.to_string_lossy().into_owned(),
                        exec_preview: path.to_string_lossy().into_owned(),
                        category: "常用工具".to_owned(),
                        icon_data_url,
                        os: "macos".to_owned(),
                    });
                }
            }
        }
        out.sort_by(|a, b| {
            priority_rank(&a.id, &a.name)
                .cmp(&priority_rank(&b.id, &b.name))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        out
    }
}

#[cfg(target_os = "macos")]
fn resolve_macos_icon(app_path: &Path) -> String {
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

    read_icon_as_data_url(&cache_png).unwrap_or_default()
}

#[cfg(target_os = "windows")]
fn walk_windows_shortcuts(
    dir: &Path,
    depth: usize,
    seen: &mut HashSet<String>,
    out: &mut Vec<DiscoveredLocalApp>,
) {
    if depth > 3 || out.len() >= 200 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_windows_shortcuts(&path, depth + 1, seen, out);
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        if ext.as_deref() != Some("lnk") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = stem.to_ascii_lowercase();
        if lower.contains("uninstall") || lower.contains("卸载") || !seen.insert(lower.clone()) {
            continue;
        }
        let target = path.to_string_lossy().into_owned();
        out.push(DiscoveredLocalApp {
            id: lower.replace(' ', "-"),
            name: stem.to_owned(),
            comment: "Windows 应用快捷方式".to_owned(),
            target: target.clone(),
            exec_preview: target,
            category: "常用工具".to_owned(),
            icon_data_url: String::new(),
            os: "windows".to_owned(),
        });
    }
}

fn priority_rank(id: &str, name: &str) -> u8 {
    let hay = format!("{} {}", id.to_ascii_lowercase(), name.to_ascii_lowercase());
    if hay.contains("wechat") || hay.contains("微信") || hay.contains("weixin") {
        0
    } else if hay.contains("feishu")
        || hay.contains("飞书")
        || hay.contains("dingtalk")
        || hay.contains("钉钉")
        || hay.contains("qq")
    {
        1
    } else if hay.contains("code")
        || hay.contains("cursor")
        || hay.contains("zed")
        || hay.contains("idea")
    {
        2
    } else if hay.contains("chrome")
        || hay.contains("chromium")
        || hay.contains("firefox")
        || hay.contains("edge")
    {
        3
    } else if hay.contains("terminal")
        || hay.contains("ghostty")
        || hay.contains("alacritty")
        || hay.contains("kitty")
    {
        4
    } else {
        10
    }
}

fn is_uri_scheme(target: &str) -> bool {
    let Some((scheme, rest)) = target.split_once("://") else {
        return false;
    };
    !scheme.is_empty()
        && !rest.is_empty()
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn spawn_detached(cmd: &mut Command) -> Result<(), String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("启动失败：{e}"))
}

pub fn launch_local_target(raw_target: &str) -> Result<String, String> {
    let target = raw_target.trim();
    if target.is_empty() || target.len() > 1024 || target.contains('\0') || target.contains('\n') {
        return Err("无效的启动目标".to_owned());
    }

    // 1. URLs & custom URI schemes (https://, weixin://, wechat://, feishu://, vscode://, ...)
    if is_uri_scheme(target) {
        return open_via_os_handler(target);
    }

    #[cfg(target_os = "linux")]
    {
        // 2. Explicit desktop entry (`desktop:wechat.desktop` or `wechat.desktop`)
        if let Some(desktop_name) = target
            .strip_prefix("desktop:")
            .or_else(|| target.ends_with(".desktop").then_some(target))
        {
            return launch_linux_desktop_entry(desktop_name);
        }

        // 3. Direct executable / command tokens
        let tokens = clean_exec_tokens(target);
        if let Some((program, args)) = tokens.split_first() {
            let mut cmd = Command::new(program);
            cmd.args(args);
            if spawn_detached(&mut cmd).is_ok() {
                return Ok(format!("已启动 {program}"));
            }
        }

        // 4. Smart alias fallback: match installed .desktop entry (e.g. "wechat" -> wechat.desktop)
        let needle = target.to_ascii_lowercase();
        for app in discover_local_apps() {
            let exec_base = app
                .exec_preview
                .split_whitespace()
                .next()
                .and_then(|p| Path::new(p).file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if app.id.to_ascii_lowercase() == needle
                || app.name.to_ascii_lowercase() == needle
                || exec_base == needle
                || app.id.to_ascii_lowercase().contains(&needle)
            {
                if let Some(desktop_name) = app.target.strip_prefix("desktop:") {
                    return launch_linux_desktop_entry(desktop_name);
                }
            }
        }

        Err(format!(
            "未在本机找到可启动的程序「{target}」，可点击「扫描本机」重新绑定或检查命令路径"
        ))
    }

    #[cfg(target_os = "windows")]
    {
        if Path::new(target).exists() {
            let mut cmd = Command::new("cmd");
            cmd.args(["/C", "start", "", target]);
            spawn_detached(&mut cmd)?;
            return Ok(format!("已启动 {target}"));
        }
        // Try matching a Start Menu shortcut by alias (e.g. "wechat" -> 微信.lnk / WeChat.lnk)
        let needle = target.to_ascii_lowercase();
        for app in discover_local_apps() {
            if app.id == needle
                || app.name.to_ascii_lowercase() == needle
                || app.name.to_ascii_lowercase().contains(&needle)
                || (needle == "wechat" && app.name.contains("微信"))
            {
                let mut cmd = Command::new("cmd");
                cmd.args(["/C", "start", "", &app.target]);
                spawn_detached(&mut cmd)?;
                return Ok(format!("已启动 {}", app.name));
            }
        }
        // Fallback: direct program spawn
        let tokens = clean_exec_tokens(target);
        if let Some((program, args)) = tokens.split_first() {
            let mut cmd = Command::new(program);
            cmd.args(args);
            if spawn_detached(&mut cmd).is_ok() {
                return Ok(format!("已启动 {program}"));
            }
        }
        Err(format!(
            "未在本机找到程序「{target}」，请点击「扫描本机」选择快捷方式"
        ))
    }

    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        if target.ends_with(".app") || Path::new(target).exists() {
            cmd.arg(target);
        } else {
            cmd.args(["-a", target]);
        }
        spawn_detached(&mut cmd)?;
        Ok(format!("已启动 {target}"))
    }
}

fn open_via_os_handler(uri: &str) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(uri);
        spawn_detached(&mut cmd)?;
        Ok(format!("已打开 {uri}"))
    }
    #[cfg(target_os = "windows")]
    {
        if uri.contains('&') || uri.contains('|') || uri.contains('>') || uri.contains('<') {
            return Err("链接包含非法字符".to_owned());
        }
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", "", uri]);
        spawn_detached(&mut cmd)?;
        Ok(format!("已打开 {uri}"))
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        cmd.arg(uri);
        spawn_detached(&mut cmd)?;
        Ok(format!("已打开 {uri}"))
    }
}

#[cfg(target_os = "linux")]
fn launch_linux_desktop_entry(desktop_file_name: &str) -> Result<String, String> {
    let clean = desktop_file_name.trim();
    if clean.is_empty() || clean.contains('/') || clean.contains("..") {
        return Err("无效的桌面应用标识".to_owned());
    }
    let stem = clean.strip_suffix(".desktop").unwrap_or(clean);
    let full_name = if clean.ends_with(".desktop") {
        clean.to_owned()
    } else {
        format!("{clean}.desktop")
    };

    // Locate the .desktop file and launch its Exec directly (reliable across niri/wayland/minimal WMs)
    for dir in linux_desktop_dirs() {
        let candidate = dir.join(&full_name);
        if let Some(app) = parse_desktop_file(&candidate) {
            let tokens = clean_exec_tokens(&app.exec_preview);
            if let Some((program, args)) = tokens.split_first() {
                let mut cmd = Command::new(program);
                cmd.args(args);
                if spawn_detached(&mut cmd).is_ok() {
                    return Ok(format!("已启动 {}", app.name));
                }
            }
        }
    }

    // Fallback to gtk-launch
    let mut cmd = Command::new("gtk-launch");
    cmd.arg(stem);
    spawn_detached(&mut cmd)?;
    Ok(format!("已启动 {stem}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_local_desktop_client_probe() {
        let installed = discover_local_apps();
        println!("[probe] installed desktop entries: {}", installed.len());
        for app in installed.iter().take(5) {
            println!("[probe] id={} name={}", app.id, app.name);
        }
        // Negative control always holds.
        assert!(!has_local_desktop_client("nonexistent-app-xyz"));
        // Positive control: only assert when the host actually has desktop entries
        // (headless CI prints the probe list instead of failing).
        if let Some(first) = installed.first() {
            assert!(
                has_local_desktop_client(&first.name) || has_local_desktop_client(&first.id),
                "expected installed app {} ({}) to match",
                first.name,
                first.id
            );
        }
    }
}
