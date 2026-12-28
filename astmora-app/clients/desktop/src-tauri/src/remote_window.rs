use serde_json::json;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::percent_encode_query;

const REMOTE_WINDOW_PREFIX: &str = "remote-";

fn fnv1a_32(input: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in input.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn remote_window_label(asset_id: &str, display: Option<&str>, display_id: Option<i32>) -> String {
    let did = display_id.unwrap_or(0).max(0);
    let clean_display = display
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));
    let slug: String = asset_id
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        .take(20)
        .collect();
    let (hash_input, suffix_tag) = if did > 0 {
        (format!("{asset_id}#d{did}"), format!("d{did}"))
    } else if let Some(disp) = clean_display {
        let short: String = disp
            .trim_start_matches(r"\\.\")
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
            .take(10)
            .collect::<String>()
            .to_ascii_lowercase();
        let tag = if short.is_empty() {
            "disp".to_string()
        } else {
            short
        };
        (format!("{asset_id}#disp:{}", disp.to_ascii_lowercase()), tag)
    } else {
        (asset_id.to_string(), String::new())
    };
    let hash = fnv1a_32(&hash_input);
    let suffix = if suffix_tag.is_empty() {
        format!("-{hash:08x}")
    } else {
        format!("-{suffix_tag}-{hash:08x}")
    };
    if slug.is_empty() {
        format!("{REMOTE_WINDOW_PREFIX}{}", suffix.trim_start_matches('-'))
    } else {
        format!("{REMOTE_WINDOW_PREFIX}{slug}{suffix}")
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn open_remote_control_window(
    app: AppHandle,
    asset_id: String,
    title: Option<String>,
    is_phone: Option<bool>,
    platform: Option<String>,
    source: Option<String>,
    display: Option<String>,
    display_id: Option<i32>,
    always_on_top: Option<bool>,
    focus: Option<bool>,
    compact_pip: Option<bool>,
    prefer_chromium: Option<bool>,
) -> Result<String, String> {
    let trimmed_id = asset_id.trim();
    if trimmed_id.is_empty() {
        return Err("缺少目标设备 ID".to_string());
    }

    let phone = is_phone.unwrap_or(false);
    let clean_name = title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed_id);
    let clean_display = display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));
    let did = display_id.unwrap_or(0).max(0);
    let window_title = if phone && did > 0 {
        format!("{clean_name} · 虚拟屏 #{did} · Astmora 远控")
    } else if !phone {
        if let Some(disp) = clean_display {
            let short_disp = disp.trim_start_matches(r"\\.\");
            format!("{clean_name} · {short_disp} · Astmora 远控")
        } else {
            format!("{clean_name} · Astmora 远控")
        }
    } else {
        format!("{clean_name} · Astmora 远控")
    };
    let want_on_top = always_on_top.unwrap_or(false);
    let want_focus = focus.unwrap_or(true);
    let is_compact_pip = compact_pip.unwrap_or(!phone && want_on_top && !want_focus);

    // For auto-popped compact PiP windows, share a single per-device label regardless of display
    // alias (`auto` vs `@virtual` vs `ISO-X11`) so a single AI action never spawns two PiP windows.
    let label = if is_compact_pip {
        let slug: String = trimmed_id
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
            .take(20)
            .collect();
        let hash = fnv1a_32(&format!("pip:{trimmed_id}"));
        if slug.is_empty() {
            format!("{REMOTE_WINDOW_PREFIX}pip-{hash:08x}")
        } else {
            format!("{REMOTE_WINDOW_PREFIX}pip-{slug}-{hash:08x}")
        }
    } else {
        remote_window_label(trimmed_id, if phone { None } else { clean_display }, display_id)
    };

    #[cfg(target_os = "linux")]
    let prev_focused_win_id: Option<u64> = if !want_focus {
        niri_ipc_request(json!("FocusedWindow"))
            .and_then(|r| r.get("FocusedWindow").cloned())
            .and_then(|w| w.get("id").and_then(|v| v.as_u64()))
    } else {
        None
    };

    let (width, height, min_w, min_h) = if phone {
        (448.0, 860.0, 280.0, 500.0)
    } else if is_compact_pip {
        // True corner PiP small window: 520×292 (16:9) stage + 32px ultra-compact header.
        (520.0, 324.0, 360.0, 224.0)
    } else {
        // 850px height minus 40px top bar = exact 1440×810 (16:9.000) stage with zero black bars.
        (1440.0, 850.0, 360.0, 224.0)
    };

    if let Some(existing) = app.get_webview_window(&label) {
        let _ = existing.set_title(&window_title);
        if want_on_top {
            let _ = existing.set_always_on_top(true);
        }
        let _ = existing.show();
        let _ = existing.unminimize();
        if want_focus {
            let _ = existing.set_focus();
        }
        let switch_payload = json!({
            "assetId": trimmed_id,
            "name": clean_name,
            "isPhone": phone,
            "platform": platform.as_deref().unwrap_or(""),
            "source": source.as_deref().unwrap_or("control"),
            "display": display.as_deref().unwrap_or("auto"),
            "displayId": display_id.unwrap_or(0).max(0),
            "compact": is_compact_pip,
        });
        let _ = existing.emit("remote://switch-target", switch_payload.clone());
        // Re-emit shortly after in case the existing WebView was still mid-cold-boot when reused.
        let win_clone = existing.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            let _ = win_clone.emit("remote://switch-target", switch_payload.clone());
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            let _ = win_clone.emit("remote://switch-target", switch_payload);
        });
        #[cfg(target_os = "linux")]
        if want_on_top || phone || is_compact_pip {
            float_window_in_niri(
                window_title.clone(),
                width as i32,
                height as i32,
                want_focus,
                is_compact_pip,
                prev_focused_win_id,
            );
        }
        return Ok(label);
    }

    let mut query_params = format!(
        "remote_window=1&assetId={}&name={}&isPhone={}",
        percent_encode_query(trimmed_id),
        percent_encode_query(clean_name),
        if phone { "1" } else { "0" },
    );
    if is_compact_pip {
        query_params.push_str("&compact=1");
    }
    if want_on_top {
        query_params.push_str("&alwaysOnTop=1");
    }
    if let Some(plat) = platform.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        query_params.push_str("&platform=");
        query_params.push_str(&percent_encode_query(plat));
    }
    if let Some(src) = source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        query_params.push_str("&source=");
        query_params.push_str(&percent_encode_query(src));
    }
    if let Some(disp) = display.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        query_params.push_str("&display=");
        query_params.push_str(&percent_encode_query(disp));
    }
    if let Some(did) = display_id {
        query_params.push_str(&format!("&displayId={}", did.max(0)));
    }

    #[cfg(not(target_os = "linux"))]
    let _ = prefer_chromium;

    // On Linux desktops (especially Wayland fractional-scale outputs like 4K @ 1.5x / 144Hz),
    // GTK3/WebKitGTK falls back to MSE (<video> ~50-70ms buffer, no WebGL2 CAS) and XWayland.
    // Launching a dedicated Chromium/Chrome `--app=` window gives native `wp_fractional_scale_v1`
    // 1:1 physical pixels, native monitor refresh rate, VA-API WebCodecs hardware decode (~8-15ms),
    // WebGL2 CAS sharpening, and exact 1:1 lossless RGB 4:4:4 refinement.
    #[cfg(target_os = "linux")]
    {
        let should_try_chromium = !phone
            && !is_compact_pip
            && !want_on_top
            && match prefer_chromium {
                Some(explicit) => explicit,
                None => !linux_remote_viewer_forced_webkit(),
            };
        if should_try_chromium {
            if let Some(launched) = try_open_linux_chromium_remote_window(
                &app,
                &label,
                &window_title,
                &query_params,
                want_focus,
            )
            .await
            {
                return Ok(launched);
            }
        }
    }

    let query = format!("index.html?{query_params}");

    let existing_remote_count = app
        .webview_windows()
        .keys()
        .filter(|k| k.starts_with(REMOTE_WINDOW_PREFIX))
        .count();

    let remote_url = app
        .get_webview_window("main")
        .and_then(|main_win| main_win.url().ok())
        .filter(|u| {
            u.scheme() == "http"
                && matches!(u.host_str(), Some("127.0.0.1" | "localhost"))
                && u.port().is_some()
        })
        .and_then(|u| {
            let port = u.port()?;
            let host = u.host_str()?;
            tauri::Url::parse(&format!("http://{host}:{port}/{query}")).ok()
        })
        .map(WebviewUrl::External)
        .unwrap_or_else(|| WebviewUrl::App(query.into()));

    let xw_scale = crate::linux_xwayland_ui_scale();
    let use_macos_overlay_chrome = cfg!(target_os = "macos") && !phone && !is_compact_pip;
    let mut builder = WebviewWindowBuilder::new(&app, &label, remote_url)
        .title(&window_title)
        .decorations(use_macos_overlay_chrome)
        .transparent(phone)
        .shadow(!phone)
        .always_on_top(want_on_top)
        .resizable(true)
        .minimizable(true)
        .maximizable(!phone)
        .closable(true)
        .skip_taskbar(false)
        .inner_size((width * xw_scale).round(), (height * xw_scale).round())
        .min_inner_size((min_w * xw_scale).round(), (min_h * xw_scale).round())
        .focused(want_focus);

    #[cfg(target_os = "macos")]
    if use_macos_overlay_chrome {
        builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true)
            .traffic_light_position(tauri::LogicalPosition::new(14.0, 24.0));
    }

    if is_compact_pip {
        // Dock compact PiP to bottom-right corner on non-Wayland platforms; Niri handles docking via IPC below.
        if let Some(mon) = app.primary_monitor().ok().flatten() {
            let scale = mon.scale_factor().max(0.5);
            let wa = mon.work_area();
            let mon_w = f64::from(wa.size.width) / scale;
            let mon_h = f64::from(wa.size.height) / scale;
            let px = (f64::from(wa.position.x) / scale + mon_w - width * xw_scale - 24.0 * xw_scale)
                .max(16.0);
            let py = (f64::from(wa.position.y) / scale + mon_h - height * xw_scale - 148.0 * xw_scale)
                .max(16.0);
            builder = builder.position(px, py);
        }
    } else if existing_remote_count == 0 {
        builder = builder.center();
    } else {
        let step = ((existing_remote_count % 5) as f64) * 42.0;
        builder = builder.position(110.0 + step, 72.0 + step);
    }

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder
            .icon(icon)
            .map_err(|error| format!("设置远程窗口图标失败：{error}"))?;
    }

    let win = builder
        .build()
        .map_err(|error| format!("打开原生远程控制窗口失败：{error}"))?;

    #[cfg(target_os = "linux")]
    configure_remote_webview_media(&win);

    #[cfg(target_os = "linux")]
    if want_on_top || phone || is_compact_pip {
        float_window_in_niri(
            window_title,
            width as i32,
            height as i32,
            want_focus,
            is_compact_pip,
            prev_focused_win_id,
        );
    }

    Ok(label)
}

/// Launches the OS native high-performance RDP client (`sdl-freerdp3` / `xfreerdp3` / `remmina` on
/// Linux, `mstsc.exe` on Windows, Windows App `rdp://` on macOS) pointed at an Astmora Mesh
/// encrypted P2P RDP tunnel (`host:port`).
#[tauri::command]
pub fn launch_native_rdp(
    host: String,
    port: u16,
    title: Option<String>,
    username: Option<String>,
) -> Result<String, String> {
    let clean_host = host.trim();
    if clean_host.is_empty() || port == 0 {
        return Err("无效的 RDP 目标地址".to_owned());
    }
    let addr = format!("{clean_host}:{port}");
    let win_title = title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("{s} · Astmora RDP"))
        .unwrap_or_else(|| format!("{addr} · Astmora RDP"));

    #[cfg(target_os = "linux")]
    {
        use std::process::{Command, Stdio};
        let candidates = ["sdl-freerdp3", "xfreerdp3", "xfreerdp"];
        for bin in candidates {
            let mut cmd = Command::new(bin);
            cmd.arg(format!("/v:{addr}"))
                .arg("/dynamic-resolution")
                .arg("+clipboard")
                .arg("/sound")
                .arg("/gfx:AVC444")
                .arg("+fonts")
                .arg("/cert:ignore")
                .arg(format!("/t:{win_title}"));
            if let Some(u) = username.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                cmd.arg(format!("/u:{u}"));
            }
            if cmd
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_ok()
            {
                return Ok(format!("已通过 {bin} 启动原生 RDP ({addr})"));
            }
        }
        if Command::new("remmina")
            .arg("-c")
            .arg(format!("rdp://{addr}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return Ok(format!("已通过 Remmina 启动原生 RDP ({addr})"));
        }
        return Err(format!(
            "未检测到 FreeRDP 或 Remmina，但隧道已就绪：{addr}（请安装 freerdp 或手动连接）"
        ));
    }

    #[cfg(target_os = "windows")]
    {
        use std::process::{Command, Stdio};
        Command::new("mstsc.exe")
            .arg(format!("/v:{addr}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("启动 mstsc.exe 失败：{e}"))?;
        return Ok(format!("已通过 Windows 远程桌面连接 ({addr})"));
    }

    #[cfg(target_os = "macos")]
    {
        use std::process::{Command, Stdio};
        let url = format!("rdp://full%20address=s:{addr}");
        Command::new("open")
            .arg(&url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("打开 macOS RDP 客户端失败：{e}"))?;
        return Ok(format!("已拉起 macOS RDP 客户端 ({addr})"));
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = (win_title, username);
        Err(format!("当前平台暂不支持自动拉起 RDP，请手动连接 {addr}"))
    }
}

#[cfg(target_os = "linux")]
fn linux_remote_viewer_forced_webkit() -> bool {
    std::env::var("ASTMORA_LINUX_REMOTE_VIEWER")
        .ok()
        .is_some_and(|raw| {
            matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "webkit" | "webkitgtk" | "tauri" | "0" | "false" | "no"
            )
        })
}

#[cfg(target_os = "linux")]
fn is_chromium_app_id(app_id: &str) -> bool {
    let lower = app_id.trim().to_ascii_lowercase();
    lower.contains("chrome")
        || lower.contains("chromium")
        || lower.contains("brave")
        || lower.contains("edge")
        || lower.contains("astmora-remote-viewer")
}

#[cfg(target_os = "linux")]
fn find_chromium_niri_window(expected_title: &str) -> Option<u64> {
    let wins_resp = niri_ipc_request(json!("Windows"))?;
    let windows = wins_resp.get("Windows")?.as_array()?;
    windows.iter().find_map(|w| {
        let title = w.get("title").and_then(|v| v.as_str())?;
        let app_id = w.get("app_id").and_then(|v| v.as_str()).unwrap_or("");
        if title == expected_title && is_chromium_app_id(app_id) {
            w.get("id").and_then(|v| v.as_u64())
        } else {
            None
        }
    })
}

#[cfg(target_os = "linux")]
fn is_executable_file(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn find_linux_chromium_binary() -> Option<std::path::PathBuf> {
    if let Ok(explicit) = std::env::var("ASTMORA_LINUX_CHROMIUM_BIN") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let p = std::path::PathBuf::from(trimmed);
            if is_executable_file(&p) {
                return Some(p);
            }
        }
    }
    const CANDIDATES: &[&str] = &[
        "chromium",
        "chromium-browser",
        "google-chrome-stable",
        "google-chrome",
        "brave-browser",
        "microsoft-edge-stable",
    ];
    let path_dirs: Vec<std::path::PathBuf> = std::env::var_os("PATH")
        .map(|v| std::env::split_paths(&v).collect())
        .unwrap_or_default();
    for name in CANDIDATES {
        for dir in &path_dirs {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
        for fixed in ["/usr/bin", "/usr/local/bin"] {
            let candidate = std::path::Path::new(fixed).join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    for extra in [
        "/opt/google/chrome/google-chrome",
        "/usr/lib/chromium/chromium",
    ] {
        let p = std::path::PathBuf::from(extra);
        if is_executable_file(&p) {
            return Some(p);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn extract_loopback_origin_and_token(url: &tauri::Url) -> Option<(String, Option<String>)> {
    if url.scheme() != "http" {
        return None;
    }
    let host = url.host_str()?;
    if !matches!(host, "127.0.0.1" | "localhost") {
        return None;
    }
    let port = url.port()?;
    let token = url
        .query_pairs()
        .find(|(k, _)| k == "token")
        .map(|(_, v)| v.into_owned())
        .filter(|v| !v.is_empty());
    Some((format!("http://{host}:{port}"), token))
}

#[cfg(target_os = "linux")]
fn build_chromium_remote_url(origin: &str, query_params: &str, token: Option<&str>) -> String {
    let base = origin.trim_end_matches('/');
    match token.map(str::trim).filter(|s| !s.is_empty()) {
        Some(tok) => format!(
            "{base}/?{query_params}&viewer=chromium&token={}",
            percent_encode_query(tok)
        ),
        None => format!("{base}/?{query_params}&viewer=chromium"),
    }
}

#[cfg(target_os = "linux")]
fn linux_chromium_remote_profile_dir() -> Option<std::path::PathBuf> {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| std::path::PathBuf::from(h).join(".local").join("share"))
        })?;
    let dir = data_home.join("astmora").join("remote-viewer-chromium");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

#[cfg(target_os = "linux")]
async fn resolve_linux_chromium_web_origin(app: &AppHandle) -> Option<(String, Option<String>)> {
    if let Some(main_url) = app
        .get_webview_window("main")
        .and_then(|win| win.url().ok())
    {
        if let Some(resolved) = extract_loopback_origin_and_token(&main_url) {
            return Some(resolved);
        }
    }
    let local_base = app
        .try_state::<crate::node_bridge::DesktopNodeBridge>()
        .map(|bridge| bridge.local_base_url())
        .unwrap_or_else(|| crate::DEFAULT_BACKEND_BASE_URL.to_owned());
    let live_url = crate::web_access::resolve_live_workbench_url(&local_base).await?;
    extract_loopback_origin_and_token(&live_url)
}

#[cfg(target_os = "linux")]
async fn try_open_linux_chromium_remote_window(
    app: &AppHandle,
    label: &str,
    window_title: &str,
    query_params: &str,
    want_focus: bool,
) -> Option<String> {
    if let Some(existing_win_id) = find_chromium_niri_window(window_title) {
        if want_focus {
            let _ = niri_ipc_request(json!({
                "Action": {
                    "FocusWindow": {
                        "id": existing_win_id,
                    }
                }
            }));
        }
        return Some(format!("chromium:{existing_win_id}"));
    }

    let browser_bin = find_linux_chromium_binary()?;
    let (origin, token) = resolve_linux_chromium_web_origin(app).await?;
    let profile_dir = linux_chromium_remote_profile_dir()?;
    let full_url = build_chromium_remote_url(&origin, query_params, token.as_deref());
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());

    let mut cmd = std::process::Command::new(&browser_bin);
    // Strip GTK3/XWayland & WebKitGTK workarounds inherited from the Tauri parent process so
    // Chromium runs natively on Wayland with full fractional-scale & VA-API hardware decode.
    cmd.env_remove("GDK_BACKEND")
        .env_remove("GDK_SCALE")
        .env_remove("GDK_DPI_SCALE")
        .env_remove("WEBKIT_GST_DMABUF_SINK_DISABLED")
        .env_remove("WEBKIT_WEB_RENDER_DEVICE_FILE")
        .env_remove("GST_PLUGIN_FEATURE_RANK")
        .arg(if has_wayland {
            "--ozone-platform=wayland"
        } else {
            "--ozone-platform=x11"
        })
        .arg("--enable-features=AcceleratedVideoDecodeLinuxGL,AcceleratedVideoDecodeLinuxZeroCopyGL,VaapiIgnoreDriverChecks")
        .arg("--ignore-gpu-blocklist")
        .arg("--password-store=basic")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-sync")
        .arg("--disable-features=Translate")
        .arg("--class=astmora-remote-viewer")
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg("--window-size=1440,850")
        .arg(format!("--app={full_url}"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    match cmd.spawn() {
        Ok(_) => {
            eprintln!(
                "astmora desktop: opened Linux native Chromium WebCodecs remote window ({}) for {}",
                browser_bin.display(),
                window_title
            );
            Some(format!("chromium:{label}"))
        }
        Err(err) => {
            eprintln!(
                "astmora desktop: failed to launch Chromium remote viewer ({}): {err}; falling back to WebKitGTK",
                browser_bin.display()
            );
            None
        }
    }
}

#[cfg(target_os = "linux")]
fn configure_remote_webview_media(win: &tauri::WebviewWindow) {
    use webkit2gtk::{SettingsExt, WebViewExt};
    let _ = win.with_webview(|wv| {
        if let Some(settings) = wv.inner().settings() {
            settings.set_enable_media(true);
            settings.set_enable_webaudio(true);
            settings.set_enable_mediasource(true);
            settings.set_media_playback_requires_user_gesture(false);
        }
    });
}

#[cfg(target_os = "linux")]
fn niri_ipc_request(value: serde_json::Value) -> Option<serde_json::Value> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    let mut socket = UnixStream::connect(std::env::var_os("NIRI_SOCKET")?).ok()?;
    let _ = socket.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = socket.set_write_timeout(Some(Duration::from_millis(250)));
    writeln!(socket, "{value}").ok()?;
    let mut line = String::new();
    BufReader::new(socket).read_line(&mut line).ok()?;
    serde_json::from_str::<serde_json::Value>(&line)
        .ok()?
        .get("Ok")
        .cloned()
}

#[cfg(target_os = "linux")]
fn find_our_niri_window(expected_title: &str) -> Option<(u64, bool, Option<u64>)> {
    let my_pid = u64::from(std::process::id());
    let is_x11 = std::env::var("GDK_BACKEND").is_ok_and(|v| v.eq_ignore_ascii_case("x11"));
    let wins_resp = niri_ipc_request(json!("Windows"))?;
    let windows = wins_resp.get("Windows")?.as_array()?;
    let win = windows
        .iter()
        .find(|w| {
            w.get("pid").and_then(|v| v.as_u64()) == Some(my_pid)
                && w.get("title").and_then(|v| v.as_str()) == Some(expected_title)
        })
        .or_else(|| {
            // Under XWayland (`xwayland-satellite`), niri reports the bridge PID instead of ours.
            if !is_x11 {
                return None;
            }
            windows.iter().find(|w| {
                w.get("title").and_then(|v| v.as_str()) == Some(expected_title)
                    && w.get("app_id")
                        .and_then(|v| v.as_str())
                        .is_some_and(|id| id.to_ascii_lowercase().contains("astmora"))
            })
        })?;
    let id = win.get("id")?.as_u64()?;
    let is_floating = win
        .get("is_floating")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let ws = win.get("workspace_id").and_then(|v| v.as_u64());
    Some((id, is_floating, ws))
}

/// On Wayland Niri compositors, new top-level windows open tiled on the parent window's workspace
/// and inherit the half-screen tiled dimensions when floated. Move our remote-control floating
/// window to the user's currently focused workspace, switch it to floating layout, and clamp its
/// exact logical width & height so there is zero leftover blank canvas.
#[cfg(target_os = "linux")]
fn float_window_in_niri(
    expected_title: String,
    target_w: i32,
    target_h: i32,
    focus: bool,
    dock_bottom_right: bool,
    restore_focus_id: Option<u64>,
) {
    if std::env::var_os("NIRI_SOCKET").is_none() {
        return;
    }
    tauri::async_runtime::spawn_blocking(move || {
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(45));
            let Some((win_id, is_floating, win_ws)) = find_our_niri_window(&expected_title) else {
                continue;
            };

            if let Some(ws_resp) = niri_ipc_request(json!("Workspaces")) {
                if let Some(ws_list) = ws_resp.get("Workspaces").and_then(|v| v.as_array()) {
                    if let Some(focused_ws) = ws_list
                        .iter()
                        .find(|w| w.get("is_focused").and_then(|v| v.as_bool()) == Some(true))
                    {
                        if let Some(focused_ws_id) = focused_ws.get("id").and_then(|v| v.as_u64()) {
                            if win_ws != Some(focused_ws_id) {
                                let _ = niri_ipc_request(json!({
                                    "Action": {
                                        "MoveWindowToWorkspace": {
                                            "window_id": win_id,
                                            "reference": { "Id": focused_ws_id },
                                            "focus": focus,
                                        }
                                    }
                                }));
                            }
                        }
                    }
                }
            }

            if !is_floating {
                let _ = niri_ipc_request(json!({
                    "Action": {
                        "MoveWindowToFloating": {
                            "id": win_id,
                        }
                    }
                }));
                std::thread::sleep(std::time::Duration::from_millis(35));
            }
            let eff_w = target_w.max(280);
            let eff_h = target_h.max(220);
            let _ = niri_ipc_request(json!({
                "Action": {
                    "SetWindowWidth": {
                        "id": win_id,
                        "change": { "SetFixed": eff_w },
                    }
                }
            }));
            std::thread::sleep(std::time::Duration::from_millis(25));
            let _ = niri_ipc_request(json!({
                "Action": {
                    "SetWindowHeight": {
                        "id": win_id,
                        "change": { "SetFixed": eff_h },
                    }
                }
            }));
            if dock_bottom_right {
                std::thread::sleep(std::time::Duration::from_millis(25));
                if let Some(out_resp) = niri_ipc_request(json!("FocusedOutput")) {
                    let logical = out_resp
                        .get("FocusedOutput")
                        .and_then(|o| o.get("logical"));
                    let out_w = logical
                        .and_then(|l| l.get("width"))
                        .and_then(|v| v.as_i64())
                        .unwrap_or(1920) as i32;
                    let out_h = logical
                        .and_then(|l| l.get("height"))
                        .and_then(|v| v.as_i64())
                        .unwrap_or(1080) as i32;
                    let pos_x = (out_w - eff_w - 24).max(16);
                    // Leave 148px clearance at bottom-right so it sits cleanly above the desktop pet.
                    let pos_y = (out_h - eff_h - 148).max(16);
                    let _ = niri_ipc_request(json!({
                        "Action": {
                            "MoveFloatingWindow": {
                                "id": win_id,
                                "x": { "SetFixed": pos_x as f64 },
                                "y": { "SetFixed": pos_y as f64 },
                            }
                        }
                    }));
                }
            }
            if !focus {
                if let Some(prev_id) = restore_focus_id.filter(|&id| id != win_id) {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    let _ = niri_ipc_request(json!({
                        "Action": {
                            "FocusWindow": {
                                "id": prev_id,
                            }
                        }
                    }));
                }
            }
            break;
        }
    });
}

/// Switches a native desktop remote-control window cleanly between compact corner PiP (`520×324`)
/// and expanded studio mode (`1280×760`).
#[tauri::command]
pub async fn set_remote_window_pip_mode(
    window: tauri::WebviewWindow,
    compact: bool,
) -> Result<(), String> {
    if !window.label().starts_with(REMOTE_WINDOW_PREFIX) {
        return Ok(());
    }
    let _ = window.unmaximize();
    let (target_w, target_h) = if compact {
        (520.0_f64, 324.0_f64)
    } else {
        (1280.0_f64, 760.0_f64)
    };
    let xw_scale = crate::linux_xwayland_ui_scale();
    let _ = window.set_always_on_top(compact);
    window
        .set_size(tauri::Size::Logical(tauri::LogicalSize::new(
            (target_w * xw_scale).round(),
            (target_h * xw_scale).round(),
        )))
        .map_err(|e| format!("切换小窗尺寸失败：{e}"))?;

    if !compact {
        let _ = window.center();
    } else if let Some(mon) = window.current_monitor().ok().flatten() {
        let scale = mon.scale_factor().max(0.5);
        let wa = mon.work_area();
        let mon_w = f64::from(wa.size.width) / scale;
        let mon_h = f64::from(wa.size.height) / scale;
        let px = (f64::from(wa.position.x) / scale + mon_w - target_w * xw_scale - 24.0 * xw_scale)
            .max(16.0);
        let py = (f64::from(wa.position.y) / scale + mon_h - target_h * xw_scale - 148.0 * xw_scale)
            .max(16.0);
        let _ = window.set_position(tauri::Position::Logical(tauri::LogicalPosition::new(px, py)));
    }

    #[cfg(target_os = "linux")]
    if std::env::var_os("NIRI_SOCKET").is_some() {
        if let Ok(title) = window.title() {
            float_window_in_niri(title, target_w as i32, target_h as i32, true, compact, None);
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn resize_remote_control_window(
    window: tauri::WebviewWindow,
    width: f64,
    anchor_right: Option<bool>,
) -> Result<(), String> {
    if !window.label().starts_with(REMOTE_WINDOW_PREFIX) {
        return Ok(());
    }
    if window.is_maximized().unwrap_or(false) || window.is_fullscreen().unwrap_or(false) {
        return Ok(());
    }
    let xw_scale = crate::linux_xwayland_ui_scale();
    let scale = window.scale_factor().unwrap_or(1.0).max(0.5);
    let current = window
        .inner_size()
        .map_err(|e| format!("读取窗口尺寸失败：{e}"))?;
    let cur_w = (f64::from(current.width) / scale).round().max(280.0);
    let cur_h = (f64::from(current.height) / scale).round().max(400.0);
    let monitor_bounds = window.current_monitor().ok().flatten().map(|m| {
        let area = m.work_area();
        let left = (f64::from(area.position.x) / scale).round();
        let work_w = (f64::from(area.size.width) / scale).round();
        (left, work_w)
    });
    let max_w = monitor_bounds
        .map(|(_, work_w)| (work_w - 24.0 * xw_scale).max(480.0 * xw_scale))
        .unwrap_or(1600.0 * xw_scale);
    let target_w = (width * xw_scale).clamp(280.0 * xw_scale, max_w).round();

    if anchor_right.unwrap_or(false) {
        if let Ok(pos) = window.outer_position() {
            let cur_x = (f64::from(pos.x) / scale).round();
            let cur_y = (f64::from(pos.y) / scale).round();
            let delta_w = target_w - cur_w;
            let mut next_x = cur_x - delta_w;
            if let Some((min_x, work_w)) = monitor_bounds {
                let max_x = (min_x + work_w - target_w).max(min_x);
                next_x = next_x.clamp(min_x, max_x);
            }
            if delta_w > 0.0 {
                // Growing leftward: shift position left first, then expand width.
                let _ = window.set_position(tauri::Position::Logical(
                    tauri::LogicalPosition::new(next_x, cur_y),
                ));
                window
                    .set_size(tauri::Size::Logical(tauri::LogicalSize::new(target_w, cur_h)))
                    .map_err(|e| format!("调整远程窗口宽度失败：{e}"))?;
            } else {
                // Shrinking from left: narrow width first, then shift right back to anchor.
                window
                    .set_size(tauri::Size::Logical(tauri::LogicalSize::new(target_w, cur_h)))
                    .map_err(|e| format!("调整远程窗口宽度失败：{e}"))?;
                let _ = window.set_position(tauri::Position::Logical(
                    tauri::LogicalPosition::new(next_x, cur_y),
                ));
            }
            return Ok(());
        }
    }

    window
        .set_size(tauri::Size::Logical(tauri::LogicalSize::new(target_w, cur_h)))
        .map_err(|e| format!("调整远程窗口宽度失败：{e}"))?;
    #[cfg(target_os = "linux")]
    if std::env::var_os("NIRI_SOCKET").is_some() {
        if let Ok(title) = window.title() {
            let w_px = (target_w / xw_scale).round() as i32;
            tauri::async_runtime::spawn_blocking(move || {
                if let Some((win_id, _, _)) = find_our_niri_window(&title) {
                    let _ = niri_ipc_request(json!({
                        "Action": {
                            "SetWindowWidth": {
                                "id": win_id,
                                "change": { "SetFixed": w_px.max(280) },
                            }
                        }
                    }));
                }
            });
        }
    }
    Ok(())
}

#[cfg(windows)]
mod win_kb_grab {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use serde_json::json;
    use tauri::{AppHandle, Emitter, Manager};

    const WH_KEYBOARD_LL: i32 = 13;
    const WM_KEYDOWN: usize = 0x0100;
    const WM_KEYUP: usize = 0x0101;
    const WM_SYSKEYDOWN: usize = 0x0104;
    const WM_SYSKEYUP: usize = 0x0105;
    const WM_QUIT: u32 = 0x0012;
    const LLKHF_INJECTED: u32 = 0x0000_0010;

    const VK_TAB: u32 = 0x09;
    const VK_RETURN: u32 = 0x0D;
    const VK_SHIFT: u32 = 0x10;
    const VK_CONTROL: u32 = 0x11;
    const VK_MENU: u32 = 0x12;
    const VK_ESCAPE: u32 = 0x1B;
    const VK_SPACE: u32 = 0x20;
    const VK_PRIOR: u32 = 0x21;
    const VK_NEXT: u32 = 0x22;
    const VK_END: u32 = 0x23;
    const VK_HOME: u32 = 0x24;
    const VK_LEFT: u32 = 0x25;
    const VK_UP: u32 = 0x26;
    const VK_RIGHT: u32 = 0x27;
    const VK_DOWN: u32 = 0x28;
    const VK_SNAPSHOT: u32 = 0x2C;
    const VK_INSERT: u32 = 0x2D;
    const VK_DELETE: u32 = 0x2E;
    const VK_BACK: u32 = 0x08;
    const VK_LWIN: u32 = 0x5B;
    const VK_RWIN: u32 = 0x5C;
    const VK_F1: u32 = 0x70;
    const VK_F12: u32 = 0x7B;
    const VK_LSHIFT: u32 = 0xA0;
    const VK_RSHIFT: u32 = 0xA1;
    const VK_LCONTROL: u32 = 0xA2;
    const VK_RCONTROL: u32 = 0xA3;
    const VK_LMENU: u32 = 0xA4;
    const VK_RMENU: u32 = 0xA5;

    #[repr(C)]
    struct KbdLlHookStruct {
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        time: u32,
        extra_info: usize,
    }

    #[repr(C)]
    struct Msg {
        hwnd: *mut c_void,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt_x: i32,
        pt_y: i32,
    }

    type HookProc = unsafe extern "system" fn(i32, usize, isize) -> isize;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowsHookExW(id_hook: i32, lpfn: HookProc, hmod: *mut c_void, thread_id: u32) -> *mut c_void;
        fn UnhookWindowsHookEx(hhk: *mut c_void) -> i32;
        fn CallNextHookEx(hhk: *mut c_void, n_code: i32, w_param: usize, l_param: isize) -> isize;
        fn GetForegroundWindow() -> *mut c_void;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, pid: *mut u32) -> u32;
        fn GetAsyncKeyState(vkey: i32) -> i16;
        fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
        fn PostThreadMessageW(thread_id: u32, msg: u32, w_param: usize, l_param: isize) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn GetCurrentThreadId() -> u32;
    }

    struct GrabTarget {
        app: AppHandle,
        label: String,
    }

    struct WinTapState {
        win_down: bool,
        win_combo_used: bool,
        last_win_tap_at: Option<Instant>,
        alt_down: bool,
        alt_combo_used: bool,
        last_alt_tap_at: Option<Instant>,
    }

    static GRAB_ACTIVE: AtomicBool = AtomicBool::new(false);
    static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
    static GRAB_TARGET: Mutex<Option<GrabTarget>> = Mutex::new(None);
    static WIN_STATE: Mutex<WinTapState> = Mutex::new(WinTapState {
        win_down: false,
        win_combo_used: false,
        last_win_tap_at: None,
        alt_down: false,
        alt_combo_used: false,
        last_alt_tap_at: None,
    });

    fn target_slot() -> &'static Mutex<Option<GrabTarget>> {
        &GRAB_TARGET
    }

    fn win_state_slot() -> &'static Mutex<WinTapState> {
        &WIN_STATE
    }

    fn key_down(vk: u32) -> bool {
        unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
    }

    fn is_modifier_vk(vk: u32) -> bool {
        matches!(
            vk,
            VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU | VK_LWIN | VK_RWIN
        )
    }

    fn vk_to_key_name(vk: u32) -> Option<String> {
        match vk {
            0x41..=0x5A => Some(((vk as u8 as char).to_ascii_lowercase()).to_string()),
            0x30..=0x39 => Some((vk as u8 as char).to_string()),
            VK_F1..=VK_F12 => Some(format!("f{}", vk - VK_F1 + 1)),
            VK_TAB => Some("tab".to_owned()),
            VK_RETURN => Some("return".to_owned()),
            VK_ESCAPE => Some("escape".to_owned()),
            VK_SPACE => Some("space".to_owned()),
            VK_BACK => Some("backspace".to_owned()),
            VK_DELETE => Some("delete".to_owned()),
            VK_INSERT => Some("insert".to_owned()),
            VK_HOME => Some("home".to_owned()),
            VK_END => Some("end".to_owned()),
            VK_PRIOR => Some("pageup".to_owned()),
            VK_NEXT => Some("pagedown".to_owned()),
            VK_LEFT => Some("left".to_owned()),
            VK_UP => Some("up".to_owned()),
            VK_RIGHT => Some("right".to_owned()),
            VK_DOWN => Some("down".to_owned()),
            VK_SNAPSHOT => Some("print".to_owned()),
            0xBA => Some(";".to_owned()),
            0xBB => Some("=".to_owned()),
            0xBC => Some(",".to_owned()),
            0xBD => Some("-".to_owned()),
            0xBE => Some(".".to_owned()),
            0xBF => Some("/".to_owned()),
            0xC0 => Some("`".to_owned()),
            0xDB => Some("[".to_owned()),
            0xDC => Some("\\".to_owned()),
            0xDD => Some("]".to_owned()),
            0xDE => Some("'".to_owned()),
            _ => None,
        }
    }

    fn emit_to_remote(event: &str, payload: serde_json::Value) {
        let snap = target_slot()
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|t| (t.app.clone(), t.label.clone())));
        if let Some((app, label)) = snap {
            if let Some(win) = app.get_webview_window(&label) {
                let _ = win.emit(event, payload);
            }
        }
    }

    fn is_our_remote_foreground() -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                return false;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, &mut pid);
            pid == GetCurrentProcessId()
        }
    }

    unsafe extern "system" fn ll_keyboard_proc(n_code: i32, w_param: usize, l_param: isize) -> isize {
        if n_code < 0 || !GRAB_ACTIVE.load(Ordering::Acquire) {
            return unsafe { CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param) };
        }
        let kb = unsafe { &*(l_param as *const KbdLlHookStruct) };
        if (kb.flags & LLKHF_INJECTED) != 0 || !is_our_remote_foreground() {
            return unsafe { CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param) };
        }
        let is_down = w_param == WM_KEYDOWN || w_param == WM_SYSKEYDOWN;
        let is_up = w_param == WM_KEYUP || w_param == WM_SYSKEYUP;
        let vk = kb.vk_code;

        if vk == VK_LWIN || vk == VK_RWIN {
            if let Ok(mut st) = win_state_slot().lock() {
                if is_down {
                    if !st.win_down {
                        st.win_down = true;
                        st.win_combo_used = false;
                    }
                } else if is_up {
                    let was_combo = st.win_combo_used;
                    st.win_down = false;
                    st.win_combo_used = false;
                    if !was_combo {
                        let now = Instant::now();
                        let is_double = st
                            .last_win_tap_at
                            .is_some_and(|prev| now.duration_since(prev) <= Duration::from_millis(420));
                        if is_double {
                            st.last_win_tap_at = None;
                            GRAB_ACTIVE.store(false, Ordering::Release);
                            drop(st);
                            emit_to_remote("remote://grab-released", json!({ "reason": "double_win" }));
                            return 1;
                        }
                        st.last_win_tap_at = Some(now);
                        drop(st);
                        emit_to_remote("remote://grab-key", json!({ "kind": "win_tap" }));
                        return 1;
                    }
                }
            }
            return 1;
        }

        if matches!(vk, VK_MENU | VK_LMENU | VK_RMENU) {
            if let Ok(mut st) = win_state_slot().lock() {
                if is_down {
                    if !st.alt_down {
                        st.alt_down = true;
                        st.alt_combo_used = false;
                    }
                } else if is_up {
                    let was_combo = st.alt_combo_used;
                    st.alt_down = false;
                    st.alt_combo_used = false;
                    if !was_combo {
                        let now = Instant::now();
                        let is_double = st
                            .last_alt_tap_at
                            .is_some_and(|prev| now.duration_since(prev) <= Duration::from_millis(420));
                        if is_double {
                            st.last_alt_tap_at = None;
                            GRAB_ACTIVE.store(false, Ordering::Release);
                            drop(st);
                            emit_to_remote("remote://grab-released", json!({ "reason": "double_alt" }));
                            return 1;
                        }
                        st.last_alt_tap_at = Some(now);
                    }
                }
            }
            return unsafe { CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param) };
        }

        if !is_modifier_vk(vk) && is_down {
            if let Ok(mut st) = win_state_slot().lock() {
                if st.alt_down || key_down(VK_MENU) || key_down(VK_LMENU) || key_down(VK_RMENU) {
                    st.alt_combo_used = true;
                    st.last_alt_tap_at = None;
                }
            }
        }

        let win_held = win_state_slot().lock().map(|s| s.win_down).unwrap_or(false)
            || key_down(VK_LWIN)
            || key_down(VK_RWIN);
        let alt_held = key_down(VK_MENU) || key_down(VK_LMENU) || key_down(VK_RMENU);
        let ctrl_held = key_down(VK_CONTROL) || key_down(VK_LCONTROL) || key_down(VK_RCONTROL);
        let shift_held = key_down(VK_SHIFT) || key_down(VK_LSHIFT) || key_down(VK_RSHIFT);

        let is_system_combo = win_held
            || (alt_held && matches!(vk, VK_TAB | VK_ESCAPE | 0x73 /* F4 */))
            || (ctrl_held && vk == VK_ESCAPE)
            || vk == VK_SNAPSHOT;

        if is_system_combo && !is_modifier_vk(vk) {
            if is_down {
                if win_held {
                    if let Ok(mut st) = win_state_slot().lock() {
                        st.win_combo_used = true;
                        st.last_win_tap_at = None;
                    }
                }
                if let Some(key_name) = vk_to_key_name(vk) {
                    let mut parts: Vec<&str> = Vec::with_capacity(5);
                    if ctrl_held {
                        parts.push("ctrl");
                    }
                    if alt_held {
                        parts.push("alt");
                    }
                    if shift_held {
                        parts.push("shift");
                    }
                    if win_held {
                        parts.push("super");
                    }
                    parts.push(&key_name);
                    let kind = if parts.len() > 1 { "hotkey" } else { "key" };
                    emit_to_remote(
                        "remote://grab-key",
                        json!({ "kind": kind, "key": parts.join("+") }),
                    );
                }
            }
            return 1;
        }

        unsafe { CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param) }
    }

    fn ensure_hook_thread() {
        if HOOK_THREAD_ID.load(Ordering::Acquire) != 0 {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("astmora-win-kb-grab".into())
            .spawn(|| unsafe {
                let tid = GetCurrentThreadId();
                HOOK_THREAD_ID.store(tid, Ordering::Release);
                let hook = SetWindowsHookExW(WH_KEYBOARD_LL, ll_keyboard_proc, std::ptr::null_mut(), 0);
                if hook.is_null() {
                    HOOK_THREAD_ID.store(0, Ordering::Release);
                    return;
                }
                let mut msg = std::mem::zeroed::<Msg>();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {}
                let _ = UnhookWindowsHookEx(hook);
                HOOK_THREAD_ID.store(0, Ordering::Release);
            });
    }

    pub fn set_grab(app: &AppHandle, label: &str, enabled: bool) -> bool {
        if let Ok(mut st) = win_state_slot().lock() {
            st.win_down = false;
            st.win_combo_used = false;
            st.last_win_tap_at = None;
        }
        if enabled {
            if let Ok(mut slot) = target_slot().lock() {
                *slot = Some(GrabTarget {
                    app: app.clone(),
                    label: label.to_owned(),
                });
            }
            ensure_hook_thread();
            GRAB_ACTIVE.store(true, Ordering::Release);
            true
        } else {
            GRAB_ACTIVE.store(false, Ordering::Release);
            false
        }
    }

    #[allow(dead_code)]
    pub fn shutdown() {
        GRAB_ACTIVE.store(false, Ordering::Release);
        let tid = HOOK_THREAD_ID.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
    }
}

#[tauri::command]
pub async fn set_remote_keyboard_grab(
    app: AppHandle,
    window: tauri::WebviewWindow,
    enabled: bool,
) -> Result<bool, String> {
    if !window.label().starts_with(REMOTE_WINDOW_PREFIX) {
        return Ok(false);
    }
    #[cfg(windows)]
    {
        return Ok(win_kb_grab::set_grab(&app, window.label(), enabled));
    }
    #[cfg(not(windows))]
    {
        let _ = (app, enabled);
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_window_label_is_deterministic_and_safe() {
        let a = remote_window_label(
            "e26f77ec594eac7ac3463568a6a8d5c495eec069ec9262219e552dabedf11ede",
            None,
            None,
        );
        let b = remote_window_label(
            "e26f77ec594eac7ac3463568a6a8d5c495eec069ec9262219e552dabedf11ede",
            Some("auto"),
            Some(0),
        );
        let c = remote_window_label(
            "e26f77ec594eac7ac3463568a6a8d5c495eec069ec9262219e552dabedf11ede",
            None,
            Some(2),
        );
        let d = remote_window_label(
            "e26f77ec594eac7ac3463568a6a8d5c495eec069ec9262219e552dabedf11edf",
            None,
            None,
        );
        let d1 = remote_window_label(
            "e26f77ec594eac7ac3463568a6a8d5c495eec069ec9262219e552dabedf11ede",
            Some(r"\\.\DISPLAY1"),
            None,
        );
        let d2 = remote_window_label(
            "e26f77ec594eac7ac3463568a6a8d5c495eec069ec9262219e552dabedf11ede",
            Some(r"\\.\DISPLAY2"),
            None,
        );
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert_ne!(a, d1);
        assert_ne!(d1, d2);
        assert!(a.starts_with("remote-"));
        assert!(c.contains("-d2-"));
        assert!(d1.contains("-display1-"));
        assert!(d2.contains("-display2-"));
        assert!(a.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')));
        assert!(d1.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn chromium_remote_url_and_app_id_helpers_work() {
        assert_eq!(
            build_chromium_remote_url("http://127.0.0.1:3000", "remote_window=1&assetId=abc", None),
            "http://127.0.0.1:3000/?remote_window=1&assetId=abc&viewer=chromium"
        );
        assert_eq!(
            build_chromium_remote_url(
                "http://127.0.0.1:3000/",
                "remote_window=1&assetId=abc",
                Some("tok 1+2"),
            ),
            "http://127.0.0.1:3000/?remote_window=1&assetId=abc&viewer=chromium&token=tok%201%2B2"
        );
        assert!(is_chromium_app_id("chrome-127.0.0.1__-Default"));
        assert!(is_chromium_app_id("astmora-remote-viewer"));
        assert!(!is_chromium_app_id("Astmora-desktop-tauri"));
        assert!(!is_chromium_app_id("reims-vgpu"));
    }
}
