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
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
#[cfg(feature = "desktop-host")]
use std::sync::{Condvar, Mutex as StdMutex};
use std::sync::{Arc, OnceLock, RwLock};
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
        // Run %TEMP% watchdog flag scan & ZakoVDD preflight off the startup thread so large temp
        // directories or PnP checks on Windows never delay HTTP listener bind.
        let _ = std::thread::Builder::new()
            .name("astmora-display-watchdog-recover".into())
            .spawn(winmedia::prepare_virtual_display_driver);
    }
    #[cfg(all(feature = "desktop-host", target_os = "linux"))]
    {
        let _ = std::thread::Builder::new()
            .name("astmora-display-watchdog-recover".into())
            .spawn(capture::recover_stale_display_watchdogs);
    }
}

/// If launched with `--install-vdd-driver`, `--repair-vdd-acl`, or `--uninstall-vdd-driver`
/// (typically via UAC elevation from `winmedia::launch_elevated_vdd_action`), performs the
/// requested ZakoVDD virtual-display driver maintenance and returns `Some(result)`.
pub fn maybe_run_vdd_maintenance_from_env() -> Option<Result<(), String>> {
    let args: Vec<String> = std::env::args().collect();
    let action = args.get(1).map(String::as_str)?;
    if !matches!(
        action,
        "--install-vdd-driver" | "--repair-vdd-acl" | "--uninstall-vdd-driver"
    ) {
        return None;
    }
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let res = match action {
            "--install-vdd-driver" => {
                let dir = winmedia::default_bundled_driver_dir().ok_or_else(|| {
                    "未找到内置 ZakoVDD 驱动目录（drivers\\zakovdd）".to_owned()
                });
                dir.and_then(|d| {
                    winmedia::install_bundled_virtual_display_driver(&d)
                        .map_err(|e| format!("{e:#}"))
                })
            }
            "--repair-vdd-acl" => {
                winmedia::repair_virtual_display_driver_acl().map_err(|e| format!("{e:#}"))
            }
            "--uninstall-vdd-driver" => {
                winmedia::uninstall_virtual_display_driver(None).map_err(|e| format!("{e:#}"))
            }
            _ => Ok(()),
        };
        return Some(res);
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        Some(Err("ZakoVDD 虚拟屏驱动维护仅支持 Windows".to_owned()))
    }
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
        #[cfg(windows)]
        cached_driver: Option<(std::time::Instant, winmedia::VirtualDisplayDriverStatus)>,
    }

    impl Default for State {
        fn default() -> Self {
            Self {
                mode: VirtualDisplayMode::Off,
                count: 0,
                session: None,
                assigned_displays: Vec::new(),
                created_virtual_displays: Vec::new(),
                #[cfg(windows)]
                cached_driver: None,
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

    fn build_snapshot(state: &mut State, force_refresh_driver: bool) -> Value {
        #[cfg(windows)]
        let (driver_name, driver_installed, driver_ready, needs_acl_repair, bundled, detail) = {
            let now = std::time::Instant::now();
            let cached = if force_refresh_driver {
                None
            } else {
                state.cached_driver.as_ref().and_then(|(at, st)| {
                    let ttl = if st.ready {
                        Duration::from_secs(15)
                    } else {
                        Duration::from_secs(5)
                    };
                    (now.duration_since(*at) < ttl).then(|| st.clone())
                })
            };
            let st = match cached {
                Some(st) => st,
                None => {
                    let fresh = winmedia::virtual_display_driver_status();
                    state.cached_driver = Some((now, fresh.clone()));
                    fresh
                }
            };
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
        let _ = force_refresh_driver;
        #[cfg(target_os = "linux")]
        let (driver_name, driver_installed, driver_ready, needs_acl_repair, bundled, detail) = (
            "Wayland/Niri".to_owned(),
            true,
            true,
            false,
            true,
            "支持 Wayland/Niri 虚拟显示输出".to_owned(),
        );

        #[cfg(target_os = "linux")]
        let (eff_mode, eff_count, eff_active, eff_virtuals) = {
            let mut virtuals = if state.session.is_some() && state.mode != VirtualDisplayMode::Off {
                state.created_virtual_displays.clone()
            } else {
                Vec::new()
            };
            if virtuals.is_empty() {
                virtuals = super::active_headless_virtual_displays();
            }
            if virtuals.is_empty() {
                virtuals = capture::capture_displays()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|d| capture::is_virtual_head(&d.name, &d.description))
                    .map(|d| d.name)
                    .collect();
            }
            let active = !virtuals.is_empty();
            let count = if state.count > 0 {
                state.count
            } else {
                virtuals.len() as u8
            };
            let mode = if state.mode == VirtualDisplayMode::Off && active {
                "extend"
            } else {
                mode_to_str(state.mode)
            };
            (mode, count, active, virtuals)
        };
        #[cfg(not(target_os = "linux"))]
        let (eff_mode, eff_count, eff_active, eff_virtuals) = (
            mode_to_str(state.mode),
            state.count,
            state.session.is_some() && state.mode != VirtualDisplayMode::Off,
            state.created_virtual_displays.clone(),
        );

        json!({
            "supported": true,
            "driverName": driver_name,
            "driverInstalled": driver_installed,
            "driverReady": driver_ready,
            "needsAclRepair": needs_acl_repair,
            "bundled": bundled,
            "detail": detail,
            "mode": eff_mode,
            "count": eff_count,
            "active": eff_active,
            "assignedDisplays": state.assigned_displays,
            "virtualDisplays": eff_virtuals,
        })
    }

    pub fn status_sync() -> Value {
        let mut state = lock_state();
        build_snapshot(&mut state, false)
    }

    pub fn status_sync_fresh() -> Value {
        let mut state = lock_state();
        build_snapshot(&mut state, true)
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
            let mut removed_names = state.created_virtual_displays.clone();
            let had_session = state.session.take().is_some();
            state.mode = VirtualDisplayMode::Off;
            state.count = 0;
            state.assigned_displays.clear();
            state.created_virtual_displays.clear();
            #[cfg(target_os = "linux")]
            let (released_headless, cleaned_orphans) = {
                for name in super::active_headless_virtual_displays() {
                    if !removed_names.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
                        removed_names.push(name);
                    }
                }
                for d in capture::capture_displays().unwrap_or_default() {
                    if capture::is_virtual_head(&d.name, &d.description)
                        && !removed_names.iter().any(|x| x.eq_ignore_ascii_case(&d.name))
                    {
                        removed_names.push(d.name);
                    }
                }
                let released = super::force_release_linux_headless_virtual_display();
                let cleaned = capture::cleanup_orphan_drm_virtual_displays();
                (released, cleaned)
            };
            #[cfg(not(target_os = "linux"))]
            let (released_headless, cleaned_orphans) = (false, 0usize);

            let hub = SharedDesktopHub::global();
            hub.set_virtual_displays(Vec::new());
            if let Some(agent_disp) = hub.agent_display() {
                if removed_names
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(&agent_disp))
                {
                    hub.set_agent_display(None);
                }
            }
            if had_session || released_headless || cleaned_orphans > 0 {
                std::thread::sleep(Duration::from_millis(200));
            }
            return Ok(build_snapshot(&mut state, true));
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
            return Ok(build_snapshot(&mut state, true));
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
        if !created.is_empty() {
            apply_resolution_to_virtuals(&created, width, height, scale_percent);
        }

        state.mode = mode;
        state.count = count;
        state.assigned_displays = assigned;
        state.created_virtual_displays = created;
        state.session = Some(sess);
        SharedDesktopHub::global().set_virtual_displays(state.created_virtual_displays.clone());
        Ok(build_snapshot(&mut state, true))
    }

    pub fn managed_virtual_displays_sync() -> Vec<String> {
        let state = lock_state();
        if state.session.is_some() && state.mode != VirtualDisplayMode::Off {
            state.created_virtual_displays.clone()
        } else {
            Vec::new()
        }
    }

    pub fn ensure_extend_sync(
        width: Option<u16>,
        height: Option<u16>,
        scale_percent: Option<u16>,
    ) -> Result<Value, String> {
        let cur = status_sync();
        if cur.get("active").and_then(Value::as_bool) == Some(true)
            && cur
                .get("virtualDisplays")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
        {
            return Ok(cur);
        }
        apply_sync(&json!({
            "mode": "extend",
            "count": 1,
            "width": width.unwrap_or(1920),
            "height": height.unwrap_or(1080),
            "scale_percent": scale_percent.unwrap_or(100),
        }))
    }
}

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
pub(crate) fn ensure_extend_virtual_display_sync(
    width: Option<u16>,
    height: Option<u16>,
    scale_percent: Option<u16>,
) -> Result<Value, String> {
    host_virtual_display::ensure_extend_sync(width, height, scale_percent)
}

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
pub(crate) fn display_rect_for_name(name: &str) -> Option<(String, i32, i32, u32, u32)> {
    let target = name.trim();
    if target.is_empty() {
        return None;
    }
    #[cfg(windows)]
    {
        let caps = winmedia::capture_displays().ok()?;
        let found = caps
            .into_iter()
            .find(|c| c.device_name.eq_ignore_ascii_case(target))?;
        return Some((
            found.device_name,
            found.left,
            found.top,
            found.width,
            found.height,
        ));
    }
    #[cfg(target_os = "linux")]
    {
        let caps = capture::capture_displays().ok()?;
        let found = caps
            .into_iter()
            .find(|c| c.name.eq_ignore_ascii_case(target))?;
        return Some((found.name, found.x, found.y, found.width, found.height));
    }
}

#[cfg(not(all(feature = "desktop-host", any(target_os = "linux", windows))))]
#[allow(dead_code)]
pub(crate) fn display_rect_for_name(_name: &str) -> Option<(String, i32, i32, u32, u32)> {
    None
}

/// Returns `(display_name, left, top, width, height)` for the first currently active virtual
/// display managed by `astmora-control`, if any.
pub fn active_virtual_display_rect() -> Option<(String, i32, i32, u32, u32)> {
    #[cfg(target_os = "linux")]
    if crate::isolated_x11::is_active() {
        let (w, h) = crate::isolated_x11::dimensions();
        return Some((crate::isolated_x11::ISOLATED_DISPLAY_NAME.to_owned(), 0, 0, w, h));
    }
    #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
    {
        let virtuals = SharedDesktopHub::global().virtual_displays();
        if let Some(target) = virtuals.first() {
            if let Some(rect) = display_rect_for_name(target) {
                return Some(rect);
            }
        }
    }
    #[cfg(all(feature = "desktop-host", windows))]
    if crate::isolated_win::is_active() {
        let (w, h) = crate::isolated_win::dimensions();
        return Some((
            crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME.to_owned(),
            0,
            0,
            w,
            h,
        ));
    }
    None
}

pub fn targets_isolated_display(params: &Value) -> bool {
    let raw = params.get("display").and_then(Value::as_str);
    if crate::isolated_x11::is_main_screen_alias(raw) {
        return false;
    }
    if crate::isolated_x11::is_isolated_display_alias(raw)
        || crate::isolated_win::is_isolated_win_alias(raw)
    {
        return true;
    }
    if let Some(s) = raw.map(str::trim) {
        if s.eq_ignore_ascii_case("@virtual") || s.eq_ignore_ascii_case("virtual") {
            #[cfg(feature = "desktop-host")]
            {
                if !SharedDesktopHub::global().virtual_displays().is_empty() {
                    return false;
                }
            }
            #[cfg(target_os = "linux")]
            if crate::isolated_x11::is_active() {
                return true;
            }
            #[cfg(all(feature = "desktop-host", windows))]
            {
                return true;
            }
        }
    }
    // Also honor an explicitly pinned `agent_display` pointing to the OS isolated desktop
    // when no explicit `display` parameter was provided.
    #[cfg(feature = "desktop-host")]
    if raw
        .map(str::trim)
        .is_none_or(|s| s.is_empty() || s.eq_ignore_ascii_case("auto"))
    {
        if let Some(pinned) = SharedDesktopHub::global().agent_display() {
            if crate::isolated_x11::is_isolated_display_alias(Some(&pinned))
                || crate::isolated_win::is_isolated_win_alias(Some(&pinned))
            {
                return true;
            }
        }
    }
    false
}

pub(crate) fn resolve_effective_desktop_display(requested: Option<&str>) -> Option<String> {
    let explicit = requested
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));
    if crate::isolated_x11::is_main_screen_alias(explicit) {
        return None;
    }
    if crate::isolated_x11::is_isolated_display_alias(explicit)
        || crate::isolated_win::is_isolated_win_alias(explicit)
    {
        return Some(crate::isolated_x11::platform_isolated_display_name().to_owned());
    }
    if explicit.is_some_and(|s| s.eq_ignore_ascii_case("@virtual") || s.eq_ignore_ascii_case("virtual")) {
        #[cfg(feature = "desktop-host")]
        {
            if let Some(virt) = SharedDesktopHub::global().virtual_displays().into_iter().next() {
                return Some(virt);
            }
        }
        #[cfg(target_os = "linux")]
        if crate::isolated_x11::is_active() {
            return Some(crate::isolated_x11::ISOLATED_DISPLAY_NAME.to_owned());
        }
        #[cfg(all(feature = "desktop-host", windows))]
        {
            return Some(crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME.to_owned());
        }
    }
    #[cfg(feature = "desktop-host")]
    {
        if let Some(resolved) = SharedDesktopHub::global().resolve_target_display(explicit) {
            return Some(resolved);
        }
    }
    explicit
        .filter(|s| !s.eq_ignore_ascii_case("@virtual") && !s.eq_ignore_ascii_case("virtual"))
        .map(str::to_owned)
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
fn linux_headless_vd_slot(
) -> &'static std::sync::Mutex<Option<std::sync::Weak<capture::VirtualDisplaySession>>> {
    use std::sync::{Mutex, OnceLock, Weak};
    static ACTIVE_VD: OnceLock<Mutex<Option<Weak<capture::VirtualDisplaySession>>>> =
        OnceLock::new();
    ACTIVE_VD.get_or_init(|| Mutex::new(None))
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
pub(crate) fn active_headless_virtual_displays() -> Vec<String> {
    let guard = linux_headless_vd_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = guard.as_ref().and_then(std::sync::Weak::upgrade) {
        if existing.is_active() {
            return existing.created_virtual_displays.clone();
        }
    }
    Vec::new()
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
pub(crate) fn force_release_linux_headless_virtual_display() -> bool {
    let sess = {
        let mut guard = linux_headless_vd_slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.take().and_then(|w| w.upgrade())
    };
    match sess {
        Some(arc) => arc.force_restore(),
        None => false,
    }
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
pub(crate) fn sync_linux_virtual_displays_hub() {
    let mut names = host_virtual_display::managed_virtual_displays_sync();
    for name in active_headless_virtual_displays() {
        if !names.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
            names.push(name);
        }
    }
    for d in capture::capture_displays().unwrap_or_default() {
        if capture::is_virtual_head(&d.name, &d.description)
            && !names.iter().any(|x| x.eq_ignore_ascii_case(&d.name))
        {
            names.push(d.name);
        }
    }
    SharedDesktopHub::global().set_virtual_displays(names);
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
pub(crate) fn acquire_linux_virtual_display() -> anyhow::Result<Arc<capture::VirtualDisplaySession>> {
    let arc = {
        let mut guard = linux_headless_vd_slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.as_ref().and_then(std::sync::Weak::upgrade) {
            if existing.is_active() {
                existing
            } else {
                let session = capture::setup_virtual_display_session(
                    session::control::VirtualDisplayMode::Extend,
                    1,
                )?;
                let fresh = Arc::new(session);
                *guard = Some(Arc::downgrade(&fresh));
                fresh
            }
        } else {
            let session = capture::setup_virtual_display_session(
                session::control::VirtualDisplayMode::Extend,
                1,
            )?;
            let fresh = Arc::new(session);
            *guard = Some(Arc::downgrade(&fresh));
            fresh
        }
    };
    sync_linux_virtual_displays_hub();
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

    static LAST_AI_SEAT_PROBE: OnceLock<Mutex<std::time::Instant>> = OnceLock::new();

    fn with_input<F, R>(mut f: F) -> Result<R, String>
    where
        F: FnMut(&mut capture::RemoteInput) -> anyhow::Result<R>,
    {
        let mutex = REMOTE_INPUT.get_or_init(|| Mutex::new(None));
        let mut guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
        let ri = guard.get_or_insert_with(|| capture::RemoteInput::for_display(display_slot()));
        match f(ri) {
            Ok(v) => Ok(v),
            Err(_) => {
                // Compositor restart / logout invalidates the cached Wayland virtual-pointer
                // connection; reconnect once against the live Wayland socket and retry.
                *guard = None;
                let fresh =
                    guard.get_or_insert_with(|| capture::RemoteInput::for_display(display_slot()));
                f(fresh).map_err(|e| format!("{e:#}"))
            }
        }
    }

    pub fn is_virtual_output_name(name: &str) -> bool {
        if capture::is_virtual_head(name, "") {
            return true;
        }
        super::SharedDesktopHub::global()
            .virtual_displays()
            .iter()
            .any(|v| v.eq_ignore_ascii_case(name))
    }

    pub fn dispatch_sync(params: &Value) -> Result<Value, String> {
        let resolved_disp = super::resolve_effective_desktop_display(
            params.get("display").and_then(Value::as_str),
        );
        let use_ai_seat = resolved_disp
            .as_deref()
            .is_some_and(is_virtual_output_name);
        if let Some(ref disp) = resolved_disp {
            if let Ok(mut g) = display_slot().lock() {
                *g = Some(disp.clone());
            }
        }
        // If astmora-server started before switching to niri-multiseat, periodically re-check
        // whether `seat-ai` is now available and reconnect RemoteInput automatically.
        if use_ai_seat {
            let mutex = REMOTE_INPUT.get_or_init(|| Mutex::new(None));
            let mut guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref ri) = *guard {
                if !ri.supports_ai_seat() {
                    let probe_lock = LAST_AI_SEAT_PROBE
                        .get_or_init(|| Mutex::new(std::time::Instant::now() - Duration::from_secs(10)));
                    let should_probe = probe_lock
                        .lock()
                        .map(|mut ts| {
                            if ts.elapsed() >= Duration::from_secs(3) {
                                *ts = std::time::Instant::now();
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if should_probe && capture::has_ai_seat() {
                        *guard = None;
                    }
                }
            }
        }
        let _ = with_input(|ri| {
            ri.set_prefer_ai_seat(use_ai_seat);
            Ok(())
        });
        let kind = params
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("mouse");
        let (w, h) = current_dims_for(resolved_disp.as_deref());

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
                    for &(sc, shift) in &seq {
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

pub type LocalActionFuture = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;
pub type LocalActionExtension = Arc<dyn Fn(Value, bool) -> LocalActionFuture + Send + Sync>;

fn local_action_extensions() -> &'static RwLock<HashMap<String, LocalActionExtension>> {
    static EXTENSIONS: OnceLock<RwLock<HashMap<String, LocalActionExtension>>> = OnceLock::new();
    EXTENSIONS.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Registers an asynchronous extension action handler executed by [`execute_local_action`].
pub fn register_local_action_extension(
    action: impl Into<String>,
    handler: LocalActionExtension,
) {
    let key = action.into().trim().to_owned();
    if key.is_empty() {
        return;
    }
    if let Ok(mut map) = local_action_extensions().write() {
        map.insert(key, handler);
    }
}

fn lookup_local_action_extension(action: &str) -> Option<LocalActionExtension> {
    local_action_extensions()
        .read()
        .ok()
        .and_then(|map| map.get(action).cloned())
}

fn list_local_action_extensions() -> Vec<String> {
    let mut keys: Vec<String> = local_action_extensions()
        .read()
        .ok()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    keys.sort();
    keys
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
        "virtual.ensure".to_owned(),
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
            "desktop.open_app".to_owned(),
            "display.virtual.status".to_owned(),
            "display.virtual.apply".to_owned(),
            "display.virtual.install".to_owned(),
            "display.virtual.uninstall".to_owned(),
            "desktop.windows".to_owned(),
            "desktop.window.shuttle".to_owned(),
            "desktop.ui".to_owned(),
            "desktop.ui_action".to_owned(),
        ]);
        for ext in list_local_action_extensions() {
            if !actions.iter().any(|existing| existing == &ext) {
                actions.push(ext);
            }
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
            any(target_os = "linux", windows, target_os = "macos")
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
        "desktop.open_app" => desktop_open_app(platform, &effective_params).await,
        "display.virtual.status" => virtual_display_status().await,
        "display.virtual.apply" => virtual_display_apply(&effective_params).await,
        "display.virtual.install" => virtual_display_install(&effective_params).await,
        "display.virtual.uninstall" => virtual_display_uninstall().await,
        "desktop.windows" => desktop_windows_list(platform).await,
        "desktop.window.shuttle" => desktop_window_shuttle(platform, &effective_params).await,
        "screen.capture" => capture_screen(platform, &effective_params).await,
        "input.action" => dispatch_input(platform, &effective_params).await,
        "desktop.ui" => desktop_ui_snapshot(platform, &effective_params).await,
        "desktop.ui_action" => desktop_ui_action(platform, &effective_params).await,
        "virtual.ensure" => virtual_display_ensure(platform, &effective_params).await,
        "clipboard.get" => {
            if platform == "linux" && targets_isolated_display(&effective_params) {
                crate::isolated_x11::clipboard_get().await
            } else if platform == "linux" {
                let seat = linux_ai_seat_for_params(&effective_params).await;
                linux_clip_get_for_seat(seat.as_deref()).await
            } else {
                clipboard_get(platform).await
            }
        }
        "clipboard.set" => {
            let text = clipboard_text(&effective_params)?;
            if platform == "linux" && targets_isolated_display(&effective_params) {
                crate::isolated_x11::clipboard_set(&text).await
            } else if platform == "linux" {
                let seat = linux_ai_seat_for_params(&effective_params).await;
                linux_clip_set_for_seat(&text, seat.as_deref()).await
            } else {
                clipboard_set(platform, &text).await
            }
        }
        other if is_mobile_platform(platform) => {
            mobile_bridge::dispatch_mobile_action(other, &effective_params, Duration::from_secs(15))
                .await
        }
        other => {
            if let Some(ext) = lookup_local_action_extension(other) {
                return ext(effective_params, ai).await;
            }
            Err(format!("unsupported control action '{other}' on {platform}"))
        }
    }
}

pub async fn virtual_display_status_value() -> Value {
    virtual_display_status_value_inner(false).await
}

async fn virtual_display_status_value_inner(force_refresh: bool) -> Value {
    #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
    {
        if !is_mobile_platform(host_platform()) {
            return tokio::task::spawn_blocking(move || {
                if force_refresh {
                    host_virtual_display::status_sync_fresh()
                } else {
                    host_virtual_display::status_sync()
                }
            })
            .await
            .unwrap_or_else(|_| json!({ "supported": false, "mode": "off", "count": 0, "active": false }));
        }
    }
    let _ = force_refresh;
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
    let vd = virtual_display_status_value_inner(true).await;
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

fn find_chromium_binary() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    {
        for candidate in [
            "/opt/google/chrome/chrome",
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/microsoft-edge",
        ] {
            if std::path::Path::new(candidate).exists() {
                return Some(std::path::PathBuf::from(candidate));
            }
        }
        None
    }
    #[cfg(windows)]
    {
        for env_key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Some(root) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
                let base = std::path::PathBuf::from(root);
                for rel in [
                    r"Google\Chrome\Application\chrome.exe",
                    r"Microsoft\Edge\Application\msedge.exe",
                ] {
                    let p = base.join(rel);
                    if p.exists() {
                        return Some(p);
                    }
                }
            }
        }
        None
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        None
    }
}

async fn desktop_open_url(platform: &str, params: &Value) -> Result<Value, String> {
    let raw = params
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| "desktop.open_url 缺少 url 参数".to_owned())?;
    let url = validate_desktop_open_url(raw)?;
    let requested_disp = params.get("display").and_then(Value::as_str);
    let resolved_disp = resolve_effective_desktop_display(requested_disp);

    #[cfg(target_os = "linux")]
    if targets_isolated_display(params)
        || resolved_disp
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(crate::isolated_x11::ISOLATED_DISPLAY_NAME))
    {
        if let Some(browser_bin) = find_chromium_binary() {
            let argv = vec![browser_bin.to_string_lossy().into_owned(), url.clone()];
            crate::isolated_x11::spawn_app_in_isolated(&argv).await?;
            return Ok(json!({
                "ok": true,
                "opened": true,
                "isolated": true,
                "url": url,
                "display": crate::isolated_x11::ISOLATED_DISPLAY_NAME,
                "platform": platform,
            }));
        }
    }

    #[cfg(all(feature = "desktop-host", windows))]
    if targets_isolated_display(params)
        || resolved_disp.as_deref().is_some_and(|d| {
            d.eq_ignore_ascii_case(crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME)
        })
    {
        crate::isolated_win::spawn_url_in_isolated(&url).await?;
        return Ok(json!({
            "ok": true,
            "opened": true,
            "isolated": true,
            "url": url,
            "display": crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME,
            "platform": platform,
        }));
    }

    if let Some((vname, left, top, w, h)) = active_virtual_display_rect() {
        let targets_virtual = resolved_disp
            .as_deref()
            .is_none_or(|d| d.eq_ignore_ascii_case(&vname));
        if targets_virtual {
            if let Some(browser_bin) = find_chromium_binary() {
                let before_ids = snapshot_window_ids();
                let pos_arg = format!("--window-position={left},{top}");
                let size_arg = format!("--window-size={w},{h}");
                let mut cmd = tokio::process::Command::new(&browser_bin);
                #[cfg(all(feature = "desktop-host", target_os = "linux"))]
                apply_linux_session_env(&mut cmd);
                cmd.args(["--new-window", &pos_arg, &size_arg, &url])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(false);
                #[cfg(unix)]
                cmd.process_group(0);
                if cmd.spawn().is_ok() {
                    spawn_move_new_windows_to_display(before_ids, vname.clone());
                    return Ok(json!({
                        "ok": true,
                        "opened": true,
                        "url": url,
                        "display": vname,
                        "platform": platform,
                    }));
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        tokio::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", &url])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(false)
            .spawn()
            .map_err(|e| format!("Windows 打开浏览器失败: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        tokio::process::Command::new("open")
            .arg(&url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(false)
            .spawn()
            .map_err(|e| format!("macOS 打开浏览器失败: {e}"))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut cmd = tokio::process::Command::new("xdg-open");
        apply_linux_session_env(&mut cmd);
        cmd.arg(&url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .kill_on_drop(false);
        cmd.spawn()
            .map_err(|e| format!("Linux xdg-open 打开浏览器失败: {e}"))?;
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
    {
        return Err(format!("unsupported platform {platform} for desktop.open_url"));
    }

    Ok(json!({
        "ok": true,
        "opened": true,
        "url": url,
        "display": resolved_disp,
        "platform": platform,
    }))
}

fn validate_desktop_open_app(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("desktop.open_app 缺少 app 参数".to_owned());
    }
    if trimmed.chars().count() > 128 {
        return Err("应用名称长度超过 128 字符上限".to_owned());
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("应用名称包含非法控制字符".to_owned());
    }
    if trimmed.contains("..")
        || trimmed.chars().any(|c| {
            matches!(
                c,
                '/' | '\\' | ';' | '|' | '&' | '`' | '$' | '<' | '>' | '(' | ')' | '{' | '}'
            )
        })
    {
        return Err("应用名称包含非法路径或命令注入字符".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn desktop_app_aliases(name: &str) -> Vec<String> {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    let mut out = vec![trimmed.to_owned()];
    let extras: &[&str] = match lower.as_str() {
        "微信" | "wechat" | "weixin" => &["wechat", "weixin", "com.tencent.WeChat", "electronic-wechat", "微信"],
        "企业微信" | "wecom" | "wxwork" => &["wecom", "wxwork", "企业微信"],
        "qq" => &["qq", "linuxqq", "QQ"],
        "飞书" | "feishu" | "lark" => &["feishu", "bytedance-feishu", "lark", "飞书"],
        "钉钉" | "dingtalk" => &["dingtalk", "com.alibabainc.dingtalk", "钉钉"],
        "浏览器" | "chrome" | "谷歌浏览器" | "google chrome" => {
            &["google-chrome", "google-chrome-stable", "chromium", "chrome", "Google Chrome"]
        }
        "edge" | "微软浏览器" => &["microsoft-edge", "msedge", "Microsoft Edge"],
        "火狐" | "firefox" => &["firefox", "Firefox"],
        "终端" | "terminal" | "wt" => &["ghostty", "alacritty", "kitty", "wezterm", "gnome-terminal", "konsole", "xfce4-terminal", "xterm", "wt", "Terminal"],
        "vscode" | "vs code" | "code" => &["code", "Visual Studio Code"],
        "设置" | "settings" => &["gnome-control-center", "systemsettings", "ms-settings:", "System Settings", "Settings"],
        "记事本" | "notepad" => &["notepad", "gedit", "gnome-text-editor", "kate", "mousepad", "TextEdit"],
        "计算器" | "calculator" | "calc" => &["calc", "gnome-calculator", "kcalc", "Calculator"],
        "表格" | "excel" | "libreoffice calc" | "wps表格" => {
            &["libreoffice-calc", "localc", "et", "excel", "LibreOffice Calc"]
        }
        "文档" | "word" | "libreoffice writer" | "wps文字" => {
            &["libreoffice-writer", "lowriter", "wps", "winword", "LibreOffice Writer"]
        }
        "幻灯片" | "ppt" | "powerpoint" | "libreoffice impress" => {
            &["libreoffice-impress", "loimpress", "wpp", "powerpnt", "LibreOffice Impress"]
        }
        "office" | "libreoffice" | "wps" => {
            &["libreoffice-startcenter", "libreoffice", "wps", "LibreOffice"]
        }
        "文件" | "文件管理器" | "explorer" | "finder" => &["explorer", "nautilus", "dolphin", "thunar", "Finder"],
        "网易云音乐" | "云音乐" | "netease" => &["netease-cloud-music", "yesplaymusic", "网易云音乐"],
        _ => &[],
    };
    for &e in extras {
        if !out.iter().any(|x| x.eq_ignore_ascii_case(e)) {
            out.push(e.to_owned());
        }
    }
    out
}

#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn parse_desktop_exec_argv(exec_line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in exec_line.trim().chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if !in_single && ch == '\\' {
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
                tokens.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }

    tokens
        .into_iter()
        .filter(|tok| {
            !matches!(
                tok.as_str(),
                "%u" | "%U" | "%f" | "%F" | "%i" | "%c" | "%k" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m"
            )
        })
        .collect()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn resolve_linux_desktop_exec(aliases: &[String]) -> Option<(String, Vec<String>)> {
    use std::path::PathBuf;

    let home = std::env::var("HOME").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if !home.is_empty() {
        dirs.push(PathBuf::from(&home).join(".local/share/applications"));
        dirs.push(PathBuf::from(&home).join(".local/share/flatpak/exports/share/applications"));
    }
    dirs.push(PathBuf::from("/usr/local/share/applications"));
    dirs.push(PathBuf::from("/usr/share/applications"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));

    let mut best: Option<(u8, String, Vec<String>)> = None;

    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("desktop") {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_owned();

            let mut in_main_entry = false;
            let mut app_type_ok = true;
            let mut hidden = false;
            let mut no_display = false;
            let mut exec_line: Option<String> = None;
            let mut display_name = stem.clone();
            let mut names = vec![stem];

            for raw_line in content.lines() {
                let line = raw_line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if line.starts_with('[') {
                    if line == "[Desktop Entry]" {
                        in_main_entry = true;
                    } else if in_main_entry {
                        break;
                    }
                    continue;
                }
                if !in_main_entry {
                    continue;
                }
                let Some((k, v)) = line.split_once('=') else {
                    continue;
                };
                let key = k.trim();
                let val = v.trim();
                match key {
                    "Type" => app_type_ok = val == "Application",
                    "Hidden" => hidden = val.eq_ignore_ascii_case("true"),
                    "NoDisplay" => no_display = val.eq_ignore_ascii_case("true"),
                    "Exec" => exec_line = Some(val.to_owned()),
                    "Name" | "Name[zh_CN]" | "Name[en_US]" | "GenericName" | "StartupWMClass" => {
                        if matches!(key, "Name[zh_CN]" | "Name") && !val.is_empty() {
                            display_name = val.to_owned();
                        }
                        if !val.is_empty() {
                            names.push(val.to_owned());
                        }
                    }
                    _ => {}
                }
            }

            if !app_type_ok || hidden {
                continue;
            }
            let Some(exec_raw) = exec_line else {
                continue;
            };
            let argv = parse_desktop_exec_argv(&exec_raw);
            if argv.is_empty() {
                continue;
            }

            let mut score = 0u8;
            for alias in aliases {
                let a_low = alias.to_ascii_lowercase();
                if a_low.is_empty() {
                    continue;
                }
                for n in &names {
                    let n_low = n.to_ascii_lowercase();
                    if n_low == a_low {
                        score = score.max(if no_display { 2 } else { 3 });
                    } else if !no_display && (n_low.contains(&a_low) || a_low.contains(&n_low)) {
                        score = score.max(1);
                    }
                }
            }
            if score > best.as_ref().map(|b| b.0).unwrap_or(0) {
                best = Some((score, display_name, argv));
                if score == 3 {
                    return best.map(|(_, n, a)| (n, a));
                }
            }
        }
    }

    best.map(|(_, n, a)| (n, a))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn resolve_linux_path_binary(aliases: &[String]) -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    for alias in aliases {
        if alias.is_empty()
            || !alias
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            continue;
        }
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(alias);
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    None
}

async fn desktop_open_app(platform: &str, params: &Value) -> Result<Value, String> {
    let raw = params
        .get("app")
        .or_else(|| params.get("name"))
        .or_else(|| params.get("target"))
        .and_then(Value::as_str)
        .ok_or_else(|| "desktop.open_app 缺少 app 参数".to_owned())?;
    let app = validate_desktop_open_app(raw)?;
    let aliases = desktop_app_aliases(&app);
    let resolved_disp = resolve_effective_desktop_display(params.get("display").and_then(Value::as_str));
    let virt_target_name: Option<String>;
    let virt_browser_args: Vec<String> = if let Some((vname, left, top, w, h)) = active_virtual_display_rect() {
        if resolved_disp.as_deref().is_none_or(|d| d.eq_ignore_ascii_case(&vname)) {
            virt_target_name = Some(vname);
            vec![
                "--new-window".to_owned(),
                format!("--window-position={left},{top}"),
                format!("--window-size={w},{h}"),
            ]
        } else {
            virt_target_name = None;
            Vec::new()
        }
    } else {
        virt_target_name = None;
        Vec::new()
    };

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let aliases_clone = aliases.clone();
        let resolved = tokio::task::spawn_blocking(move || {
            resolve_linux_desktop_exec(&aliases_clone).or_else(|| {
                resolve_linux_path_binary(&aliases_clone).map(|bin| (bin.clone(), vec![bin]))
            })
        })
        .await
        .map_err(|e| format!("desktop.open_app 查找失败: {e}"))?;

        let Some((resolved_name, argv)) = resolved else {
            return Err(format!("未在本机 Linux 桌面找到应用「{app}」"));
        };
        #[cfg(target_os = "linux")]
        if targets_isolated_display(params)
            || resolved_disp
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case(crate::isolated_x11::ISOLATED_DISPLAY_NAME))
        {
            crate::isolated_x11::spawn_app_in_isolated(&argv).await?;
            return Ok(json!({
                "ok": true,
                "opened": true,
                "isolated": true,
                "app": app,
                "resolved": resolved_name,
                "exec": argv.join(" "),
                "display": crate::isolated_x11::ISOLATED_DISPLAY_NAME,
                "platform": platform,
            }));
        }
        let is_chromium = argv[0].contains("chrome") || argv[0].contains("chromium") || argv[0].contains("edge");
        let before_ids = if virt_target_name.is_some() {
            Some(snapshot_window_ids())
        } else {
            None
        };
        let mut cmd = tokio::process::Command::new(&argv[0]);
        apply_linux_session_env(&mut cmd);
        cmd.args(&argv[1..]);
        if is_chromium && !virt_browser_args.is_empty() {
            cmd.args(&virt_browser_args);
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .kill_on_drop(false);
        cmd.spawn()
            .map_err(|e| format!("启动应用「{resolved_name}」({}): {e}", argv[0]))?;
        if let (Some(ids), Some(disp)) = (before_ids, virt_target_name.clone()) {
            spawn_move_new_windows_to_display(ids, disp);
        }

        return Ok(json!({
            "ok": true,
            "opened": true,
            "app": app,
            "resolved": resolved_name,
            "exec": argv.join(" "),
            "display": resolved_disp,
            "platform": platform,
        }));
    }

    #[cfg(target_os = "macos")]
    {
        let _ = virt_target_name;
        for candidate in &aliases {
            let status = tokio::process::Command::new("open")
                .args(["-a", candidate])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .await;
            if status.is_ok_and(|s| s.success()) {
                return Ok(json!({
                    "ok": true,
                    "opened": true,
                    "app": app,
                    "resolved": candidate,
                    "exec": format!("open -a {candidate}"),
                    "platform": platform,
                }));
            }
        }
        return Err(format!("macOS 未能找到或启动应用「{app}」"));
    }

    #[cfg(target_os = "windows")]
    {
        #[cfg(feature = "desktop-host")]
        if targets_isolated_display(params)
            || resolved_disp.as_deref().is_some_and(|d| {
                d.eq_ignore_ascii_case(crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME)
            })
        {
            let (resolved_name, pid) =
                crate::isolated_win::spawn_app_in_isolated(&app, &aliases).await?;
            return Ok(json!({
                "ok": true,
                "opened": true,
                "isolated": true,
                "app": app,
                "resolved": resolved_name,
                "pid": pid,
                "display": crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME,
                "platform": platform,
            }));
        }

        let before_ids = if virt_target_name.is_some() {
            Some(snapshot_window_ids())
        } else {
            None
        };
        let joined = aliases.join("\n");
        let ps_script = r#"
$ErrorActionPreference = 'Stop'
$raw = $env:ASTMORA_OPEN_APP_CANDIDATES
$cands = $raw -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne '' }
$apps = Get-StartApps
foreach ($c in $cands) {
  $m = $apps | Where-Object { $_.Name -ieq $c } | Select-Object -First 1
  if (-not $m) {
    $m = $apps | Where-Object { $_.Name -like "*$c*" } | Select-Object -First 1
  }
  if ($m) {
    Start-Process "shell:AppsFolder\$($m.AppID)"
    Write-Output "$($m.Name)"
    exit 0
  }
}
foreach ($c in $cands) {
  if ($c -match '^[A-Za-z0-9._:-]+$') {
    try {
      Start-Process $c
      Write-Output $c
      exit 0
    } catch {}
  }
}
exit 2
"#;
        let out = tokio::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", ps_script])
            .env("ASTMORA_OPEN_APP_CANDIDATES", joined)
            .output()
            .await
            .map_err(|e| format!("Windows 启动应用失败: {e}"))?;
        if !out.status.success() {
            return Err(format!("未在 Windows 找到或启动应用「{app}」"));
        }
        let _ = &virt_browser_args;
        if let (Some(ids), Some(disp)) = (before_ids, virt_target_name.clone()) {
            spawn_move_new_windows_to_display(ids, disp);
        }
        let resolved_name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        return Ok(json!({
            "ok": true,
            "opened": true,
            "app": app,
            "resolved": if resolved_name.is_empty() { app.clone() } else { resolved_name },
            "display": resolved_disp,
            "platform": platform,
        }));
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
    {
        let _ = (aliases, resolved_disp, virt_browser_args);
        Err(format!("unsupported platform {platform} for desktop.open_app"))
    }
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

async fn virtual_display_install(params: &Value) -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let repair_only = params
            .get("repairOnly")
            .or_else(|| params.get("repair_only"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let action_arg = if repair_only {
            "--repair-vdd-acl"
        } else {
            let status = tokio::task::spawn_blocking(winmedia::virtual_display_driver_status)
                .await
                .map_err(|e| format!("检测 ZakoVDD 状态失败: {e}"))?;
            if status.needs_acl_repair {
                "--repair-vdd-acl"
            } else {
                "--install-vdd-driver"
            }
        };
        tokio::task::spawn_blocking(move || winmedia::launch_elevated_vdd_action(action_arg))
            .await
            .map_err(|e| format!("虚拟屏驱动安装任务失败: {e}"))?
            .map_err(|e| format!("{e:#}"))?;
        let vd = virtual_display_status_value_inner(true).await;
        let displays = list_local_displays().await;
        return Ok(json!({
            "ok": true,
            "action": action_arg,
            "virtualDisplay": vd,
            "displays": displays,
        }));
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        let _ = params;
        Err(format!(
            "display.virtual.install 仅支持 Windows ZakoVDD，当前平台: {}",
            host_platform()
        ))
    }
}

async fn virtual_display_uninstall() -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let _ = tokio::task::spawn_blocking(|| {
            let _ = host_virtual_display::apply_sync(&json!({ "mode": "off" }));
        })
        .await;
        tokio::task::spawn_blocking(|| {
            winmedia::launch_elevated_vdd_action("--uninstall-vdd-driver")
        })
        .await
        .map_err(|e| format!("虚拟屏驱动卸载任务失败: {e}"))?
        .map_err(|e| format!("{e:#}"))?;
        let vd = virtual_display_status_value_inner(true).await;
        let displays = list_local_displays().await;
        return Ok(json!({
            "ok": true,
            "virtualDisplay": vd,
            "displays": displays,
        }));
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        Err(format!(
            "display.virtual.uninstall 仅支持 Windows ZakoVDD，当前平台: {}",
            host_platform()
        ))
    }
}

async fn virtual_display_ensure(platform: &str, params: &Value) -> Result<Value, String> {
    if is_mobile_platform(platform) {
        let list_res =
            mobile_bridge::dispatch_mobile_action("virtual.list", &json!({}), Duration::from_secs(6))
                .await;
        if let Ok(ref v) = list_res {
            let sessions = v
                .get("sessions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if let Some(first_did) = sessions
                .iter()
                .filter_map(|s| {
                    s.get("displayId")
                        .or_else(|| s.get("display_id"))
                        .and_then(Value::as_i64)
                })
                .find(|&id| id > 0)
            {
                return Ok(json!({
                    "ok": true,
                    "active": true,
                    "isolated": true,
                    "isolation_kind": "android_virtual_display",
                    "display": "@virtual",
                    "display_id": first_did,
                    "sessions": sessions,
                }));
            }
        }
        if let Some(app) = params
            .get("app")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Ok(opened) = mobile_bridge::dispatch_mobile_action(
                "virtual.open",
                &json!({ "app": app, "pip": true }),
                Duration::from_secs(10),
            )
            .await
            {
                let did = opened
                    .get("displayId")
                    .or_else(|| opened.get("display_id"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                if did > 0 {
                    return Ok(json!({
                        "ok": true,
                        "active": true,
                        "isolated": true,
                        "isolation_kind": "android_virtual_display",
                        "display": "@virtual",
                        "display_id": did,
                        "sessions": opened.get("sessions").cloned().unwrap_or_else(|| json!([])),
                    }));
                }
            }
        }
        return Ok(json!({
            "ok": true,
            "active": false,
            "isolated": false,
            "isolation_kind": "android_main_fallback",
            "display": "auto",
            "display_id": 0,
            "sessions": [],
        }));
    }

    #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
    {
        let width = params
            .get("width")
            .or_else(|| params.get("target_width"))
            .and_then(Value::as_u64)
            .map(|v| v.clamp(640, 7680) as u16);
        let height = params
            .get("height")
            .or_else(|| params.get("target_height"))
            .and_then(Value::as_u64)
            .map(|v| v.clamp(480, 4320) as u16);
        let scale_percent = params
            .get("scale_percent")
            .or_else(|| params.get("scalePercent"))
            .and_then(Value::as_u64)
            .map(|v| v.clamp(100, 300) as u16);

        // Prefer native Wayland multi-seat DRM virtual display (`DP-2` + `seat-ai`) when the
        // compositor advertises `seat-ai` (zero mouse/keyboard hijack + GPU acceleration +
        // zero-restart window shuttling); otherwise fall back to `ISO-X11` unless `backend: "drm"`.
        #[cfg(target_os = "linux")]
        {
            let explicit_iso = crate::isolated_x11::is_isolated_display_alias(
                params.get("display").and_then(Value::as_str),
            ) || params
                .get("backend")
                .and_then(Value::as_str)
                .is_some_and(|b| b.eq_ignore_ascii_case("iso") || b.eq_ignore_ascii_case("x11"));
            let want_drm = params
                .get("backend")
                .and_then(Value::as_str)
                .is_some_and(|b| b.eq_ignore_ascii_case("drm"));
            let has_ai_seat = tokio::task::spawn_blocking(capture::has_ai_seat)
                .await
                .unwrap_or(false);
            let want_iso = explicit_iso
                || (!want_drm
                    && !has_ai_seat
                    && crate::isolated_x11::is_background_isolated_preferred());
            if want_iso {
                let iso_w = width.or(Some(1280));
                let iso_h = height.or(Some(720));
                if let Ok(Ok((disp, w, h))) = tokio::task::spawn_blocking(move || {
                    crate::isolated_x11::ensure_started(iso_w, iso_h)
                })
                .await
                {
                    SharedDesktopHub::global().set_agent_display(Some(disp.clone()));
                    let displays = list_local_displays().await;
                    return Ok(json!({
                        "ok": true,
                        "active": true,
                        "isolated": true,
                        "isolation_kind": "isolated_x11",
                        "display": disp,
                        "display_id": 0,
                        "bounds": { "name": disp, "left": 0, "top": 0, "width": w, "height": h },
                        "displays": displays,
                    }));
                }
            }
        }

        // On Windows, prefer native zero-driver hidden desktop (`ISO-WIN` / `AstmoraIsolated`)
        // for zero-mouse-hijack AI execution unless the caller explicitly asked for a ZakoVDD
        // hardware virtual monitor (`backend: "vdd" | "zako" | "display"`) or one is already active.
        #[cfg(windows)]
        {
            let backend_req = params
                .get("backend")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase());
            let want_vdd = matches!(
                backend_req.as_deref(),
                Some("vdd" | "zako" | "zakovdd" | "display")
            );
            let explicit_iso = crate::isolated_win::is_isolated_win_alias(
                params.get("display").and_then(Value::as_str),
            ) || crate::isolated_x11::is_isolated_display_alias(
                params.get("display").and_then(Value::as_str),
            ) || matches!(backend_req.as_deref(), Some("iso" | "hidden" | "desktop"));
            let has_active_vdd = !SharedDesktopHub::global().virtual_displays().is_empty();
            if explicit_iso || (!want_vdd && !has_active_vdd) {
                let iso_w = width.or(Some(1280));
                let iso_h = height.or(Some(720));
                match tokio::task::spawn_blocking(move || {
                    crate::isolated_win::ensure_started(iso_w, iso_h)
                })
                .await
                {
                    Ok(Ok((disp, w, h))) => {
                        SharedDesktopHub::global().set_agent_display(Some(disp.clone()));
                        let displays = list_local_displays().await;
                        return Ok(json!({
                            "ok": true,
                            "active": true,
                            "isolated": true,
                            "isolation_kind": "isolated_win",
                            "display": disp,
                            "display_id": 0,
                            "bounds": { "name": disp, "left": 0, "top": 0, "width": w, "height": h },
                            "displays": displays,
                        }));
                    }
                    Ok(Err(err)) => {
                        tracing::warn!(%err, "Windows isolated hidden desktop (ISO-WIN) failed; falling through to ZakoVDD");
                    }
                    Err(err) => {
                        tracing::warn!(%err, "Windows isolated hidden desktop task failed; falling through to ZakoVDD");
                    }
                }
            }
        }

        let res = tokio::task::spawn_blocking(move || {
            ensure_extend_virtual_display_sync(width, height, scale_percent)
        })
        .await
        .map_err(|e| format!("virtual display ensure task failed: {e}"))?;

        let displays = list_local_displays().await;
        match res {
            Ok(vd) => {
                let first_virt = vd
                    .get("virtualDisplays")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if vd.get("active").and_then(Value::as_bool) == Some(true) {
                    if let Some(disp) = first_virt {
                        SharedDesktopHub::global().set_agent_display(Some(disp.clone()));
                        let bounds = display_rect_for_name(&disp).map(|(n, x, y, w, h)| {
                            json!({ "name": n, "left": x, "top": y, "width": w, "height": h })
                        });
                        return Ok(json!({
                            "ok": true,
                            "active": true,
                            "isolated": true,
                            "isolation_kind": "virtual_display",
                            "display": disp,
                            "display_id": 0,
                            "bounds": bounds,
                            "virtualDisplay": vd,
                            "displays": displays,
                        }));
                    }
                }
                Ok(json!({
                    "ok": true,
                    "active": false,
                    "isolated": false,
                    "isolation_kind": "physical_fallback",
                    "fallback_reason": "虚拟屏激活后未报告可用显示输出",
                    "display": "auto",
                    "display_id": 0,
                    "virtualDisplay": vd,
                    "displays": displays,
                }))
            }
            Err(err) => {
                let vd_status = virtual_display_status_value_inner(false).await;
                Ok(json!({
                    "ok": true,
                    "active": false,
                    "isolated": false,
                    "isolation_kind": "physical_fallback",
                    "fallback_reason": err,
                    "display": "auto",
                    "display_id": 0,
                    "virtualDisplay": vd_status,
                    "displays": displays,
                }))
            }
        }
    }
    #[cfg(not(all(feature = "desktop-host", any(target_os = "linux", windows))))]
    {
        let _ = params;
        let displays = list_local_displays().await;
        Ok(json!({
            "ok": true,
            "active": false,
            "isolated": false,
            "isolation_kind": "physical_fallback",
            "fallback_reason": format!("当前平台 ({platform}) 暂不支持内核级虚拟屏，已回退为后台无打扰模式"),
            "display": "auto",
            "display_id": 0,
            "displays": displays,
        }))
    }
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
        "h264Supported": cfg!(all(
            feature = "desktop-host",
            any(target_os = "linux", windows, target_os = "macos")
        )) || is_mobile_platform(platform),
        "controlState": control_state,
        "displays": displays,
        "virtualDisplay": virtual_display,
    })
}

pub async fn list_local_displays() -> Value {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let hub = Arc::clone(SharedDesktopHub::global());
        let active_disp = hub.agent_display();
        let list = tokio::task::spawn_blocking(move || winmedia::desktop::list_displays(&hub).ok())
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut mapped: Vec<Value> = list
            .into_iter()
            .map(|d| {
                let is_active = active_disp
                    .as_deref()
                    .map(|sel| sel.eq_ignore_ascii_case(&d.name))
                    .unwrap_or(d.primary);
                json!({
                    "name": d.name,
                    "left": d.left,
                    "top": d.top,
                    "width": d.width,
                    "height": d.height,
                    "primary": d.primary,
                    "active": is_active,
                    "is_virtual": d.is_virtual,
                })
            })
            .collect();
        if crate::isolated_win::is_active() {
            let (iw, ih) = crate::isolated_win::dimensions();
            let iso_active = active_disp.as_deref().is_some_and(|sel| {
                sel.eq_ignore_ascii_case(crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME)
            });
            mapped.push(json!({
                "name": crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME,
                "description": "Windows 隐藏隔离桌面 (零驱动/零抢占)",
                "left": 0,
                "top": 0,
                "width": iw,
                "height": ih,
                "primary": false,
                "active": iso_active,
                "is_virtual": true,
            }));
        }
        return Value::Array(mapped);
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
        let mut mapped: Vec<Value> = list
            .into_iter()
            .map(|d| {
                let is_active = active_disp
                    .as_deref()
                    .map(|sel| sel.eq_ignore_ascii_case(&d.name))
                    .unwrap_or(d.primary);
                let is_virtual = capture::is_virtual_head(&d.name, &d.description)
                    || virtuals.iter().any(|v| v.eq_ignore_ascii_case(&d.name));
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
        if crate::isolated_x11::is_active() {
            let (iw, ih) = crate::isolated_x11::dimensions();
            let iso_active = active_disp
                .as_deref()
                .is_some_and(|sel| sel.eq_ignore_ascii_case(crate::isolated_x11::ISOLATED_DISPLAY_NAME));
            mapped.push(json!({
                "name": crate::isolated_x11::ISOLATED_DISPLAY_NAME,
                "description": "隔离虚拟桌面 (零抢占)",
                "left": 0,
                "top": 0,
                "width": iw,
                "height": ih,
                "hz": 60,
                "primary": false,
                "active": iso_active,
                "is_virtual": true,
            }));
        }
        return Value::Array(mapped);
    }
    #[cfg(all(feature = "desktop-host", target_os = "macos"))]
    {
        let list = tokio::task::spawn_blocking(macmedia::list_displays)
            .await
            .unwrap_or_default();
        let active_disp = SharedDesktopHub::global().agent_display();
        let mapped: Vec<Value> = list
            .into_iter()
            .map(|d| {
                let is_active = active_disp
                    .as_deref()
                    .map(|sel| {
                        sel.eq_ignore_ascii_case(&d.name)
                            || sel == d.id.to_string()
                            || sel.eq_ignore_ascii_case(&d.description)
                    })
                    .unwrap_or(d.primary);
                json!({
                    "id": d.id,
                    "name": d.name,
                    "description": d.description,
                    "left": d.x,
                    "top": d.y,
                    "width": d.width,
                    "height": d.height,
                    "hz": d.hz,
                    "primary": d.primary,
                    "active": is_active,
                    "is_virtual": d.is_virtual,
                })
            })
            .collect();
        return Value::Array(mapped);
    }
    #[cfg(not(all(
        feature = "desktop-host",
        any(windows, target_os = "linux", target_os = "macos")
    )))]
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
                #[cfg(target_os = "macos")]
                {
                    let _ = tokio::task::spawn_blocking(macmedia::release_all_inputs).await;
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
            // fb_996e7028b25c: release_inputs is a PURE input-device release with zero
            // display-topology side effects; display restoration is opt-in via `display_restore`.
            "release_inputs" | "reset" => {
                let virtuals_before = hub.virtual_displays();
                #[cfg(windows)]
                let released = tokio::task::spawn_blocking(winmedia::desktop::release_all_inputs)
                    .await
                    .map_err(|e| format!("release_inputs join failed: {e}"))?
                    .map_err(|e| format!("{e:#}"))?;
                #[cfg(all(not(windows), target_os = "linux"))]
                let released = tokio::task::spawn_blocking(|| {
                    linux_native_input::dispatch_sync(&json!({ "kind": "reset" })).is_ok()
                })
                .await
                .unwrap_or(false);
                #[cfg(all(not(windows), target_os = "macos"))]
                let released = tokio::task::spawn_blocking(macmedia::release_all_inputs)
                    .await
                    .unwrap_or(false);
                #[cfg(all(not(windows), not(target_os = "linux"), not(target_os = "macos")))]
                let released = true;
                let virtuals_after = hub.virtual_displays();
                if virtuals_before != virtuals_after {
                    return Err(format!(
                        "release_inputs violated display-topology invariance (before={virtuals_before:?} after={virtuals_after:?}); refusing silent topology mutation"
                    ));
                }
                Ok(json!({
                    "ok": released,
                    "mode": "release_inputs",
                    "controlState": hub.status(),
                }))
            }
            // fb_996e7028b25c: explicit, opt-in display restoration without virtual-display mutation.
            "display_restore" => {
                hub.set_agent_display(None);
                Ok(json!({
                    "ok": true,
                    "mode": "display_restore",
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
        if targets_isolated_display(params) {
            let (bytes, width, height, screen_width, screen_height) =
                crate::isolated_win::capture_jpeg(max_edge, quality).await?;
            if bytes.len() > 2_500_000 {
                return Err("screenshot is too large".into());
            }
            return Ok(RawScreenCapture {
                is_png: false,
                bytes,
                width,
                height,
                screen_width,
                screen_height,
                display: Some(crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME.to_owned()),
                control_state: serde_json::to_value(SharedDesktopHub::global().status()).ok(),
            });
        }
        let display = params
            .get("display")
            .and_then(Value::as_str)
            .map(str::to_string);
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

    #[cfg(all(feature = "desktop-host", target_os = "macos"))]
    if platform == "macos" {
        let display = params
            .get("display")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| SharedDesktopHub::global().agent_display());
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
        if let Ok(Ok(shot)) = tokio::task::spawn_blocking(move || {
            macmedia::capture_display_jpeg(display.as_deref(), max_edge, quality)
        })
        .await
        {
            if shot.jpeg_bytes.len() <= 2_500_000 {
                return Ok(RawScreenCapture {
                    is_png: false,
                    bytes: shot.jpeg_bytes,
                    width: shot.width,
                    height: shot.height,
                    screen_width: shot.screen_width,
                    screen_height: shot.screen_height,
                    display: Some(shot.display.name),
                    control_state: serde_json::to_value(SharedDesktopHub::global().status()).ok(),
                });
            }
        }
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
        "macos" => macos_capture(params).await,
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

pub fn sanitize_ui_filter(raw: Option<&str>) -> Option<String> {
    let cleaned: String = raw?
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

pub fn is_password_ui_role(role: &str) -> bool {
    let lower = role.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "password text"
            | "password_text"
            | "role_password_text"
            | "axsecuretextfield"
            | "password"
    ) || lower.contains("password")
        || lower.contains("securetext")
}

async fn run_ui_helper_script(
    program: &str,
    args: &[&str],
    envs: &[(&str, &str)],
) -> Result<Value, String> {
    let mut cmd = tokio::process::Command::new(program);
    apply_linux_session_env(&mut cmd);
    cmd.args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let output = tokio::time::timeout(Duration::from_secs(4), cmd.output())
        .await
        .map_err(|_| format!("{program} UI 树访问超时（>4s）"))?
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                format!("{program} 未安装")
            } else {
                format!("{program} 启动失败: {err}")
            }
        })?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if let Ok(val) = serde_json::from_str::<Value>(&stdout) {
            if let Some(err) = val.get("error").and_then(Value::as_str) {
                return Err(err.to_owned());
            }
        }
        return Err(if stderr.is_empty() {
            format!("{program} 执行失败: {stdout}")
        } else {
            stderr
        });
    }
    let parsed: Value = serde_json::from_str(&stdout)
        .map_err(|e| format!("解析 {program} UI 输出失败: {e} ({stdout})"))?;
    if parsed.get("ok").and_then(Value::as_bool) == Some(false) {
        let err = parsed
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("UI 操作失败");
        return Err(err.to_owned());
    }
    Ok(parsed)
}

const LINUX_ATSPI_SNAPSHOT_PY: &str = r#"
import glob, json, os, shutil, subprocess, sys

app_filter = (os.environ.get("ASTMORA_UI_APP") or "").strip().lower()
limit = max(10, min(120, int(os.environ.get("ASTMORA_UI_LIMIT") or "60")))
isolated_mode = (os.environ.get("ASTMORA_UI_ISOLATED") or "").strip() == "1"
allowed_pids = set()
for tok in (os.environ.get("ASTMORA_UI_PIDS") or "").split(","):
    tok = tok.strip()
    if tok.isdigit():
        allowed_pids.add(int(tok))
focused_pid_env = (os.environ.get("ASTMORA_UI_FOCUSED_PID") or "").strip()
focused_pid = int(focused_pid_env) if focused_pid_env.isdigit() else None

def query_compositor_windows():
    if isolated_mode:
        return None, []
    focused = None
    windows = []
    # 1. Niri (Wayland)
    if shutil.which("niri"):
        env = os.environ.copy()
        if not env.get("NIRI_SOCKET"):
            rdir = env.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"
            socks = sorted(glob.glob(os.path.join(rdir, "niri.wayland-*.sock")))
            if socks:
                env["NIRI_SOCKET"] = socks[0]
        try:
            raw_f = subprocess.check_output(["niri", "msg", "-j", "focused-window"], env=env, stderr=subprocess.DEVNULL, timeout=1.5).decode("utf-8", "replace").strip()
            if raw_f and raw_f != "null":
                fw = json.loads(raw_f)
                if isinstance(fw, dict):
                    layout = fw.get("layout") or {}
                    focused = {
                        "id": fw.get("id"),
                        "app_id": (fw.get("app_id") or "").strip(),
                        "title": (fw.get("title") or "").strip(),
                        "is_floating": bool(fw.get("is_floating")),
                        "workspace_id": fw.get("workspace_id"),
                        "size": layout.get("window_size"),
                    }
        except Exception:
            pass
        try:
            raw_w = subprocess.check_output(["niri", "msg", "-j", "windows"], env=env, stderr=subprocess.DEVNULL, timeout=1.5).decode("utf-8", "replace").strip()
            if raw_w:
                arr = json.loads(raw_w)
                if isinstance(arr, list):
                    for w in arr[:12]:
                        if not isinstance(w, dict):
                            continue
                        windows.append({
                            "id": w.get("id"),
                            "app_id": (w.get("app_id") or "").strip(),
                            "title": (w.get("title") or "").strip()[:120],
                            "is_focused": bool(w.get("is_focused")),
                            "is_floating": bool(w.get("is_floating")),
                            "workspace_id": w.get("workspace_id"),
                        })
        except Exception:
            pass
    # 2. Hyprland fallback
    if focused is None and shutil.which("hyprctl"):
        try:
            raw_h = subprocess.check_output(["hyprctl", "activewindow", "-j"], stderr=subprocess.DEVNULL, timeout=1.5).decode("utf-8", "replace").strip()
            if raw_h:
                hw = json.loads(raw_h)
                if isinstance(hw, dict) and (hw.get("class") or hw.get("title")):
                    focused = {
                        "app_id": (hw.get("class") or "").strip(),
                        "title": (hw.get("title") or "").strip(),
                        "is_floating": bool(hw.get("floating")),
                        "size": hw.get("size"),
                    }
        except Exception:
            pass
    # 3. X11 xdotool fallback
    if focused is None and shutil.which("xdotool"):
        try:
            title = subprocess.check_output(["xdotool", "getactivewindow", "getwindowname"], stderr=subprocess.DEVNULL, timeout=1.5).decode("utf-8", "replace").strip()
            if title:
                focused = {"app_id": "", "title": title, "is_floating": False}
        except Exception:
            pass
    return focused, windows

focused_win, desktop_windows = query_compositor_windows()
controls = []
win_name = ""
app_id = ""
win_bounds = None

if focused_win:
    app_id = focused_win.get("app_id") or ""
    ftitle = focused_win.get("title") or ""
    win_name = f"{app_id} — {ftitle}".strip(" —") if app_id and ftitle else (ftitle or app_id)

atspi_available = True
try:
    import gi
    gi.require_version('Atspi', '2.0')
    from gi.repository import Atspi
except Exception:
    atspi_available = False

def is_pwd(role_str):
    r = (role_str or "").lower()
    return "password" in r

def get_rect(acc):
    try:
        comp = acc.get_component_iface()
        if comp is None:
            return None
        ext = comp.get_extents(Atspi.CoordType.SCREEN)
        if ext.width <= 0 or ext.height <= 0:
            return None
        return (int(ext.x), int(ext.y), int(ext.width), int(ext.height))
    except Exception:
        return None

def has_state(acc, st):
    try:
        ss = acc.get_state_set()
        return bool(ss and ss.contains(st))
    except Exception:
        return False

def get_node_text_value(acc, pwd):
    if pwd:
        return ""
    try:
        cnt = int(Atspi.Text.get_character_count(acc) or 0)
        if cnt > 0:
            return (Atspi.Text.get_text(acc, 0, min(cnt, 120)) or "").strip()
    except Exception:
        pass
    return ""

if atspi_available:
    desktop = Atspi.get_desktop(0)
    candidates = []
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        if app is None:
            continue
        try:
            apid = int(app.get_process_id() or 0)
        except Exception:
            apid = 0
        if isolated_mode:
            if not allowed_pids or apid not in allowed_pids:
                continue
        aname = (app.get_name() or "").strip()
        if app_filter and app_filter not in aname.lower():
            continue
        for j in range(app.get_child_count()):
            win = app.get_child_at_index(j)
            if win is None:
                continue
            active = has_state(win, Atspi.StateType.ACTIVE)
            visible = has_state(win, Atspi.StateType.VISIBLE) or has_state(win, Atspi.StateType.SHOWING)
            if not visible and not active and not isolated_mode:
                continue
            prio = 0 if (focused_pid and apid == focused_pid) else (1 if active else 2)
            candidates.append((prio, aname, win, i, j))

    candidates.sort(key=lambda item: item[0])

    def walk(node, path, depth):
        if len(controls) >= limit or depth > 12 or node is None:
            return
        try:
            role_str = node.get_role_name() or ""
        except Exception:
            role_str = ""
        role_low = role_str.lower()
        pwd = is_pwd(role_str)
        name = "" if pwd else ((node.get_name() or "").strip())
        showing = True if depth == 0 else has_state(node, Atspi.StateType.SHOWING)
        rect = get_rect(node) if showing else None
        if rect is not None and (rect[0] + rect[2] <= 0 or rect[1] + rect[3] <= 0):
            rect = None
        clickable = False
        actions = []
        try:
            act = node.get_action_iface()
            if act is not None:
                n_act = act.get_n_actions()
                clickable = n_act > 0
                for ai in range(min(n_act, 4)):
                    an = (act.get_action_name(ai) or "").strip()
                    if an:
                        actions.append(an)
        except Exception:
            pass
        editable = False
        try:
            editable = (node.get_editable_text_iface() is not None) or has_state(node, Atspi.StateType.EDITABLE) or (role_low in ("text", "entry", "password text", "spin button", "combo box"))
        except Exception:
            editable = role_low in ("text", "entry", "spin button", "combo box")
        focused_state = has_state(node, Atspi.StateType.FOCUSED)
        text_val = get_node_text_value(node, pwd) if (editable or role_low in ("label", "push button", "toggle button", "check box", "radio button", "menu item", "page tab", "link")) else ""
        display_name = name or (text_val[:48] if text_val and role_low != "text" else "")
        if rect is not None and (display_name or clickable or editable) and depth > 0:
            x, y, w, h = rect
            entry = {
                "id": path,
                "name": display_name,
                "control_type": role_str,
                "role": role_str,
                "clickable": clickable or editable,
                "editable": editable,
                "focused": focused_state,
                "redacted": pwd,
                "bounds": {"left": x, "top": y, "right": x + w, "bottom": y + h},
            }
            if text_val and not pwd:
                entry["value"] = text_val[:120]
            if actions:
                entry["actions"] = actions
            controls.append(entry)
        if len(controls) >= limit:
            return
        try:
            n_children = min(node.get_child_count(), 60)
        except Exception:
            n_children = 0
        for k in range(n_children):
            if len(controls) >= limit:
                break
            child = node.get_child_at_index(k)
            walk(child, f"{path}.{k}", depth + 1)

    if candidates:
        _, aname, win, ai, wi = candidates[0]
        if not win_name:
            win_name = aname or (win.get_name() or "").strip()
        if not app_id:
            app_id = aname
        rect = get_rect(win)
        if rect is not None:
            win_bounds = {"x": rect[0], "y": rect[1], "width": rect[2], "height": rect[3]}
        walk(win, f"{ai}.{wi}", 0)

print(json.dumps({
    "ok": True,
    "backend": "isolated_x11_atspi" if isolated_mode else "linux_atspi",
    "window": win_name,
    "app_id": app_id,
    "focused_window": focused_win,
    "windows": desktop_windows,
    "window_bounds": win_bounds,
    "controls": controls,
}))
"#;

const LINUX_ATSPI_ACTION_PY: &str = r#"
import json, os, sys
try:
    import gi
    gi.require_version('Atspi', '2.0')
    from gi.repository import Atspi
except Exception as e:
    print(json.dumps({"ok": False, "error": f"AT-SPI2 不可用: {e}"}))
    sys.exit(0)

op = (os.environ.get("ASTMORA_UI_OP") or "click").strip().lower()
node_id = (os.environ.get("ASTMORA_UI_ID") or "").strip()
target = (os.environ.get("ASTMORA_UI_TARGET") or "").strip().lower()
text_val = os.environ.get("ASTMORA_UI_TEXT") or ""
app_filter = (os.environ.get("ASTMORA_UI_APP") or "").strip().lower()
isolated_mode = (os.environ.get("ASTMORA_UI_ISOLATED") or "").strip() == "1"
allowed_pids = set()
for tok in (os.environ.get("ASTMORA_UI_PIDS") or "").split(","):
    tok = tok.strip()
    if tok.isdigit():
        allowed_pids.add(int(tok))

desktop = Atspi.get_desktop(0)

def resolve_by_path(path_str):
    parts = [int(p) for p in path_str.split(".") if p.isdigit()]
    if not parts:
        return None
    if isolated_mode and parts[0] < desktop.get_child_count():
        top_app = desktop.get_child_at_index(parts[0])
        try:
            apid = int(top_app.get_process_id() or 0) if top_app else 0
        except Exception:
            apid = 0
        if not allowed_pids or apid not in allowed_pids:
            return None
    cur = desktop
    for idx in parts:
        if cur is None or idx >= cur.get_child_count():
            return None
        cur = cur.get_child_at_index(idx)
    return cur

def find_by_target(node, depth=0):
    if node is None or depth > 12:
        return None
    name = (node.get_name() or "").strip().lower()
    if target and target in name:
        return node
    try:
        cnt = min(node.get_child_count(), 60)
    except Exception:
        cnt = 0
    for k in range(cnt):
        hit = find_by_target(node.get_child_at_index(k), depth + 1)
        if hit is not None:
            return hit
    return None

found = resolve_by_path(node_id) if node_id else None
if found is None and target:
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        if app is None:
            continue
        if isolated_mode:
            try:
                apid = int(app.get_process_id() or 0)
            except Exception:
                apid = 0
            if not allowed_pids or apid not in allowed_pids:
                continue
        aname = (app.get_name() or "").strip().lower()
        if app_filter and app_filter not in aname:
            continue
        found = find_by_target(app, 0)
        if found is not None:
            break

if found is None:
    print(json.dumps({"ok": False, "error": "未找到匹配的 AT-SPI2 控件"}))
    sys.exit(0)

role_str = (found.get_role_name() or "").lower()
if "password" in role_str:
    print(json.dumps({"ok": False, "error": "安全策略禁止自动化操作密码输入框"}))
    sys.exit(0)

backend_name = "isolated_x11_atspi" if isolated_mode else "linux_atspi"

if op in ("click", "press", "tap"):
    act = found.get_action_iface()
    if act is None or act.get_n_actions() == 0:
        print(json.dumps({"ok": False, "error": "该控件不支持无障碍点击动作"}))
        sys.exit(0)
    ok = bool(act.do_action(0))
    print(json.dumps({"ok": ok, "backend": backend_name, "op": op, "node_id": node_id}))
elif op == "focus":
    comp = found.get_component_iface()
    ok = bool(comp and comp.grab_focus())
    print(json.dumps({"ok": ok, "backend": backend_name, "op": "focus", "node_id": node_id}))
elif op in ("type", "set_text"):
    comp = found.get_component_iface()
    if comp is not None:
        try:
            comp.grab_focus()
        except Exception:
            pass
    ed = found.get_editable_text_iface()
    if ed is None:
        print(json.dumps({"ok": False, "error": "该控件不支持无障碍文本写入"}))
        sys.exit(0)
    ok = bool(Atspi.EditableText.set_text_contents(found, text_val))
    readback = ""
    try:
        cnt = int(Atspi.Text.get_character_count(found) or 0)
        if cnt > 0:
            readback = Atspi.Text.get_text(found, 0, min(cnt, 256)) or ""
    except Exception:
        pass
    print(json.dumps({
        "ok": ok,
        "backend": backend_name,
        "op": "set_text",
        "node_id": node_id,
        "readback": readback,
        "verified": (readback == text_val) if ok else False,
    }))
else:
    print(json.dumps({"ok": False, "error": f"不支持的无障碍操作: {op}"}))
"#;

const MACOS_AX_SNAPSHOT_JXA: &str = r#"
ObjC.import('stdlib');
function env(k) { try { return $.getenv(k) || ''; } catch (e) { return ''; } }
var appFilter = env('ASTMORA_UI_APP').trim().toLowerCase();
var limit = Math.max(10, Math.min(120, parseInt(env('ASTMORA_UI_LIMIT') || '60', 10) || 60));
var se = Application('System Events');
var procs = se.applicationProcesses.whose({ backgroundOnly: false })();
var targetProc = null;
for (var i = 0; i < procs.length; i++) {
  var p = procs[i];
  var pname = '';
  try { pname = String(p.name() || ''); } catch (e) {}
  if (appFilter) {
    if (pname.toLowerCase().indexOf(appFilter) !== -1) { targetProc = p; break; }
  } else {
    try { if (p.frontmost()) { targetProc = p; break; } } catch (e) {}
  }
}
var controls = [];
var winName = targetProc ? String(targetProc.name() || '') : '';
var winBounds = null;
function walk(el, path, depth) {
  if (controls.length >= limit || depth > 6) return;
  var role = '';
  try { role = String(el.role() || ''); } catch (e) {}
  var pwd = role.toLowerCase().indexOf('secure') !== -1;
  var title = '';
  if (!pwd) {
    try { title = String(el.title() || el.description() || el.name() || ''); } catch (e) {}
  }
  try {
    var pos = el.position();
    var sz = el.size();
    if (pos && sz && sz[0] > 0 && sz[1] > 0 && (title || role.indexOf('Button') !== -1 || role.indexOf('TextField') !== -1)) {
      controls.push({
        id: path,
        name: title.trim(),
        control_type: role,
        role: role,
        clickable: role === 'AXButton' || role === 'AXMenuItem' || role === 'AXLink' || role === 'AXCheckBox',
        redacted: pwd,
        bounds: { left: pos[0], top: pos[1], right: pos[0] + sz[0], bottom: pos[1] + sz[1] }
      });
    }
  } catch (e) {}
  if (controls.length >= limit) return;
  var kids = [];
  try { kids = el.uiElements(); } catch (e) { kids = []; }
  var cap = Math.min(kids.length, 40);
  for (var k = 0; k < cap; k++) {
    if (controls.length >= limit) break;
    walk(kids[k], path + '.' + k, depth + 1);
  }
}
if (targetProc) {
  try {
    var wins = targetProc.windows();
    if (wins.length > 0) {
      var w0 = wins[0];
      try {
        var wp = w0.position();
        var ws = w0.size();
        winBounds = { x: wp[0], y: wp[1], width: ws[0], height: ws[1] };
      } catch (e) {}
      walk(w0, '0', 0);
    }
  } catch (e) {}
}
JSON.stringify({ ok: true, backend: 'macos_ax', window: winName, window_bounds: winBounds, controls: controls });
"#;

const MACOS_AX_ACTION_JXA: &str = r#"
ObjC.import('stdlib');
function env(k) { try { return $.getenv(k) || ''; } catch (e) { return ''; } }
var op = env('ASTMORA_UI_OP').trim().toLowerCase() || 'click';
var target = env('ASTMORA_UI_TARGET').trim().toLowerCase();
var nodeId = env('ASTMORA_UI_ID').trim();
var textVal = env('ASTMORA_UI_TEXT');
var appFilter = env('ASTMORA_UI_APP').trim().toLowerCase();
var se = Application('System Events');
var procs = se.applicationProcesses.whose({ backgroundOnly: false })();
var targetProc = null;
for (var i = 0; i < procs.length; i++) {
  var p = procs[i];
  var pname = '';
  try { pname = String(p.name() || ''); } catch (e) {}
  if (appFilter) {
    if (pname.toLowerCase().indexOf(appFilter) !== -1) { targetProc = p; break; }
  } else {
    try { if (p.frontmost()) { targetProc = p; break; } } catch (e) {}
  }
}
var found = null;
function findTarget(el, path, depth) {
  if (found || depth > 6) return;
  if (nodeId && path === nodeId) { found = el; return; }
  var title = '';
  try { title = String(el.title() || el.description() || el.name() || '').toLowerCase(); } catch (e) {}
  if (target && title.indexOf(target) !== -1) { found = el; return; }
  var kids = [];
  try { kids = el.uiElements(); } catch (e) { kids = []; }
  var cap = Math.min(kids.length, 40);
  for (var k = 0; k < cap; k++) {
    findTarget(kids[k], path + '.' + k, depth + 1);
    if (found) return;
  }
}
if (targetProc) {
  var wins = targetProc.windows();
  if (wins.length > 0) findTarget(wins[0], '0', 0);
}
if (!found) {
  JSON.stringify({ ok: false, error: '未找到匹配的 macOS AX 控件' });
} else {
  var role = '';
  try { role = String(found.role() || '').toLowerCase(); } catch (e) {}
  if (role.indexOf('secure') !== -1) {
    JSON.stringify({ ok: false, error: '安全策略禁止自动化操作密码输入框' });
  } else if (op === 'click' || op === 'press' || op === 'tap') {
    found.actions['AXPress'].perform();
    JSON.stringify({ ok: true, backend: 'macos_ax', op: op });
  } else if (op === 'focus') {
    found.focused = true;
    JSON.stringify({ ok: true, backend: 'macos_ax', op: 'focus' });
  } else if (op === 'type' || op === 'set_text') {
    found.focused = true;
    found.value = textVal;
    JSON.stringify({ ok: true, backend: 'macos_ax', op: 'set_text' });
  } else {
    JSON.stringify({ ok: false, error: '不支持的无障碍操作: ' + op });
  }
}
"#;

async fn linux_atspi_ui_snapshot_with_scope(
    params: &Value,
    isolated: bool,
    focused_pid: Option<u32>,
    allowed_pids: &[u32],
) -> Result<Value, String> {
    let limit = params
        .get("limit")
        .or_else(|| params.get("max_nodes"))
        .or_else(|| params.get("max_elements"))
        .and_then(Value::as_u64)
        .unwrap_or(60)
        .clamp(10, 120)
        .to_string();
    let app_filter = sanitize_ui_filter(
        params
            .get("window")
            .or_else(|| params.get("app"))
            .and_then(Value::as_str),
    )
    .unwrap_or_default();
    let iso_flag = if isolated { "1" } else { "0" };
    let pids_csv = allowed_pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let focused_str = focused_pid.map(|p| p.to_string()).unwrap_or_default();
    run_ui_helper_script(
        "python3",
        &["-c", LINUX_ATSPI_SNAPSHOT_PY],
        &[
            ("ASTMORA_UI_LIMIT", &limit),
            ("ASTMORA_UI_APP", &app_filter),
            ("ASTMORA_UI_ISOLATED", iso_flag),
            ("ASTMORA_UI_PIDS", &pids_csv),
            ("ASTMORA_UI_FOCUSED_PID", &focused_str),
        ],
    )
    .await
}

async fn linux_atspi_ui_snapshot(params: &Value) -> Result<Value, String> {
    linux_atspi_ui_snapshot_with_scope(params, false, None, &[]).await
}

async fn linux_atspi_ui_action_with_scope(
    params: &Value,
    isolated: bool,
    allowed_pids: &[u32],
) -> Result<Value, String> {
    let op = params
        .get("operation")
        .or_else(|| params.get("op"))
        .and_then(Value::as_str)
        .unwrap_or("click")
        .trim()
        .to_owned();
    let node_id = sanitize_ui_filter(params.get("id").and_then(Value::as_str)).unwrap_or_default();
    let target = sanitize_ui_filter(
        params
            .get("target")
            .or_else(|| params.get("name"))
            .and_then(Value::as_str),
    )
    .unwrap_or_default();
    let text = params
        .get("text")
        .or_else(|| params.get("value"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let app_filter = sanitize_ui_filter(
        params
            .get("window")
            .or_else(|| params.get("app"))
            .and_then(Value::as_str),
    )
    .unwrap_or_default();
    let iso_flag = if isolated { "1" } else { "0" };
    let pids_csv = allowed_pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    run_ui_helper_script(
        "python3",
        &["-c", LINUX_ATSPI_ACTION_PY],
        &[
            ("ASTMORA_UI_OP", &op),
            ("ASTMORA_UI_ID", &node_id),
            ("ASTMORA_UI_TARGET", &target),
            ("ASTMORA_UI_TEXT", &text),
            ("ASTMORA_UI_APP", &app_filter),
            ("ASTMORA_UI_ISOLATED", iso_flag),
            ("ASTMORA_UI_PIDS", &pids_csv),
        ],
    )
    .await
}

async fn linux_atspi_ui_action(params: &Value) -> Result<Value, String> {
    linux_atspi_ui_action_with_scope(params, false, &[]).await
}

async fn macos_ax_ui_snapshot(params: &Value) -> Result<Value, String> {
    let limit = params
        .get("limit")
        .or_else(|| params.get("max_nodes"))
        .and_then(Value::as_u64)
        .unwrap_or(60)
        .clamp(10, 120)
        .to_string();
    let app_filter = sanitize_ui_filter(
        params
            .get("window")
            .or_else(|| params.get("app"))
            .and_then(Value::as_str),
    )
    .unwrap_or_default();
    run_ui_helper_script(
        "osascript",
        &["-l", "JavaScript", "-e", MACOS_AX_SNAPSHOT_JXA],
        &[
            ("ASTMORA_UI_LIMIT", &limit),
            ("ASTMORA_UI_APP", &app_filter),
        ],
    )
    .await
}

async fn macos_ax_ui_action(params: &Value) -> Result<Value, String> {
    let op = params
        .get("operation")
        .or_else(|| params.get("op"))
        .and_then(Value::as_str)
        .unwrap_or("click")
        .trim()
        .to_owned();
    let node_id = sanitize_ui_filter(params.get("id").and_then(Value::as_str)).unwrap_or_default();
    let target = sanitize_ui_filter(
        params
            .get("target")
            .or_else(|| params.get("name"))
            .and_then(Value::as_str),
    )
    .unwrap_or_default();
    let text = params
        .get("text")
        .or_else(|| params.get("value"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let app_filter = sanitize_ui_filter(
        params
            .get("window")
            .or_else(|| params.get("app"))
            .and_then(Value::as_str),
    )
    .unwrap_or_default();
    run_ui_helper_script(
        "osascript",
        &["-l", "JavaScript", "-e", MACOS_AX_ACTION_JXA],
        &[
            ("ASTMORA_UI_OP", &op),
            ("ASTMORA_UI_ID", &node_id),
            ("ASTMORA_UI_TARGET", &target),
            ("ASTMORA_UI_TEXT", &text),
            ("ASTMORA_UI_APP", &app_filter),
        ],
    )
    .await
}

async fn desktop_ui_snapshot(platform: &str, params: &Value) -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    if platform == "windows" {
        if targets_isolated_display(params) {
            return Ok(crate::isolated_win::snapshot_windows().await);
        }
        let params = params.clone();
        let hub = Arc::clone(SharedDesktopHub::global());
        return tokio::task::spawn_blocking(move || {
            winmedia::uia::snapshot(hub, params, Duration::from_secs(10))
        })
        .await
        .map_err(|err| format!("windows uia snapshot task failed: {err}"))?
        .map_err(|err| format!("{err:#}"));
    }
    match platform {
        "linux" => {
            if targets_isolated_display(params) {
                let (win_snap, (focused_pid, pids)) = tokio::join!(
                    crate::isolated_x11::snapshot_windows(),
                    crate::isolated_x11::visible_window_pids(),
                );
                let mut controls = json!([]);
                let mut backend = "isolated_x11";
                let mut app_id = Value::Null;
                let mut win_name = Value::Null;
                let mut win_bounds = Value::Null;
                if !pids.is_empty() {
                    if let Ok(atspi) =
                        linux_atspi_ui_snapshot_with_scope(params, true, focused_pid, &pids).await
                    {
                        if let Some(arr) = atspi.get("controls").and_then(Value::as_array) {
                            if !arr.is_empty() {
                                backend = "isolated_x11_atspi";
                                controls = Value::Array(arr.clone());
                            }
                        }
                        if let Some(v) = atspi.get("app_id").filter(|v| !v.is_null()) {
                            app_id = v.clone();
                        }
                        if let Some(v) = atspi.get("window").filter(|v| !v.is_null()) {
                            win_name = v.clone();
                        }
                        if let Some(v) = atspi.get("window_bounds").filter(|v| !v.is_null()) {
                            win_bounds = v.clone();
                        }
                    }
                }
                return Ok(json!({
                    "ok": true,
                    "backend": backend,
                    "display": crate::isolated_x11::ISOLATED_DISPLAY_NAME,
                    "window": win_name,
                    "app_id": app_id,
                    "window_bounds": win_bounds,
                    "focused_window": win_snap.get("focused").cloned().unwrap_or(Value::Null),
                    "windows": win_snap.get("windows").cloned().unwrap_or_else(|| json!([])),
                    "controls": controls,
                }));
            }
            linux_atspi_ui_snapshot(params).await
        }
        "macos" => macos_ax_ui_snapshot(params).await,
        _ => Err(format!("desktop.ui is not supported on {platform}")),
    }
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
    match platform {
        "linux" => {
            if targets_isolated_display(params) {
                let (_, pids) = crate::isolated_x11::visible_window_pids().await;
                return linux_atspi_ui_action_with_scope(params, true, &pids).await;
            }
            linux_atspi_ui_action(params).await
        }
        "macos" => macos_ax_ui_action(params).await,
        _ => Err(format!("desktop.ui_action is not supported on {platform}")),
    }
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
        "macos" => macos_clip_get().await,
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
    if text.len() > 256_000 {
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

#[cfg(target_os = "linux")]
fn linux_session_gui_env_pairs() -> Vec<(String, String)> {
    use std::os::unix::fs::MetadataExt;
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            #[cfg(feature = "desktop-host")]
            {
                capture::display::runtime_dir()
            }
            #[cfg(not(feature = "desktop-host"))]
            {
                let uid = std::fs::metadata("/proc/self")
                    .map(|m| m.uid())
                    .unwrap_or(1000);
                std::path::PathBuf::from(format!("/run/user/{uid}"))
            }
        });
    let mut pairs = Vec::new();
    if std::env::var_os("XDG_RUNTIME_DIR").is_none_or(|v| v.is_empty()) {
        pairs.push((
            "XDG_RUNTIME_DIR".to_owned(),
            runtime_dir.to_string_lossy().into_owned(),
        ));
    }
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none_or(|v| v.is_empty()) {
        let bus = runtime_dir.join("bus");
        if bus.exists() {
            pairs.push((
                "DBUS_SESSION_BUS_ADDRESS".to_owned(),
                format!("unix:path={}", bus.display()),
            ));
        }
    }
    let wayland_live = std::env::var_os("WAYLAND_DISPLAY")
        .filter(|v| !v.is_empty())
        .is_some_and(|v| {
            let p = std::path::PathBuf::from(&v);
            let sock = if p.is_absolute() { p } else { runtime_dir.join(p) };
            std::os::unix::net::UnixStream::connect(&sock).is_ok()
        });
    if !wayland_live {
        for i in 0..8 {
            let candidate = format!("wayland-{i}");
            let sock = runtime_dir.join(&candidate);
            if std::os::unix::net::UnixStream::connect(&sock).is_ok() {
                pairs.push(("WAYLAND_DISPLAY".to_owned(), candidate));
                break;
            }
        }
    }
    let niri_live = std::env::var_os("NIRI_SOCKET")
        .filter(|v| !v.is_empty())
        .is_some_and(|v| std::os::unix::net::UnixStream::connect(std::path::Path::new(&v)).is_ok());
    if !niri_live {
        if let Ok(entries) = std::fs::read_dir(&runtime_dir) {
            let mut live_socks: Vec<(std::time::SystemTime, std::path::PathBuf)> = entries
                .flatten()
                .filter_map(|ent| {
                    let name = ent.file_name();
                    let name_str = name.to_string_lossy();
                    if !(name_str.starts_with("niri.") && name_str.ends_with(".sock")) {
                        return None;
                    }
                    let sock_path = ent.path();
                    std::os::unix::net::UnixStream::connect(&sock_path).ok()?;
                    let mtime = ent
                        .metadata()
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                    Some((mtime, sock_path))
                })
                .collect();
            live_socks.sort_by(|a, b| b.0.cmp(&a.0));
            if let Some((_, sock_path)) = live_socks.into_iter().next() {
                pairs.push((
                    "NIRI_SOCKET".to_owned(),
                    sock_path.to_string_lossy().into_owned(),
                ));
            }
        }
    }
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        let target_uid = std::fs::metadata(&runtime_dir).map(|m| m.uid()).ok();
        let mut owned_display: Option<String> = None;
        let mut fallback_display: Option<String> = None;
        for num in [0, 1, 2, 6] {
            let xsock = format!("/tmp/.X11-unix/X{num}");
            let path = std::path::Path::new(&xsock);
            if path.exists() {
                let disp = format!(":{num}");
                if target_uid
                    .is_some_and(|uid| std::fs::metadata(path).is_ok_and(|m| m.uid() == uid))
                {
                    owned_display = Some(disp);
                    break;
                }
                if fallback_display.is_none() {
                    fallback_display = Some(disp);
                }
            }
        }
        if let Some(disp) = owned_display.or(fallback_display) {
            pairs.push(("DISPLAY".to_owned(), disp));
        }
    }
    pairs
}

/// Populates Linux desktop GUI session environment variables (`XDG_RUNTIME_DIR`,
/// `DBUS_SESSION_BUS_ADDRESS`, `WAYLAND_DISPLAY`, `DISPLAY`) on a [`std::process::Command`]
/// when running from a background daemon such as `systemd --user`.
#[cfg(target_os = "linux")]
pub fn apply_desktop_gui_env(cmd: &mut std::process::Command) {
    for (k, v) in linux_session_gui_env_pairs() {
        cmd.env(k, v);
    }
}

/// Populates desktop GUI session environment variables on a [`std::process::Command`].
#[cfg(not(target_os = "linux"))]
pub fn apply_desktop_gui_env(_cmd: &mut std::process::Command) {}

fn parse_niri_workspaces_json(raw: &str) -> HashMap<u64, String> {
    let mut map = HashMap::new();
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) else {
        return map;
    };
    for ws in items {
        let Some(id) = ws.get("id").and_then(Value::as_u64) else {
            continue;
        };
        if let Some(out) = ws
            .get("output")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            map.insert(id, out.to_owned());
        }
    }
    map
}

fn parse_niri_windows_json(raw: &str) -> Vec<(u64, u32, Option<u64>)> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|w| {
            let id = w.get("id").and_then(Value::as_u64)?;
            let pid = w.get("pid").and_then(Value::as_u64)? as u32;
            let ws_id = w.get("workspace_id").and_then(Value::as_u64);
            Some((id, pid, ws_id))
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn niri_cmd_sync(args: &[&str]) -> Option<String> {
    let mut cmd = std::process::Command::new("niri");
    apply_desktop_gui_env(&mut cmd);
    let out = cmd.args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(target_os = "linux")]
fn niri_workspace_output_map() -> HashMap<u64, String> {
    niri_cmd_sync(&["msg", "-j", "workspaces"])
        .map(|s| parse_niri_workspaces_json(&s))
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn niri_windows_snapshot() -> Vec<(u64, u32, Option<u64>)> {
    niri_cmd_sync(&["msg", "-j", "windows"])
        .map(|s| parse_niri_windows_json(&s))
        .unwrap_or_default()
}

/// Captures current top-level window IDs (Niri IDs on Linux, HWNDs on Windows) for post-spawn diffing.
pub fn snapshot_window_ids() -> HashSet<u64> {
    #[cfg(target_os = "linux")]
    {
        niri_windows_snapshot()
            .into_iter()
            .map(|(id, _, _)| id)
            .collect()
    }
    #[cfg(all(feature = "desktop-host", windows))]
    {
        winmedia::window_mgmt::snapshot_window_hwnds()
    }
    #[cfg(not(any(target_os = "linux", all(feature = "desktop-host", windows))))]
    {
        HashSet::new()
    }
}

/// Moves every existing top-level window owned by `pid` onto `target_output` without stealing focus.
pub fn move_pid_windows_to_display(pid: u32, target_output: &str) -> usize {
    #[cfg(target_os = "linux")]
    {
        let target = target_output.trim();
        if target.is_empty() {
            return 0;
        }
        let ws_map = niri_workspace_output_map();
        let mut moved = 0usize;
        for (win_id, w_pid, ws_id) in niri_windows_snapshot() {
            if w_pid != pid {
                continue;
            }
            let already_on_target = ws_id
                .and_then(|wid| ws_map.get(&wid))
                .is_some_and(|out| out.eq_ignore_ascii_case(target));
            if already_on_target {
                continue;
            }
            let id_str = win_id.to_string();
            if niri_cmd_sync(&[
                "msg",
                "action",
                "move-window-to-monitor",
                "--id",
                &id_str,
                target,
            ])
            .is_some()
            {
                moved += 1;
            }
        }
        moved
    }
    #[cfg(all(feature = "desktop-host", windows))]
    {
        winmedia::window_mgmt::move_pid_windows_to_display(pid, target_output)
    }
    #[cfg(not(any(target_os = "linux", all(feature = "desktop-host", windows))))]
    {
        let _ = (pid, target_output);
        0
    }
}

/// Polls briefly in the background after launching a GUI command and moves newly created windows
/// onto `target_output` without focusing that monitor.
pub fn spawn_move_new_windows_to_display(before_ids: HashSet<u64>, target_output: String) {
    #[cfg(target_os = "linux")]
    {
        let target = target_output.trim().to_owned();
        if target.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            for _ in 0..16 {
                std::thread::sleep(Duration::from_millis(180));
                let ws_map = niri_workspace_output_map();
                let mut moved = 0usize;
                for (win_id, _pid, ws_id) in niri_windows_snapshot() {
                    if before_ids.contains(&win_id) {
                        continue;
                    }
                    let already_on_target = ws_id
                        .and_then(|wid| ws_map.get(&wid))
                        .is_some_and(|out| out.eq_ignore_ascii_case(&target));
                    if already_on_target {
                        moved += 1;
                        continue;
                    }
                    let id_str = win_id.to_string();
                    if niri_cmd_sync(&[
                        "msg",
                        "action",
                        "move-window-to-monitor",
                        "--id",
                        &id_str,
                        &target,
                    ])
                    .is_some()
                    {
                        moved += 1;
                    }
                }
                if moved > 0 {
                    break;
                }
            }
        });
    }
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let target = target_output.trim().to_owned();
        if target.is_empty()
            || target.eq_ignore_ascii_case(crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME)
        {
            return;
        }
        std::thread::spawn(move || {
            for _ in 0..16 {
                std::thread::sleep(Duration::from_millis(200));
                if winmedia::window_mgmt::move_new_windows_to_display(&before_ids, &target) > 0 {
                    break;
                }
            }
        });
    }
    #[cfg(not(any(target_os = "linux", all(feature = "desktop-host", windows))))]
    {
        let _ = (before_ids, target_output);
    }
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
fn apply_linux_session_env(cmd: &mut tokio::process::Command) {
    for (k, v) in linux_session_gui_env_pairs() {
        cmd.env(k, v);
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
    let quality = params
        .get("quality")
        .and_then(Value::as_u64)
        .unwrap_or(78)
        .clamp(30, 95);
    #[cfg(target_os = "linux")]
    if targets_isolated_display(params) {
        let (bytes, w, h) = crate::isolated_x11::capture_jpeg(quality as u8).await?;
        let mut val = image_value(&bytes)?;
        if let Some(obj) = val.as_object_mut() {
            obj.insert("display".to_owned(), json!(crate::isolated_x11::ISOLATED_DISPLAY_NAME));
            obj.insert("isolated".to_owned(), json!(true));
            obj.insert("screenWidth".to_owned(), json!(w));
            obj.insert("screenHeight".to_owned(), json!(h));
        }
        return Ok(val);
    }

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

    let display = resolve_effective_desktop_display(params.get("display").and_then(Value::as_str));
    let q_str = quality.to_string();

    let mut missing = Vec::new();
    // Wayland `grim` supports `-o <output>` and `-q <quality>` directly.
    let grim_args: Vec<String> = match display.as_deref() {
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
    #[cfg(target_os = "linux")]
    if targets_isolated_display(params) {
        return crate::isolated_x11::dispatch_input(params).await;
    }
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
                    let ai_seat = linux_ai_seat_for_params(params).await;
                    if linux_clip_set_for_seat(text, ai_seat.as_deref()).await.is_ok() {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        let mut paste = json!({ "kind": "hotkey", "key": "ctrl+v" });
                        if let Some(disp) = params.get("display").cloned() {
                            paste["display"] = disp;
                        }
                        let _ = tokio::task::spawn_blocking(move || {
                            linux_native_input::dispatch_sync(&paste)
                        })
                        .await;
                        if params.get("submit").and_then(Value::as_bool).unwrap_or(false) {
                            tokio::time::sleep(Duration::from_millis(40)).await;
                            let mut enter = json!({ "kind": "key", "key": "Return" });
                            if let Some(disp) = params.get("display").cloned() {
                                enter["display"] = disp;
                            }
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

async fn linux_ai_seat_for_params(params: &Value) -> Option<String> {
    #[cfg(all(feature = "desktop-host", target_os = "linux"))]
    {
        let resolved_disp =
            resolve_effective_desktop_display(params.get("display").and_then(Value::as_str));
        let is_virtual = resolved_disp
            .as_deref()
            .is_some_and(linux_native_input::is_virtual_output_name);
        if is_virtual {
            let has_ai = tokio::task::spawn_blocking(capture::has_ai_seat)
                .await
                .unwrap_or(false);
            if has_ai {
                return Some(capture::AI_SEAT_NAME.to_owned());
            }
        }
    }
    let _ = params;
    None
}

async fn linux_clip_get() -> Result<Value, String> {
    linux_clip_get_for_seat(None).await
}

async fn linux_clip_get_for_seat(seat: Option<&str>) -> Result<Value, String> {
    let mut saw_tool = false;
    let mut attempts: Vec<(&str, Vec<&str>)> = Vec::new();
    if let Some(s) = seat {
        attempts.push(("wl-paste", vec!["--seat", s, "--no-newline", "--type", "text/plain;charset=utf-8"]));
        attempts.push(("wl-paste", vec!["--seat", s, "--no-newline", "--type", "text/plain"]));
    } else {
        attempts.push(("wl-paste", vec!["--no-newline", "--type", "text/plain;charset=utf-8"]));
        attempts.push(("wl-paste", vec!["--no-newline", "--type", "text/plain"]));
        attempts.push(("xclip", vec!["-selection", "clipboard", "-o", "-t", "UTF8_STRING"]));
        attempts.push(("xclip", vec!["-selection", "clipboard", "-o"]));
        attempts.push(("xsel", vec!["--clipboard", "--output"]));
    }
    for (program, args) in attempts {
        match command_bytes(program, &args).await {
            Ok(bytes) => {
                return Ok(json!({ "text": String::from_utf8_lossy(&bytes).into_owned() }));
            }
            Err(err) => {
                // If the tool exists but clipboard currently holds non-text (e.g. image/png)
                // or is empty, remember the tool is installed so we return empty text cleanly.
                let lower = err.to_ascii_lowercase();
                if !lower.contains("no such file") && !lower.contains("not found") {
                    saw_tool = true;
                }
            }
        }
    }
    if saw_tool {
        return Ok(json!({ "text": "" }));
    }
    Err("需要 wl-paste、xclip 或 xsel 读取剪贴板".to_owned())
}

async fn linux_clip_set(text: &str) -> Result<Value, String> {
    linux_clip_set_for_seat(text, None).await
}

async fn linux_clip_set_for_seat(text: &str, seat: Option<&str>) -> Result<Value, String> {
    async fn run_clip_writer(program: &str, args: &[&str], text: &str) -> bool {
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
            Err(_) => return false,
        };
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            let _ = stdin.write_all(text.as_bytes()).await;
        }
        child.wait().await.map(|s| s.success()).unwrap_or(false)
    }

    if let Some(s) = seat {
        let wl_ok = run_clip_writer("wl-copy", &["--seat", s], text).await;
        // XWayland (xwayland-satellite, e.g. WeChat) only reads X11 CLIPBOARD rather than
        // secondary Wayland seat data devices; populate X11 CLIPBOARD as well so Ctrl+V works
        // on both native Wayland and XWayland windows on `seat-ai` without touching Wayland seat0.
        let x11_ok = run_clip_writer("xclip", &["-selection", "clipboard", "-in"], text).await;
        if wl_ok || x11_ok {
            return Ok(json!({ "ok": true }));
        }
    }

    for (program, args) in [
        ("wl-copy", &[][..]),
        ("xclip", &["-selection", "clipboard"][..]),
        ("xsel", &["--clipboard", "--input"][..]),
    ] {
        if run_clip_writer(program, args, text).await {
            return Ok(json!({ "ok": true }));
        }
    }
    Err("需要 wl-copy、xclip 或 xsel 写入剪贴板".to_owned())
}

async fn desktop_windows_list(platform: &str) -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    if platform == "windows" {
        let virtual_displays = SharedDesktopHub::global().virtual_displays();
        let vd_clone = virtual_displays.clone();
        let mut windows = tokio::task::spawn_blocking(move || {
            winmedia::window_mgmt::windows_list_json(&vd_clone)
        })
        .await
        .map_err(|e| format!("枚举 Windows 窗口失败: {e}"))?;
        if crate::isolated_win::is_active() {
            let iso_snap = crate::isolated_win::snapshot_windows().await;
            if let Some(arr) = iso_snap.get("windows").and_then(Value::as_array) {
                windows.extend(arr.iter().cloned());
            }
        }
        return Ok(json!({
            "ok": true,
            "compositor": "win32",
            "multiSeatAi": crate::isolated_win::is_active(),
            "virtualDisplays": virtual_displays,
            "windows": windows,
        }));
    }
    if platform != "linux" {
        return Err(format!("desktop.windows 暂仅支持 Linux / Windows，当前平台: {platform}"));
    }
    #[cfg(all(feature = "desktop-host", target_os = "linux"))]
    {
        let wins_bytes = command_bytes("niri", &["msg", "-j", "windows"]).await?;
        let ws_bytes = command_bytes("niri", &["msg", "-j", "workspaces"]).await.unwrap_or_default();
        let ws_map: std::collections::HashMap<u64, String> = serde_json::from_slice::<Value>(&ws_bytes)
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|ws| {
                let id = ws.get("id")?.as_u64()?;
                let out = ws.get("output")?.as_str()?.to_owned();
                Some((id, out))
            })
            .collect();

        let virtual_displays = SharedDesktopHub::global().virtual_displays();
        let multi_seat_ai = tokio::task::spawn_blocking(capture::has_ai_seat)
            .await
            .unwrap_or(false);

        let windows: Vec<Value> = serde_json::from_slice::<Value>(&wins_bytes)
            .map_err(|e| format!("解析 niri windows JSON 失败: {e}"))?
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|w| {
                let id = w.get("id").and_then(Value::as_u64).unwrap_or(0);
                let title = w.get("title").and_then(Value::as_str).unwrap_or("").to_owned();
                let app_id = w.get("app_id").and_then(Value::as_str).unwrap_or("").to_owned();
                let pid = w.get("pid").and_then(Value::as_u64);
                let ws_id = w.get("workspace_id").and_then(Value::as_u64);
                let output = ws_id.and_then(|wid| ws_map.get(&wid)).cloned();
                let on_virtual = output.as_deref().is_some_and(|o| {
                    capture::is_virtual_head(o, "")
                        || virtual_displays.iter().any(|v| v.eq_ignore_ascii_case(o))
                });
                let is_focused = w.get("is_focused").and_then(Value::as_bool).unwrap_or(false);
                json!({
                    "id": id,
                    "title": title,
                    "appId": app_id,
                    "pid": pid,
                    "workspaceId": ws_id,
                    "output": output,
                    "onVirtual": on_virtual,
                    "isFocused": is_focused,
                })
            })
            .collect();

        Ok(json!({
            "ok": true,
            "compositor": "niri",
            "multiSeatAi": multi_seat_ai,
            "virtualDisplays": virtual_displays,
            "windows": windows,
        }))
    }
    #[cfg(not(all(feature = "desktop-host", target_os = "linux")))]
    {
        Err("desktop.windows 仅在 Linux desktop-host 构建下可用".to_owned())
    }
}

async fn desktop_window_shuttle(platform: &str, params: &Value) -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    if platform == "windows" {
        let snapshot = desktop_windows_list(platform).await?;
        let windows = snapshot
            .get("windows")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let explicit_id = params.get("id").and_then(Value::as_u64);
        let query = params
            .get("app")
            .or_else(|| params.get("title"))
            .or_else(|| params.get("query"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let matched = if let Some(id) = explicit_id {
            windows
                .iter()
                .find(|w| w.get("id").and_then(Value::as_u64) == Some(id))
                .cloned()
        } else if let Some(q) = query {
            let mut terms: Vec<String> = vec![q.to_ascii_lowercase()];
            for alias in desktop_app_aliases(q) {
                let al = alias.to_ascii_lowercase();
                if !terms.contains(&al) {
                    terms.push(al);
                }
            }
            windows
                .iter()
                .find(|w| {
                    let app_l = w
                        .get("appId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let title_l = w
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    terms.iter().any(|t| {
                        !t.is_empty() && (app_l.contains(t.as_str()) || title_l.contains(t.as_str()))
                    })
                })
                .cloned()
        } else {
            windows
                .iter()
                .find(|w| w.get("isFocused").and_then(Value::as_bool) == Some(true))
                .cloned()
        };

        let Some(win) = matched else {
            return Err("未找到匹配的 Windows 应用窗口（请提供 id 或 app/title）".to_owned());
        };
        let win_id = win
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| "窗口缺少有效句柄 id".to_owned())?;
        let win_title = win.get("title").and_then(Value::as_str).unwrap_or("").to_owned();
        let win_app = win.get("appId").and_then(Value::as_str).unwrap_or("").to_owned();
        if win
            .get("output")
            .and_then(Value::as_str)
            .is_some_and(|o| o.eq_ignore_ascii_case(crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME))
        {
            return Err(
                "该窗口运行在 Windows 隐藏隔离桌面 (ISO-WIN) 内，Windows 内核禁止跨 Desktop 句柄迁移窗口"
                    .to_owned(),
            );
        }

        let raw_target = params
            .get("target")
            .or_else(|| params.get("output"))
            .or_else(|| params.get("display"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("virtual");
        let want_virtual = raw_target.eq_ignore_ascii_case("virtual")
            || raw_target.eq_ignore_ascii_case("@virtual")
            || raw_target == "虚拟屏";
        let want_main = raw_target.eq_ignore_ascii_case("main")
            || raw_target.eq_ignore_ascii_case("primary")
            || raw_target == "主屏";

        let target_output = if want_virtual {
            let existing = SharedDesktopHub::global().virtual_displays();
            if let Some(first) = existing.first() {
                first.clone()
            } else {
                let res = tokio::task::spawn_blocking(|| {
                    ensure_extend_virtual_display_sync(Some(1920), Some(1080), Some(100))
                })
                .await
                .map_err(|e| format!("创建 Windows 虚拟屏失败: {e}"))??;
                res.get("virtualDisplays")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| SharedDesktopHub::global().virtual_displays().into_iter().next())
                    .ok_or_else(|| "未检测到可用的 Windows 虚拟显示器（请先启用 ZakoVDD 扩展屏）".to_owned())?
            }
        } else if want_main {
            let caps = tokio::task::spawn_blocking(winmedia::capture_displays)
                .await
                .map_err(|e| format!("枚举 Windows 显示器失败: {e}"))?
                .map_err(|e| format!("枚举 Windows 显示器失败: {e:#}"))?;
            caps.iter()
                .find(|d| d.primary)
                .or_else(|| caps.first())
                .map(|d| d.device_name.clone())
                .ok_or_else(|| "未找到 Windows 物理主屏幕".to_owned())?
        } else {
            raw_target.to_owned()
        };

        let no_focus = params
            .get("noFocus")
            .or_else(|| params.get("no_focus"))
            .and_then(Value::as_bool)
            .unwrap_or(want_virtual);
        let out_c = target_output.clone();
        tokio::task::spawn_blocking(move || {
            winmedia::window_mgmt::move_window_to_display(win_id, &out_c, no_focus)
        })
        .await
        .map_err(|e| format!("Windows 窗口移动任务失败: {e}"))?
        .map_err(|e| format!("{e:#}"))?;

        if want_virtual {
            SharedDesktopHub::global().set_agent_display(Some(target_output.clone()));
        }
        return Ok(json!({
            "ok": true,
            "id": win_id,
            "title": win_title,
            "appId": win_app,
            "targetOutput": target_output,
            "noFocus": no_focus,
            "multiSeatAi": false,
        }));
    }
    if platform != "linux" {
        return Err(format!("desktop.window.shuttle 暂仅支持 Linux / Windows，当前平台: {platform}"));
    }
    #[cfg(all(feature = "desktop-host", target_os = "linux"))]
    {
        let snapshot = desktop_windows_list(platform).await?;
        let windows = snapshot
            .get("windows")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        // Resolve target window by explicit `id` or fuzzy `app` / `title` query.
        let explicit_id = params.get("id").and_then(Value::as_u64);
        let query = params
            .get("app")
            .or_else(|| params.get("title"))
            .or_else(|| params.get("query"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let matched = if let Some(id) = explicit_id {
            windows
                .iter()
                .find(|w| w.get("id").and_then(Value::as_u64) == Some(id))
                .cloned()
        } else if let Some(q) = query {
            let mut terms: Vec<String> = vec![q.to_ascii_lowercase()];
            for alias in desktop_app_aliases(q) {
                let al = alias.to_ascii_lowercase();
                if !terms.contains(&al) {
                    terms.push(al);
                }
            }
            windows
                .iter()
                .find(|w| {
                    let app_l = w
                        .get("appId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let title_l = w
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    terms.iter().any(|t| {
                        !t.is_empty() && (app_l.contains(t.as_str()) || title_l.contains(t.as_str()))
                    })
                })
                .cloned()
        } else {
            windows
                .iter()
                .find(|w| w.get("isFocused").and_then(Value::as_bool) == Some(true))
                .cloned()
        };

        let Some(win) = matched else {
            return Err("未找到匹配的应用窗口（请提供 id 或 app/title）".to_owned());
        };
        let win_id = win
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| "窗口缺少有效 id".to_owned())?;
        let win_title = win.get("title").and_then(Value::as_str).unwrap_or("").to_owned();
        let win_app = win.get("appId").and_then(Value::as_str).unwrap_or("").to_owned();

        let raw_target = params
            .get("target")
            .or_else(|| params.get("output"))
            .or_else(|| params.get("display"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("virtual");

        let want_virtual = raw_target.eq_ignore_ascii_case("virtual")
            || raw_target.eq_ignore_ascii_case("@virtual")
            || raw_target == "虚拟屏";
        let want_main = raw_target.eq_ignore_ascii_case("main")
            || raw_target.eq_ignore_ascii_case("primary")
            || raw_target == "主屏";

        let target_output = if want_virtual {
            let existing = SharedDesktopHub::global().virtual_displays();
            if let Some(first) = existing.first() {
                first.clone()
            } else {
                let res = tokio::task::spawn_blocking(|| {
                    ensure_extend_virtual_display_sync(Some(1920), Some(1080), Some(100))
                })
                .await
                .map_err(|e| format!("创建虚拟屏任务失败: {e}"))??;
                res.get("virtualDisplays")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| SharedDesktopHub::global().virtual_displays().into_iter().next())
                    .ok_or_else(|| "自动启用 Wayland/DRM 虚拟屏失败，未检测到虚拟输出".to_owned())?
            }
        } else if want_main {
            let vset = SharedDesktopHub::global().virtual_displays();
            let is_phys = |name: &str, desc: &str| {
                !capture::is_virtual_head(name, desc)
                    && !vset.iter().any(|v| v.eq_ignore_ascii_case(name))
            };
            // 1. Prefer the user's currently focused physical monitor in Niri.
            let focused_phys = command_bytes("niri", &["msg", "-j", "focused-output"])
                .await
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_owned))
                .filter(|name| is_phys(name, ""));
            if let Some(name) = focused_phys {
                name
            } else {
                let caps = tokio::task::spawn_blocking(capture::capture_displays)
                    .await
                    .map_err(|e| format!("枚举显示器失败: {e}"))?
                    .map_err(|e| format!("枚举显示器失败: {e:#}"))?;
                // 2. Otherwise prefer the primary physical monitor, then first physical monitor.
                caps.iter()
                    .find(|d| d.primary && is_phys(&d.name, &d.description))
                    .or_else(|| caps.iter().find(|d| is_phys(&d.name, &d.description)))
                    .map(|d| d.name.clone())
                    .ok_or_else(|| "未找到物理主屏幕".to_owned())?
            }
        } else {
            raw_target.to_owned()
        };

        let no_focus = params
            .get("noFocus")
            .or_else(|| params.get("no_focus"))
            .and_then(Value::as_bool)
            .unwrap_or(want_virtual);

        let id_str = win_id.to_string();
        let moved_with_no_focus = if no_focus {
            let args = [
                "msg",
                "action",
                "move-window-to-monitor",
                "--id",
                &id_str,
                "--no-focus",
                &target_output,
            ];
            let local_ms = std::env::var("HOME")
                .ok()
                .map(|h| format!("{h}/.local/bin/niri-multiseat"));
            let mut ok = false;
            if let Some(ref bin) = local_ms {
                if std::path::Path::new(bin).is_file() && command_bytes(bin, &args).await.is_ok() {
                    ok = true;
                }
            }
            if !ok && command_bytes("niri-multiseat", &args).await.is_ok() {
                ok = true;
            }
            if !ok && command_bytes("niri", &args).await.is_ok() {
                ok = true;
            }
            ok
        } else {
            false
        };

        if !moved_with_no_focus {
            command_bytes(
                "niri",
                &[
                    "msg",
                    "action",
                    "move-window-to-monitor",
                    "--id",
                    &id_str,
                    &target_output,
                ],
            )
            .await?;
        }

        if want_virtual {
            SharedDesktopHub::global().set_agent_display(Some(target_output.clone()));
        }

        let multi_seat_ai = tokio::task::spawn_blocking(capture::has_ai_seat)
            .await
            .unwrap_or(false);

        Ok(json!({
            "ok": true,
            "id": win_id,
            "title": win_title,
            "appId": win_app,
            "targetOutput": target_output,
            "noFocus": moved_with_no_focus,
            "multiSeatAi": multi_seat_ai,
        }))
    }
    #[cfg(not(all(feature = "desktop-host", target_os = "linux")))]
    {
        let _ = params;
        Err("desktop.window.shuttle 仅在 Linux desktop-host 构建下可用".to_owned())
    }
}

async fn macos_capture(params: &Value) -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", target_os = "macos"))]
    {
        let display = params
            .get("display")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| SharedDesktopHub::global().agent_display());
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
        if let Ok(Ok(shot)) = tokio::task::spawn_blocking(move || {
            macmedia::capture_display_jpeg(display.as_deref(), max_edge, quality)
        })
        .await
        {
            if shot.jpeg_bytes.len() <= 2_500_000 {
                return Ok(json!({
                    "ok": true,
                    "mime": "image/jpeg",
                    "width": shot.width,
                    "height": shot.height,
                    "screen_width": shot.screen_width,
                    "screen_height": shot.screen_height,
                    "image_b64": B64.encode(&shot.jpeg_bytes),
                    "display": shot.display,
                    "source": "macos_sck",
                    "controlState": SharedDesktopHub::global().status(),
                }));
            }
        }
    }
    let _ = params;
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
    #[cfg(all(feature = "desktop-host", target_os = "macos"))]
    {
        let mut owned = params.clone();
        if owned.get("display").is_none() {
            if let Some(active) = SharedDesktopHub::global().agent_display() {
                if let Some(obj) = owned.as_object_mut() {
                    obj.insert("display".to_owned(), Value::String(active));
                }
            }
        }
        let native_res = tokio::task::spawn_blocking(move || macmedia::dispatch_input(&owned))
            .await
            .map_err(|err| format!("macOS input task failed: {err}"))?;
        match native_res {
            Ok(val) => return Ok(val),
            Err(err) => {
                // If native CGEvent fails on text (e.g. Accessibility not yet granted),
                // allow AppleScript fallback for plain text only.
                if params.get("kind").and_then(Value::as_str) != Some("text") {
                    return Err(format!("{err:#}"));
                }
            }
        }
    }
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
        _ => return Err("macOS remote input requires desktop-host macmedia support".to_owned()),
    };
    command_bytes("osascript", &["-e", &script]).await?;
    Ok(json!({ "ok": true }))
}

async fn macos_clip_get() -> Result<Value, String> {
    let output = tokio::process::Command::new("pbpaste")
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .output()
        .await
        .map_err(|err| format!("pbpaste: {err}"))?;
    if !output.status.success() {
        return Err(format!("pbpaste exited with {}", output.status));
    }
    Ok(json!({ "text": String::from_utf8_lossy(&output.stdout).into_owned() }))
}

async fn macos_clip_set(text: &str) -> Result<Value, String> {
    let mut child = tokio::process::Command::new("pbcopy")
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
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
        if targets_isolated_display(params) {
            let (jpeg_bytes, width, height, screen_width, screen_height) =
                crate::isolated_win::capture_jpeg(max_edge, quality).await?;
            if jpeg_bytes.len() > 2_500_000 {
                return Err("screenshot is too large".into());
            }
            return Ok(json!({
                "ok": true,
                "mime": "image/jpeg",
                "width": width,
                "height": height,
                "screen_width": screen_width,
                "screen_height": screen_height,
                "image_b64": B64.encode(&jpeg_bytes),
                "display": {
                    "name": crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME,
                    "left": 0,
                    "top": 0,
                    "width": screen_width,
                    "height": screen_height,
                    "primary": false,
                    "is_virtual": true,
                },
                "source": "isolated_win",
                "controlState": SharedDesktopHub::global().status(),
            }));
        }
        let display = params
            .get("display")
            .and_then(Value::as_str)
            .map(str::to_string);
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
        if targets_isolated_display(params) {
            authorize_desktop_input(params)?;
            return crate::isolated_win::dispatch_input(params).await;
        }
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
#[cfg_attr(
    not(all(
        feature = "desktop-host",
        any(target_os = "linux", windows, target_os = "macos")
    )),
    allow(dead_code)
)]
pub(crate) enum SyncInputResult {
    Ok,
    NeedAsyncFallback,
    Err(String),
}

/// Executes human remote-control input directly without spawning a Tokio `spawn_blocking` task.
/// Returns `NeedAsyncFallback` when async clipboard/external tools (e.g. Unicode paste or X11
/// `xdotool`) or non-desktop targets are required.
#[allow(dead_code)]
pub(crate) fn execute_stream_input_sync(params: &Value) -> SyncInputResult {
    let _platform = host_platform();
    #[cfg(all(feature = "desktop-host", any(windows, target_os = "linux", target_os = "macos")))]
    let platform = _platform;
    let mut effective_params = params.clone();
    if let Some(obj) = effective_params.as_object_mut() {
        obj.entry("human").or_insert(Value::Bool(true));
    }

    #[cfg(all(feature = "desktop-host", windows))]
    if platform == "windows" {
        if targets_isolated_display(&effective_params) {
            if let Err(err) = authorize_desktop_input(&effective_params) {
                return SyncInputResult::Err(err);
            }
            return match winmedia::isolated_desktop::dispatch_input(&effective_params) {
                Ok(_) => SyncInputResult::Ok,
                Err(err) => SyncInputResult::Err(format!("{err:#}")),
            };
        }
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

    #[cfg(all(feature = "desktop-host", target_os = "macos"))]
    if platform == "macos" {
        if let Err(err) = authorize_desktop_input(&effective_params) {
            return SyncInputResult::Err(err);
        }
        if effective_params.get("display").is_none() {
            if let Some(active) = SharedDesktopHub::global().agent_display() {
                if let Some(obj) = effective_params.as_object_mut() {
                    obj.insert("display".to_owned(), Value::String(active));
                }
            }
        }
        return match macmedia::dispatch_input(&effective_params) {
            Ok(_) => SyncInputResult::Ok,
            Err(err) => SyncInputResult::Err(format!("{err:#}")),
        };
    }

    let _ = effective_params;
    SyncInputResult::NeedAsyncFallback
}

/// Dedicated persistent OS input worker thread for live desktop remote control streams.
/// Eliminates per-event `tokio::task::spawn_blocking` scheduling overhead at 125Hz mouse tracking
/// while preserving strict FIFO ordering for discrete actions and coalescing hover moves.
pub(crate) struct StreamInputWorker {
    #[cfg(all(
        feature = "desktop-host",
        any(target_os = "linux", windows, target_os = "macos")
    ))]
    inner: Option<Arc<DesktopInputWorkerState>>,
}

#[cfg(all(
    feature = "desktop-host",
    any(target_os = "linux", windows, target_os = "macos")
))]
struct DesktopInputWorkerState {
    queue: StdMutex<(VecDeque<Value>, Option<Value>, bool)>,
    cv: Condvar,
}

impl StreamInputWorker {
    pub(crate) fn spawn(
        ev_tx: tokio::sync::mpsc::Sender<Value>,
        async_fallback_tx: tokio::sync::mpsc::Sender<Value>,
    ) -> Self {
        #[cfg(all(
            feature = "desktop-host",
            any(target_os = "linux", windows, target_os = "macos")
        ))]
        {
            if matches!(host_platform(), "windows" | "linux" | "macos") {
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
            #[cfg(all(
                feature = "desktop-host",
                any(target_os = "linux", windows, target_os = "macos")
            ))]
            inner: None,
        }
    }

    pub(crate) fn is_native_active(&self) -> bool {
        #[cfg(all(
            feature = "desktop-host",
            any(target_os = "linux", windows, target_os = "macos")
        ))]
        {
            self.inner.is_some()
        }
        #[cfg(not(all(
            feature = "desktop-host",
            any(target_os = "linux", windows, target_os = "macos")
        )))]
        {
            false
        }
    }

    pub(crate) fn push_discrete(&self, payload: Value) {
        #[cfg(all(
            feature = "desktop-host",
            any(target_os = "linux", windows, target_os = "macos")
        ))]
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
        #[cfg(all(
            feature = "desktop-host",
            any(target_os = "linux", windows, target_os = "macos")
        ))]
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
        #[cfg(all(
            feature = "desktop-host",
            any(target_os = "linux", windows, target_os = "macos")
        ))]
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

        assert!(supported_actions_for("linux").iter().any(|a| a == "desktop.open_app"));
        assert!(supported_actions_for("windows").iter().any(|a| a == "desktop.open_app"));
        assert!(supported_actions_for("macos").iter().any(|a| a == "desktop.open_app"));
        assert!(!supported_actions_for("android").iter().any(|a| a == "desktop.open_app"));

        assert_eq!(validate_desktop_open_app("  微信 ").unwrap(), "微信");
        assert_eq!(validate_desktop_open_app("Google Chrome").unwrap(), "Google Chrome");
        assert!(validate_desktop_open_app("").is_err());
        assert!(validate_desktop_open_app("../wechat").is_err());
        assert!(validate_desktop_open_app("wechat; rm -rf /").is_err());
        assert!(validate_desktop_open_app("wechat\nfoo").is_err());
        assert!(desktop_app_aliases("微信").iter().any(|a| a == "wechat"));
        assert_eq!(
            parse_desktop_exec_argv("/usr/bin/wechat %U"),
            vec!["/usr/bin/wechat".to_owned()]
        );

        for os in ["linux", "windows", "macos"] {
            let acts = supported_actions_for(os);
            assert!(acts.iter().any(|a| a == "desktop.ui"), "missing desktop.ui on {os}");
            assert!(acts.iter().any(|a| a == "desktop.ui_action"), "missing desktop.ui_action on {os}");
        }
        assert!(!supported_actions_for("android").iter().any(|a| a == "desktop.ui"));

        assert!(supported_actions_for("linux").iter().any(|a| a == "virtual.ensure"));
        assert!(supported_actions_for("windows").iter().any(|a| a == "virtual.ensure"));
        assert!(supported_actions_for("android").iter().any(|a| a == "virtual.ensure"));
        assert!(supported_actions_for("windows")
            .iter()
            .any(|a| a == "display.virtual.install"));
        assert!(supported_actions_for("windows")
            .iter()
            .any(|a| a == "display.virtual.uninstall"));

        {
            let _lock = global_hub_test_lock();
            assert_eq!(resolve_effective_desktop_display(None), None);
            assert_eq!(resolve_effective_desktop_display(Some("auto")), None);
            assert_eq!(resolve_effective_desktop_display(Some("main")), None);
            assert_eq!(resolve_effective_desktop_display(Some("主屏幕")), None);
            assert_eq!(
                resolve_effective_desktop_display(Some("DP-2")).as_deref(),
                Some("DP-2")
            );
            assert!(targets_isolated_display(&json!({ "display": "ISO-WIN" })));
            assert!(targets_isolated_display(&json!({ "display": "ISO-X11" })));
            assert!(targets_isolated_display(&json!({ "display": "@isolated" })));
            assert!(targets_isolated_display(&json!({ "display": "隔离屏" })));
            assert!(!targets_isolated_display(&json!({ "display": "main" })));
            assert!(!targets_isolated_display(&json!({ "display": "主屏幕" })));
        }

        assert!(is_password_ui_role("password text"));
        assert!(is_password_ui_role("AXSecureTextField"));
        assert!(!is_password_ui_role("push button"));
        assert_eq!(sanitize_ui_filter(Some("  Firefox\n\x00 ")).as_deref(), Some("Firefox"));
        assert_eq!(sanitize_ui_filter(Some("   ")), None);
    }

    #[tokio::test]
    async fn registers_and_executes_local_action_extension() {
        register_local_action_extension(
            "test.custom_echo",
            Arc::new(|params, ai| {
                Box::pin(async move {
                    Ok(json!({
                        "echo": params.get("msg").cloned().unwrap_or(Value::Null),
                        "ai": ai,
                    }))
                })
            }),
        );
        if !is_mobile_platform(host_platform()) {
            assert!(supported_actions_for(host_platform())
                .iter()
                .any(|a| a == "test.custom_echo"));
            let res = execute_local_action("test.custom_echo", &json!({ "msg": "hi" }), true)
                .await
                .expect("extension executes");
            assert_eq!(res["echo"], "hi");
            assert_eq!(res["ai"], true);
        }
    }

    #[test]
    fn parses_niri_workspaces_and_windows_json() {
        let ws = r#"[{"id":1,"output":"DP-1"},{"id":5,"output":"DP-8"}]"#;
        let map = parse_niri_workspaces_json(ws);
        assert_eq!(map.get(&1).map(String::as_str), Some("DP-1"));
        assert_eq!(map.get(&5).map(String::as_str), Some("DP-8"));

        let wins = r#"[{"id":58,"pid":225591,"workspace_id":1},{"id":99,"pid":1234,"workspace_id":null}]"#;
        let list = parse_niri_windows_json(wins);
        assert_eq!(list, vec![(58, 225591, Some(1)), (99, 1234, None)]);
    }

    fn global_hub_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| std::sync::Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    #[tokio::test]
    async fn release_inputs_leaves_display_topology_untouched() {
        let _lock = global_hub_test_lock();
        let hub = SharedDesktopHub::global();
        let virtuals_before = hub.virtual_displays();
        let agent_display_before = hub.agent_display();

        let res = execute_local_action(
            "desktop.control",
            &json!({ "mode": "release_inputs" }),
            false,
        )
        .await
        .expect("release_inputs should succeed on this platform");

        assert_eq!(hub.virtual_displays(), virtuals_before);
        assert_eq!(hub.agent_display(), agent_display_before);
        assert_eq!(res.get("mode").and_then(Value::as_str), Some("release_inputs"));
        assert!(res.get("virtualDisplay").is_none());
    }

    #[tokio::test]
    async fn display_restore_resets_agent_display_without_virtual_mutation() {
        let _lock = global_hub_test_lock();
        let hub = SharedDesktopHub::global();
        let agent_display_saved = hub.agent_display();
        hub.set_agent_display(Some("DP-TEST".to_owned()));
        let virtuals_before = hub.virtual_displays();

        let res = execute_local_action(
            "desktop.control",
            &json!({ "mode": "display_restore" }),
            false,
        )
        .await
        .expect("display_restore should succeed");

        assert_eq!(res.get("mode").and_then(Value::as_str), Some("display_restore"));
        assert!(hub.agent_display().is_none());
        assert_eq!(hub.virtual_displays(), virtuals_before);
        hub.set_agent_display(agent_display_saved);
    }
}
