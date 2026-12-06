use std::{collections::HashMap, path::PathBuf, sync::Mutex};

#[cfg(target_os = "windows")]
use std::sync::atomic::{AtomicU64, Ordering};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager, State};

use crate::{platform, upload_local_attachment};

const OVERLAY_LABEL: &str = "screenshot-overlay";
const SCREENSHOT_COMPLETED_EVENT: &str = "desktop://screenshot-completed";
const SCREENSHOT_CANCELLED_EVENT: &str = "desktop://screenshot-cancelled";

#[derive(Debug, Clone)]
struct PendingCapture {
    path: PathBuf,
    session_id: String,
    image_width: u32,
    image_height: u32,
}

#[derive(Default)]
pub struct ScreenshotCaptureState {
    #[cfg(target_os = "windows")]
    next_id: AtomicU64,
    pending: Mutex<HashMap<String, PendingCapture>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScreenshotCapturePayload {
    capture_id: String,
    image_data_url: String,
    image_width: u32,
    image_height: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub struct ScreenshotSelection {
    x_ratio: f64,
    y_ratio: f64,
    width_ratio: f64,
    height_ratio: f64,
}

fn restore_main_window(app: &tauri::AppHandle) {
    // A panel site view shares this window, so it is no longer only a WebviewWindow.
    if let Some(main) = app.get_window("main") {
        let _ = main.show();
        let _ = main.unminimize();
        let _ = main.set_focus();
    }
}

fn close_overlay(app: &tauri::AppHandle) {
    if let Some(overlay) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = overlay.close();
    }
}

#[cfg(target_os = "windows")]
fn remove_pending_capture(state: &ScreenshotCaptureState, capture_id: &str) {
    let removed = state
        .pending
        .lock()
        .ok()
        .and_then(|mut pending| pending.remove(capture_id));
    if let Some(capture) = removed {
        let _ = std::fs::remove_file(capture.path);
    }
}

#[tauri::command]
pub async fn start_screenshot_capture(
    app: tauri::AppHandle,
    state: State<'_, ScreenshotCaptureState>,
    session_id: String,
) -> Result<String, String> {
    #[cfg(not(target_os = "windows"))]
    let _ = &state;

    #[cfg(target_os = "windows")]
    {
        use tauri::{PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};

        close_overlay(&app);
        let main = app
            .get_window("main")
            .ok_or_else(|| "桌面主窗口不存在".to_string())?;
        let monitor = main
            .current_monitor()
            .map_err(|error| format!("读取当前显示器失败：{error}"))?
            .or(app
                .primary_monitor()
                .map_err(|error| format!("读取主显示器失败：{error}"))?)
            .ok_or_else(|| "未检测到可截图的显示器".to_string())?;
        let monitor_position = *monitor.position();
        let monitor_size = *monitor.size();
        main.hide()
            .map_err(|error| format!("隐藏主窗口失败：{error}"))?;

        let capture_result = match tauri::async_runtime::spawn_blocking(move || {
            std::thread::sleep(std::time::Duration::from_millis(180));
            platform::capture_monitor_background(
                monitor_position.x.saturating_add(1),
                monitor_position.y.saturating_add(1),
            )
        })
        .await
        {
            Ok(result) => result,
            Err(error) => {
                restore_main_window(&app);
                return Err(format!("截图任务失败：{error}"));
            }
        };
        let captured = match capture_result {
            Ok(captured) => captured,
            Err(error) => {
                restore_main_window(&app);
                return Err(error);
            }
        };

        let capture_id = format!(
            "capture{}",
            state.next_id.fetch_add(1, Ordering::Relaxed) + 1
        );
        match state.pending.lock() {
            Ok(mut pending) => pending.insert(
                capture_id.clone(),
                PendingCapture {
                    path: captured.path,
                    session_id,
                    image_width: captured.width,
                    image_height: captured.height,
                },
            ),
            Err(_) => {
                let _ = std::fs::remove_file(captured.path);
                restore_main_window(&app);
                return Err("截图会话状态异常".to_string());
            }
        };

        let url = WebviewUrl::App(
            format!("index.html?screenshot_overlay=1&capture_id={capture_id}").into(),
        );
        let overlay = match WebviewWindowBuilder::new(&app, OVERLAY_LABEL, url)
            .title("Astmora 截图")
            .decorations(false)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .closable(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(false)
            .visible(false)
            .build()
        {
            Ok(overlay) => overlay,
            Err(error) => {
                remove_pending_capture(&state, &capture_id);
                restore_main_window(&app);
                return Err(format!("打开截图遮罩失败：{error}"));
            }
        };
        let prepare_result = (|| -> Result<(), String> {
            overlay
                .set_position(PhysicalPosition::new(
                    monitor_position.x,
                    monitor_position.y,
                ))
                .map_err(|error| format!("定位截图遮罩失败：{error}"))?;
            overlay
                .set_size(PhysicalSize::new(monitor_size.width, monitor_size.height))
                .map_err(|error| format!("设置截图遮罩尺寸失败：{error}"))?;
            overlay
                .show()
                .map_err(|error| format!("显示截图遮罩失败：{error}"))?;
            overlay
                .set_focus()
                .map_err(|error| format!("聚焦截图遮罩失败：{error}"))?;
            Ok(())
        })();
        if let Err(error) = prepare_result {
            remove_pending_capture(&state, &capture_id);
            close_overlay(&app);
            restore_main_window(&app);
            return Err(error);
        }
        return Ok(capture_id);
    }

    #[cfg(not(target_os = "windows"))]
    {
        let path = tauri::async_runtime::spawn_blocking(platform::capture_region_interactive)
            .await
            .map_err(|error| format!("截图任务失败：{error}"))??;
        if let Some(path) = path {
            let attachment = upload_local_attachment(&path, &session_id).await?;
            app.emit_to("main", SCREENSHOT_COMPLETED_EVENT, attachment)
                .map_err(|error| format!("返回截图附件失败：{error}"))?;
        } else {
            app.emit_to("main", SCREENSHOT_CANCELLED_EVENT, ())
                .map_err(|error| format!("返回截图取消状态失败：{error}"))?;
        }
        Ok("system-capture".into())
    }
}

#[tauri::command]
pub async fn get_screenshot_capture(
    state: State<'_, ScreenshotCaptureState>,
    capture_id: String,
) -> Result<ScreenshotCapturePayload, String> {
    let capture = state
        .pending
        .lock()
        .map_err(|_| "截图会话状态异常".to_string())?
        .get(&capture_id)
        .cloned()
        .ok_or_else(|| "截图会话已结束".to_string())?;
    let bytes = tokio::fs::read(&capture.path)
        .await
        .map_err(|error| format!("读取截图背景失败：{error}"))?;
    Ok(ScreenshotCapturePayload {
        capture_id,
        image_data_url: format!("data:image/png;base64,{}", STANDARD.encode(bytes)),
        image_width: capture.image_width,
        image_height: capture.image_height,
    })
}

#[tauri::command]
pub async fn complete_screenshot_capture(
    app: tauri::AppHandle,
    state: State<'_, ScreenshotCaptureState>,
    capture_id: String,
    selection: ScreenshotSelection,
) -> Result<(), String> {
    #[cfg(not(target_os = "windows"))]
    let _ = &selection;

    let capture = state
        .pending
        .lock()
        .map_err(|_| "截图会话状态异常".to_string())?
        .get(&capture_id)
        .cloned()
        .ok_or_else(|| "截图会话已结束".to_string())?;

    #[cfg(target_os = "windows")]
    let cropped_path = {
        let source = capture.path.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let path = platform::crop_screenshot(
                &source,
                selection.x_ratio,
                selection.y_ratio,
                selection.width_ratio,
                selection.height_ratio,
            )?;
            let _ = platform::copy_png_to_clipboard(&path);
            Ok::<PathBuf, String>(path)
        })
        .await
        .map_err(|error| format!("裁剪截图失败：{error}"))??
    };

    #[cfg(not(target_os = "windows"))]
    let cropped_path = capture.path.clone();

    let attachment = upload_local_attachment(&cropped_path, &capture.session_id).await?;
    state
        .pending
        .lock()
        .map_err(|_| "截图会话状态异常".to_string())?
        .remove(&capture_id);
    let _ = std::fs::remove_file(capture.path);
    app.emit_to("main", SCREENSHOT_COMPLETED_EVENT, attachment)
        .map_err(|error| format!("返回截图附件失败：{error}"))?;
    restore_main_window(&app);
    close_overlay(&app);
    Ok(())
}

#[tauri::command]
pub fn cancel_screenshot_capture(
    app: tauri::AppHandle,
    state: State<'_, ScreenshotCaptureState>,
    capture_id: String,
) -> Result<(), String> {
    let removed = state
        .pending
        .lock()
        .map_err(|_| "截图会话状态异常".to_string())?
        .remove(&capture_id);
    if let Some(capture) = removed {
        let _ = std::fs::remove_file(capture.path);
    }
    app.emit_to("main", SCREENSHOT_CANCELLED_EVENT, ())
        .map_err(|error| format!("返回截图取消状态失败：{error}"))?;
    restore_main_window(&app);
    close_overlay(&app);
    Ok(())
}
