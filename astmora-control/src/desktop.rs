//! Cross-platform desktop & mobile remote-control action executor for `astmora-control`.
//!
//! Supports:
//! - `device.info`
//! - `desktop.status` / `desktop.control` (human takeover, resume agent, release inputs, select display)
//! - `screen.capture` (Windows WGC/GDI JPEG; Linux Wayland/X11; macOS screencapture; Android mobile bridge)
//! - `input.action` (Windows SendInput; Linux Wayland/X11; macOS System Events; Android mobile bridge)
//! - `desktop.ui` / `desktop.ui_action` (Windows UI Automation)
//! - `clipboard.get` / `clipboard.set`
//! - Mobile virtual display / OCR / app actions (`virtual.*`, `apps.list`, `screen.ocr`, `ui.dump`)

#[cfg(feature = "desktop-host")]
use std::collections::VecDeque;
#[cfg(feature = "desktop-host")]
use std::sync::{Arc, Condvar, Mutex as StdMutex};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use serde_json::{json, Value};
use uuid::Uuid;

#[cfg(feature = "desktop-host")]
use session::desktop_bridge::SharedDesktopHub;

use crate::mobile_bridge;
use crate::proto::ControlDeviceInfo;

/// Initializes platform-specific desktop state early during daemon startup (e.g. Windows DPI awareness,
/// stale virtual-display watchdog recovery).
pub fn init_platform_desktop() {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        winmedia::ensure_dpi_awareness();
        winmedia::recover_stale_display_watchdogs();
    }
    #[cfg(all(feature = "desktop-host", target_os = "linux"))]
    capture::recover_stale_display_watchdogs();
}

/// If launched in Windows Session 0 as `NT AUTHORITY\SYSTEM` (e.g. boot service / SYSTEM scheduled
/// task), spawns and supervises the real worker directly inside the active interactive console
/// session (`Session 1+`) so remote capture and `SendInput` work seamlessly across the Lock Screen
/// (`Winlogon`) and UAC prompts. Returns `None` outside Session 0 or on non-Windows platforms.
pub fn maybe_run_session0_broker() -> Option<Result<(), String>> {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        return winmedia::maybe_run_session0_broker().map(|r| r.map_err(|e| format!("{e:#}")));
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        None
    }
}

/// If launched with `--internal-display-watchdog <PID> <FLAG_PATH>`, runs the crash-recovery
/// virtual-display watchdog and returns `Some(result)`; otherwise returns `None`.
pub fn maybe_run_display_watchdog_from_env() -> Option<Result<(), String>> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("--internal-display-watchdog") {
        return None;
    }
    #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
    {
        let res = (|| -> Result<(), String> {
            let pid_str = args
                .get(2)
                .ok_or_else(|| "watchdog 缺少 parent pid".to_owned())?;
            let flag_str = args
                .get(3)
                .ok_or_else(|| "watchdog 缺少 flag path".to_owned())?;
            let pid: u32 = pid_str
                .parse()
                .map_err(|e| format!("无效 parent pid ({pid_str}): {e}"))?;
            #[cfg(target_os = "linux")]
            capture::run_display_watchdog(pid, std::path::Path::new(flag_str))
                .map_err(|e| format!("{e:#}"))?;
            #[cfg(windows)]
            winmedia::run_display_watchdog(pid, std::path::Path::new(flag_str))
                .map_err(|e| format!("{e:#}"))?;
            Ok(())
        })();
        return Some(res);
    }
    #[cfg(not(all(feature = "desktop-host", any(target_os = "linux", windows))))]
    {
        Some(Ok(()))
    }
}

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
mod host_virtual_display {
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    use serde_json::{json, Value};
    use session::control::VirtualDisplayMode;
    use session::desktop_bridge::SharedDesktopHub;

    #[cfg(windows)]
    type PlatformSession = winmedia::VirtualDisplaySession;
    #[cfg(target_os = "linux")]
    type PlatformSession = capture::VirtualDisplaySession;

    struct State {
        mode: VirtualDisplayMode,
        count: u8,
        session: Option<PlatformSession>,
        assigned_displays: Vec<String>,
        created_virtual_displays: Vec<String>,
    }

    impl Default for State {
        fn default() -> Self {
            Self {
                mode: VirtualDisplayMode::Off,
                count: 0,
                session: None,
                assigned_displays: Vec::new(),
                created_virtual_displays: Vec::new(),
            }
        }
    }

    static HOST_VD: OnceLock<Mutex<State>> = OnceLock::new();

    fn lock_state() -> std::sync::MutexGuard<'static, State> {
        HOST_VD
            .get_or_init(|| Mutex::new(State::default()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn mode_to_str(mode: VirtualDisplayMode) -> &'static str {
        match mode {
            VirtualDisplayMode::Off => "off",
            VirtualDisplayMode::Extend => "extend",
            VirtualDisplayMode::Exclusive => "exclusive",
        }
    }

    fn parse_mode(raw: &str) -> Result<VirtualDisplayMode, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "disable" | "disabled" | "physical" => Ok(VirtualDisplayMode::Off),
            "extend" | "extended" => Ok(VirtualDisplayMode::Extend),
            "exclusive" | "virtual_only" | "only" => Ok(VirtualDisplayMode::Exclusive),
            other => Err(format!("不支持的虚拟屏模式 '{other}'（可选 off / extend / exclusive）")),
        }
    }

    fn build_snapshot(state: &State) -> Value {
        #[cfg(windows)]
        let (driver_name, driver_installed, driver_ready, needs_acl_repair, bundled, detail) = {
            let st = winmedia::virtual_display_driver_status();
            (
                st.driver_name,
                st.installed,
                st.ready,
                st.needs_acl_repair,
                st.bundled,
                st.detail,
            )
        };
        #[cfg(target_os = "linux")]
        let (driver_name, driver_installed, driver_ready, needs_acl_repair, bundled, detail) = (
            "Wayland/Niri".to_owned(),
            true,
            true,
            false,
            true,
            "支持 Wayland/Niri 虚拟显示输出".to_owned(),
        );

        json!({
            "supported": true,
            "driverName": driver_name,
            "driverInstalled": driver_installed,
            "driverReady": driver_ready,
            "needsAclRepair": needs_acl_repair,
            "bundled": bundled,
            "detail": detail,
            "mode": mode_to_str(state.mode),
            "count": state.count,
            "active": state.session.is_some() && state.mode != VirtualDisplayMode::Off,
            "assignedDisplays": state.assigned_displays,
            "virtualDisplays": state.created_virtual_displays,
        })
    }

    pub fn status_sync() -> Value {
        let state = lock_state();
        build_snapshot(&state)
    }

    fn all_virtuals_still_active(names: &[String]) -> bool {
        if names.is_empty() {
            return false;
        }
        #[cfg(windows)]
        {
            let Ok(caps) = winmedia::capture_displays() else {
                return false;
            };
            names
                .iter()
                .all(|n| caps.iter().any(|c| c.device_name.eq_ignore_ascii_case(n)))
        }
        #[cfg(target_os = "linux")]
        {
            let Ok(caps) = capture::capture_displays() else {
                return false;
            };
            names
                .iter()
                .all(|n| caps.iter().any(|c| c.name.eq_ignore_ascii_case(n)))
        }
    }

    fn apply_resolution_to_virtuals(
        displays: &[String],
        width: Option<u16>,
        height: Option<u16>,
        scale_percent: Option<u16>,
    ) {
        let (Some(tw), Some(th)) = (width, height) else {
            return;
        };
        for disp in displays {
            #[cfg(windows)]
            {
                let res = if let Some(scale) = scale_percent {
                    winmedia::set_display_resolution_and_scale(Some(disp), tw, th, Some(scale))
                        .map(|_| ())
                } else {
                    winmedia::set_display_resolution(Some(disp), tw, th).map(|_| ())
                };
                if let Err(err) = res {
                    tracing::warn!(%err, display = %disp, tw, th, "failed to apply resolution to Windows virtual display");
                }
            }
            #[cfg(target_os = "linux")]
            {
                let res = if let Some(scale) = scale_percent {
                    capture::set_display_resolution_and_scale(Some(disp), tw, th, Some(scale))
                        .map(|_| ())
                } else {
                    capture::set_display_resolution(Some(disp), tw, th).map(|_| ())
                };
                if let Err(err) = res {
                    tracing::warn!(%err, display = %disp, tw, th, "failed to apply resolution to Linux virtual display");
                }
            }
        }
        std::thread::sleep(Duration::from_millis(160));
    }

    pub fn apply_sync(params: &Value) -> Result<Value, String> {
        let mode_str = params
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("extend");
        let mode = parse_mode(mode_str)?;
        let count = params
            .get("count")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .clamp(1, 4) as u8;
        let width = params
            .get("width")
            .or_else(|| params.get("target_width"))
            .or_else(|| params.get("targetWidth"))
            .and_then(Value::as_u64)
            .map(|v| v.clamp(640, 7680) as u16);
        let height = params
            .get("height")
            .or_else(|| params.get("target_height"))
            .or_else(|| params.get("targetHeight"))
            .and_then(Value::as_u64)
            .map(|v| v.clamp(480, 4320) as u16);
        let scale_percent = params
            .get("scale_percent")
            .or_else(|| params.get("scalePercent"))
            .and_then(Value::as_u64)
            .map(|v| v.clamp(100, 300) as u16);

        let mut state = lock_state();

        if mode == VirtualDisplayMode::Off {
            let had_session = state.session.take().is_some();
            state.mode = VirtualDisplayMode::Off;
            state.count = 0;
            state.assigned_displays.clear();
            state.created_virtual_displays.clear();
            SharedDesktopHub::global().set_virtual_displays(Vec::new());
            if had_session {
                std::thread::sleep(Duration::from_millis(200));
            }
            return Ok(build_snapshot(&state));
        }

        #[cfg(windows)]
        {
            winmedia::com_init();
            let _ = winmedia::ensure_console_session();
            let _ = winmedia::sync_thread_to_input_desktop();
            if winmedia::is_input_desktop_secure() {
                return Err("锁屏界面下无法创建虚拟显示器，请先解锁 Windows 桌面".to_owned());
            }
        }

        let reuse_existing = state.session.is_some()
            && state.mode == mode
            && state.count == count
            && all_virtuals_still_active(&state.created_virtual_displays);

        if reuse_existing {
            apply_resolution_to_virtuals(
                &state.created_virtual_displays,
                width,
                height,
                scale_percent,
            );
            return Ok(build_snapshot(&state));
        }

        // Tear down any previous virtual-display session first so the new session captures
        // the real physical monitor topology as its restore baseline.
        if state.session.take().is_some() {
            state.mode = VirtualDisplayMode::Off;
            state.count = 0;
            state.assigned_displays.clear();
            state.created_virtual_displays.clear();
            SharedDesktopHub::global().set_virtual_displays(Vec::new());
            std::thread::sleep(Duration::from_millis(260));
        }

        #[cfg(windows)]
        let sess = winmedia::setup_virtual_display_session(mode, count)
            .map_err(|e| format!("{e:#}"))?;
        #[cfg(target_os = "linux")]
        let sess = capture::setup_virtual_display_session(mode, count)
            .map_err(|e| format!("{e:#}"))?;

        let assigned = sess.assigned_displays.clone();
        let created = sess.created_virtual_displays.clone();
        let res_targets = if created.is_empty() {
            &assigned
        } else {
            &created
        };
        apply_resolution_to_virtuals(res_targets, width, height, scale_percent);

        state.mode = mode;
        state.count = count;
        state.assigned_displays = assigned;
        state.created_virtual_displays = if created.is_empty() {
            state.assigned_displays.clone()
        } else {
            created
        };
        state.session = Some(sess);
        SharedDesktopHub::global().set_virtual_displays(state.created_virtual_displays.clone());
        Ok(build_snapshot(&state))
    }
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
pub(crate) fn acquire_linux_virtual_display() -> anyhow::Result<Arc<capture::VirtualDisplaySession>> {
    use std::sync::{Mutex, OnceLock, Weak};
    static ACTIVE_VD: OnceLock<Mutex<Option<Weak<capture::VirtualDisplaySession>>>> =
        OnceLock::new();
    let lock = ACTIVE_VD.get_or_init(|| Mutex::new(None));
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = guard.as_ref().and_then(Weak::upgrade) {
        return Ok(existing);
    }
    let session =
        capture::setup_virtual_display_session(session::control::VirtualDisplayMode::Exclusive, 1)?;
    let arc = Arc::new(session);
    *guard = Some(Arc::downgrade(&arc));
    Ok(arc)
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
mod linux_native_input {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Duration;

    use serde_json::{json, Value};
    use wire::input::{InputEvent, MouseButton};

    static ACTIVE_DISPLAY: OnceLock<Arc<Mutex<Option<String>>>> = OnceLock::new();
    static ACTIVE_DIMS: AtomicU64 = AtomicU64::new((1920u64 << 32) | 1080u64);
    static DISPLAY_DIMS_MAP: OnceLock<Mutex<std::collections::HashMap<String, (u32, u32)>>> =
        OnceLock::new();
    static REMOTE_INPUT: OnceLock<Mutex<Option<capture::RemoteInput>>> = OnceLock::new();

    fn display_slot() -> Arc<Mutex<Option<String>>> {
        Arc::clone(ACTIVE_DISPLAY.get_or_init(|| Arc::new(Mutex::new(None))))
    }

    pub fn set_active_capture_state(display: Option<String>, width: u32, height: u32) {
        if width >= 2 && height >= 2 {
            ACTIVE_DIMS.store((u64::from(width) << 32) | u64::from(height), Ordering::Release);
            if let Some(ref name) = display {
                if let Ok(mut map) = DISPLAY_DIMS_MAP
                    .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
                    .lock()
                {
                    map.insert(name.to_ascii_lowercase(), (width, height));
                }
            }
        }
        if let Ok(mut g) = display_slot().lock() {
            *g = display;
        }
    }

    fn current_dims_for(display: Option<&str>) -> (u32, u32) {
        if let Some(name) = display {
            if let Ok(map) = DISPLAY_DIMS_MAP
                .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
                .lock()
            {
                if let Some(&dims) = map.get(&name.to_ascii_lowercase()) {
                    return dims;
                }
            }
        }
        let packed = ACTIVE_DIMS.load(Ordering::Acquire);
        let w = ((packed >> 32) as u32).max(2);
        let h = ((packed & 0xFFFF_FFFF) as u32).max(2);
        (w, h)
    }

    fn norm_coord(v: i64, max_dim: u32) -> u16 {
        let denom = f64::from(max_dim.saturating_sub(1).max(1));
        let clamped = (v.clamp(0, i64::from(max_dim.saturating_sub(1)))) as f64;
        ((clamped / denom) * 65535.0).round().clamp(0.0, 65535.0) as u16
    }

    fn parse_button(raw: &str) -> MouseButton {
        match raw.trim().to_ascii_lowercase().as_str() {
            "right" => MouseButton::Right,
            "middle" => MouseButton::Middle,
            "back" => MouseButton::Back,
            "forward" => MouseButton::Forward,
            _ => MouseButton::Left,
        }
    }

    fn key_name_to_set1(raw: &str) -> Option<(u16, bool)> {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        let code = match lower.as_str() {
            "escape" | "esc" => 0x0001,
            "1" => 0x0002,
            "2" => 0x0003,
            "3" => 0x0004,
            "4" => 0x0005,
            "5" => 0x0006,
            "6" => 0x0007,
            "7" => 0x0008,
            "8" => 0x0009,
            "9" => 0x000A,
            "0" => 0x000B,
            "-" | "minus" => 0x000C,
            "=" | "equal" => 0x000D,
            "backspace" => 0x000E,
            "tab" => 0x000F,
            "q" => 0x0010,
            "w" => 0x0011,
            "e" => 0x0012,
            "r" => 0x0013,
            "t" => 0x0014,
            "y" => 0x0015,
            "u" => 0x0016,
            "i" => 0x0017,
            "o" => 0x0018,
            "p" => 0x0019,
            "[" | "bracketleft" => 0x001A,
            "]" | "bracketright" => 0x001B,
            "return" | "enter" => 0x001C,
            "ctrl" | "control" | "control_l" => 0x001D,
            "a" => 0x001E,
            "s" => 0x001F,
            "d" => 0x0020,
            "f" => 0x0021,
            "g" => 0x0022,
            "h" => 0x0023,
            "j" => 0x0024,
            "k" => 0x0025,
            "l" => 0x0026,
            ";" | "semicolon" => 0x0027,
            "'" | "apostrophe" => 0x0028,
            "`" | "grave" => 0x0029,
            "shift" | "shift_l" => 0x002A,
            "\\" | "backslash" => 0x002B,
            "z" => 0x002C,
            "x" => 0x002D,
            "c" => 0x002E,
            "v" => 0x002F,
            "b" => 0x0030,
            "n" => 0x0031,
            "m" => 0x0032,
            "," | "comma" => 0x0033,
            "." | "period" => 0x0034,
            "/" | "slash" => 0x0035,
            "shift_r" => 0x0036,
            "alt" | "alt_l" => 0x0038,
            "space" | " " => 0x0039,
            "caps_lock" | "capslock" => 0x003A,
            "f1" => 0x003B,
            "f2" => 0x003C,
            "f3" => 0x003D,
            "f4" => 0x003E,
            "f5" => 0x003F,
            "f6" => 0x0040,
            "f7" => 0x0041,
            "f8" => 0x0042,
            "f9" => 0x0043,
            "f10" => 0x0044,
            "f11" => 0x0057,
            "f12" => 0x0058,
            "home" => 0xE047,
            "up" | "arrowup" => 0xE048,
            "prior" | "pageup" => 0xE049,
            "left" | "arrowleft" => 0xE04B,
            "right" | "arrowright" => 0xE04D,
            "end" => 0xE04F,
            "down" | "arrowdown" => 0xE050,
            "next" | "pagedown" => 0xE051,
            "insert" => 0xE052,
            "delete" => 0xE053,
            "super" | "super_l" | "meta" | "win" => 0xE05B,
            "super_r" => 0xE05C,
            _ => {
                // Shifted ASCII punctuation
                let shifted = match trimmed {
                    "!" => Some(0x0002),
                    "@" => Some(0x0003),
                    "#" => Some(0x0004),
                    "$" => Some(0x0005),
                    "%" => Some(0x0006),
                    "^" => Some(0x0007),
                    "&" => Some(0x0008),
                    "*" => Some(0x0009),
                    "(" => Some(0x000A),
                    ")" => Some(0x000B),
                    "_" => Some(0x000C),
                    "+" => Some(0x000D),
                    "{" => Some(0x001A),
                    "}" => Some(0x001B),
                    ":" => Some(0x0027),
                    "\"" => Some(0x0028),
                    "~" => Some(0x0029),
                    "|" => Some(0x002B),
                    "<" => Some(0x0033),
                    ">" => Some(0x0034),
                    "?" => Some(0x0035),
                    _ => None,
                };
                return shifted.map(|c| (c, true));
            }
        };
        let need_shift = trimmed.len() == 1 && trimmed.chars().next().is_some_and(|c| c.is_ascii_uppercase());
        Some((code, need_shift))
    }

    fn with_input<F, R>(f: F) -> Result<R, String>
    where
        F: FnOnce(&mut capture::RemoteInput) -> anyhow::Result<R>,
    {
        let mutex = REMOTE_INPUT.get_or_init(|| Mutex::new(None));
        let mut guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
        let ri = guard.get_or_insert_with(|| capture::RemoteInput::for_display(display_slot()));
        f(ri).map_err(|e| format!("{e:#}"))
    }

    pub fn dispatch_sync(params: &Value) -> Result<Value, String> {
        let explicit_disp = params
            .get("display")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));
        if let Some(disp) = explicit_disp {
            if let Ok(mut g) = display_slot().lock() {
                *g = Some(disp.to_owned());
            }
        }
        let kind = params
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("mouse");
        let (w, h) = current_dims_for(explicit_disp);

        match kind {
            "reset" => {
                with_input(|ri| ri.apply(InputEvent::Reset))?;
                Ok(json!({ "ok": true }))
            }
            "mouse" => {
                let action = params
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("click");
                let btn = parse_button(
                    params
                        .get("button")
                        .and_then(Value::as_str)
                        .unwrap_or("left"),
                );
                let move_to = |ri: &mut capture::RemoteInput| -> anyhow::Result<()> {
                    if let (Some(x), Some(y)) = (
                        params.get("x").and_then(Value::as_i64),
                        params.get("y").and_then(Value::as_i64),
                    ) {
                        let nx = norm_coord(x, w);
                        let ny = norm_coord(y, h);
                        ri.apply(InputEvent::Pointer { x: nx, y: ny })?;
                    }
                    Ok(())
                };
                with_input(|ri| match action {
                    "move" => move_to(ri),
                    "down" => {
                        move_to(ri)?;
                        ri.apply(InputEvent::Button { button: btn, pressed: true })?;
                        Ok(())
                    }
                    "up" => {
                        move_to(ri)?;
                        ri.apply(InputEvent::Button { button: btn, pressed: false })?;
                        Ok(())
                    }
                    "double" => {
                        move_to(ri)?;
                        for _ in 0..2 {
                            ri.apply(InputEvent::Button { button: btn, pressed: true })?;
                            std::thread::sleep(Duration::from_millis(4));
                            ri.apply(InputEvent::Button { button: btn, pressed: false })?;
                            std::thread::sleep(Duration::from_millis(16));
                        }
                        Ok(())
                    }
                    "scroll" => {
                        move_to(ri)?;
                        let dy = params.get("dy").and_then(Value::as_i64).unwrap_or(0);
                        if dy != 0 {
                            // Web console sends `dy > 0` for scroll-down; `InputEvent::Wheel` uses
                            // Win32 convention (negative = scroll-down, positive = scroll-up) to
                            // match Windows and Linux Wayland/uinput backends consistently.
                            let delta =
                                (-dy * 120).clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
                            ri.apply(InputEvent::Wheel { delta })?;
                        }
                        Ok(())
                    }
                    _ => {
                        move_to(ri)?;
                        ri.apply(InputEvent::Button { button: btn, pressed: true })?;
                        std::thread::sleep(Duration::from_millis(4));
                        ri.apply(InputEvent::Button { button: btn, pressed: false })?;
                        Ok(())
                    }
                })?;
                Ok(json!({ "ok": true }))
            }
            "drag" => {
                let x1 = params.get("x").and_then(Value::as_i64).ok_or("missing x")?;
                let y1 = params.get("y").and_then(Value::as_i64).ok_or("missing y")?;
                let x2 = params.get("x2").and_then(Value::as_i64).ok_or("missing x2")?;
                let y2 = params.get("y2").and_then(Value::as_i64).ok_or("missing y2")?;
                let btn = parse_button(
                    params
                        .get("button")
                        .and_then(Value::as_str)
                        .unwrap_or("left"),
                );
                with_input(|ri| {
                    ri.apply(InputEvent::Pointer { x: norm_coord(x1, w), y: norm_coord(y1, h) })?;
                    ri.apply(InputEvent::Button { button: btn, pressed: true })?;
                    std::thread::sleep(Duration::from_millis(20));
                    ri.apply(InputEvent::Pointer { x: norm_coord(x2, w), y: norm_coord(y2, h) })?;
                    std::thread::sleep(Duration::from_millis(16));
                    ri.apply(InputEvent::Button { button: btn, pressed: false })?;
                    Ok(())
                })?;
                Ok(json!({ "ok": true }))
            }
            "key" | "hotkey" => {
                let raw_keys: Vec<String> = if let Some(arr) = params.get("keys").and_then(Value::as_array) {
                    arr.iter().filter_map(Value::as_str).map(str::to_owned).collect()
                } else if let Some(k) = params.get("key").and_then(Value::as_str) {
                    k.split('+').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
                } else {
                    return Err("missing key".to_owned());
                };
                let mut codes: Vec<u16> = Vec::new();
                for k in &raw_keys {
                    let Some((sc, need_shift)) = key_name_to_set1(k) else {
                        return Err(format!("unmapped Linux key '{k}'"));
                    };
                    if need_shift && !codes.contains(&0x002A) {
                        codes.push(0x002A);
                    }
                    codes.push(sc);
                }
                with_input(|ri| {
                    for &sc in &codes {
                        ri.apply(InputEvent::Key { scan_code: sc, pressed: true })?;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                    for &sc in codes.iter().rev() {
                        ri.apply(InputEvent::Key { scan_code: sc, pressed: false })?;
                    }
                    Ok(())
                })?;
                Ok(json!({ "ok": true }))
            }
            "text" => {
                let text = params
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|s| s.len() <= 2_000)
                    .ok_or_else(|| "missing text".to_string())?;
                let submit = params.get("submit").and_then(Value::as_bool).unwrap_or(false);
                // If pure ASCII & all chars map to Set-1, emit natively via /dev/uinput;
                // otherwise caller handles Unicode via wl-copy + Ctrl+V.
                let mut seq: Vec<(u16, bool)> = Vec::with_capacity(text.len());
                let mut all_mapped = !text.is_empty();
                for ch in text.chars() {
                    let s = ch.to_string();
                    if let Some(pair) = key_name_to_set1(&s) {
                        seq.push(pair);
                    } else {
                        all_mapped = false;
                        break;
                    }
                }
                if !all_mapped {
                    return Err("unicode_paste_needed".to_owned());
                }
                with_input(|ri| {
                    for (sc, shift) in seq {
                        if shift {
                            ri.apply(InputEvent::Key { scan_code: 0x002A, pressed: true })?;
                        }
                        ri.apply(InputEvent::Key { scan_code: sc, pressed: true })?;
                        ri.apply(InputEvent::Key { scan_code: sc, pressed: false })?;
                        if shift {
                            ri.apply(InputEvent::Key { scan_code: 0x002A, pressed: false })?;
                        }
                    }
                    if submit {
                        ri.apply(InputEvent::Key { scan_code: 0x001C, pressed: true })?;
                        ri.apply(InputEvent::Key { scan_code: 0x001C, pressed: false })?;
                    }
                    Ok(())
                })?;
                Ok(json!({ "ok": true }))
            }
            other => Err(format!("unsupported input kind '{other}'")),
        }
    }
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
pub(crate) fn set_active_linux_capture_state(display: Option<String>, width: u32, height: u32) {
    linux_native_input::set_active_capture_state(display, width, height);
}

#[cfg(target_os = "linux")]
fn detect_android_chroot() -> bool {
    static IS_ANDROID_CHROOT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *IS_ANDROID_CHROOT.get_or_init(|| {
        if std::path::Path::new("/system/build.prop").exists()
            || std::path::Path::new("/data/adb").exists()
        {
            return true;
        }
        if let Ok(ver) = std::fs::read_to_string("/proc/version") {
            if ver.to_ascii_lowercase().contains("android") {
                return true;
            }
        }
        false
    })
}

pub fn host_platform() -> &'static str {
    if let Ok(override_plat) = std::env::var("ASTMORA_HOST_PLATFORM") {
        match override_plat.trim().to_ascii_lowercase().as_str() {
            "android" => return "android",
            "harmonyos" | "ohos" => return "harmonyos",
            "linux" => return "linux",
            "windows" => return "windows",
            "macos" | "darwin" => return "macos",
            _ => {}
        }
    }
    #[cfg(target_env = "ohos")]
    {
        return "harmonyos";
    }
    #[cfg(target_os = "android")]
    {
        return "android";
    }
    #[cfg(target_os = "linux")]
    {
        if detect_android_chroot() {
            return "android";
        }
    }
    match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        "linux" => "linux",
        other => other,
    }
}

pub fn is_mobile_platform(platform: &str) -> bool {
    matches!(platform, "android" | "harmonyos")
}

pub fn supported_actions_for(platform: &str) -> Vec<String> {
    let mut actions = vec![
        "device.info".to_owned(),
        "screen.capture".to_owned(),
        "input.action".to_owned(),
        "clipboard.get".to_owned(),
        "clipboard.set".to_owned(),
    ];
    if is_mobile_platform(platform) {
        actions.extend([
            "ui.dump".to_owned(),
            "screen.ocr".to_owned(),
            "virtual.list".to_owned(),
            "virtual.open".to_owned(),
            "virtual.close".to_owned(),
            "apps.list".to_owned(),
        ]);
    } else {
        actions.extend([
            "desktop.status".to_owned(),
            "desktop.control".to_owned(),
            "desktop.open_url".to_owned(),
            "display.virtual.status".to_owned(),
            "display.virtual.apply".to_owned(),
        ]);
        if platform == "windows" {
            actions.extend(["desktop.ui".to_owned(), "desktop.ui_action".to_owned()]);
        }
    }
    actions
}

pub async fn local_device_info() -> ControlDeviceInfo {
    let platform = host_platform();
    let kind = if is_mobile_platform(platform) {
        "phone"
    } else {
        "desktop"
    };
    let status = desktop_status_snapshot().await;
    ControlDeviceInfo {
        platform: platform.to_owned(),
        kind: kind.to_owned(),
        actions: supported_actions_for(platform),
        h264_supported: cfg!(all(
            feature = "desktop-host",
            any(target_os = "linux", windows)
        )) || is_mobile_platform(platform),
        uia_supported: platform == "windows",
        displays: status.get("displays").cloned().unwrap_or_else(|| json!([])),
        control_state: status
            .get("controlState")
            .cloned()
            .unwrap_or(Value::Null),
    }
}

pub async fn execute_local_action(
    action: &str,
    params: &Value,
    ai: bool,
) -> Result<Value, String> {
    let platform = host_platform();
    let mut effective_params = params.clone();
    if !ai {
        if let Some(obj) = effective_params.as_object_mut() {
            obj.entry("human").or_insert(Value::Bool(true));
        }
    } else if let Some(obj) = effective_params.as_object_mut() {
        obj.remove("human");
        obj.remove("force");
    }

    match action {
        "device.info" => {
            let info = local_device_info().await;
            serde_json::to_value(info).map_err(|e| e.to_string())
        }
        "desktop.status" => Ok(desktop_status_snapshot().await),
        "desktop.control" => desktop_control(&effective_params).await,
        "desktop.open_url" => desktop_open_url(platform, &effective_params).await,
        "display.virtual.status" => virtual_display_status().await,
        "display.virtual.apply" => virtual_display_apply(&effective_params).await,
        "screen.capture" => capture_screen(platform, &effective_params).await,
        "input.action" => dispatch_input(platform, &effective_params).await,
        "desktop.ui" => desktop_ui_snapshot(platform, &effective_params).await,
        "desktop.ui_action" => desktop_ui_action(platform, &effective_params).await,
        "clipboard.get" => clipboard_get(platform).await,
        "clipboard.set" => {
            let text = clipboard_text(&effective_params)?;
            clipboard_set(platform, &text).await
        }
        other if is_mobile_platform(platform) => {
            mobile_bridge::dispatch_mobile_action(other, &effective_params, Duration::from_secs(15))
                .await
        }
        other => Err(format!("unsupported control action '{other}' on {platform}")),
    }
}

pub async fn virtual_display_status_value() -> Value {
    #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
    {
        if !is_mobile_platform(host_platform()) {
            return tokio::task::spawn_blocking(host_virtual_display::status_sync)
                .await
                .unwrap_or_else(|_| json!({ "supported": false, "mode": "off", "count": 0, "active": false }));
        }
    }
    json!({
        "supported": false,
        "driverReady": false,
        "mode": "off",
        "count": 0,
        "active": false,
        "assignedDisplays": [],
        "virtualDisplays": [],
        "detail": "当前平台不支持桌面虚拟屏",
    })
}

async fn virtual_display_status() -> Result<Value, String> {
    let vd = virtual_display_status_value().await;
    let displays = list_local_displays().await;
    Ok(json!({
        "ok": true,
        "virtualDisplay": vd,
        "displays": displays,
    }))
}

fn validate_desktop_open_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("desktop.open_url 缺少 url 参数".to_owned());
    }
    if trimmed.len() > 2048 {
        return Err("URL 长度超过 2048 字符上限".to_owned());
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err("URL 包含非法空白或控制字符".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("desktop.open_url 仅允许 http:// 或 https:// 网址".to_owned());
    }
    Ok(trimmed.to_owned())
}

async fn desktop_open_url(platform: &str, params: &Value) -> Result<Value, String> {
    let raw = params
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| "desktop.open_url 缺少 url 参数".to_owned())?;
    let url = validate_desktop_open_url(raw)?;
    let url_clone = url.clone();
    #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
    let plat_owned = platform.to_owned();

    tokio::task::spawn_blocking(move || -> Result<(), String> {
        #[cfg(target_os = "windows")]
        {
            std::process::Command::new("rundll32")
                .args(["url.dll,FileProtocolHandler", &url_clone])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| format!("Windows 打开浏览器失败: {e}"))?;
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open")
                .arg(&url_clone)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| format!("macOS 打开浏览器失败: {e}"))?;
            return Ok(());
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            std::process::Command::new("xdg-open")
                .arg(&url_clone)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| format!("Linux xdg-open 打开浏览器失败: {e}"))?;
            return Ok(());
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
        Err(format!("unsupported platform {plat_owned} for desktop.open_url"))
    })
    .await
    .map_err(|e| format!("desktop.open_url task error: {e}"))??;

    Ok(json!({
        "ok": true,
        "opened": true,
        "url": url,
        "platform": platform,
    }))
}

async fn virtual_display_apply(params: &Value) -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
    {
        if !is_mobile_platform(host_platform()) {
            let p = params.clone();
            let vd = tokio::task::spawn_blocking(move || host_virtual_display::apply_sync(&p))
                .await
                .map_err(|e| format!("virtual display task failed: {e}"))??;
            let displays = list_local_displays().await;
            return Ok(json!({
                "ok": true,
                "virtualDisplay": vd,
                "displays": displays,
            }));
        }
    }
    let _ = params;
    Err(format!("当前平台 ({}) 不支持桌面虚拟屏", host_platform()))
}

pub async fn desktop_status_snapshot() -> Value {
    let platform = host_platform();
    #[cfg(feature = "desktop-host")]
    let control_state = serde_json::to_value(SharedDesktopHub::global().status()).unwrap_or(Value::Null);
    #[cfg(not(feature = "desktop-host"))]
    let control_state = Value::Null;

    let displays = list_local_displays().await;
    let virtual_display = virtual_display_status_value().await;
    json!({
        "ok": true,
        "platform": platform,
        "uiaSupported": platform == "windows",
        "h264Supported": cfg!(all(feature = "desktop-host", any(target_os = "linux", windows)))
            || is_mobile_platform(platform),
        "controlState": control_state,
        "displays": displays,
        "virtualDisplay": virtual_display,
    })
}

pub async fn list_local_displays() -> Value {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let hub = Arc::clone(SharedDesktopHub::global());
        let list = tokio::task::spawn_blocking(move || winmedia::desktop::list_displays(&hub).ok())
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        return serde_json::to_value(list).unwrap_or_else(|_| json!([]));
    }
    #[cfg(all(feature = "desktop-host", target_os = "linux"))]
    {
        let list = tokio::task::spawn_blocking(|| capture::display::capture_displays().ok())
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let active_disp = SharedDesktopHub::global().agent_display();
        let virtuals = SharedDesktopHub::global().virtual_displays();
        let mapped: Vec<Value> = list
            .into_iter()
            .map(|d| {
                let is_active = active_disp
                    .as_deref()
                    .map(|sel| sel.eq_ignore_ascii_case(&d.name))
                    .unwrap_or(d.primary);
                let is_virtual = virtuals.iter().any(|v| v.eq_ignore_ascii_case(&d.name));
                json!({
                    "name": d.name,
                    "description": d.description,
                    "left": d.x,
                    "top": d.y,
                    "width": d.width,
                    "height": d.height,
                    "hz": d.hz,
                    "primary": d.primary,
                    "active": is_active,
                    "is_virtual": is_virtual,
                })
            })
            .collect();
        return Value::Array(mapped);
    }
    #[cfg(not(all(feature = "desktop-host", any(windows, target_os = "linux"))))]
    {
        json!([])
    }
}

async fn desktop_control(params: &Value) -> Result<Value, String> {
    #[cfg(not(feature = "desktop-host"))]
    {
        let _ = params;
        return Err("desktop-host feature is not enabled".to_owned());
    }
    #[cfg(feature = "desktop-host")]
    {
        let hub = Arc::clone(SharedDesktopHub::global());
        let mode = params
            .get("mode")
            .or_else(|| params.get("action"))
            .and_then(Value::as_str)
            .unwrap_or("status")
            .trim()
            .to_ascii_lowercase();

        match mode.as_str() {
            "status" => Ok(desktop_status_snapshot().await),
            "human_takeover" | "takeover" | "pause_agent" => {
                let reason = params
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let preempted = hub.arbiter().set_human_takeover(reason);
                #[cfg(windows)]
                {
                    let _ = tokio::task::spawn_blocking(winmedia::desktop::release_all_inputs).await;
                }
                Ok(json!({
                    "ok": true,
                    "mode": "human_takeover",
                    "preemptedAgent": preempted,
                    "controlState": hub.status(),
                }))
            }
            "resume_agent" | "release_takeover" | "hand_to_agent" => {
                hub.arbiter().resume_agent();
                Ok(json!({
                    "ok": true,
                    "mode": "resume_agent",
                    "controlState": hub.status(),
                }))
            }
            "release_inputs" | "reset" => {
                #[cfg(windows)]
                let released = tokio::task::spawn_blocking(winmedia::desktop::release_all_inputs)
                    .await
                    .map_err(|e| format!("release_inputs join failed: {e}"))?
                    .map_err(|e| format!("{e:#}"))?;
                #[cfg(not(windows))]
                let released = true;
                Ok(json!({
                    "ok": released,
                    "mode": "release_inputs",
                    "controlState": hub.status(),
                }))
            }
            "select_display" => {
                let disp = params
                    .get("display")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
                    .map(str::to_string);
                hub.set_agent_display(disp);
                Ok(json!({
                    "ok": true,
                    "mode": "select_display",
                    "controlState": hub.status(),
                }))
            }
            "set_hold_window" => {
                let hold_ms = params
                    .get("hold_ms")
                    .or_else(|| params.get("holdMs"))
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "missing hold_ms".to_string())?;
                hub.arbiter()
                    .set_hold_window(Duration::from_millis(hold_ms.min(60_000)));
                Ok(json!({
                    "ok": true,
                    "mode": "set_hold_window",
                    "controlState": hub.status(),
                }))
            }
            other => Err(format!("unsupported desktop.control mode '{other}'")),
        }
    }
}

/// Raw binary screenshot result used by the low-latency JPEG fallback stream
/// (avoids Base64 encode + JSON + Base64 decode roundtrip on every frame).
pub struct RawScreenCapture {
    pub bytes: Vec<u8>,
    pub is_png: bool,
    pub width: u32,
    pub height: u32,
    pub screen_width: u32,
    pub screen_height: u32,
    pub display: Option<String>,
    pub control_state: Option<Value>,
}

pub async fn capture_screen_raw(params: &Value) -> Result<RawScreenCapture, String> {
    let platform = host_platform();
    #[cfg(all(feature = "desktop-host", windows))]
    if platform == "windows" {
        let display = params
            .get("display")
            .and_then(Value::as_str)
            .map(str::to_string);
        let max_edge = params
            .get("max_long_edge")
            .or_else(|| params.get("maxLongEdge"))
            .and_then(Value::as_u64)
            .unwrap_or(1600)
            .clamp(320, 3840) as u32;
        let quality = params
            .get("quality")
            .and_then(Value::as_u64)
            .unwrap_or(78)
            .clamp(30, 95) as u8;
        let hub = Arc::clone(SharedDesktopHub::global());
        let shot = tokio::task::spawn_blocking(move || {
            winmedia::snapshot::capture_display_jpeg(&hub, display.as_deref(), max_edge, quality)
        })
        .await
        .map_err(|err| format!("windows capture task failed: {err}"))?
        .map_err(|err| format!("{err:#}"))?;
        if shot.jpeg_bytes.len() > 2_500_000 {
            return Err("screenshot is too large".into());
        }
        return Ok(RawScreenCapture {
            is_png: shot.jpeg_bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            bytes: shot.jpeg_bytes,
            width: shot.width,
            height: shot.height,
            screen_width: shot.screen_width,
            screen_height: shot.screen_height,
            display: Some(shot.display.name),
            control_state: serde_json::to_value(SharedDesktopHub::global().status()).ok(),
        });
    }

    let val = capture_screen(platform, params).await?;
    let b64 = val
        .get("image_b64")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let bytes = B64
        .decode(b64)
        .map_err(|err| format!("invalid screenshot base64: {err}"))?;
    let is_png = bytes.starts_with(b"\x89PNG\r\n\x1a\n");
    let w = val.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
    let h = val.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
    let sw = val
        .get("screen_width")
        .and_then(Value::as_u64)
        .unwrap_or(u64::from(w)) as u32;
    let sh = val
        .get("screen_height")
        .and_then(Value::as_u64)
        .unwrap_or(u64::from(h)) as u32;
    Ok(RawScreenCapture {
        bytes,
        is_png,
        width: w,
        height: h,
        screen_width: sw,
        screen_height: sh,
        display: val
            .get("display")
            .and_then(|d| d.as_str().or_else(|| d.get("name").and_then(Value::as_str)))
            .map(str::to_owned),
        control_state: val.get("controlState").cloned(),
    })
}

async fn capture_screen(platform: &str, params: &Value) -> Result<Value, String> {
    match platform {
        "android" | "harmonyos" => {
            mobile_bridge::dispatch_mobile_action("screen.capture", params, Duration::from_secs(15))
                .await
        }
        "windows" => windows_capture(params).await,
        "macos" => macos_capture().await,
        _ => linux_capture(params).await,
    }
}

async fn dispatch_input(platform: &str, params: &Value) -> Result<Value, String> {
    match platform {
        "android" | "harmonyos" => {
            mobile_bridge::dispatch_mobile_action("input.action", params, Duration::from_secs(10))
                .await
        }
        "windows" => windows_input(params).await,
        "macos" => macos_input(params).await,
        _ => linux_input(params).await,
    }
}

async fn desktop_ui_snapshot(platform: &str, params: &Value) -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    if platform == "windows" {
        let params = params.clone();
        let hub = Arc::clone(SharedDesktopHub::global());
        return tokio::task::spawn_blocking(move || {
            winmedia::uia::snapshot(hub, params, Duration::from_secs(10))
        })
        .await
        .map_err(|err| format!("windows uia snapshot task failed: {err}"))?
        .map_err(|err| format!("{err:#}"));
    }
    let _ = params;
    Err(format!("desktop.ui is not supported on {platform}"))
}

async fn desktop_ui_action(platform: &str, params: &Value) -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    if platform == "windows" {
        let params = params.clone();
        let hub = Arc::clone(SharedDesktopHub::global());
        return tokio::task::spawn_blocking(move || {
            winmedia::uia::action(hub, params, Duration::from_secs(10))
        })
        .await
        .map_err(|err| format!("windows uia action task failed: {err}"))?
        .map_err(|err| format!("{err:#}"));
    }
    let _ = params;
    Err(format!("desktop.ui_action is not supported on {platform}"))
}

async fn clipboard_get(platform: &str) -> Result<Value, String> {
    match platform {
        "android" | "harmonyos" => {
            mobile_bridge::dispatch_mobile_action(
                "clipboard.get",
                &json!({}),
                Duration::from_secs(8),
            )
            .await
        }
        "windows" => windows_clip_get().await,
        "macos" => {
            let bytes = command_bytes("pbpaste", &[]).await?;
            Ok(json!({ "text": String::from_utf8_lossy(&bytes).trim().to_string() }))
        }
        _ => linux_clip_get().await,
    }
}

async fn clipboard_set(platform: &str, text: &str) -> Result<Value, String> {
    match platform {
        "android" | "harmonyos" => {
            mobile_bridge::dispatch_mobile_action(
                "clipboard.set",
                &json!({ "text": text }),
                Duration::from_secs(8),
            )
            .await
        }
        "windows" => windows_clip_set(text).await,
        "macos" => macos_clip_set(text).await,
        _ => linux_clip_set(text).await,
    }
}

fn authorize_desktop_input(params: &Value) -> Result<(), String> {
    #[cfg(feature = "desktop-host")]
    {
        let hub = SharedDesktopHub::global();
        let human = params.get("human").and_then(Value::as_bool).unwrap_or(false);
        if human {
            hub.arbiter().on_human_input();
            return Ok(());
        }
        let force = params.get("force").and_then(Value::as_bool).unwrap_or(false);
        hub.arbiter()
            .try_acquire_agent(force)
            .map_err(|blocked| blocked.to_string())?;
    }
    #[cfg(not(feature = "desktop-host"))]
    let _ = params;
    Ok(())
}

fn clipboard_text(params: &Value) -> Result<String, String> {
    let text = params
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing text".to_string())?;
    if text.len() > 8_000 {
        return Err("clipboard text is too long".to_string());
    }
    Ok(text.to_string())
}

fn image_value(bytes: &[u8]) -> Result<Value, String> {
    if bytes.len() < 32 {
        return Err("screenshot is empty".to_string());
    }
    if bytes.len() > 4_000_000 {
        return Err("screenshot is too large".to_string());
    }
    let (mime, dims) = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        ("image/png", png_size(bytes))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ("image/jpeg", jpeg_size(bytes))
    } else {
        return Err("unsupported image format".to_string());
    };
    let (w, h) = dims.unwrap_or((0, 0));
    Ok(json!({
        "ok": true,
        "mime": mime,
        "width": w,
        "height": h,
        "screen_width": w,
        "screen_height": h,
        "image_b64": B64.encode(bytes),
    }))
}

pub fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((w, h))
}

pub fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    while i + 9 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        if matches!(
            marker,
            0xC0 | 0xC1 | 0xC2 | 0xC3 | 0xC5 | 0xC6 | 0xC7 | 0xC9 | 0xCA | 0xCB | 0xCD | 0xCE | 0xCF
        ) {
            let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32;
            return Some((w, h));
        }
        if i + 4 >= bytes.len() {
            break;
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if len < 2 {
            break;
        }
        i += 2 + len;
    }
    None
}

fn coord(params: &Value, name: &str) -> Result<i32, String> {
    let val = params
        .get(name)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f.round() as i64)))
        .ok_or_else(|| format!("missing {name}"))?;
    if !(-10_000..=20_000).contains(&val) {
        return Err(format!("{name} out of range"));
    }
    Ok(val as i32)
}

fn map_key_name(raw: &str) -> Result<String, String> {
    let key = raw.trim();
    if key.is_empty() || key.len() > 64 {
        return Err("invalid key".to_string());
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'))
    {
        return Err("unsupported key syntax".to_string());
    }
    Ok(key.to_string())
}

async fn tool_exists(program: &str) -> bool {
    tokio::process::Command::new("sh")
        .args(["-c", &format!("command -v {program} >/dev/null 2>&1")])
        .status()
        .await
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
fn apply_linux_session_env(cmd: &mut tokio::process::Command) {
    let runtime_dir = capture::display::runtime_dir();
    if std::env::var_os("XDG_RUNTIME_DIR").is_none_or(|v| v.is_empty()) {
        cmd.env("XDG_RUNTIME_DIR", &runtime_dir);
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_none_or(|v| v.is_empty()) {
        for i in 0..8 {
            let candidate = format!("wayland-{i}");
            let sock = runtime_dir.join(&candidate);
            if std::os::unix::net::UnixStream::connect(&sock).is_ok() {
                cmd.env("WAYLAND_DISPLAY", candidate);
                break;
            }
        }
    }
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        for num in [0, 1, 6] {
            let xsock = format!("/tmp/.X11-unix/X{num}");
            if std::path::Path::new(&xsock).exists() {
                cmd.env("DISPLAY", format!(":{num}"));
                break;
            }
        }
    }
}

#[cfg(not(all(feature = "desktop-host", target_os = "linux")))]
fn apply_linux_session_env(_cmd: &mut tokio::process::Command) {}

async fn command_bytes(program: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut cmd = tokio::process::Command::new(program);
    apply_linux_session_env(&mut cmd);
    let output = cmd
        .args(args)
        .output()
        .await
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                format!("{program} is not installed")
            } else {
                format!("{program}: {err}")
            }
        })?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("{program} failed: {}", err.trim()));
    }
    Ok(output.stdout)
}

async fn linux_capture(params: &Value) -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", target_os = "linux"))]
    let _virtual_display_guard = {
        let displays = tokio::task::spawn_blocking(|| capture::capture_displays().unwrap_or_default())
            .await
            .unwrap_or_default();
        let need_virtual = displays.is_empty()
            || displays
                .iter()
                .all(|d| d.description.starts_with("DRM/KMS ("));
        if need_virtual {
            tokio::task::spawn_blocking(acquire_linux_virtual_display)
                .await
                .ok()
                .and_then(Result::ok)
        } else {
            None
        }
    };

    let display = params
        .get("display")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));
    let quality = params
        .get("quality")
        .and_then(Value::as_u64)
        .unwrap_or(78)
        .clamp(30, 95);
    let q_str = quality.to_string();

    let mut missing = Vec::new();
    // Wayland `grim` supports `-o <output>` and `-q <quality>` directly.
    let grim_args: Vec<String> = match display {
        Some(out) => vec![
            "-o".into(),
            out.into(),
            "-t".into(),
            "jpeg".into(),
            "-q".into(),
            q_str.clone(),
            "-".into(),
        ],
        None => vec!["-t".into(), "jpeg".into(), "-q".into(), q_str, "-".into()],
    };
    let grim_refs: Vec<&str> = grim_args.iter().map(String::as_str).collect();
    match command_bytes("grim", &grim_refs).await {
        Ok(bytes) => {
            if let Ok(val) = image_value(&bytes) {
                return Ok(val);
            }
        }
        Err(err) => missing.push(err),
    }

    for (program, args) in [
        ("grim", &["-t", "png", "-"][..]),
        ("import", &["-window", "root", "jpeg:-"][..]),
    ] {
        match command_bytes(program, args).await {
            Ok(bytes) => {
                if let Ok(val) = image_value(&bytes) {
                    return Ok(val);
                }
            }
            Err(err) => missing.push(err),
        }
    }

    let tmp_path =
        std::env::temp_dir().join(format!("astmora-ctrl-cap-{}.png", Uuid::now_v7().simple()));
    let tmp_str = tmp_path.to_string_lossy().into_owned();
    match command_bytes("spectacle", &["-b", "-n", "-o", &tmp_str]).await {
        Ok(_) => {
            let read_res = std::fs::read(&tmp_path);
            let _ = std::fs::remove_file(&tmp_path);
            if let Ok(bytes) = read_res {
                if let Ok(val) = image_value(&bytes) {
                    return Ok(val);
                }
            }
        }
        Err(err) => {
            let _ = std::fs::remove_file(&tmp_path);
            missing.push(err);
        }
    }

    Err(format!(
        "当前 Linux 节点无可用桌面截图工具（需 Wayland grim / KDE spectacle / X11 import）：{}",
        missing.join("; ")
    ))
}

async fn linux_input(params: &Value) -> Result<Value, String> {
    authorize_desktop_input(params)?;
    #[cfg(all(feature = "desktop-host", target_os = "linux"))]
    {
        let p = params.clone();
        match tokio::task::spawn_blocking(move || linux_native_input::dispatch_sync(&p))
            .await
            .map_err(|e| format!("linux native input task failed: {e}"))?
        {
            Ok(v) => return Ok(v),
            Err(err) if err == "unicode_paste_needed" => {
                if let Some(text) = params.get("text").and_then(Value::as_str) {
                    if linux_clip_set(text).await.is_ok() {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        let paste = json!({ "kind": "hotkey", "key": "ctrl+v" });
                        let _ = tokio::task::spawn_blocking(move || {
                            linux_native_input::dispatch_sync(&paste)
                        })
                        .await;
                        if params.get("submit").and_then(Value::as_bool).unwrap_or(false) {
                            tokio::time::sleep(Duration::from_millis(40)).await;
                            let enter = json!({ "kind": "key", "key": "Return" });
                            let _ = tokio::task::spawn_blocking(move || {
                                linux_native_input::dispatch_sync(&enter)
                            })
                            .await;
                        }
                        return Ok(json!({ "ok": true }));
                    }
                }
            }
            Err(_) => {}
        }
    }
    if tool_exists("ydotool").await {
        if let Ok(v) = ydotool_input(params).await {
            return Ok(v);
        }
    }
    if tool_exists("xdotool").await {
        return xdotool_input(params).await;
    }
    Err("需要 Wayland zwlr_virtual_pointer_v1 + /dev/uinput、ydotool 或 xdotool 以注入键鼠输入".to_owned())
}

async fn xdotool_input(params: &Value) -> Result<Value, String> {
    let kind = params
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("mouse");
    match kind {
        "key" | "hotkey" => {
            let key = map_key_name(params.get("key").and_then(Value::as_str).unwrap_or(""))?;
            command_bytes("xdotool", &["key", "--", &key]).await?;
        }
        "text" => {
            let text = params
                .get("text")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 4_000)
                .ok_or_else(|| "missing text".to_string())?;
            command_bytes("xdotool", &["type", "--", text]).await?;
            if params.get("submit").and_then(Value::as_bool) == Some(true) {
                let _ = command_bytes("xdotool", &["key", "--", "Return"]).await;
            }
        }
        "tap" | "mouse" => {
            let action = params
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("click");
            let x = coord(params, "x").unwrap_or(0);
            let y = coord(params, "y").unwrap_or(0);
            let (xs, ys) = (x.to_string(), y.to_string());
            if matches!(action, "move" | "click" | "down" | "up" | "double") || kind == "tap" {
                command_bytes("xdotool", &["mousemove", "--sync", &xs, &ys]).await?;
            }
            let button = match params
                .get("button")
                .and_then(Value::as_str)
                .unwrap_or("left")
            {
                "right" => "3",
                "middle" => "2",
                _ => "1",
            };
            match action {
                "move" => {}
                "down" => {
                    command_bytes("xdotool", &["mousedown", button]).await?;
                }
                "up" => {
                    command_bytes("xdotool", &["mouseup", button]).await?;
                }
                "double" => {
                    command_bytes("xdotool", &["click", "--repeat", "2", button]).await?;
                }
                "scroll" => {
                    let dy = params.get("dy").and_then(Value::as_i64).unwrap_or(-1);
                    let btn = if dy < 0 { "4" } else { "5" };
                    let times = dy.unsigned_abs().clamp(1, 6) as usize;
                    for _ in 0..times {
                        command_bytes("xdotool", &["click", btn]).await?;
                    }
                }
                _ => {
                    command_bytes("xdotool", &["click", button]).await?;
                }
            }
        }
        "swipe" | "drag" => {
            let (xs, ys) = (coord(params, "x")?.to_string(), coord(params, "y")?.to_string());
            let (x2s, y2s) = (
                coord(params, "x2")?.to_string(),
                coord(params, "y2")?.to_string(),
            );
            command_bytes("xdotool", &["mousemove", "--sync", &xs, &ys]).await?;
            command_bytes("xdotool", &["mousedown", "1"]).await?;
            command_bytes("xdotool", &["mousemove", "--sync", &x2s, &y2s]).await?;
            command_bytes("xdotool", &["mouseup", "1"]).await?;
        }
        "reset" => {}
        other => return Err(format!("unsupported input kind '{other}'")),
    }
    Ok(json!({ "ok": true }))
}

async fn ydotool_input(params: &Value) -> Result<Value, String> {
    let kind = params
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("mouse");
    match kind {
        "key" | "hotkey" => {
            let key = map_key_name(params.get("key").and_then(Value::as_str).unwrap_or(""))?;
            command_bytes("ydotool", &["key", &key]).await?;
        }
        "text" => {
            let text = params
                .get("text")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 4_000)
                .ok_or_else(|| "missing text".to_string())?;
            command_bytes("ydotool", &["type", "--", text]).await?;
            if params.get("submit").and_then(Value::as_bool) == Some(true) {
                let _ = command_bytes("ydotool", &["key", "28:1", "28:0"]).await;
            }
        }
        "tap" | "mouse" | "swipe" | "drag" => {
            let xs = coord(params, "x")?.to_string();
            let ys = coord(params, "y")?.to_string();
            command_bytes("ydotool", &["mousemove", "-a", &xs, &ys]).await?;
            if matches!(kind, "swipe" | "drag") {
                let x2s = coord(params, "x2")?.to_string();
                let y2s = coord(params, "y2")?.to_string();
                command_bytes("ydotool", &["click", "0x40"]).await?;
                command_bytes("ydotool", &["mousemove", "-a", &x2s, &y2s]).await?;
                command_bytes("ydotool", &["click", "0x80"]).await?;
            } else if params.get("action").and_then(Value::as_str) == Some("scroll") {
                let dy = params.get("dy").and_then(Value::as_i64).unwrap_or(-1);
                let dy_s = dy.clamp(-12, 12).to_string();
                command_bytes("ydotool", &["mousemove", "-w", "--", "0", &dy_s]).await?;
            } else if params.get("action").and_then(Value::as_str) != Some("move") {
                let action = params
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("click");
                let btn_name = params
                    .get("button")
                    .and_then(Value::as_str)
                    .unwrap_or("left");
                let (click_code, down_code, up_code) = match btn_name {
                    "right" => ("0xC1", "0x41", "0x81"),
                    "middle" => ("0xC2", "0x42", "0x82"),
                    _ => ("0xC0", "0x40", "0x80"),
                };
                match action {
                    "down" => {
                        command_bytes("ydotool", &["click", down_code]).await?;
                    }
                    "up" => {
                        command_bytes("ydotool", &["click", up_code]).await?;
                    }
                    "double" => {
                        command_bytes("ydotool", &["click", "--repeat", "2", click_code]).await?;
                    }
                    _ => {
                        command_bytes("ydotool", &["click", click_code]).await?;
                    }
                }
            }
        }
        "reset" => {}
        other => return Err(format!("unsupported input kind '{other}'")),
    }
    Ok(json!({ "ok": true }))
}

async fn linux_clip_get() -> Result<Value, String> {
    for (program, args) in [
        ("wl-paste", &["--no-newline"][..]),
        ("xclip", &["-selection", "clipboard", "-o"][..]),
        ("xsel", &["--clipboard", "--output"][..]),
    ] {
        if let Ok(bytes) = command_bytes(program, args).await {
            return Ok(json!({ "text": String::from_utf8_lossy(&bytes).trim().to_string() }));
        }
    }
    Err("需要 wl-paste、xclip 或 xsel 读取剪贴板".to_owned())
}

async fn linux_clip_set(text: &str) -> Result<Value, String> {
    for program in ["wl-copy", "xclip", "xsel"] {
        let args: &[&str] = match program {
            "wl-copy" => &[],
            "xclip" => &["-selection", "clipboard"],
            _ => &["--clipboard", "--input"],
        };
        let mut cmd = tokio::process::Command::new(program);
        apply_linux_session_env(&mut cmd);
        let mut child = match cmd
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => continue,
        };
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            let _ = stdin.write_all(text.as_bytes()).await;
        }
        if child.wait().await.map(|s| s.success()).unwrap_or(false) {
            return Ok(json!({ "ok": true }));
        }
    }
    Err("需要 wl-copy、xclip 或 xsel 写入剪贴板".to_owned())
}

async fn macos_capture() -> Result<Value, String> {
    let path = std::env::temp_dir().join(format!("astmora-ctrl-{}.jpg", Uuid::now_v7().simple()));
    let path_s = path.to_string_lossy().to_string();
    let res = command_bytes("screencapture", &["-t", "jpg", "-x", &path_s]).await;
    let bytes = std::fs::read(&path).map_err(|err| format!("screencapture: {err}"));
    let _ = std::fs::remove_file(&path);
    res?;
    image_value(&bytes?)
}

async fn macos_input(params: &Value) -> Result<Value, String> {
    authorize_desktop_input(params)?;
    let kind = params
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("mouse");
    let script = match kind {
        "text" => {
            let text = params
                .get("text")
                .and_then(Value::as_str)
                .filter(|s| s.len() <= 2_000)
                .ok_or_else(|| "missing text".to_string())?;
            let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
            format!("tell application \"System Events\" to keystroke \"{escaped}\"")
        }
        _ => return Err("macOS input currently supports text via AppleScript".to_owned()),
    };
    command_bytes("osascript", &["-e", &script]).await?;
    Ok(json!({ "ok": true }))
}

async fn macos_clip_set(text: &str) -> Result<Value, String> {
    let mut child = tokio::process::Command::new("pbcopy")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|err| format!("pbcopy: {err}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        use tokio::io::AsyncWriteExt;
        stdin
            .write_all(text.as_bytes())
            .await
            .map_err(|err| format!("pbcopy: {err}"))?;
    }
    child.wait().await.map_err(|err| format!("pbcopy: {err}"))?;
    Ok(json!({ "ok": true }))
}

async fn windows_capture(params: &Value) -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let display = params
            .get("display")
            .and_then(Value::as_str)
            .map(str::to_string);
        let max_edge = params
            .get("max_long_edge")
            .or_else(|| params.get("maxLongEdge"))
            .and_then(Value::as_u64)
            .unwrap_or(1600)
            .clamp(320, 3840) as u32;
        let quality = params
            .get("quality")
            .and_then(Value::as_u64)
            .unwrap_or(78)
            .clamp(30, 95) as u8;
        let hub = Arc::clone(SharedDesktopHub::global());
        let shot = tokio::task::spawn_blocking(move || {
            winmedia::snapshot::capture_display_jpeg(&hub, display.as_deref(), max_edge, quality)
        })
        .await
        .map_err(|err| format!("windows capture task failed: {err}"))?
        .map_err(|err| format!("{err:#}"))?;
        if shot.jpeg_bytes.len() > 2_500_000 {
            return Err("screenshot is too large".into());
        }
        Ok(json!({
            "ok": true,
            "mime": shot.mime,
            "width": shot.width,
            "height": shot.height,
            "screen_width": shot.screen_width,
            "screen_height": shot.screen_height,
            "image_b64": B64.encode(&shot.jpeg_bytes),
            "display": shot.display,
            "source": shot.source,
            "controlState": SharedDesktopHub::global().status(),
        }))
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        let _ = params;
        Err("Windows remote capture runs only on Windows".to_owned())
    }
}

async fn windows_input(params: &Value) -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let params = params.clone();
        let hub = Arc::clone(SharedDesktopHub::global());
        tokio::task::spawn_blocking(move || winmedia::desktop::perform_agent_input(&hub, &params))
            .await
            .map_err(|err| format!("windows input task failed: {err}"))?
            .map_err(|err| format!("{err:#}"))
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        let _ = params;
        Err("Windows remote input runs only on Windows".to_owned())
    }
}

async fn windows_clip_get() -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let text = tokio::task::spawn_blocking(winmedia::get_clipboard_text)
            .await
            .map_err(|err| format!("windows clipboard task failed: {err}"))?
            .map_err(|err| format!("{err:#}"))?;
        Ok(json!({ "text": text }))
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        Err("Windows clipboard runs only on Windows".to_owned())
    }
}

async fn windows_clip_set(text: &str) -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let owned = text.to_string();
        tokio::task::spawn_blocking(move || winmedia::set_clipboard_text(&owned))
            .await
            .map_err(|err| format!("windows clipboard task failed: {err}"))?
            .map_err(|err| format!("{err:#}"))?;
        Ok(json!({ "ok": true }))
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        let _ = text;
        Err("Windows clipboard runs only on Windows".to_owned())
    }
}

/// Result of attempting synchronous desktop input execution on the persistent input thread.
#[cfg_attr(not(all(feature = "desktop-host", any(target_os = "linux", windows))), allow(dead_code))]
pub(crate) enum SyncInputResult {
    Ok,
    NeedAsyncFallback,
    Err(String),
}

/// Executes human remote-control input directly without spawning a Tokio `spawn_blocking` task.
/// Returns `NeedAsyncFallback` when async clipboard/external tools (e.g. Unicode paste or X11
/// `xdotool`) or non-desktop targets are required.
pub(crate) fn execute_stream_input_sync(params: &Value) -> SyncInputResult {
    let platform = host_platform();
    let mut effective_params = params.clone();
    if let Some(obj) = effective_params.as_object_mut() {
        obj.entry("human").or_insert(Value::Bool(true));
    }

    #[cfg(all(feature = "desktop-host", windows))]
    if platform == "windows" {
        let hub = Arc::clone(SharedDesktopHub::global());
        return match winmedia::desktop::perform_agent_input(&hub, &effective_params) {
            Ok(_) => SyncInputResult::Ok,
            Err(err) => SyncInputResult::Err(format!("{err:#}")),
        };
    }

    #[cfg(all(feature = "desktop-host", target_os = "linux"))]
    if platform == "linux" {
        if let Err(err) = authorize_desktop_input(&effective_params) {
            return SyncInputResult::Err(err);
        }
        return match linux_native_input::dispatch_sync(&effective_params) {
            Ok(_) => SyncInputResult::Ok,
            Err(_) => SyncInputResult::NeedAsyncFallback,
        };
    }

    let _ = effective_params;
    SyncInputResult::NeedAsyncFallback
}

/// Dedicated persistent OS input worker thread for live desktop remote control streams.
/// Eliminates per-event `tokio::task::spawn_blocking` scheduling overhead at 125Hz mouse tracking
/// while preserving strict FIFO ordering for discrete actions and coalescing hover moves.
pub(crate) struct StreamInputWorker {
    #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
    inner: Option<Arc<DesktopInputWorkerState>>,
}

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
struct DesktopInputWorkerState {
    queue: StdMutex<(VecDeque<Value>, Option<Value>, bool)>,
    cv: Condvar,
}

impl StreamInputWorker {
    pub(crate) fn spawn(
        ev_tx: tokio::sync::mpsc::Sender<Value>,
        async_fallback_tx: tokio::sync::mpsc::Sender<Value>,
    ) -> Self {
        #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
        {
            if matches!(host_platform(), "windows" | "linux") {
                let state = Arc::new(DesktopInputWorkerState {
                    queue: StdMutex::new((VecDeque::with_capacity(16), None, false)),
                    cv: Condvar::new(),
                });
                let worker_state = Arc::clone(&state);
                let _ = std::thread::Builder::new()
                    .name("astmora-input".to_owned())
                    .spawn(move || {
                        loop {
                            let item = {
                                let mut guard = worker_state
                                    .queue
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                loop {
                                    if let Some(cmd) = guard.0.pop_front() {
                                        // Discrete actions supersede any older hover move.
                                        guard.1 = None;
                                        break cmd;
                                    }
                                    if let Some(mv) = guard.1.take() {
                                        break mv;
                                    }
                                    if guard.2 {
                                        return;
                                    }
                                    guard = worker_state
                                        .cv
                                        .wait(guard)
                                        .unwrap_or_else(|e| e.into_inner());
                                }
                            };
                            match execute_stream_input_sync(&item) {
                                SyncInputResult::Ok => {}
                                SyncInputResult::NeedAsyncFallback => {
                                    let _ = async_fallback_tx.try_send(item);
                                }
                                SyncInputResult::Err(err) => {
                                    let _ = ev_tx.try_send(json!({
                                        "type": "input_error",
                                        "message": err,
                                    }));
                                }
                            }
                        }
                    });
                return Self { inner: Some(state) };
            }
        }
        let _ = (ev_tx, async_fallback_tx);
        Self {
            #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
            inner: None,
        }
    }

    pub(crate) fn is_native_active(&self) -> bool {
        #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
        {
            self.inner.is_some()
        }
        #[cfg(not(all(feature = "desktop-host", any(target_os = "linux", windows))))]
        {
            false
        }
    }

    pub(crate) fn push_discrete(&self, payload: Value) {
        #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
        if let Some(ref inner) = self.inner {
            let mut guard = inner.queue.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.2 {
                if guard.0.len() >= 64 {
                    guard.0.pop_front();
                }
                guard.0.push_back(payload);
                inner.cv.notify_one();
            }
            return;
        }
        let _ = payload;
    }

    pub(crate) fn set_latest_move(&self, payload: Value) {
        #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
        if let Some(ref inner) = self.inner {
            let mut guard = inner.queue.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.2 {
                guard.1 = Some(payload);
                inner.cv.notify_one();
            }
            return;
        }
        let _ = payload;
    }
}

impl Drop for StreamInputWorker {
    fn drop(&mut self) {
        #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
        if let Some(ref inner) = self.inner {
            if let Ok(mut guard) = inner.queue.lock() {
                guard.2 = true;
                inner.cv.notify_one();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_open_url_validates_http_and_rejects_unsafe_schemes() {
        assert_eq!(
            validate_desktop_open_url("https://example.com/docs?q=1").unwrap(),
            "https://example.com/docs?q=1"
        );
        assert_eq!(
            validate_desktop_open_url("http://127.0.0.1:8080/app").unwrap(),
            "http://127.0.0.1:8080/app"
        );
        assert!(validate_desktop_open_url("file:///etc/passwd").is_err());
        assert!(validate_desktop_open_url("javascript:alert(1)").is_err());
        assert!(validate_desktop_open_url("https://example.com/a b").is_err());
        assert!(validate_desktop_open_url("https://example.com/\nfoo").is_err());
        assert!(validate_desktop_open_url("").is_err());
        assert!(supported_actions_for("linux").iter().any(|a| a == "desktop.open_url"));
        assert!(supported_actions_for("windows").iter().any(|a| a == "desktop.open_url"));
        assert!(supported_actions_for("macos").iter().any(|a| a == "desktop.open_url"));
        assert!(!supported_actions_for("android").iter().any(|a| a == "desktop.open_url"));
    }
}
