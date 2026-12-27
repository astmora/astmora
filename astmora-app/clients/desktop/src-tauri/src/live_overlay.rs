use std::{sync::OnceLock, time::Duration};

use serde_json::{json, Value};
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalSize, Position, Size,
    WebviewUrl, WebviewWindowBuilder,
};

use crate::percent_encode_query;

pub const LIVE_OVERLAY_LABEL: &str = "live-overlay";
pub const LIVE_HUD_LABEL: &str = "live-hud";

static LIVE_HUD_OP_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

fn live_hud_lock() -> &'static tokio::sync::Mutex<()> {
    LIVE_HUD_OP_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

const HUD_LOGICAL_WIDTH: f64 = 660.0;
const HUD_LOGICAL_HEIGHT: f64 = 104.0;
const HUD_EXPANDED_LOGICAL_HEIGHT: f64 = 196.0;
const HUD_TOP_MARGIN_LOGICAL: f64 = 12.0;

pub(crate) fn build_live_query(kind_flag: &str, device_id: &str, mode: Option<&str>) -> String {
    let clean_dev = {
        let trimmed = device_id.trim();
        if trimmed.is_empty() {
            "local"
        } else {
            trimmed
        }
    };
    let mut query = format!(
        "index.html?{kind_flag}=1&deviceId={}",
        percent_encode_query(clean_dev)
    );
    if let Some(m) = mode.map(str::trim).filter(|s| !s.is_empty()) {
        query.push_str("&mode=");
        query.push_str(&percent_encode_query(m));
    }
    query
}

pub(crate) fn resolve_live_webview_url(app: &AppHandle, query: &str) -> WebviewUrl {
    // In release/custom-protocol builds, always serve the Live HUD from the desktop app's own
    // embedded bundle so UI & assets never lag behind a separately deployed server binary.
    if cfg!(feature = "custom-protocol") {
        let mut full = query.to_owned();
        if let Some(bridge) = app.try_state::<crate::node_bridge::DesktopNodeBridge>() {
            let base = bridge.active_base_url();
            let clean = base.trim().trim_end_matches('/');
            if !clean.is_empty() {
                full.push_str("&server=");
                full.push_str(&percent_encode_query(clean));
            }
        }
        return WebviewUrl::App(full.into());
    }
    app.get_webview_window("main")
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
        .unwrap_or_else(|| WebviewUrl::App(query.into()))
}

pub(crate) fn hud_top_center_position(
    work_pos: PhysicalPosition<i32>,
    work_size: PhysicalSize<u32>,
    hud_size: PhysicalSize<u32>,
    top_margin_px: i32,
) -> PhysicalPosition<i32> {
    let avail_w = work_size.width as i32;
    let avail_h = work_size.height as i32;
    let hud_w = hud_size.width as i32;
    let hud_h = hud_size.height as i32;

    let min_x = work_pos.x;
    let max_x = work_pos.x.saturating_add((avail_w - hud_w).max(0));
    let min_y = work_pos.y;
    let max_y = work_pos.y.saturating_add((avail_h - hud_h).max(0));

    let desired_x = work_pos.x.saturating_add((avail_w - hud_w) / 2);
    let desired_y = work_pos.y.saturating_add(top_margin_px.max(0));

    PhysicalPosition::new(desired_x.clamp(min_x, max_x), desired_y.clamp(min_y, max_y))
}

fn target_monitor(app: &AppHandle) -> Option<tauri::Monitor> {
    app.get_webview_window("main")
        .and_then(|w| w.current_monitor().ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten())
}

#[cfg(not(target_os = "linux"))]
fn ensure_live_overlay_window(app: &AppHandle, device_id: &str) -> Result<(), String> {
    let monitor = target_monitor(app);
    if let Some(existing) = app.get_webview_window(LIVE_OVERLAY_LABEL) {
        if let Some(ref m) = monitor {
            let _ = existing.set_position(Position::Physical(*m.position()));
            let _ = existing.set_size(Size::Physical(*m.size()));
        }
        let _ = existing.show();
        let _ = existing.set_ignore_cursor_events(true);
        return Ok(());
    }

    let query = build_live_query("live_overlay", device_id, None);
    let url = resolve_live_webview_url(app, &query);
    let (lw, lh) = monitor
        .as_ref()
        .map(|m| {
            let scale = m.scale_factor().max(0.5);
            let sz = m.size();
            (f64::from(sz.width) / scale, f64::from(sz.height) / scale)
        })
        .unwrap_or((1920.0, 1080.0));

    let win = WebviewWindowBuilder::new(app, LIVE_OVERLAY_LABEL, url)
        .title("Astmora Live Overlay")
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focusable(false)
        .focused(false)
        .visible(false)
        .inner_size(lw, lh)
        .build()
        .map_err(|e| format!("创建 Live 透明叠加层窗口失败：{e}"))?;

    if let Some(ref m) = monitor {
        let _ = win.set_position(Position::Physical(*m.position()));
        let _ = win.set_size(Size::Physical(*m.size()));
    }
    let _ = win.set_focusable(false);
    // Show before setting cursor-ignore: on GTK/Wayland (`tao`), `set_ignore_cursor_events(true)`
    // unwraps `gtk_window.window()` which is `None` until the window is realized/shown.
    win.show()
        .map_err(|e| format!("显示 Live 透明叠加层窗口失败：{e}"))?;
    win.set_ignore_cursor_events(true)
        .map_err(|e| format!("设置 Live 叠加层鼠标穿透失败：{e}"))?;
    Ok(())
}

fn ensure_live_hud_window(
    app: &AppHandle,
    device_id: &str,
    mode: Option<&str>,
) -> Result<(), String> {
    let monitor = target_monitor(app);
    let xw_scale = crate::linux_xwayland_ui_scale();
    let hud_w = (HUD_LOGICAL_WIDTH * xw_scale).round();
    let hud_h = (HUD_LOGICAL_HEIGHT * xw_scale).round();
    let hud_margin = HUD_TOP_MARGIN_LOGICAL * xw_scale;
    if let Some(existing) = app.get_webview_window(LIVE_HUD_LABEL) {
        if let Some(ref m) = monitor {
            let area = m.work_area();
            let scale = m.scale_factor().max(0.5);
            let hud_phys = LogicalSize::new(hud_w, hud_h).to_physical::<u32>(scale);
            let pos = hud_top_center_position(
                area.position,
                area.size,
                hud_phys,
                (hud_margin * scale) as i32,
            );
            let _ = existing.set_position(Position::Physical(pos));
        }
        let _ = existing.show();
        let _ = existing.unminimize();
        let _ = existing.set_focus();
        let _ = existing.emit(
            "live://session-updated",
            json!({
                "deviceId": device_id,
                "mode": mode,
            }),
        );
        return Ok(());
    }

    let query = build_live_query("live_hud", device_id, mode);
    let url = resolve_live_webview_url(app, &query);
    let mut builder = WebviewWindowBuilder::new(app, LIVE_HUD_LABEL, url)
        .title("Astmora Live HUD")
        .decorations(false)
        .transparent(!cfg!(target_os = "linux"))
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .inner_size(hud_w, hud_h)
        .focused(true)
        .visible(false);

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder
            .icon(icon)
            .map_err(|e| format!("设置 Live HUD 图标失败：{e}"))?;
    }

    let win = match builder.build() {
        Ok(win) => win,
        Err(err) => {
            // Defensive recovery if a racing caller created `live-hud` in the meantime.
            if let Some(existing) = app.get_webview_window(LIVE_HUD_LABEL) {
                let _ = existing.show();
                let _ = existing.unminimize();
                let _ = existing.set_focus();
                return Ok(());
            }
            return Err(format!("创建 Live HUD 悬浮窗失败：{err}"));
        }
    };

    if let Some(ref m) = monitor {
        let area = m.work_area();
        let scale = m.scale_factor().max(0.5);
        let hud_phys = LogicalSize::new(hud_w, hud_h).to_physical::<u32>(scale);
        let pos = hud_top_center_position(
            area.position,
            area.size,
            hud_phys,
            (hud_margin * scale) as i32,
        );
        let _ = win.set_position(Position::Physical(pos));
    }
    win.show()
        .map_err(|e| format!("显示 Live HUD 悬浮窗失败：{e}"))?;
    let _ = win.set_focus();
    Ok(())
}

#[tauri::command]
pub async fn open_live_session(
    app: AppHandle,
    device_id: Option<String>,
    mode: Option<String>,
) -> Result<Value, String> {
    let _guard = live_hud_lock().lock().await;
    let dev = device_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("local")
        .to_owned();
    // On Linux (Wayland/XWayland + WebKitGTK), fullscreen transparent WebViews render as an opaque
    // black sheet covering the monitor; native_pet already renders true native Wayland overlays.
    #[cfg(not(target_os = "linux"))]
    ensure_live_overlay_window(&app, &dev)?;
    ensure_live_hud_window(&app, &dev, mode.as_deref())?;
    Ok(json!({
        "ok": true,
        "device_id": dev,
        "mode": mode,
        "overlay_label": LIVE_OVERLAY_LABEL,
        "hud_label": LIVE_HUD_LABEL,
    }))
}

#[tauri::command]
pub async fn set_live_hud_height(
    app: AppHandle,
    height: Option<f64>,
    expanded: Option<bool>,
) -> Result<(), String> {
    let Some(win) = app.get_webview_window(LIVE_HUD_LABEL) else {
        return Ok(());
    };
    let xw_scale = crate::linux_xwayland_ui_scale();
    let hud_w = (HUD_LOGICAL_WIDTH * xw_scale).round();
    let base_h = match height {
        Some(h) if h.is_finite() => h.clamp(HUD_LOGICAL_HEIGHT, 440.0),
        _ => {
            if expanded.unwrap_or(false) {
                HUD_EXPANDED_LOGICAL_HEIGHT
            } else {
                HUD_LOGICAL_HEIGHT
            }
        }
    };
    let hud_h = (base_h * xw_scale).round();
    let _ = win.set_size(Size::Logical(LogicalSize::new(hud_w, hud_h)));
    Ok(())
}

#[tauri::command]
pub async fn trigger_live_voice(app: AppHandle) -> Result<bool, String> {
    #[cfg(target_os = "linux")]
    {
        crate::native_pet::toggle_voice(&app);
        return Ok(true);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        Ok(false)
    }
}

#[tauri::command]
pub async fn close_live_session(app: AppHandle) -> Result<(), String> {
    let _guard = live_hud_lock().lock().await;
    if let Some(hud) = app.get_webview_window(LIVE_HUD_LABEL) {
        let _ = hud.hide();
    }
    if let Some(overlay) = app.get_webview_window(LIVE_OVERLAY_LABEL) {
        let _ = overlay.hide();
    }
    Ok(())
}

#[tauri::command]
pub async fn toggle_live_hud(app: AppHandle) -> Result<bool, String> {
    let _guard = live_hud_lock().lock().await;
    let visible = app
        .get_webview_window(LIVE_HUD_LABEL)
        .is_some_and(|w| w.is_visible().unwrap_or(false));
    if visible {
        if let Some(hud) = app.get_webview_window(LIVE_HUD_LABEL) {
            let _ = hud.hide();
        }
        if let Some(overlay) = app.get_webview_window(LIVE_OVERLAY_LABEL) {
            let _ = overlay.hide();
        }
        Ok(false)
    } else {
        #[cfg(not(target_os = "linux"))]
        ensure_live_overlay_window(&app, "local")?;
        ensure_live_hud_window(&app, "local", None)?;
        Ok(true)
    }
}

pub fn toggle_live_hud_sync(app: &AppHandle) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(err) = toggle_live_hud(handle).await {
            eprintln!("astmora live toggle error: {err}");
        }
    });
}

#[tauri::command]
pub async fn trigger_live_emergency_stop(
    app: AppHandle,
    bridge: tauri::State<'_, crate::node_bridge::DesktopNodeBridge>,
    device_id: Option<String>,
) -> Result<Value, String> {
    let _ = astmora_control::execute_local_action(
        "desktop.control",
        &json!({ "mode": "release_inputs" }),
        false,
    )
    .await;

    let base_url = bridge.active_base_url();
    let trimmed_base = base_url.trim().trim_end_matches('/');
    let mut remote_result = Value::Null;
    if !trimmed_base.is_empty() {
        let url = format!("{trimmed_base}/api/live-control/emergency-stop");
        let payload = json!({
            "device_id": device_id.as_deref().unwrap_or("local"),
            "reason": "桌面端紧急停止（Esc×2）",
        });
        if let Ok(client) = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
        {
            if let Ok(resp) = client.post(url).json(&payload).send().await {
                if let Ok(val) = resp.json::<Value>().await {
                    remote_result = val;
                }
            }
        }
    }

    let _ = app.emit("live://emergency-stop", json!({ "ok": true }));
    Ok(json!({
        "ok": true,
        "released_local_inputs": true,
        "server": remote_result,
    }))
}

pub fn trigger_live_emergency_stop_sync(app: &AppHandle) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = astmora_control::execute_local_action(
            "desktop.control",
            &json!({ "mode": "release_inputs" }),
            false,
        )
        .await;
        if let Some(bridge) = handle.try_state::<crate::node_bridge::DesktopNodeBridge>() {
            let trimmed_base = bridge.active_base_url().trim().trim_end_matches('/').to_owned();
            if !trimmed_base.is_empty() {
                let url = format!("{trimmed_base}/api/live-control/emergency-stop");
                let payload = json!({
                    "device_id": "local",
                    "reason": "Astmora 智能中枢紧急停止（Esc×2）",
                });
                if let Ok(client) = reqwest::Client::builder()
                    .timeout(Duration::from_secs(2))
                    .build()
                {
                    let _ = client.post(url).json(&payload).send().await;
                }
            }
        }
        let _ = handle.emit("live://emergency-stop", json!({ "ok": true }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_live_query_with_escaped_params() {
        assert_eq!(
            build_live_query("live_overlay", "", None),
            "index.html?live_overlay=1&deviceId=local"
        );
        assert_eq!(
            build_live_query("live_hud", "node 1/a", Some("guide")),
            "index.html?live_hud=1&deviceId=node%201%2Fa&mode=guide"
        );
    }

    #[test]
    fn hud_top_center_clamps_within_work_area() {
        let pos = hud_top_center_position(
            PhysicalPosition::new(-1920, 32),
            PhysicalSize::new(1920, 1048),
            PhysicalSize::new(640, 196),
            12,
        );
        assert_eq!(pos, PhysicalPosition::new(-1280, 44));

        // Tiny monitor does not underflow or go out of bounds
        let small = hud_top_center_position(
            PhysicalPosition::new(10, 20),
            PhysicalSize::new(400, 300),
            PhysicalSize::new(640, 196),
            12,
        );
        assert_eq!(small, PhysicalPosition::new(10, 32));
    }
}
