use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize,
    Size, Url, Webview, WebviewUrl, WebviewWindow, WebviewWindowBuilder, Window,
    menu::MenuBuilder,
};

const PET_PAGE: &str = "pet.html";
const WIDTH_COMPACT: f64 = 240.0;
const HEIGHT_COMPACT: f64 = 112.0;
const WIDTH_EXPANDED: f64 = 436.0;
const HEIGHT_EXPANDED: f64 = 496.0;
const AVATAR_ANCHOR_INSET: f64 = 46.0;

#[cfg_attr(target_os = "linux", allow(dead_code))]
static PET_WING_EXPANDED: AtomicBool = AtomicBool::new(false);
#[cfg_attr(target_os = "linux", allow(dead_code))]
static PET_WING_LEFT: AtomicBool = AtomicBool::new(true);
#[cfg_attr(target_os = "linux", allow(dead_code))]
static PET_WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PetHitKind {
    Pill,
    Subtitle,
    Sheet,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct PetHitRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub kind: PetHitKind,
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
#[derive(Clone, Debug, Deserialize)]
pub struct PetLayoutSync {
    pub desired_width: f64,
    pub desired_height: f64,
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub rects: Vec<PetHitRect>,
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
#[derive(Clone, Copy, Debug, Serialize)]
struct PetCursorHoverPayload {
    inside: bool,
    in_pill: bool,
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
#[derive(Clone, Debug)]
struct PetHitState {
    viewport_w: f64,
    viewport_h: f64,
    rects: Vec<PetHitRect>,
    cur_w: f64,
    cur_h: f64,
    scale_factor: f64,
    ignoring_cursor: bool,
    cursor_inside: bool,
    cursor_in_pill: bool,
}

impl Default for PetHitState {
    fn default() -> Self {
        Self {
            viewport_w: WIDTH_COMPACT,
            viewport_h: HEIGHT_COMPACT,
            rects: Vec::new(),
            cur_w: WIDTH_COMPACT,
            cur_h: HEIGHT_COMPACT,
            scale_factor: 1.0,
            ignoring_cursor: false,
            cursor_inside: false,
            cursor_in_pill: false,
        }
    }
}

fn pet_hit_state() -> &'static Mutex<PetHitState> {
    static STATE: OnceLock<Mutex<PetHitState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(PetHitState::default()))
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn clamp_pet_logical_size(desired_w: f64, desired_h: f64) -> (f64, f64) {
    let w = if desired_w.is_finite() {
        desired_w.round().clamp(WIDTH_COMPACT, WIDTH_EXPANDED)
    } else {
        WIDTH_COMPACT
    };
    let h = if desired_h.is_finite() {
        desired_h.round().clamp(HEIGHT_COMPACT, HEIGHT_EXPANDED)
    } else {
        HEIGHT_COMPACT
    };
    (w, h)
}

/// Pure anchor-compensated hit-test in logical window coordinates.
/// Even during the brief frame after a bottom-right/bottom-left anchor resize before the
/// frontend re-measures `getBoundingClientRect()`, `dx`/`dy` shifts keep interactive hitboxes
/// pixel-locked to the rendered capsule and cards while leaving all empty space click-through.
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn hit_test_pet_rects(
    lx: f64,
    ly: f64,
    actual_lw: f64,
    actual_lh: f64,
    wing_left: bool,
    viewport_w: f64,
    viewport_h: f64,
    rects: &[PetHitRect],
) -> Option<PetHitKind> {
    if !lx.is_finite() || !ly.is_finite() || actual_lw <= 1.0 || actual_lh <= 1.0 {
        return None;
    }
    if lx < 0.0 || ly < 0.0 || lx > actual_lw || ly > actual_lh {
        return None;
    }
    if rects.is_empty() {
        // Startup fallback before JS publishes its first DOM measurement: only the 56x56 avatar pod
        // captures clicks; the rest of the compact canvas is immediately click-through.
        let cx = if wing_left {
            actual_lw - AVATAR_ANCHOR_INSET
        } else {
            AVATAR_ANCHOR_INSET
        };
        let cy = actual_lh - AVATAR_ANCHOR_INSET;
        if (lx - cx).abs() <= 28.0 && (ly - cy).abs() <= 28.0 {
            return Some(PetHitKind::Pill);
        }
        return None;
    }

    let vw = if viewport_w.is_finite() && viewport_w > 1.0 {
        viewport_w
    } else {
        actual_lw
    };
    let vh = if viewport_h.is_finite() && viewport_h > 1.0 {
        viewport_h
    } else {
        actual_lh
    };
    let dx = if wing_left { actual_lw - vw } else { 0.0 };
    let dy = actual_lh - vh;
    let has_upper_card = rects.iter().any(|r| r.kind != PetHitKind::Pill);

    let mut matched: Option<PetHitKind> = None;
    for r in rects {
        if !r.x.is_finite()
            || !r.y.is_finite()
            || !r.width.is_finite()
            || !r.height.is_finite()
            || r.width <= 0.5
            || r.height <= 0.5
        {
            continue;
        }
        let x0 = r.x + dx - 3.0;
        let x1 = r.x + dx + r.width + 3.0;
        // Keep the top edge super tight (2px) so empty space right above the avatar or card is
        // immediately click-through; bridge the 8px gap between the pill and an active card above.
        let pad_top = if r.kind == PetHitKind::Pill && has_upper_card {
            9.0
        } else {
            2.0
        };
        let y0 = r.y + dy - pad_top;
        let y1 = r.y + dy + r.height + 3.0;
        if lx >= x0 && lx <= x1 && ly >= y0 && ly <= y1 {
            if r.kind == PetHitKind::Pill {
                return Some(PetHitKind::Pill);
            }
            if matched.is_none() || r.kind == PetHitKind::Subtitle {
                matched = Some(r.kind);
            }
        }
    }
    matched
}

#[cfg(target_os = "windows")]
mod win32_pet {
    use std::ffi::c_void;

    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_TRANSPARENT: isize = 0x0000_0020;
    const WS_EX_LAYERED: isize = 0x0008_0000;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_FRAMECHANGED: u32 = 0x0020;
    const VK_LBUTTON: i32 = 0x01;
    const VK_RBUTTON: i32 = 0x02;
    const VK_MBUTTON: i32 = 0x04;

    #[repr(C)]
    #[derive(Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetCursorPos(lp_point: *mut Point) -> i32;
        fn GetWindowRect(hwnd: *mut c_void, lp_rect: *mut Rect) -> i32;
        fn IsWindowVisible(hwnd: *mut c_void) -> i32;
        fn GetAsyncKeyState(vkey: i32) -> i16;
        fn GetWindowLongPtrW(hwnd: *mut c_void, index: i32) -> isize;
        fn SetWindowLongPtrW(hwnd: *mut c_void, index: i32, new_long: isize) -> isize;
        fn SetWindowPos(
            hwnd: *mut c_void,
            hwnd_insert_after: *mut c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
    }

    /// Toggles `WS_EX_TRANSPARENT | WS_EX_LAYERED` directly without calling `ShowWindow(SW_SHOW)`
    /// (which `tao::Window::set_ignore_cursor_events` triggers via `apply_diff` and steals focus).
    pub(super) fn set_click_through(hwnd_raw: isize, ignore: bool) {
        if hwnd_raw == 0 {
            return;
        }
        let hwnd = hwnd_raw as *mut c_void;
        unsafe {
            let cur = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let mask = WS_EX_TRANSPARENT | WS_EX_LAYERED;
            let next = if ignore { cur | mask } else { cur & !mask };
            if next != cur {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
                let _ = SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOZORDER | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
    }

    /// Atomically moves and resizes the pet window in a single compositor frame with zero focus steal.
    pub(super) fn set_window_bounds(hwnd_raw: isize, x: i32, y: i32, w: i32, h: i32) -> bool {
        if hwnd_raw == 0 || w <= 0 || h <= 0 {
            return false;
        }
        unsafe {
            SetWindowPos(
                hwnd_raw as *mut c_void,
                std::ptr::null_mut(),
                x,
                y,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            ) != 0
        }
    }

    pub(super) fn poll_cursor_and_window(
        hwnd_raw: isize,
    ) -> Option<(bool, bool, (f64, f64), (i32, i32, i32, i32))> {
        if hwnd_raw == 0 {
            return None;
        }
        let hwnd = hwnd_raw as *mut c_void;
        unsafe {
            let visible = IsWindowVisible(hwnd) != 0;
            if !visible {
                return Some((false, false, (0.0, 0.0), (0, 0, 0, 0)));
            }
            let btn_down = (GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000) != 0
                || (GetAsyncKeyState(VK_RBUTTON) as u16 & 0x8000) != 0
                || (GetAsyncKeyState(VK_MBUTTON) as u16 & 0x8000) != 0;
            let mut pt = Point::default();
            let mut rc = Rect::default();
            if GetCursorPos(&mut pt) == 0 || GetWindowRect(hwnd, &mut rc) == 0 {
                return None;
            }
            Some((
                true,
                btn_down,
                (pt.x as f64, pt.y as f64),
                (rc.left, rc.top, (rc.right - rc.left).max(0), (rc.bottom - rc.top).max(0)),
            ))
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn ensure_pet_cursor_watcher(app: &AppHandle) {
    if PET_WATCHER_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let handle = app.clone();
    std::thread::Builder::new()
        .name("astmora-pet-hit".into())
        .spawn(move || {
            loop {
                let Some(pet) = handle.get_webview_window("pet") else {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    continue;
                };

                #[cfg(target_os = "windows")]
                let sample = {
                    let hwnd_raw = pet.hwnd().map(|h| h.0 as isize).unwrap_or(0);
                    win32_pet::poll_cursor_and_window(hwnd_raw).map(|(vis, down, pt, rc)| (hwnd_raw, vis, down, pt, rc))
                };

                #[cfg(not(target_os = "windows"))]
                let sample: Option<(isize, bool, bool, (f64, f64), (i32, i32, i32, i32))> = {
                    let vis = pet.is_visible().unwrap_or(false);
                    if !vis {
                        Some((0, false, false, (0.0, 0.0), (0, 0, 0, 0)))
                    } else if let (Ok(cp), Ok(pos), Ok(sz)) = (
                        pet.cursor_position(),
                        pet.outer_position(),
                        pet.outer_size(),
                    ) {
                        Some((
                            0,
                            true,
                            false,
                            (cp.x, cp.y),
                            (pos.x, pos.y, sz.width as i32, sz.height as i32),
                        ))
                    } else {
                        None
                    }
                };

                let Some((hwnd_raw, visible, btn_down, (cx, cy), (wx, wy, ww, wh))) = sample else {
                    std::thread::sleep(std::time::Duration::from_millis(60));
                    continue;
                };

                if !visible || ww <= 0 || wh <= 0 {
                    std::thread::sleep(std::time::Duration::from_millis(220));
                    continue;
                }

                // Freeze click-through while any mouse button is held down so:
                // - drags/text selections starting outside the pet never get hijacked
                // - dragging the avatar or swiping a reply card never loses capture
                if btn_down {
                    std::thread::sleep(std::time::Duration::from_millis(16));
                    continue;
                }

                let wing_left = PET_WING_LEFT.load(Ordering::Acquire);
                let mut toggle_ignore: Option<bool> = None;
                let mut emit_hover: Option<PetCursorHoverPayload> = None;

                if let Ok(mut st) = pet_hit_state().lock() {
                    let scale = st.scale_factor.max(0.5);
                    let actual_lw = ww as f64 / scale;
                    let actual_lh = wh as f64 / scale;
                    let lx = (cx - wx as f64) / scale;
                    let ly = (cy - wy as f64) / scale;

                    let hit = hit_test_pet_rects(
                        lx,
                        ly,
                        actual_lw,
                        actual_lh,
                        wing_left,
                        st.viewport_w,
                        st.viewport_h,
                        &st.rects,
                    );
                    let should_ignore = hit.is_none();
                    let next_inside = hit.is_some();
                    let next_in_pill = hit == Some(PetHitKind::Pill);

                    if should_ignore != st.ignoring_cursor {
                        st.ignoring_cursor = should_ignore;
                        toggle_ignore = Some(should_ignore);
                    }
                    if next_inside != st.cursor_inside || next_in_pill != st.cursor_in_pill {
                        st.cursor_inside = next_inside;
                        st.cursor_in_pill = next_in_pill;
                        emit_hover = Some(PetCursorHoverPayload {
                            inside: next_inside,
                            in_pill: next_in_pill,
                        });
                    }
                }

                if let Some(ignore) = toggle_ignore {
                    #[cfg(target_os = "windows")]
                    {
                        let _ = pet.run_on_main_thread(move || {
                            win32_pet::set_click_through(hwnd_raw, ignore);
                        });
                    }
                    #[cfg(not(target_os = "windows"))]
                    {
                        let _ = hwnd_raw;
                        let _ = pet.set_ignore_cursor_events(ignore);
                    }
                }

                if let Some(payload) = emit_hover {
                    let _ = pet.emit("pet-cursor-hover", payload);
                }

                std::thread::sleep(std::time::Duration::from_millis(16));
            }
        })
        .ok();
}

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
    let mut initial_scale = 1.0;
    if let Some(monitor) = window.current_monitor()?.or(window.primary_monitor()?) {
        let area = monitor.work_area();
        initial_scale = monitor.scale_factor().max(0.5);
        let size = LogicalSize::new(WIDTH_COMPACT, HEIGHT_COMPACT).to_physical(initial_scale);
        let desired = PhysicalPosition::new(
            area.position.x + area.size.width as i32 - size.width as i32 - 20,
            area.position.y + area.size.height as i32 - size.height as i32 - 20,
        );
        window.set_position(clamped_position(desired, size, area.position, area.size))?;
    }
    if let Ok(mut st) = pet_hit_state().lock() {
        *st = PetHitState {
            scale_factor: initial_scale,
            ..PetHitState::default()
        };
    }
    window.show()?;
    #[cfg(not(target_os = "linux"))]
    ensure_pet_cursor_watcher(app);
    Ok(window)
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn resolve_wing_left_for(window: &Window, prev_left: bool) -> bool {
    let Ok(pos) = window.outer_position() else {
        return prev_left;
    };
    let Ok(Some(monitor)) = window.current_monitor().or_else(|_| window.primary_monitor()) else {
        return prev_left;
    };
    let area = monitor.work_area();
    let scale = monitor.scale_factor().max(0.5);
    let cur_w = pet_hit_state()
        .lock()
        .map(|s| s.cur_w)
        .unwrap_or(WIDTH_COMPACT);
    let robot_offset_logical = if prev_left {
        (cur_w - AVATAR_ANCHOR_INSET).max(AVATAR_ANCHOR_INSET)
    } else {
        AVATAR_ANCHOR_INSET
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
fn apply_pet_window_bounds(window: &Window, desired_w: f64, desired_h: f64) -> tauri::Result<()> {
    let (target_w, target_h) = clamp_pet_logical_size(desired_w, desired_h);
    let prev_left = PET_WING_LEFT.load(Ordering::Acquire);
    let wing_left = resolve_wing_left_for(window, prev_left);
    PET_WING_LEFT.store(wing_left, Ordering::Release);
    if wing_left != prev_left {
        let _ = window.emit("pet-wing-side", if wing_left { "left" } else { "right" });
    }

    let (cur_w, cur_h) = pet_hit_state()
        .lock()
        .map(|s| (s.cur_w, s.cur_h))
        .unwrap_or((WIDTH_COMPACT, HEIGHT_COMPACT));
    let next_expanded = target_w > WIDTH_COMPACT + 1.0 || target_h > HEIGHT_COMPACT + 1.0;
    PET_WING_EXPANDED.store(next_expanded, Ordering::Release);

    if (target_w - cur_w).abs() < 1.5 && (target_h - cur_h).abs() < 1.5 {
        return Ok(());
    }

    if let (Ok(pos), Ok(cur_phys), Ok(Some(monitor))) = (
        window.outer_position(),
        window.outer_size(),
        window.current_monitor().or_else(|_| window.primary_monitor()),
    ) {
        let area = monitor.work_area();
        let scale = monitor.scale_factor().max(0.5);
        if let Ok(mut st) = pet_hit_state().lock() {
            st.scale_factor = scale;
        }
        let target_phys = LogicalSize::new(target_w, target_h).to_physical::<u32>(scale);
        let desired_x = if wing_left {
            pos.x
                .saturating_add(cur_phys.width as i32)
                .saturating_sub(target_phys.width as i32)
        } else {
            pos.x
        };
        let desired_y = pos
            .y
            .saturating_add(cur_phys.height as i32)
            .saturating_sub(target_phys.height as i32);
        let next_pos = clamped_position(
            PhysicalPosition::new(desired_x, desired_y),
            target_phys,
            area.position,
            area.size,
        );

        #[cfg(target_os = "windows")]
        let applied_atomically = window
            .hwnd()
            .ok()
            .is_some_and(|h| {
                win32_pet::set_window_bounds(
                    h.0 as isize,
                    next_pos.x,
                    next_pos.y,
                    target_phys.width as i32,
                    target_phys.height as i32,
                )
            });

        #[cfg(not(target_os = "windows"))]
        let applied_atomically = false;

        if !applied_atomically {
            let growing = target_w > cur_w || target_h > cur_h;
            if growing {
                let _ = window.set_position(next_pos);
                let _ = window.set_size(Size::Logical(LogicalSize::new(target_w, target_h)));
            } else {
                let _ = window.set_size(Size::Logical(LogicalSize::new(target_w, target_h)));
                let _ = window.set_position(next_pos);
            }
        }
    } else {
        let _ = window.set_size(Size::Logical(LogicalSize::new(target_w, target_h)));
    }

    if let Ok(mut st) = pet_hit_state().lock() {
        st.cur_w = target_w;
        st.cur_h = target_h;
    }
    Ok(())
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn set_pet_wing_expanded(window: &Window, expand: bool) -> tauri::Result<()> {
    let prev_left = PET_WING_LEFT.load(Ordering::Acquire);
    let wing_left = resolve_wing_left_for(window, prev_left);
    PET_WING_LEFT.store(wing_left, Ordering::Release);
    let _ = window.emit("pet-wing-side", if wing_left { "left" } else { "right" });
    if expand {
        apply_pet_window_bounds(window, WIDTH_EXPANDED, HEIGHT_EXPANDED)
    } else {
        apply_pet_window_bounds(window, WIDTH_COMPACT, HEIGHT_COMPACT)
    }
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
    let display = Some("@virtual".to_owned());
    let title = "隔离屏".to_owned();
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

#[tauri::command]
pub async fn desktop_pet_sync_layout(
    webview: Webview,
    layout: PetLayoutSync,
) -> Result<(), String> {
    let url = webview.url().map_err(|e| e.to_string())?;
    if !is_trusted_pet_caller(webview.label(), &url) {
        return Err("桌宠布局同步仅允许桌宠页面调用".into());
    }
    let clean_rects: Vec<PetHitRect> = layout
        .rects
        .into_iter()
        .take(16)
        .filter(|r| {
            r.x.is_finite()
                && r.y.is_finite()
                && r.width.is_finite()
                && r.height.is_finite()
                && r.width > 0.5
                && r.height > 0.5
        })
        .collect();
    if let Ok(mut st) = pet_hit_state().lock() {
        if layout.viewport_width.is_finite() && layout.viewport_width > 1.0 {
            st.viewport_w = layout.viewport_width;
        }
        if layout.viewport_height.is_finite() && layout.viewport_height > 1.0 {
            st.viewport_h = layout.viewport_height;
        }
        st.rects = clean_rects;
    }
    #[cfg(not(target_os = "linux"))]
    {
        let window = webview.window();
        apply_pet_window_bounds(&window, layout.desired_width, layout.desired_height)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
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
    match event {
        tauri::WindowEvent::Moved(_) if window.label() == "pet" => {
            let prev_left = PET_WING_LEFT.load(Ordering::Acquire);
            let next_left = resolve_wing_left_for(window, prev_left);
            if next_left != prev_left {
                PET_WING_LEFT.store(next_left, Ordering::Release);
                let _ = window.emit("pet-wing-side", if next_left { "left" } else { "right" });
            }
        }
        tauri::WindowEvent::ScaleFactorChanged { scale_factor, .. } if window.label() == "pet" => {
            if let Ok(mut st) = pet_hit_state().lock() {
                st.scale_factor = scale_factor.max(0.5);
            }
        }
        _ => {}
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

    #[test]
    fn clamp_pet_logical_size_keeps_bounds_within_compact_and_expanded() {
        assert_eq!(clamp_pet_logical_size(100.0, 40.0), (WIDTH_COMPACT, HEIGHT_COMPACT));
        assert_eq!(clamp_pet_logical_size(436.0, 192.4), (436.0, 192.0));
        assert_eq!(clamp_pet_logical_size(900.0, 900.0), (WIDTH_EXPANDED, HEIGHT_EXPANDED));
        assert_eq!(clamp_pet_logical_size(f64::NAN, f64::INFINITY), (WIDTH_COMPACT, HEIGHT_COMPACT));
    }

    #[test]
    fn hit_test_makes_empty_space_above_and_left_of_idle_avatar_click_through() {
        // Compact 240x112 window with 44x44 idle avatar at bottom-right (x: 172..216, y: 44..88)
        let rects = [PetHitRect {
            x: 172.0,
            y: 44.0,
            width: 44.0,
            height: 44.0,
            kind: PetHitKind::Pill,
        }];
        // Inside the avatar -> interactive
        assert_eq!(
            hit_test_pet_rects(194.0, 66.0, 240.0, 112.0, true, 240.0, 112.0, &rects),
            Some(PetHitKind::Pill)
        );
        // Empty space directly above the avatar (y=20, 24px above top edge) -> click-through!
        assert_eq!(
            hit_test_pet_rects(194.0, 20.0, 240.0, 112.0, true, 240.0, 112.0, &rects),
            None
        );
        // Empty space to the left of the avatar -> click-through!
        assert_eq!(
            hit_test_pet_rects(80.0, 66.0, 240.0, 112.0, true, 240.0, 112.0, &rects),
            None
        );
    }

    #[test]
    fn hit_test_keeps_space_above_subtitle_card_click_through_and_compensates_mid_resize() {
        // Window 436x220 with subtitle card (y: 48..140) and idle 44x44 pill (y: 148..192)
        let rects = [
            PetHitRect {
                x: 32.0,
                y: 48.0,
                width: 380.0,
                height: 92.0,
                kind: PetHitKind::Subtitle,
            },
            PetHitRect {
                x: 368.0,
                y: 148.0,
                width: 44.0,
                height: 44.0,
                kind: PetHitKind::Pill,
            },
        ];
        // Space above subtitle card -> click-through!
        assert_eq!(
            hit_test_pet_rects(200.0, 20.0, 436.0, 220.0, true, 436.0, 220.0, &rects),
            None
        );
        // Empty L-shaped corner left of the 44x44 pill underneath the subtitle card -> click-through!
        assert_eq!(
            hit_test_pet_rects(120.0, 170.0, 436.0, 220.0, true, 436.0, 220.0, &rects),
            None
        );
        // Inside subtitle card -> interactive
        assert_eq!(
            hit_test_pet_rects(200.0, 90.0, 436.0, 220.0, true, 436.0, 220.0, &rects),
            Some(PetHitKind::Subtitle)
        );
        // 8px gap right between pill and subtitle card over the pill -> bridged (no flicker)
        assert_eq!(
            hit_test_pet_rects(390.0, 144.0, 436.0, 220.0, true, 436.0, 220.0, &rects),
            Some(PetHitKind::Pill)
        );
        // Mid-resize anchor compensation: window grew to 436x386 before JS re-measured 240x112
        let old_idle = [PetHitRect {
            x: 172.0,
            y: 44.0,
            width: 44.0,
            height: 44.0,
            kind: PetHitKind::Pill,
        }];
        // Avatar is now at (368..412, 318..362) in the 436x386 window
        assert_eq!(
            hit_test_pet_rects(390.0, 340.0, 436.0, 386.0, true, 240.0, 112.0, &old_idle),
            Some(PetHitKind::Pill)
        );
        assert_eq!(
            hit_test_pet_rects(194.0, 66.0, 436.0, 386.0, true, 240.0, 112.0, &old_idle),
            None
        );
    }
}
