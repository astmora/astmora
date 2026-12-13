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
    let label = remote_window_label(trimmed_id, if phone { None } else { clean_display }, display_id);

    let want_on_top = always_on_top.unwrap_or(false);
    let want_focus = focus.unwrap_or(true);

    let (width, height, min_w, min_h) = if phone {
        (448.0, 860.0, 280.0, 500.0)
    } else {
        (1440.0, 860.0, 620.0, 400.0)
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
        let _ = existing.emit(
            "remote://switch-target",
            json!({
                "assetId": trimmed_id,
                "name": clean_name,
                "isPhone": phone,
                "platform": platform.as_deref().unwrap_or(""),
                "source": source.as_deref().unwrap_or("control"),
                "display": display.as_deref().unwrap_or("auto"),
                "displayId": display_id.unwrap_or(0).max(0),
            }),
        );
        #[cfg(target_os = "linux")]
        if want_on_top || phone {
            float_window_in_niri(window_title.clone(), width as i32, height as i32, want_focus);
        }
        return Ok(label);
    }

    let mut query = format!(
        "index.html?remote_window=1&assetId={}&name={}&isPhone={}",
        percent_encode_query(trimmed_id),
        percent_encode_query(clean_name),
        if phone { "1" } else { "0" },
    );
    if let Some(plat) = platform.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        query.push_str("&platform=");
        query.push_str(&percent_encode_query(plat));
    }
    if let Some(src) = source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        query.push_str("&source=");
        query.push_str(&percent_encode_query(src));
    }
    if let Some(disp) = display.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        query.push_str("&display=");
        query.push_str(&percent_encode_query(disp));
    }
    if let Some(did) = display_id {
        query.push_str(&format!("&displayId={}", did.max(0)));
    }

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

    let mut builder = WebviewWindowBuilder::new(&app, &label, remote_url)
        .title(&window_title)
        .decorations(false)
        .transparent(phone)
        .shadow(!phone)
        .always_on_top(want_on_top)
        .resizable(true)
        .minimizable(true)
        .maximizable(!phone)
        .closable(true)
        .skip_taskbar(false)
        .inner_size(width, height)
        .min_inner_size(min_w, min_h)
        .focused(want_focus);

    if existing_remote_count == 0 {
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
    if want_on_top || phone {
        float_window_in_niri(window_title, width as i32, height as i32, want_focus);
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
    let wins_resp = niri_ipc_request(json!("Windows"))?;
    let windows = wins_resp.get("Windows")?.as_array()?;
    let win = windows.iter().find(|w| {
        w.get("pid").and_then(|v| v.as_u64()) == Some(my_pid)
            && w.get("title").and_then(|v| v.as_str()) == Some(expected_title)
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
fn float_window_in_niri(expected_title: String, target_w: i32, target_h: i32, focus: bool) {
    if std::env::var_os("NIRI_SOCKET").is_none()
        || std::env::var("GDK_BACKEND").is_ok_and(|v| v == "x11")
    {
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
            let _ = niri_ipc_request(json!({
                "Action": {
                    "SetWindowWidth": {
                        "id": win_id,
                        "change": { "SetFixed": target_w.max(280) },
                    }
                }
            }));
            std::thread::sleep(std::time::Duration::from_millis(25));
            let _ = niri_ipc_request(json!({
                "Action": {
                    "SetWindowHeight": {
                        "id": win_id,
                        "change": { "SetFixed": target_h.max(400) },
                    }
                }
            }));
            break;
        }
    });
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
        .map(|(_, work_w)| (work_w - 24.0).max(480.0))
        .unwrap_or(1600.0);
    let target_w = width.clamp(280.0, max_w).round();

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
    if std::env::var_os("NIRI_SOCKET").is_some()
        && !std::env::var("GDK_BACKEND").is_ok_and(|v| v == "x11")
    {
        if let Ok(title) = window.title() {
            let w_px = target_w.round() as i32;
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
}
