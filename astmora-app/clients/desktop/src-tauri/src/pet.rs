use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize,
    Size, Url, Webview, WebviewUrl, WebviewWindow, WebviewWindowBuilder, Window,
    menu::MenuBuilder,
};

const PET_PAGE: &str = "pet.html";
const WIDTH_COMPACT: f64 = 232.0;
const HEIGHT_COMPACT: f64 = 268.0;
const WIDTH_EXPANDED: f64 = 588.0;
const HEIGHT_EXPANDED: f64 = 368.0;
const WING_SHIFT_X: f64 = WIDTH_EXPANDED - WIDTH_COMPACT;
const WING_SHIFT_Y: f64 = HEIGHT_EXPANDED - HEIGHT_COMPACT;

#[cfg_attr(target_os = "linux", allow(dead_code))]
static PET_WING_EXPANDED: AtomicBool = AtomicBool::new(false);
#[cfg_attr(target_os = "linux", allow(dead_code))]
static PET_WING_LEFT: AtomicBool = AtomicBool::new(true);

pub fn should_autostart() -> bool {
    !matches!(
        std::env::var("ASTMORA_SHOW_PET").as_deref(),
        Ok("0" | "false" | "FALSE" | "no" | "NO")
    )
}

pub fn should_autostart_for(app: &AppHandle) -> bool {
    if let Ok(raw) = std::env::var("ASTMORA_SHOW_PET") {
        let trimmed = raw.trim();
        if matches!(trimmed.to_ascii_lowercase().as_str(), "1" | "true" | "yes") {
            return true;
        }
        if matches!(trimmed.to_ascii_lowercase().as_str(), "0" | "false" | "no") {
            return false;
        }
    }
    app.try_state::<crate::node_bridge::DesktopNodeBridge>()
        .map(|b| b.pet_config().enabled)
        .unwrap_or_else(should_autostart)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DesktopPetStateView {
    pub enabled: bool,
    pub visible: bool,
    pub native: bool,
}

#[derive(Debug, Deserialize)]
pub struct SetDesktopPetInput {
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PetAction {
    Show,
    Hide,
    OpenWorkbench,
    TogglePip,
    ToggleLiveHud,
    ExpandWing,
    CollapseWing,
    Screenshot,
    EmergencyStop,
    Menu,
    Drag,
    Quit,
}

fn is_trusted_pet_origin(url: &Url) -> bool {
    let scheme = url.scheme();
    let host = url.host_str().unwrap_or("");
    if (scheme == "tauri" && matches!(host, "localhost" | "tauri.localhost") && url.port().is_none())
        || (matches!(scheme, "http" | "https") && host == "tauri.localhost" && url.port().is_none())
    {
        return true;
    }
    scheme == "http" && host == "localhost" && url.port() == Some(3000)
}

fn is_trusted_main_live_origin(url: &Url) -> bool {
    url.scheme() == "http"
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1"))
        && url.port().is_some()
}

fn is_safe_main_query(url: &Url) -> bool {
    url.query_pairs().all(|(k, v)| {
        let lower_k = k.to_ascii_lowercase();
        let lower_v = v.trim().to_ascii_lowercase();
        !matches!(lower_k.as_str(), "redirect" | "next" | "url" | "return_to")
            && !lower_v.starts_with("http://")
            && !lower_v.starts_with("https://")
            && !lower_v.starts_with("javascript:")
            && !lower_v.starts_with("data:")
    })
}

fn is_safe_main_path(path: &str) -> bool {
    if !path.starts_with('/') || path.len() > 240 {
        return false;
    }
    let lower = path.to_ascii_lowercase();
    if lower == "/" || lower == "/index.html" {
        return true;
    }
    if lower.contains("..")
        || lower.contains("%2e%2e")
        || lower.ends_with(".html")
        || lower.ends_with(".htm")
        || lower.ends_with(".svg")
    {
        return false;
    }
    let first_seg = lower.trim_start_matches('/').split('/').next().unwrap_or("");
    matches!(
        first_seg,
        "home"
            | "apps"
            | "ext"
            | "contacts"
            | "credentials"
            | "plugins"
            | "library"
            | "world"
            | "remote-control"
            | "devices"
            | "settings"
            | "files"
            | "kanban"
            | "projects"
            | "board"
    )
}

fn trusted_page(label: &str, url: &Url) -> bool {
    let origin_ok = is_trusted_pet_origin(url) || (label == "main" && is_trusted_main_live_origin(url));
    origin_ok
        && url.username().is_empty()
        && url.password().is_none()
        && match label {
            "main" => is_safe_main_path(url.path()) && is_safe_main_query(url),
            "pet" => url.query().is_none() && url.path() == "/pet.html",
            _ => false,
        }
}

pub(crate) fn is_trusted_pet_caller(label: &str, url: &Url) -> bool {
    label == "pet" && trusted_page(label, url)
}

fn check_caller(label: &str, url: &Url, action: PetAction) -> Result<(), String> {
    let allowed = match label {
        "main" => matches!(
            action,
            PetAction::Show | PetAction::Hide | PetAction::TogglePip
        ),
        "pet" => true,
        _ => false,
    };
    if !trusted_page(label, url) || !allowed {
        return Err("桌宠命令来源或动作不匹配".into());
    }
    Ok(())
}

// Physical coordinates support scaled displays and monitors left of the primary.
fn clamped_position(
    desired: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    origin: PhysicalPosition<i32>,
    area: PhysicalSize<u32>,
) -> PhysicalPosition<i32> {
    let right = origin
        .x
        .saturating_add(area.width.saturating_sub(size.width) as i32);
    let bottom = origin
        .y
        .saturating_add(area.height.saturating_sub(size.height) as i32);
    PhysicalPosition::new(
        desired.x.clamp(origin.x, right),
        desired.y.clamp(origin.y, bottom),
    )
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn create(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    if let Some(window) = app.get_webview_window("pet") {
        return Ok(window);
    }
    let window =
        WebviewWindowBuilder::new(app, "pet", WebviewUrl::App(PET_PAGE.into()))
            .title("Astmora 智能中枢")
            .inner_size(WIDTH_COMPACT, HEIGHT_COMPACT)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .resizable(false)
            .maximizable(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .visible(false)
            .focused(false)
            .on_navigation(|url| trusted_page("pet", url))
            .on_menu_event(|window, event| {
                if let Err(error) = menu_action(window.app_handle(), event.id().as_ref()) {
                    eprintln!("desktop pet menu: {error}");
                }
            })
            .build()?;
    PET_WING_EXPANDED.store(false, Ordering::Release);
    PET_WING_LEFT.store(true, Ordering::Release);
    if let Some(monitor) = window.current_monitor()?.or(window.primary_monitor()?) {
        let area = monitor.work_area();
        let size = LogicalSize::new(WIDTH_COMPACT, HEIGHT_COMPACT).to_physical(monitor.scale_factor());
        let desired = PhysicalPosition::new(
            area.position.x + area.size.width as i32 - size.width as i32 - 20,
            area.position.y + area.size.height as i32 - size.height as i32 - 20,
        );
        window.set_position(clamped_position(desired, size, area.position, area.size))?;
    }
    window.show()?;
    Ok(window)
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn resolve_wing_left_for(window: &Window, expanded: bool, prev_left: bool) -> bool {
    let Ok(pos) = window.outer_position() else {
        return prev_left;
    };
    let Ok(Some(monitor)) = window.current_monitor().or_else(|_| window.primary_monitor()) else {
        return prev_left;
    };
    let area = monitor.work_area();
    let scale = monitor.scale_factor().max(0.5);
    let robot_offset_logical = if expanded && prev_left {
        WING_SHIFT_X + WIDTH_COMPACT * 0.5
    } else {
        WIDTH_COMPACT * 0.5
    };
    let robot_cx = pos.x as f64 + robot_offset_logical * scale;
    let mid_x = area.position.x as f64 + area.size.width as f64 * 0.5;
    let hyst = 40.0 * scale;
    if prev_left {
        robot_cx >= mid_x - hyst
    } else {
        robot_cx > mid_x + hyst
    }
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn set_pet_wing_expanded(window: &Window, expand: bool) -> tauri::Result<()> {
    let was_expanded = PET_WING_EXPANDED.load(Ordering::Acquire);
    let prev_left = PET_WING_LEFT.load(Ordering::Acquire);
    let wing_left = resolve_wing_left_for(window, was_expanded, prev_left);
    PET_WING_LEFT.store(wing_left, Ordering::Release);
    let _ = window.emit("pet-wing-side", if wing_left { "left" } else { "right" });

    if was_expanded == expand {
        return Ok(());
    }

    let (target_w, target_h) = if expand {
        (WIDTH_EXPANDED, HEIGHT_EXPANDED)
    } else {
        (WIDTH_COMPACT, HEIGHT_COMPACT)
    };
    if let (Ok(pos), Ok(Some(monitor))) = (
        window.outer_position(),
        window.current_monitor().or_else(|_| window.primary_monitor()),
    ) {
        let area = monitor.work_area();
        let scale = monitor.scale_factor().max(0.5);
        let shift_x = (WING_SHIFT_X * scale).round() as i32;
        let shift_y = (WING_SHIFT_Y * scale).round() as i32;
        let target_phys = LogicalSize::new(target_w, target_h).to_physical::<u32>(scale);
        let desired_x = if expand {
            if wing_left {
                pos.x.saturating_sub(shift_x)
            } else {
                pos.x
            }
        } else if prev_left {
            pos.x.saturating_add(shift_x)
        } else {
            pos.x
        };
        let desired_y = if expand {
            pos.y.saturating_sub(shift_y)
        } else {
            pos.y.saturating_add(shift_y)
        };
        let next_pos = clamped_position(
            PhysicalPosition::new(desired_x, desired_y),
            target_phys,
            area.position,
            area.size,
        );
        if expand {
            let _ = window.set_position(next_pos);
            let _ = window.set_size(Size::Logical(LogicalSize::new(target_w, target_h)));
        } else {
            let _ = window.set_size(Size::Logical(LogicalSize::new(target_w, target_h)));
            let _ = window.set_position(next_pos);
        }
    } else {
        let _ = window.set_size(Size::Logical(LogicalSize::new(target_w, target_h)));
    }
    PET_WING_EXPANDED.store(expand, Ordering::Release);
    Ok(())
}

pub fn toggle_pet_text_input_sync(app: &AppHandle) {
    #[cfg(target_os = "linux")]
    {
        crate::native_pet::toggle_text_input(app);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            let pet = match handle.get_webview_window("pet") {
                Some(w) => w,
                None => match create(&handle) {
                    Ok(w) => w,
                    Err(err) => {
                        eprintln!("desktop pet text input wake failed: {err}");
                        return;
                    }
                },
            };
            let _ = pet.unminimize();
            let _ = pet.show();
            let _ = pet.set_focus();
            let _ = pet.emit("pet-toggle-text-input", ());
        });
    }
}

fn open_workbench(app: &AppHandle) -> tauri::Result<()> {
    // A panel site view shares this window, so it is no longer only a WebviewWindow.
    if let Some(main) = app.get_window("main") {
        main.show()?;
        main.unminimize()?;
        main.set_focus()?;
    }
    Ok(())
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn toggle_pip_webview(app: &AppHandle) {
    let mut closed_any = false;
    for (label, win) in app.webview_windows() {
        if label.starts_with("remote-pip-") {
            let _ = win.close();
            closed_any = true;
        }
    }
    if closed_any {
        return;
    }
    let handle = app.clone();
    let is_remote = app
        .try_state::<crate::node_bridge::DesktopNodeBridge>()
        .is_some_and(|b| b.is_remote_server_mode());
    let display = if is_remote {
        Some("ISO-X11".to_owned())
    } else {
        Some("auto".to_owned())
    };
    let title = if is_remote {
        "隔离屏".to_owned()
    } else {
        "本机屏幕".to_owned()
    };
    tauri::async_runtime::spawn(async move {
        let _ = crate::remote_window::open_remote_control_window(
            handle,
            "local".to_owned(),
            Some(title),
            Some(false),
            None,
            Some("control".to_owned()),
            display,
            Some(0),
            Some(true),
            Some(false),
            Some(true),
            Some(false),
        )
        .await;
    });
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn menu_action(app: &AppHandle, id: &str) -> tauri::Result<()> {
    match id {
        "pet:pip" => toggle_pip_webview(app),
        "pet:screenshot" => {
            crate::spawn_pet_region_screenshot(app.clone());
        }
        "pet:hud" => toggle_pet_text_input_sync(app),
        "pet:voice" => {
            if let Some(pet) = app.get_webview_window("pet") {
                pet.eval("window.dispatchEvent(new CustomEvent('pet-voice-toggle'))")?;
            }
        }
        "pet:workbench" => open_workbench(app)?,
        "pet:hide" => hide_pet(app)?,
        "pet:quit" => app.exit(0),
        "pet:stop" => {
            crate::live_overlay::trigger_live_emergency_stop_sync(app);
            if let Some(pet) = app.get_webview_window("pet") {
                pet.eval("window.dispatchEvent(new CustomEvent('pet-reaction', { detail: 'stop' }))")?;
            }
        }
        "pet:mode:background" | "pet:mode:drive" => {
            if let Some(pet) = app.get_webview_window("pet") {
                let mode = id.strip_prefix("pet:mode:").unwrap();
                pet.eval(format!(
                    "window.dispatchEvent(new CustomEvent('pet-mode', {{ detail: '{mode}' }}))"
                ))?;
            }
        }
        "pet:pet" | "pet:feed" | "pet:sleep" => {
            if let Some(pet) = app.get_webview_window("pet") {
                // Only the enum-like IDs above reach this script; no external JS input.
                let reaction = id.strip_prefix("pet:").unwrap();
                pet.eval(format!(
                    "window.dispatchEvent(new CustomEvent('pet-reaction', {{ detail: '{reaction}' }}))"
                ))?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn popup_menu(pet: &Window) -> tauri::Result<()> {
    let menu = MenuBuilder::new(pet)
        .text("pet:workbench", "打开 Astmora 工作台")
        .text("pet:hud", "侧翼文字对话 (Ctrl+Shift+Space)")
        .text("pet:screenshot", "区域截图")
        .text("pet:pip", "打开 / 收起屏幕小窗")
        .text("pet:voice", "开始 / 停止语音对话")
        .separator()
        .text("pet:mode:background", "模式 · 隔离屏")
        .text("pet:mode:drive", "模式 · 物理主屏")
        .text("pet:stop", "紧急停止 (Esc×2)")
        .separator()
        .text("pet:sleep", "休眠 / 唤醒")
        .text("pet:hide", "收起悬浮机器人")
        .text("pet:quit", "退出 Astmora")
        .build()?;
    pet.popup_menu_at(&menu, LogicalPosition::new(30.0, 40.0))
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn hide_pet(app: &AppHandle) -> tauri::Result<()> {
    open_workbench(app)?;
    if let Some(pet) = app.get_webview_window("pet") {
        pet.hide()?;
    }
    let _ = persist_and_emit_pet_state(app, false, false);
    Ok(())
}

pub fn is_pet_currently_visible(app: &AppHandle) -> bool {
    #[cfg(target_os = "linux")]
    {
        crate::native_pet::is_visible()
            || app
                .get_webview_window("pet")
                .is_some_and(|w| w.is_visible().unwrap_or(false))
    }
    #[cfg(not(target_os = "linux"))]
    {
        app.get_webview_window("pet")
            .is_some_and(|w| w.is_visible().unwrap_or(false))
    }
}

pub fn current_pet_state(app: &AppHandle) -> DesktopPetStateView {
    let enabled = app
        .try_state::<crate::node_bridge::DesktopNodeBridge>()
        .map(|b| b.pet_config().enabled)
        .unwrap_or_else(should_autostart);
    DesktopPetStateView {
        enabled,
        visible: is_pet_currently_visible(app),
        native: cfg!(target_os = "linux"),
    }
}

pub fn emit_pet_state_changed(app: &AppHandle, state: &DesktopPetStateView) {
    let _ = app.emit("desktop://pet-state-changed", state);
}

pub fn persist_and_emit_pet_state(
    app: &AppHandle,
    enabled: bool,
    visible: bool,
) -> Result<DesktopPetStateView, String> {
    if let Some(bridge) = app.try_state::<crate::node_bridge::DesktopNodeBridge>() {
        bridge.save_pet_config(crate::node_bridge::DesktopPetConfig { enabled })?;
    }
    let state = DesktopPetStateView {
        enabled,
        visible,
        native: cfg!(target_os = "linux"),
    };
    emit_pet_state_changed(app, &state);
    Ok(state)
}

pub fn set_pet_enabled(app: &AppHandle, enabled: bool) -> Result<DesktopPetStateView, String> {
    #[cfg(target_os = "linux")]
    {
        if enabled {
            crate::native_pet::show(app);
        } else {
            crate::native_pet::hide(app);
        }
        persist_and_emit_pet_state(app, enabled, enabled)
    }
    #[cfg(not(target_os = "linux"))]
    {
        if enabled {
            let pet = create(app).map_err(|e| format!("创建桌宠窗口失败：{e}"))?;
            let _ = pet.show();
            let _ = pet.unminimize();
            let _ = pet.set_focus();
        } else if let Some(pet) = app.get_webview_window("pet") {
            let _ = pet.hide();
        }
        persist_and_emit_pet_state(app, enabled, enabled)
    }
}

pub fn toggle_pet_sync(app: &AppHandle) {
    let visible = is_pet_currently_visible(app);
    #[cfg(target_os = "linux")]
    {
        let _ = set_pet_enabled(app, !visible);
    }
    #[cfg(not(target_os = "linux"))]
    {
        // On Windows WebView2, creating a WebviewWindow synchronously on the main UI thread
        // (such as inside a tray menu callback) can deadlock COM/WebView2 initialization.
        let handle = app.clone();
        let target = !visible;
        tauri::async_runtime::spawn(async move {
            if let Err(err) = set_pet_enabled(&handle, target) {
                eprintln!("desktop pet toggle failed: {err}");
            }
        });
    }
}

#[tauri::command]
pub async fn get_desktop_pet_state(app: AppHandle) -> DesktopPetStateView {
    current_pet_state(&app)
}

#[tauri::command]
pub async fn set_desktop_pet_enabled(
    app: AppHandle,
    input: SetDesktopPetInput,
) -> Result<DesktopPetStateView, String> {
    set_pet_enabled(&app, input.enabled)
}

#[tauri::command]
pub async fn desktop_pet_control(
    app: AppHandle,
    webview: Webview,
    action: PetAction,
) -> Result<(), String> {
    check_caller(
        webview.label(),
        &webview.url().map_err(|e| e.to_string())?,
        action,
    )?;
    control(&app, &webview, action).map_err(|e| e.to_string())
}

fn control(app: &AppHandle, caller: &Webview, action: PetAction) -> tauri::Result<()> {
    // The caller may be the main webview after a panel site view is attached.
    let window = caller.window();
    match action {
        PetAction::Show => {
            let _ = set_pet_enabled(app, true);
        }
        PetAction::OpenWorkbench => open_workbench(app)?,
        PetAction::TogglePip => {
            #[cfg(target_os = "linux")]
            crate::native_pet::toggle_pip(app);
            #[cfg(not(target_os = "linux"))]
            toggle_pip_webview(app);
        }
        PetAction::ToggleLiveHud => toggle_pet_text_input_sync(app),
        PetAction::ExpandWing => {
            #[cfg(not(target_os = "linux"))]
            set_pet_wing_expanded(&window, true)?;
        }
        PetAction::CollapseWing => {
            #[cfg(not(target_os = "linux"))]
            set_pet_wing_expanded(&window, false)?;
        }
        PetAction::Screenshot => {
            crate::spawn_pet_region_screenshot(app.clone());
        }
        PetAction::EmergencyStop => {
            crate::live_overlay::trigger_live_emergency_stop_sync(app);
            #[cfg(target_os = "linux")]
            crate::native_pet::trigger_emergency_stop(app);
        }
        PetAction::Drag => {
            window.start_dragging()?;
        }
        PetAction::Menu => popup_menu(&window)?,
        PetAction::Hide => {
            if caller.label() != "main" {
                open_workbench(app)?;
            }
            let _ = set_pet_enabled(app, false);
        }
        PetAction::Quit => app.exit(0),
    }
    Ok(())
}

pub fn on_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    #[cfg(not(target_os = "linux"))]
    if let tauri::WindowEvent::Moved(_) = event {
        if window.label() == "pet" {
            let expanded = PET_WING_EXPANDED.load(Ordering::Acquire);
            let prev_left = PET_WING_LEFT.load(Ordering::Acquire);
            let next_left = resolve_wing_left_for(window, expanded, prev_left);
            if next_left != prev_left {
                PET_WING_LEFT.store(next_left, Ordering::Release);
                let _ = window.emit("pet-wing-side", if next_left { "left" } else { "right" });
            }
        }
    }
    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
        let app = window.app_handle();
        if window.label() == "main" {
            let tray_active = crate::tray::is_installed(app);
            let pet_visible = is_pet_currently_visible(app);
            let pet_enabled = should_autostart_for(app);
            if tray_active || pet_visible || pet_enabled {
                api.prevent_close();
                let _ = window.hide();
            } else {
                // A hidden pet is still a live window and otherwise keeps the
                // process resident after main is destroyed, with no recovery UI.
                app.exit(0);
            }
        } else if window.label() == "pet" {
            api.prevent_close();
            let _ = hide_pet(app);
        } else if window.label() == crate::live_overlay::LIVE_HUD_LABEL
            || window.label() == crate::live_overlay::LIVE_OVERLAY_LABEL
        {
            // Keep Live HUD reusable (hide instead of destroying WebKitGTK/WebView2 surface)
            // so rapid toggling never hits `window already exists` or GTK teardown crashes.
            api.prevent_close();
            let _ = window.hide();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_expected_pages_and_actions_can_control_the_pet() {
        for url in [
            "http://localhost:3000/",
            "http://localhost:3000/#/chat",
            "http://localhost:3000/index.html",
            "tauri://localhost/",
            "tauri://localhost/index.html",
            "http://tauri.localhost/",
            "https://tauri.localhost/index.html",
        ] {
            assert!(check_caller("main", &url.parse().unwrap(), PetAction::Show).is_ok());
            assert!(check_caller("main", &url.parse().unwrap(), PetAction::Quit).is_err());
        }
        assert!(
            check_caller(
                "pet",
                &"http://localhost:3000/pet.html".parse().unwrap(),
                PetAction::TogglePip
            )
            .is_ok()
        );
        assert!(
            check_caller(
                "pet",
                &"tauri://localhost/pet.html".parse().unwrap(),
                PetAction::TogglePip
            )
            .is_ok()
        );
        assert!(
            check_caller(
                "pet",
                &"http://localhost:3000/pet.html".parse().unwrap(),
                PetAction::ToggleLiveHud
            )
            .is_ok()
        );
        assert!(
            check_caller(
                "main",
                &"http://localhost:3000/".parse().unwrap(),
                PetAction::ToggleLiveHud
            )
            .is_err()
        );
        assert!(
            check_caller(
                "pet-chat",
                &"http://tauri.localhost/pet-chat.html".parse().unwrap(),
                PetAction::TogglePip
            )
            .is_err()
        );
        for url in [
            "https://localhost:3000/pet.html",
            "http://127.0.0.1:3000/pet.html",
            "http://localhost:3001/pet.html",
            "http://localhost:3000/files/evil.html",
            "http://localhost:3000/pet.html?redirect=x",
            "http://user@localhost:3000/pet.html",
        ] {
            assert!(check_caller("pet", &url.parse().unwrap(), PetAction::Quit).is_err());
        }
        assert!(!trusted_page(
            "other",
            &"http://localhost:3000/pet.html".parse().unwrap()
        ));
        assert!(!trusted_page(
            "pet",
            &"http://localhost:3000/".parse().unwrap()
        ));
        assert!(serde_json::from_str::<PetAction>("\"launch_process\"").is_err());
    }

    #[test]
    fn placement_clamps_to_negative_monitor_work_area() {
        assert_eq!(
            clamped_position(
                PhysicalPosition::new(-100, 900),
                PhysicalSize::new(340, 660),
                PhysicalPosition::new(-1920, 30),
                PhysicalSize::new(1920, 1050)
            ),
            PhysicalPosition::new(-340, 420),
        );
        assert_eq!(
            clamped_position(
                PhysicalPosition::new(-2000, -500),
                PhysicalSize::new(340, 660),
                PhysicalPosition::new(-1920, 30),
                PhysicalSize::new(1920, 1050)
            ),
            PhysicalPosition::new(-1920, 30),
        );
    }

    #[test]
    fn undersized_monitor_does_not_panic() {
        assert_eq!(
            clamped_position(
                PhysicalPosition::new(0, 0),
                PhysicalSize::new(680, 1320),
                PhysicalPosition::new(20, 40),
                PhysicalSize::new(600, 800)
            ),
            PhysicalPosition::new(20, 40)
        );
    }

    #[test]
    fn main_page_may_show_hide_and_toggle_pip_only() {
        for url in [
            "http://127.0.0.1:8000/",
            "http://127.0.0.1:3000/?desktop=1",
            "http://127.0.0.1:3000/settings?tab=general",
            "http://localhost:3000/settings?tab=general",
            "tauri://localhost/settings?tab=general",
        ] {
            let parsed = url.parse().unwrap();
            assert!(check_caller("main", &parsed, PetAction::Show).is_ok(), "url={url}");
            assert!(check_caller("main", &parsed, PetAction::Hide).is_ok(), "url={url}");
            assert!(check_caller("main", &parsed, PetAction::TogglePip).is_ok(), "url={url}");
            assert!(check_caller("main", &parsed, PetAction::Quit).is_err(), "url={url}");
            assert!(check_caller("main", &parsed, PetAction::ToggleLiveHud).is_err(), "url={url}");
        }
        for bad_url in [
            "http://127.0.0.1:3000/%2e%2e/etc/passwd",
            "http://127.0.0.1:3000/files/evil.html",
            "http://127.0.0.1:3000/api/files/download?path=x.html",
            "http://127.0.0.1:3000/settings?redirect=https://evil.example",
            "http://127.0.0.1:3000/settings?tab=javascript:alert(1)",
            "http://evil.example:3000/settings?tab=general",
        ] {
            let parsed = bad_url.parse().unwrap();
            assert!(
                check_caller("main", &parsed, PetAction::TogglePip).is_err(),
                "must reject {bad_url}"
            );
        }
    }
}
