use std::{path::{Path, PathBuf}, time::Duration};

use serde::{Deserialize, Serialize};
use tauri::Emitter;

mod app_launcher;
mod clipboard_image;
mod hotkey;
mod hosts_store;
mod live_overlay;
#[cfg(target_os = "linux")]
pub mod native_pet;
#[cfg(target_os = "linux")]
pub mod native_screenshot;
mod node_bridge;
mod panel_browser;
mod pet;
mod platform;
mod remote_window;
mod screen_share;
mod screenshot;
mod screenshot_engine;
mod single_instance;
mod tray;
mod updater;
mod web_access;
#[cfg(target_os = "windows")]
mod windows_screenshot;

const MAX_ARTIFACT_BYTES: u64 = 16 * 1024 * 1024;
const DEFAULT_BACKEND_BASE_URL: &str = "http://127.0.0.1:8000";
#[cfg(target_os = "linux")]
pub(crate) const LINUX_XWAYLAND_SCALE_ENV: &str = "ASTMORA_LINUX_XWAYLAND_FRACTIONAL_SCALE";

/// Returns the true physical-to-logical UI scale factor when the Linux desktop shell is running
/// inside XWayland (`GDK_BACKEND=x11`, `GDK_SCALE=1`) on a fractional-scaled niri output so
/// window sizing helpers can convert logical dimensions into physical X11 pixels cleanly.
pub(crate) fn linux_xwayland_ui_scale() -> f64 {
    #[cfg(target_os = "linux")]
    {
        if std::env::var("GDK_BACKEND").is_ok_and(|v| v.eq_ignore_ascii_case("x11")) {
            if let Ok(raw) = std::env::var(LINUX_XWAYLAND_SCALE_ENV) {
                if let Ok(scale) = raw.trim().parse::<f64>() {
                    if scale.is_finite() && scale > 0.5 && scale <= 4.0 {
                        return scale;
                    }
                }
            }
        }
    }
    1.0
}

#[cfg(target_os = "linux")]
fn is_fractional_scale(scale: f64) -> bool {
    scale.is_finite() && scale > 0.5 && scale <= 4.0 && (scale - scale.round()).abs() > 0.01
}

#[cfg(target_os = "linux")]
fn parse_x11_display_unix_socket(display: &str) -> Option<PathBuf> {
    let trimmed = display.trim();
    let rest = trimmed
        .strip_prefix("unix/:")
        .or_else(|| trimmed.strip_prefix(':'))?;
    let num_str = rest.split('.').next()?.trim();
    if num_str.is_empty() || !num_str.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(PathBuf::from(format!("/tmp/.X11-unix/X{num_str}")))
}

#[cfg(target_os = "linux")]
fn parse_niri_fractional_scale_from_json(value: &serde_json::Value) -> Option<f64> {
    if let Some(scale) = value
        .pointer("/Ok/FocusedOutput/logical/scale")
        .and_then(|v| v.as_f64())
        .filter(|s| is_fractional_scale(*s))
    {
        return Some(scale);
    }
    let outputs = value.pointer("/Ok/Outputs")?.as_object()?;
    outputs
        .values()
        .filter_map(|out| out.pointer("/logical/scale").and_then(|v| v.as_f64()))
        .find(|s| is_fractional_scale(*s))
}

#[cfg(target_os = "linux")]
fn query_niri_fractional_scale() -> Option<f64> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    let socket_path = std::env::var_os("NIRI_SOCKET")?;
    for req in ["\"FocusedOutput\"", "\"Outputs\""] {
        let Ok(mut stream) = UnixStream::connect(&socket_path) else {
            return None;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
        if writeln!(stream, "{req}").is_err() {
            continue;
        }
        let mut line = String::new();
        if BufReader::new(stream).read_line(&mut line).is_err() {
            continue;
        }
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&line) {
            if let Some(scale) = parse_niri_fractional_scale_from_json(&parsed) {
                return Some(scale);
            }
        }
    }
    None
}

/// On multi-GPU Linux hosts (e.g. dual discrete GPUs or iGPU + dGPU), WebKit2GTK often defaults
/// to `/dev/dri/renderD128` even when all active monitors are physically attached to another card
/// (e.g. `card2` -> `/dev/dri/renderD129`), forcing cross-GPU DMA-BUF copies and heavy XWayland/CPU
/// load during 60fps remote desktop streaming. Worse, pinning `WEBKIT_WEB_RENDER_DEVICE_FILE`
/// alone leaves GStreamer's `va` plugin (`vah264dec`, rank 257 > `varenderD129h264dec`, rank 256)
/// decoding onto `renderD128`, creating a cross-GPU DMA-BUF mismatch that renders `<video>` MSE
/// playback completely blank. Always pin both WebKitGTK and GStreamer VA-API to the same
/// display-connected GPU render node.
#[cfg(target_os = "linux")]
fn list_drm_render_nodes_sorted(drm_root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(drm_root) else {
        return Vec::new();
    };
    let mut nodes: Vec<(u32, String)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let num = name.strip_prefix("renderD")?.parse::<u32>().ok()?;
            Some((num, name))
        })
        .collect();
    nodes.sort_by_key(|(num, _)| *num);
    nodes.into_iter().map(|(_, name)| name).collect()
}

#[cfg(target_os = "linux")]
fn pick_connected_drm_render_node(drm_root: &Path) -> Option<PathBuf> {
    if list_drm_render_nodes_sorted(drm_root).len() < 2 {
        return None;
    }
    let entries = std::fs::read_dir(drm_root).ok()?;
    let mut cards: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("card")
            && !name.contains('-')
            && name[4..].chars().all(|c| c.is_ascii_digit())
            && !name[4..].is_empty()
        {
            cards.push((name, entry.path()));
        }
    }
    cards.sort_by(|a, b| a.0.cmp(&b.0));

    for (card_name, card_path) in cards {
        let has_connected = std::fs::read_dir(&card_path)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|sub| {
                let sub_name = sub.file_name().to_string_lossy().into_owned();
                if !sub_name.starts_with(&format!("{card_name}-")) {
                    return false;
                }
                std::fs::read_to_string(sub.path().join("status"))
                    .map(|s| s.trim().eq_ignore_ascii_case("connected"))
                    .unwrap_or(false)
            });
        if !has_connected {
            continue;
        }
        let dev_drm_dir = card_path.join("device").join("drm");
        let render_name = std::fs::read_dir(&dev_drm_dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .find(|n| n.starts_with("renderD"));
        if let Some(rn) = render_name {
            return Some(PathBuf::from("/dev/dri").join(rn));
        }
    }
    None
}

/// Builds a `GST_PLUGIN_FEATURE_RANK` string aligning GStreamer's `va` hardware decoders with
/// `target_render_node` on multi-GPU Linux systems. GStreamer's `va` plugin registers the lowest
/// DRM render node as unprefixed `va<codec>dec` (rank PRIMARY+1) and all subsequent render nodes
/// as `varenderD<N><codec>dec` (rank PRIMARY).
#[cfg(target_os = "linux")]
fn build_gst_va_rank_for_render_node(drm_root: &Path, target_render_node: &Path) -> Option<String> {
    let nodes = list_drm_render_nodes_sorted(drm_root);
    if nodes.len() < 2 {
        return None;
    }
    let target_name = target_render_node.file_name()?.to_str()?;
    if !target_name.starts_with("renderD") || !nodes.iter().any(|n| n == target_name) {
        return None;
    }
    const CODECS: [&str; 4] = ["h264", "h265", "vp9", "av1"];
    let primary_name = &nodes[0];
    let mut rules: Vec<String> = Vec::new();

    if target_name == primary_name {
        for codec in CODECS {
            rules.push(format!("va{codec}dec:MAX"));
        }
        for node in &nodes[1..] {
            for codec in CODECS {
                rules.push(format!("va{node}{codec}dec:NONE"));
            }
        }
    } else {
        for codec in CODECS {
            rules.push(format!("va{target_name}{codec}dec:MAX"));
        }
        for codec in CODECS {
            rules.push(format!("va{codec}dec:NONE"));
        }
        for node in &nodes[1..] {
            if node != target_name {
                for codec in CODECS {
                    rules.push(format!("va{node}{codec}dec:NONE"));
                }
            }
        }
        // Prevent GStreamer Vulkan decoders (which may follow MESA_VK_DEVICE_SELECT onto another
        // GPU) from outranking our display-aligned VA-API decoder.
        rules.push("vulkanh264dec:NONE".to_string());
        rules.push("vulkanh265dec:NONE".to_string());
    }
    Some(rules.join(","))
}

/// # Safety
/// Must be called on the main thread at process startup before any threads or GTK are initialized.
#[cfg(target_os = "linux")]
pub unsafe fn configure_linux_webkit_render_device() {
    // WebKit2GTK's raw DMA-BUF NV12 video sink bypasses proper BT.709 limited-range [16..235]
    // expansion on Mesa RadeonSI / AMD GPUs, rendering `<video>` ~7-8% darker than sRGB `<canvas>`
    // overlays (producing stark rectangular dark patches when tiled RGB 4:4:4 refinement clears a
    // moving region). Disabling the raw DMA-BUF sink routes VA-API DMA-BUF buffers through
    // GStreamer's zero-copy `glupload` (`DirectDmabufExternal` -> `GLMemory RGBA`) with accurate
    // BT.709 colorimetry and identical GPU efficiency.
    if std::env::var_os("WEBKIT_GST_DMABUF_SINK_DISABLED").is_none() {
        unsafe {
            std::env::set_var("WEBKIT_GST_DMABUF_SINK_DISABLED", "1");
        }
    }

    let drm_root = Path::new("/sys/class/drm");
    let render_node = match std::env::var_os("WEBKIT_WEB_RENDER_DEVICE_FILE") {
        Some(existing) => PathBuf::from(existing),
        None => {
            let Some(picked) = pick_connected_drm_render_node(drm_root) else {
                return;
            };
            if !picked.exists() {
                return;
            }
            unsafe {
                std::env::set_var("WEBKIT_WEB_RENDER_DEVICE_FILE", &picked);
            }
            eprintln!(
                "astmora desktop: pinning WebKitGTK render device to display-connected GPU ({})",
                picked.display()
            );
            picked
        }
    };

    if std::env::var_os("GST_PLUGIN_FEATURE_RANK").is_none() {
        if let Some(gst_rank) = build_gst_va_rank_for_render_node(drm_root, &render_node) {
            unsafe {
                std::env::set_var("GST_PLUGIN_FEATURE_RANK", &gst_rank);
            }
            eprintln!(
                "astmora desktop: aligning GStreamer VA-API decoders with {} (GST_PLUGIN_FEATURE_RANK={})",
                render_node.display(),
                gst_rank
            );
        }
    }
}

/// On Linux niri with fractional output scaling (e.g. 1.5x on 4K displays), GTK3 + WebKit2GTK 4.1
/// lacks `wp-fractional-scale-v1`, causing GTK3 to render at integer 2x and niri to bilinearly
/// downscale 2.0 -> 1.5 (visibly blurry). When `xwayland-satellite` (`DISPLAY`) is live, running
/// GTK3 under `GDK_BACKEND=x11` + `GDK_SCALE=1` lets WebKit2GTK render directly onto 1:1 physical
/// monitor pixels at exact `devicePixelRatio = 1.5` via XSettings DPI with zero compositor scaling.
///
/// # Safety
/// Must be called on the main thread at process startup before any threads or GTK are initialized.
#[cfg(target_os = "linux")]
pub unsafe fn configure_linux_display_backend() {
    unsafe {
        configure_linux_webkit_render_device();
    }
    if std::env::var_os("GDK_BACKEND").is_some() {
        return;
    }
    if std::env::var("ASTMORA_LINUX_FORCE_WAYLAND")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
    {
        return;
    }
    let Ok(display) = std::env::var("DISPLAY") else {
        return;
    };
    let Some(x11_sock) = parse_x11_display_unix_socket(&display) else {
        return;
    };
    if std::os::unix::net::UnixStream::connect(&x11_sock).is_err() {
        return;
    }
    let Some(scale) = query_niri_fractional_scale() else {
        return;
    };
    unsafe {
        std::env::set_var("GDK_BACKEND", "x11");
        if std::env::var_os("GDK_SCALE").is_none() {
            std::env::set_var("GDK_SCALE", "1");
        }
        std::env::set_var(LINUX_XWAYLAND_SCALE_ENV, format!("{scale:.4}"));
    }
    eprintln!(
        "astmora desktop: detected niri fractional scale ({scale}); using XWayland 1:1 physical pixels (GDK_BACKEND=x11, GDK_SCALE=1) for crisp WebKitGTK rendering"
    );
}

#[derive(Debug, Serialize)]
struct ArtifactDocument {
    path: String,
    title: String,
    mime_type: String,
    content: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct UploadedChatAttachment {
    name: String,
    path: String,
    #[serde(default)]
    source_path: Option<String>,
    size: u64,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    content_preview: String,
    #[serde(default)]
    is_text: bool,
    #[serde(default)]
    url: Option<String>,
}

#[derive(Debug, Serialize)]
struct ClipboardPayload {
    kind: &'static str,
    text: Option<String>,
    attachment: Option<UploadedChatAttachment>,
}

#[derive(Debug, Serialize)]
struct DesktopImagePayload {
    mime_type: String,
    file_name: String,
    data_base64: String,
}

fn artifact_mime_type(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html" | "htm") => Some("text/html"),
        Some("svg") => Some("image/svg+xml"),
        _ => None,
    }
}

fn load_artifact(path: &str) -> Result<ArtifactDocument, String> {
    let requested = PathBuf::from(path.trim());
    if requested.as_os_str().is_empty() {
        return Err("产物路径为空".into());
    }

    let canonical = requested
        .canonicalize()
        .map_err(|error| format!("读取产物路径失败：{error}"))?;
    if !canonical.is_file() {
        return Err("产物路径不是文件".into());
    }

    let mime_type = artifact_mime_type(&canonical)
        .ok_or_else(|| "首个桌面切片仅支持 HTML、HTM 和 SVG 产物".to_string())?;
    let metadata = canonical
        .metadata()
        .map_err(|error| format!("读取产物信息失败：{error}"))?;
    if metadata.len() > MAX_ARTIFACT_BYTES {
        return Err(format!(
            "产物超过 {} MB 上限",
            MAX_ARTIFACT_BYTES / 1024 / 1024
        ));
    }

    let content = std::fs::read_to_string(&canonical)
        .map_err(|error| format!("读取产物内容失败：{error}"))?;
    let title = canonical
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("产物预览")
        .to_string();

    Ok(ArtifactDocument {
        path: canonical.to_string_lossy().into_owned(),
        title,
        mime_type: mime_type.to_string(),
        content,
    })
}

#[tauri::command]
fn read_artifact(path: String) -> Result<ArtifactDocument, String> {
    load_artifact(&path)
}

#[tauri::command]
fn desktop_backend_base_url(bridge: tauri::State<'_, node_bridge::DesktopNodeBridge>) -> String {
    bridge.active_base_url()
}

#[tauri::command]
async fn desktop_notify(
    app: tauri::AppHandle,
    title: String,
    body: String,
    critical: Option<bool>,
    request_attention: Option<bool>,
) -> Result<(), String> {
    use tauri::Manager;

    if request_attention.unwrap_or(true) {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Some(window) = handle.get_webview_window("main") {
                if !window.is_focused().unwrap_or(false) {
                    let _ = window
                        .request_user_attention(Some(tauri::UserAttentionType::Informational));
                }
            }
        });
    }

    let is_critical = critical.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        platform::send_desktop_notification(&title, &body, is_critical)
    })
    .await
    .map_err(|error| format!("通知发送任务失败：{error}"))?
}

#[tauri::command]
fn desktop_focus_main_window(app: tauri::AppHandle) -> Result<(), String> {
    tray::show_main_window(&app);
    Ok(())
}

#[tauri::command]
async fn desktop_window_control(
    window: tauri::Window,
    action: String,
) -> Result<serde_json::Value, String> {
    match action.trim() {
        "minimize" => {
            window.minimize().map_err(|error| error.to_string())?;
            Ok(serde_json::json!({ "ok": true }))
        }
        "toggle_maximize" => {
            if window.is_fullscreen().unwrap_or(false) {
                let _ = window.set_fullscreen(false);
            }
            let maximized = window.is_maximized().unwrap_or(false);
            if maximized {
                window.unmaximize().map_err(|error| error.to_string())?;
            } else {
                window.maximize().map_err(|error| error.to_string())?;
            }
            Ok(serde_json::json!({ "ok": true, "maximized": !maximized }))
        }
        "is_maximized" => {
            let maximized = window.is_maximized().unwrap_or(false);
            Ok(serde_json::json!({ "maximized": maximized }))
        }
        "start_dragging" => {
            window.start_dragging().map_err(|error| error.to_string())?;
            Ok(serde_json::json!({ "ok": true }))
        }
        "start_resize_se" => {
            window
                .start_resize_dragging(tauri_runtime::ResizeDirection::SouthEast)
                .map_err(|error| error.to_string())?;
            Ok(serde_json::json!({ "ok": true }))
        }
        "pin" => {
            window
                .set_always_on_top(true)
                .map_err(|error| error.to_string())?;
            Ok(serde_json::json!({ "ok": true, "always_on_top": true }))
        }
        "unpin" => {
            window
                .set_always_on_top(false)
                .map_err(|error| error.to_string())?;
            Ok(serde_json::json!({ "ok": true, "always_on_top": false }))
        }
        "toggle_always_on_top" => {
            let next = !window.is_always_on_top().unwrap_or(false);
            window
                .set_always_on_top(next)
                .map_err(|error| error.to_string())?;
            Ok(serde_json::json!({ "ok": true, "always_on_top": next }))
        }
        "is_always_on_top" => {
            let pinned = window.is_always_on_top().unwrap_or(false);
            Ok(serde_json::json!({ "always_on_top": pinned }))
        }
        "set_theme_light" => {
            let _ = window.set_theme(Some(tauri::Theme::Light));
            Ok(serde_json::json!({ "ok": true, "theme": "light" }))
        }
        "set_theme_dark" => {
            let _ = window.set_theme(Some(tauri::Theme::Dark));
            Ok(serde_json::json!({ "ok": true, "theme": "dark" }))
        }
        "set_theme_system" => {
            let _ = window.set_theme(None);
            Ok(serde_json::json!({ "ok": true, "theme": "system" }))
        }
        "close" => {
            window.close().map_err(|error| error.to_string())?;
            Ok(serde_json::json!({ "ok": true }))
        }
        other => Err(format!("未知窗口控制指令：{other}")),
    }
}

pub(crate) fn fallback_backend_base_url() -> String {
    std::env::var("ASTMORA_DESKTOP_API_BASE_URL")
        .or_else(|_| std::env::var("AWB_DESKTOP_API_BASE_URL"))
        .unwrap_or_else(|_| DEFAULT_BACKEND_BASE_URL.to_string())
        .trim_end_matches('/')
        .to_string()
}

pub(crate) fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

async fn upload_local_attachment(
    path: &Path,
    _session_id: &str,
) -> Result<UploadedChatAttachment, String> {
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|error| format!("读取本地附件失败：{error}"))?;
    let size = bytes.len() as u64;
    let raw_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("desktop-attachment.png")
        .to_string();
    let mime_type = match path.extension().and_then(|value| value.to_str()) {
        Some(extension) if extension.eq_ignore_ascii_case("png") => "image/png",
        Some(extension)
            if extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg") =>
        {
            "image/jpeg"
        }
        Some(extension) if extension.eq_ignore_ascii_case("webp") => "image/webp",
        Some(extension) if extension.eq_ignore_ascii_case("gif") => "image/gif",
        _ => "application/octet-stream",
    };
    let stored_name = format!(
        "{}-{}",
        chrono::Utc::now().timestamp_millis(),
        raw_name.replace(['/', '\\', ' '], "_")
    );
    let upload_url = format!(
        "{}/api/files/upload?path=projects/astmora&name={}",
        fallback_backend_base_url(),
        percent_encode_query(&stored_name)
    );
    let body: serde_json::Value = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|error| format!("创建附件客户端失败：{error}"))?
        .post(upload_url)
        .header("content-type", "application/octet-stream")
        .header("accept", "application/json")
        .body(bytes)
        .send()
        .await
        .map_err(|error| format!("上传截图附件失败：{error}"))?
        .error_for_status()
        .map_err(|error| format!("附件服务响应异常：{error}"))?
        .json()
        .await
        .map_err(|error| format!("解析附件响应失败：{error}"))?;

    let stored_path = body
        .get("entry")
        .and_then(|entry| entry.get("path"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "附件上传响应缺少路径".to_string())?
        .to_string();
    let download_url = format!("/api/files/download?path={}", percent_encode_query(&stored_path));
    Ok(UploadedChatAttachment {
        name: raw_name,
        path: stored_path,
        source_path: Some(path.display().to_string()),
        size,
        mime_type: Some(mime_type.to_string()),
        content_preview: String::new(),
        is_text: false,
        url: Some(download_url),
    })
}

#[cfg(target_os = "linux")]
pub fn run_cli_screenshot_trigger() -> i32 {
    if single_instance::SingleInstanceGuard::send_screenshot_trigger() {
        return 0;
    }
    match platform::capture_region_interactive_detailed() {
        Ok(Some(meta)) => {
            if let Some(ref p) = meta.path {
                let _ = std::fs::remove_file(p);
            }
            0
        }
        Ok(None) => 1,
        Err(err) => {
            eprintln!("[astmora-screenshot] {err}");
            2
        }
    }
}

pub(crate) fn spawn_pet_region_screenshot(app: tauri::AppHandle) {
    #[cfg(target_os = "linux")]
    if native_pet::is_visible() {
        native_pet::trigger_screenshot(&app);
        return;
    }
    tauri::async_runtime::spawn(async move {
        let _ = capture_region_with_window_hiding(&app, true, false).await;
    });
}

async fn capture_region_with_window_hiding(
    app: &tauri::AppHandle,
    from_pet: bool,
    emit_captured: bool,
) -> Result<Option<DesktopImagePayload>, String> {
    use crate::screenshot_engine::OverlayOutcomeAction;
    use base64::Engine as _;
    use tauri::Manager;

    // Temporarily hide floating pet (and on Windows, hide main window when triggered from main)
    // so the instant frozen snapshot cleanly captures the desktop without Astmora blocking it.
    let pet_win = app.get_webview_window("pet");
    let pet_was_visible = pet_win
        .as_ref()
        .is_some_and(|w| w.is_visible().unwrap_or(false));
    if pet_was_visible && let Some(ref w) = pet_win {
        let _ = w.hide();
    }

    #[cfg(target_os = "linux")]
    let native_pet_was_visible = native_pet::is_visible();
    #[cfg(target_os = "linux")]
    if native_pet_was_visible {
        native_pet::hide(app);
    }

    let main_win = app.get_window("main");
    let hide_main = cfg!(target_os = "windows")
        && !from_pet
        && main_win
            .as_ref()
            .is_some_and(|w| w.is_visible().unwrap_or(false));
    if hide_main && let Some(ref w) = main_win {
        let _ = w.hide();
    }

    #[cfg(target_os = "windows")]
    if pet_was_visible || hide_main {
        windows_screenshot::flush_dwm_frame();
        if hide_main {
            tokio::time::sleep(Duration::from_millis(35)).await;
        }
    }
    #[cfg(target_os = "linux")]
    if pet_was_visible || native_pet_was_visible {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let capture_res = tauri::async_runtime::spawn_blocking(platform::capture_region_interactive_detailed)
        .await
        .map_err(|error| format!("截图任务失败：{error}"));

    if pet_was_visible && let Some(ref w) = pet_win {
        let _ = w.show();
    }
    #[cfg(target_os = "linux")]
    if native_pet_was_visible {
        native_pet::show(app);
    }
    if hide_main && let Some(ref w) = main_win {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }

    let outcome = capture_res??;
    let Some(meta) = outcome else {
        return Ok(None);
    };
    if meta.action == OverlayOutcomeAction::ColorPicked {
        return Ok(None);
    }
    let Some(path) = meta.path else {
        return Ok(None);
    };
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|error| format!("读取截图文件失败：{error}"))?;
    let _ = tokio::fs::remove_file(&path).await;
    if bytes.is_empty() {
        return Err("没有截到画面".into());
    }
    if bytes.len() > MAX_ARTIFACT_BYTES as usize {
        return Err("截图超过 16 MB 上限".into());
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("screenshot.png")
        .to_string();
    let payload = DesktopImagePayload {
        mime_type: "image/png".to_string(),
        file_name,
        data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
    };
    let should_send_to_ai = meta.action == OverlayOutcomeAction::SendToAi;
    if should_send_to_ai {
        tray::show_main_window(app);
        let _ = app.emit("desktop://screenshot-captured", &payload);
    } else if emit_captured {
        let _ = app.emit("desktop://screenshot-captured", &payload);
    }
    Ok(Some(payload))
}

#[tauri::command]
async fn desktop_capture_screenshot_region(
    app: tauri::AppHandle,
    webview: tauri::Webview,
) -> Result<Option<DesktopImagePayload>, String> {
    let caller = webview.url().map_err(|error| error.to_string())?;
    let is_main = panel_browser::workbench_caller(webview.label(), &caller);
    let is_pet = pet::is_trusted_pet_caller(webview.label(), &caller);
    if !is_main && !is_pet {
        return Err("桌面截图命令来源不匹配".into());
    }
    capture_region_with_window_hiding(&app, is_pet, false).await
}

#[tauri::command]
async fn desktop_read_clipboard_image(
    webview: tauri::Webview,
) -> Result<Option<DesktopImagePayload>, String> {
    use base64::Engine as _;

    let caller = webview.url().map_err(|error| error.to_string())?;
    if !panel_browser::workbench_caller(webview.label(), &caller)
        && !pet::is_trusted_pet_caller(webview.label(), &caller)
    {
        return Err("剪贴板图片命令来源不匹配".into());
    }
    let img = tauri::async_runtime::spawn_blocking(platform::read_clipboard_image_bytes)
        .await
        .map_err(|error| format!("读取剪贴板图片失败：{error}"))??;
    Ok(img.map(|item| DesktopImagePayload {
        mime_type: item.mime_type,
        file_name: item.file_name,
        data_base64: base64::engine::general_purpose::STANDARD.encode(item.bytes),
    }))
}

#[tauri::command]
async fn capture_and_upload_screenshot(
    session_id: String,
) -> Result<Option<UploadedChatAttachment>, String> {
    let path = tauri::async_runtime::spawn_blocking(platform::capture_region_interactive)
        .await
        .map_err(|error| format!("截图任务失败：{error}"))??;
    match path {
        Some(path) => upload_local_attachment(&path, &session_id).await.map(Some),
        None => Ok(None),
    }
}

#[tauri::command]
async fn read_and_upload_clipboard(session_id: String) -> Result<ClipboardPayload, String> {
    let content = tauri::async_runtime::spawn_blocking(platform::read_clipboard)
        .await
        .map_err(|error| format!("剪贴板任务失败：{error}"))??;
    match content {
        platform::ClipboardContent::Text(text) => Ok(ClipboardPayload {
            kind: "text",
            text: Some(text),
            attachment: None,
        }),
        platform::ClipboardContent::Image(path) => Ok(ClipboardPayload {
            kind: "image",
            text: None,
            attachment: Some(upload_local_attachment(&path, &session_id).await?),
        }),
        platform::ClipboardContent::Empty => Ok(ClipboardPayload {
            kind: "empty",
            text: None,
            attachment: None,
        }),
    }
}

#[tauri::command]
async fn read_clipboard_text() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(platform::read_clipboard_text)
        .await
        .map_err(|error| format!("剪贴板读取任务失败：{error}"))?
}

#[tauri::command]
async fn write_clipboard_text(text: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || platform::write_clipboard_text(text))
        .await
        .map_err(|error| format!("剪贴板写入任务失败：{error}"))?
}

#[cfg(target_os = "linux")]
fn configure_main_webview_media_permissions(app: &tauri::AppHandle) {
    use tauri::Manager;
    use webkit2gtk::glib::ObjectExt;
    use webkit2gtk::{
        DeviceInfoPermissionRequest, PermissionRequestExt, SettingsExt,
        UserMediaPermissionRequest, WebViewExt,
    };

    if let Some(main_win) = app.get_webview_window("main") {
        let _ = main_win.with_webview(|wv| {
            let inner = wv.inner();
            if let Some(settings) = inner.settings() {
                settings.set_enable_media(true);
                settings.set_enable_media_stream(true);
                settings.set_enable_webaudio(true);
                settings.set_enable_mediasource(true);
                settings.set_media_playback_requires_user_gesture(false);
            }
            inner.connect_permission_request(|_wv, req| {
                if req.is::<UserMediaPermissionRequest>()
                    || req.is::<DeviceInfoPermissionRequest>()
                {
                    req.allow();
                    return true;
                }
                false
            });
        });
    }
}

#[cfg(not(target_os = "linux"))]
fn configure_main_webview_media_permissions(_app: &tauri::AppHandle) {}

#[cfg(target_os = "macos")]
fn install_macos_menu(app: &tauri::AppHandle) {
    use tauri::menu::{MenuBuilder, SubmenuBuilder};

    let result: tauri::Result<()> = (|| {
        let app_submenu = SubmenuBuilder::new(app, "Astmora")
            .about(None)
            .separator()
            .services()
            .separator()
            .hide()
            .hide_others()
            .show_all()
            .separator()
            .quit()
            .build()?;

        let edit_submenu = SubmenuBuilder::new(app, "编辑")
            .undo()
            .redo()
            .separator()
            .cut()
            .copy()
            .paste()
            .select_all()
            .build()?;

        let window_submenu = SubmenuBuilder::new(app, "窗口")
            .minimize()
            .close_window()
            .build()?;

        let menu = MenuBuilder::new(app)
            .items(&[&app_submenu, &edit_submenu, &window_submenu])
            .build()?;
        app.set_menu(menu)?;
        Ok(())
    })();

    if let Err(error) = result {
        eprintln!("Astmora macOS menu initialization skipped: {error}");
    }
}

#[cfg(not(target_os = "macos"))]
fn install_macos_menu(_app: &tauri::AppHandle) {}

fn install_desktop_panic_logger(tag: &'static str) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(dir) = directories::BaseDirs::new().map(|d| d.data_local_dir().join("astmora")) {
            let _ = std::fs::create_dir_all(&dir);
            let log_path = dir.join(format!("{tag}-panic.log"));
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
            {
                use std::io::Write;
                let _ = writeln!(f, "[{ts}] [{tag}] PANIC: {info}");
            }
        }
        prev(info);
    }));
}

#[allow(dead_code)]
fn windows_path_env_contains_dir(path_env: &str, dir: &str) -> bool {
    let target = dir.trim().trim_end_matches(['\\', '/']);
    if target.is_empty() {
        return true;
    }
    path_env.split(';').any(|entry| {
        let cleaned = entry.trim().trim_matches('"').trim_end_matches(['\\', '/']);
        cleaned.eq_ignore_ascii_case(target)
    })
}

/// On Windows, ensures the installed directory containing `astmora.exe` is present in
/// `HKCU\Environment\Path` so external AI coding tools (Codex, Claude Code, Grok, AGY, etc.)
/// can invoke `astmora` without manual PATH configuration. Runs off the GUI thread and
/// short-circuits immediately when `PATH` already includes the directory.
fn ensure_windows_cli_in_user_path_async() {
    #[cfg(target_os = "windows")]
    {
        std::thread::spawn(|| {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;

            let Ok(exe) = std::env::current_exe() else {
                return;
            };
            let Some(exe_dir) = exe.parent() else {
                return;
            };
            if !exe_dir.join("astmora.exe").is_file() {
                return;
            }
            let dir_str = exe_dir.to_string_lossy();
            let current_path = std::env::var("PATH").unwrap_or_default();
            if windows_path_env_contains_dir(&current_path, &dir_str) {
                return;
            }

            let ps_script = r#"
$d = ($env:ASTMORA_CLI_DIR).Trim().TrimEnd([char]92)
if (-not $d) { exit 0 }
$k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
if (-not $k) { exit 0 }
try {
    $raw = [string]$k.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    $parts = @($raw -split ';' | Where-Object { $_.Trim() -ne '' })
    if (-not ($parts | Where-Object { $_.Trim().TrimEnd([char]92) -ieq $d })) {
        $k.SetValue('Path', (($parts + $d) -join ';'), [Microsoft.Win32.RegistryValueKind]::ExpandString)
        $sig = '[DllImport("user32.dll", SetLastError=true, CharSet=CharSet.Auto)] public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);'
        $u32 = Add-Type -MemberDefinition $sig -Name 'AstmoraEnvBroadcast' -Namespace 'Win32' -PassThru
        [UIntPtr]$res = [UIntPtr]::Zero
        [void]$u32::SendMessageTimeout([IntPtr]0xffff, 0x001A, [UIntPtr]::Zero, 'Environment', 2, 3000, [ref]$res)
    }
} finally {
    $k.Close()
}
"#;
            let _ = std::process::Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-Command",
                    ps_script,
                ])
                .env("ASTMORA_CLI_DIR", exe_dir)
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        });
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    install_desktop_panic_logger("desktop");
    ensure_windows_cli_in_user_path_async();
    let Some(mut single_guard) = single_instance::SingleInstanceGuard::acquire() else {
        return;
    };
    let bridge = node_bridge::DesktopNodeBridge::new();
    let web_access = web_access::DesktopWebAccess::new(bridge.web_access_config());
    let app = tauri::Builder::default()
        .manage(bridge)
        .manage(web_access)
        .manage(screenshot::ScreenshotCaptureState::default())
        .manage(screen_share::DesktopScreenShareState::default())
        .manage(panel_browser::PanelBrowser::default())
        .manage(tray::TrayState::default())
        .setup(move |app| {
            use tauri::Manager;
            configure_main_webview_media_permissions(app.handle());
            install_macos_menu(app.handle());
            single_guard.start_listener(app.handle().clone());
            // Keep guard alive for the entire process lifetime so the socket is removed on drop.
            app.manage(single_guard);
            tray::setup(app.handle());
            app.state::<node_bridge::DesktopNodeBridge>()
                .attach_app_handle(app.handle().clone());
            // Start/verify the local daemon off the Win32/macOS/GTK GUI thread so the native
            // window event loop and WebView2 initialize immediately without ghost-window freezes.
            app.state::<node_bridge::DesktopNodeBridge>()
                .apply_runtime_services_async();
            let app_for_web = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                // When targeting the local server (Host Mode or Mesh loopback), wait for
                // `DesktopNodeBridge` to report `/health == 200 OK` before probing Web Access,
                // avoiding repeated 1.5s closed-port timeouts on Windows after reinstall.
                let bridge = app_for_web.state::<node_bridge::DesktopNodeBridge>();
                if bridge.expects_local_server() {
                    let _ = bridge.wait_local_server_ready(Duration::from_secs(60)).await;
                }
                let app_for_backend = app_for_web.clone();
                let backend_url = std::sync::Arc::new(move || {
                    app_for_backend
                        .state::<node_bridge::DesktopNodeBridge>()
                        .active_base_url()
                });
                let app_for_local = app_for_web.clone();
                let local_url = std::sync::Arc::new(move || {
                    app_for_local
                        .state::<node_bridge::DesktopNodeBridge>()
                        .local_base_url()
                });
                if web_access::fetch_server_web_access(&local_url()).await.is_none() {
                    app_for_web
                        .state::<web_access::DesktopWebAccess>()
                        .apply_on_startup(app_for_web.clone(), backend_url.clone())
                        .await;
                }

                // Single frontend source of truth: when the local `astmora` server
                // is serving Web Access, attach the main desktop window directly to its live URL so
                // server/frontend updates take effect immediately without recompiling Tauri.
                // Always probe `local_url` (never a remote Mesh loopback tunnel) so Join Mode
                // never reads a remote peer's `/api/web-access` port/token by mistake.
                // Falls back seamlessly to Tauri's embedded `frontendDist` if unavailable.
                for attempt in 0..20u8 {
                    let local_base = local_url();
                    if let Some(live_url) = web_access::resolve_live_workbench_url(&local_base).await {
                        if let Some(main_win) = app_for_web.get_webview_window("main") {
                            let on_bundled = main_win
                                .url()
                                .ok()
                                .map(|u| {
                                    u.scheme() == "tauri"
                                        || u.host_str() == Some("tauri.localhost")
                                })
                                .unwrap_or(true);
                            if on_bundled {
                                match main_win.navigate(live_url.clone()) {
                                    Ok(()) => {
                                        eprintln!(
                                            "astmora desktop: attached main window to live server frontend ({live_url})"
                                        );
                                    }
                                    Err(err) => {
                                        eprintln!(
                                            "astmora desktop: failed to navigate to live frontend ({live_url}): {err}"
                                        );
                                    }
                                }
                            }
                        }
                        break;
                    }
                    if attempt < 19 {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                    }
                }
            });
            panel_browser::prepare_main_overlay(app.handle());
            panel_browser::start_idle_reaper(app.handle().clone());
            let handle = app.handle().clone();
            let live_handle = app.handle().clone();
            if let Err(error) = hotkey::install_desktop_shortcuts(
                move || {
                    spawn_pet_region_screenshot(handle.clone());
                },
                move || {
                    pet::toggle_pet_text_input_sync(&live_handle);
                },
            ) {
                eprintln!("{error}");
            }
            if pet::should_autostart_for(app.handle()) {
                #[cfg(target_os = "linux")]
                native_pet::show(app.handle());
                #[cfg(not(target_os = "linux"))]
                {
                    // Defer creating the secondary WebView2 pet window slightly so the main
                    // workbench window gets uncontested WebView2/COM initialization priority.
                    let pet_handle = app.handle().clone();
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        if pet::should_autostart_for(&pet_handle) {
                            if let Err(err) = pet::create(&pet_handle) {
                                eprintln!("desktop pet autostart skipped: {err}");
                            }
                        }
                    });
                }
            }
            Ok(())
        })
        .on_window_event(pet::on_window_event)
        .invoke_handler(tauri::generate_handler![
            pet::desktop_pet_control,
            pet::desktop_pet_sync_layout,
            pet::get_desktop_pet_state,
            pet::set_desktop_pet_enabled,
            panel_browser::desktop_panel_browser,
            app_launcher::list_local_desktop_apps,
            app_launcher::launch_local_app,
            app_launcher::open_external_url,
            node_bridge::get_desktop_connection_state,
            node_bridge::switch_desktop_connection_mode,
            node_bridge::set_desktop_device_name,
            hosts_store::list_shared_hosts,
            hosts_store::upsert_shared_host,
            hosts_store::remove_shared_host,
            hosts_store::set_active_shared_host,
            web_access::get_desktop_web_access_state,
            web_access::set_desktop_web_access,
            web_access::list_desktop_web_sessions,
            web_access::revoke_desktop_web_session,
            web_access::revoke_all_desktop_web_sessions,
            read_artifact,
            desktop_backend_base_url,
            desktop_notify,
            desktop_focus_main_window,
            desktop_window_control,
            remote_window::open_remote_control_window,
            remote_window::resize_remote_control_window,
            remote_window::set_remote_window_pip_mode,
            remote_window::set_remote_keyboard_grab,
            remote_window::launch_native_rdp,
            live_overlay::open_live_session,
            live_overlay::toggle_live_hud,
            live_overlay::set_live_hud_height,
            live_overlay::trigger_live_voice,
            live_overlay::close_live_session,
            live_overlay::trigger_live_emergency_stop,
            screen_share::start_group_screen_share,
            screen_share::stop_group_screen_share,
            screen_share::request_group_screen_keyframe,
            desktop_capture_screenshot_region,
            desktop_read_clipboard_image,
            tray::desktop_quit_app,
            updater::get_desktop_app_version,
            updater::set_desktop_update_channel,
            capture_and_upload_screenshot,
            screenshot::start_screenshot_capture,
            screenshot::get_screenshot_capture,
            screenshot::complete_screenshot_capture,
            screenshot::cancel_screenshot_capture,
            read_and_upload_clipboard,
            read_clipboard_text,
            write_clipboard_text,
            updater::check_for_update,
            updater::install_update
        ])
        .build(tauri::generate_context!())
        .expect("failed to build Astmora desktop shell");

    app.run(|app_handle, event| match event {
        tauri::RunEvent::Exit => {
            use tauri::Manager;
            #[cfg(target_os = "linux")]
            native_pet::shutdown();
            app_handle
                .state::<web_access::DesktopWebAccess>()
                .shutdown_blocking();
            app_handle
                .state::<screen_share::DesktopScreenShareState>()
                .shutdown();
            app_handle
                .state::<node_bridge::DesktopNodeBridge>()
                .shutdown();
        }
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen {
            has_visible_windows,
            ..
        } => {
            if !has_visible_windows {
                tray::show_main_window(app_handle);
            }
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_small_html_artifact() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("game.html");
        std::fs::write(&path, "<!doctype html><title>game</title>").expect("write fixture");

        let document = load_artifact(path.to_str().expect("utf-8 path")).expect("load artifact");

        assert_eq!(document.title, "game.html");
        assert_eq!(document.mime_type, "text/html");
        assert!(document.content.contains("<title>game</title>"));
        assert_eq!(PathBuf::from(document.path), path.canonicalize().unwrap());
    }

    #[test]
    fn rejects_non_visual_artifact() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("notes.txt");
        std::fs::write(&path, "notes").expect("write fixture");

        let error = load_artifact(path.to_str().expect("utf-8 path"))
            .expect_err("text artifact must be rejected");

        assert!(error.contains("HTML、HTM 和 SVG"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn detects_niri_fractional_scales_and_ignores_integers() {
        let fractional = serde_json::json!({
            "Ok": {
                "FocusedOutput": {
                    "name": "DP-3",
                    "logical": { "width": 2560, "height": 1440, "scale": 1.5 }
                }
            }
        });
        assert_eq!(parse_niri_fractional_scale_from_json(&fractional), Some(1.5));

        let outputs_fractional = serde_json::json!({
            "Ok": {
                "Outputs": {
                    "DP-1": { "logical": { "scale": 1.0 } },
                    "DP-3": { "logical": { "scale": 1.25 } }
                }
            }
        });
        assert_eq!(
            parse_niri_fractional_scale_from_json(&outputs_fractional),
            Some(1.25)
        );

        let integer_only = serde_json::json!({
            "Ok": {
                "Outputs": {
                    "DP-1": { "logical": { "scale": 1.0 } },
                    "DP-2": { "logical": { "scale": 2.0 } }
                }
            }
        });
        assert_eq!(parse_niri_fractional_scale_from_json(&integer_only), None);

        assert_eq!(
            parse_x11_display_unix_socket(":1"),
            Some(PathBuf::from("/tmp/.X11-unix/X1"))
        );
        assert_eq!(
            parse_x11_display_unix_socket(":1.0"),
            Some(PathBuf::from("/tmp/.X11-unix/X1"))
        );
        assert_eq!(parse_x11_display_unix_socket("127.0.0.1:0"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn picks_render_node_of_display_connected_gpu_on_multi_gpu_hosts() {
        let dir = tempfile::tempdir().expect("temp drm root");
        let root = dir.path();

        // Single GPU -> returns None (no override needed)
        std::fs::create_dir_all(root.join("renderD128")).unwrap();
        std::fs::create_dir_all(root.join("card0/card0-DP-1")).unwrap();
        std::fs::create_dir_all(root.join("card0/device/drm/renderD128")).unwrap();
        std::fs::write(root.join("card0/card0-DP-1/status"), "connected\n").unwrap();
        assert_eq!(pick_connected_drm_render_node(root), None);

        // Multi-GPU: card0 disconnected (renderD128), card1 connected (renderD129), card2 iGPU (renderD130)
        std::fs::write(root.join("card0/card0-DP-1/status"), "disconnected\n").unwrap();
        std::fs::create_dir_all(root.join("renderD129")).unwrap();
        std::fs::create_dir_all(root.join("renderD130")).unwrap();
        std::fs::create_dir_all(root.join("card1/card1-DP-3")).unwrap();
        std::fs::create_dir_all(root.join("card1/device/drm/renderD129")).unwrap();
        std::fs::write(root.join("card1/card1-DP-3/status"), "connected\n").unwrap();
        let picked = pick_connected_drm_render_node(root);
        assert_eq!(picked, Some(PathBuf::from("/dev/dri/renderD129")));

        let rank_secondary = build_gst_va_rank_for_render_node(root, Path::new("/dev/dri/renderD129"))
            .expect("secondary renderD129 rank");
        assert!(rank_secondary.contains("varenderD129h264dec:MAX"));
        assert!(rank_secondary.contains("vah264dec:NONE"));
        assert!(rank_secondary.contains("varenderD130h264dec:NONE"));
        assert!(rank_secondary.contains("vulkanh264dec:NONE"));

        let rank_primary = build_gst_va_rank_for_render_node(root, Path::new("/dev/dri/renderD128"))
            .expect("primary renderD128 rank");
        assert!(rank_primary.contains("vah264dec:MAX"));
        assert!(rank_primary.contains("varenderD129h264dec:NONE"));
        assert!(rank_primary.contains("varenderD130h264dec:NONE"));
    }

    #[test]
    fn windows_path_env_contains_dir_matches_case_and_trailing_slashes() {
        let sample = r#"C:\Windows\System32;"C:\Users\Might\AppData\Local\Programs\Astmora\";C:\Tools"#;
        assert!(windows_path_env_contains_dir(
            sample,
            r"c:\users\might\appdata\local\programs\astmora"
        ));
        assert!(windows_path_env_contains_dir(
            sample,
            r"C:\Users\Might\AppData\Local\Programs\Astmora\"
        ));
        assert!(!windows_path_env_contains_dir(
            sample,
            r"C:\Users\Might\AppData\Local\Programs\Other"
        ));
    }
}
