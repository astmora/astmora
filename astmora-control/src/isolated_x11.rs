//! Isolated Linux X11 virtual desktop (`Xvfb` + `openbox`) for 100% zero-mouse-hijack AI execution.
//!
//! On single-seat Wayland compositors (such as Niri), DRM virtual outputs (`DP-4`) share the host
//! pointer seat (`wl_seat`), so injecting `/dev/uinput` mouse clicks or pasting into `DP-4` pulls
//! the user's physical cursor and touches the host clipboard.
//!
//! This module runs a completely separate headless X11 display (`DISPLAY=:99` by default, exposed
//! as `ISO-X11` / `@isolated`), with its own isolated pointer, window focus, and X11 clipboard
//! (`xclip`). AI agents and human takeover clicks inside the floating PiP small window operate
//! exclusively inside `ISO-X11` with zero disturbance to the host desktop.

use serde_json::{json, Value};
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(target_os = "linux")]
use std::process::{Child, Stdio};
#[cfg(target_os = "linux")]
use std::sync::{Mutex, OnceLock};
#[cfg(target_os = "linux")]
use std::time::Duration;

pub const ISOLATED_DISPLAY_NAME: &str = "ISO-X11";
const DEFAULT_ISOLATED_X_DISPLAY: &str = ":99";
const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 720;

pub fn display_str() -> String {
    std::env::var("ASTMORA_ISOLATED_DISPLAY")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| s.starts_with(':') && s[1..].chars().all(|c| c.is_ascii_digit()))
        .unwrap_or_else(|| DEFAULT_ISOLATED_X_DISPLAY.to_owned())
}

pub fn is_isolated_display_alias(raw: Option<&str>) -> bool {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let lower = s.to_ascii_lowercase();
    lower == "iso-x11"
        || lower == "iso-win"
        || lower == "astmoraisolated"
        || lower == "@isolated"
        || lower == "isolated"
        || lower == "隔离屏"
        || lower == "虚拟屏"
        || lower == display_str().to_ascii_lowercase()
}

/// Returns the canonical isolated display identifier for the current host OS
/// (`"ISO-WIN"` on Windows, `"ISO-X11"` on Linux, `"@virtual"` elsewhere).
pub fn platform_isolated_display_name() -> &'static str {
    #[cfg(windows)]
    {
        crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME
    }
    #[cfg(target_os = "linux")]
    {
        ISOLATED_DISPLAY_NAME
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        "@virtual"
    }
}

/// Returns `true` when the current host has an active OS-native isolated desktop
/// (`ISO-X11` on Linux or `ISO-WIN` on Windows).
pub fn is_any_isolated_active() -> bool {
    #[cfg(windows)]
    {
        crate::isolated_win::is_active()
    }
    #[cfg(target_os = "linux")]
    {
        is_active()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

pub fn is_main_screen_alias(raw: Option<&str>) -> bool {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let lower = s.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "main" | "primary" | "host" | "physical" | "@main" | "主屏" | "主屏幕" | "物理屏"
    )
}

pub fn is_background_isolated_preferred() -> bool {
    #[cfg(target_os = "linux")]
    {
        if let Ok(raw) = std::env::var("ASTMORA_LINUX_BACKGROUND_ISOLATED") {
            let low = raw.trim().to_ascii_lowercase();
            if matches!(low.as_str(), "0" | "false" | "off" | "no") {
                return false;
            }
        }
        which_in_path("Xvfb") && which_in_path("xdotool") && which_in_path("import")
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

#[cfg(target_os = "linux")]
fn which_in_path(bin: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(bin).is_file())
}

#[cfg(target_os = "linux")]
fn x11_socket_path(disp: &str) -> String {
    let num = disp.trim_start_matches(':');
    format!("/tmp/.X11-unix/X{num}")
}

#[cfg(target_os = "linux")]
struct IsolatedState {
    display: String,
    width: u32,
    height: u32,
    xvfb: Option<Child>,
    wm: Option<Child>,
}

#[cfg(target_os = "linux")]
fn state_lock() -> &'static Mutex<IsolatedState> {
    static STATE: OnceLock<Mutex<IsolatedState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(IsolatedState {
            display: display_str(),
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            xvfb: None,
            wm: None,
        })
    })
}

pub fn dimensions() -> (u32, u32) {
    #[cfg(target_os = "linux")]
    {
        if let Ok(g) = state_lock().lock() {
            return (g.width.max(640), g.height.max(480));
        }
    }
    (DEFAULT_WIDTH, DEFAULT_HEIGHT)
}

pub fn is_active() -> bool {
    #[cfg(target_os = "linux")]
    {
        let disp = display_str();
        if !Path::new(&x11_socket_path(&disp)).exists() {
            return false;
        }
        if let Ok(mut g) = state_lock().lock() {
            if let Some(child) = g.xvfb.as_mut() {
                if child.try_wait().ok().flatten().is_some() {
                    g.xvfb = None;
                    return false;
                }
                return true;
            }
        }
        true
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Applies strictly isolated X11 environment variables so child processes NEVER connect to host
/// Wayland (`WAYLAND_DISPLAY`) or Niri (`NIRI_SOCKET`).
pub fn apply_isolated_env(cmd: &mut tokio::process::Command) {
    for k in [
        "WAYLAND_DISPLAY",
        "NIRI_SOCKET",
        "XDG_SESSION_TYPE",
        "QT_QPA_PLATFORM",
        "GDK_BACKEND",
        // IME isolation (fb_2e3b3638ff26): apps spawned with inherited IM env vars route
        // `xdotool type` ASCII keystrokes through an input-method engine that mangles them
        // into random CJK. Strip every common IME selector so the isolated X server never
        // activates one; ASCII is then delivered as raw X keysym events.
        "GTK_IM_MODULE",
        "QT_IM_MODULE",
        "XMODIFIERS",
        "SDL_IM_MODULE",
        "GLFW_IM_MODULE",
        "INPUT_METHOD",
    ] {
        cmd.env_remove(k);
    }
    cmd.env("DISPLAY", display_str())
        .env("GDK_BACKEND", "x11")
        .env("QT_QPA_PLATFORM", "xcb")
        .env("SAL_USE_VCLPLUGIN", "gen")
        .env("NO_AT_BRIDGE", "0")
        .env("ACCESSIBILITY_ENABLED", "1")
        .env("GTK_MODULES", "gail:atk-bridge")
        .env("QT_ACCESSIBILITY", "1")
        .env("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1");
}

pub fn apply_isolated_std_env(cmd: &mut std::process::Command) {
    for k in [
        "WAYLAND_DISPLAY",
        "NIRI_SOCKET",
        "XDG_SESSION_TYPE",
        "QT_QPA_PLATFORM",
        "GDK_BACKEND",
        // IME isolation (fb_2e3b3638ff26) — mirrors `apply_isolated_env`.
        "GTK_IM_MODULE",
        "QT_IM_MODULE",
        "XMODIFIERS",
        "SDL_IM_MODULE",
        "GLFW_IM_MODULE",
        "INPUT_METHOD",
    ] {
        cmd.env_remove(k);
    }
    cmd.env("DISPLAY", display_str())
        .env("GDK_BACKEND", "x11")
        .env("QT_QPA_PLATFORM", "xcb")
        .env("SAL_USE_VCLPLUGIN", "gen")
        .env("NO_AT_BRIDGE", "0")
        .env("ACCESSIBILITY_ENABLED", "1")
        .env("GTK_MODULES", "gail:atk-bridge")
        .env("QT_ACCESSIBILITY", "1")
        .env("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1");
}

/// Ensures the isolated Xvfb + openbox desktop is running (boots in ~500ms once, 0ms thereafter).
pub fn ensure_started(width: Option<u16>, height: Option<u16>) -> Result<(String, u32, u32), String> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (width, height);
        return Err("isolated X11 virtual desktop is only supported on Linux".to_owned());
    }

    #[cfg(target_os = "linux")]
    {
        if !which_in_path("Xvfb") {
            return Err("系统未安装 Xvfb，无法启动零抢占隔离桌面".to_owned());
        }
        let disp = display_str();
        let w = u32::from(width.unwrap_or(DEFAULT_WIDTH as u16)).clamp(800, 2560);
        let h = u32::from(height.unwrap_or(DEFAULT_HEIGHT as u16)).clamp(600, 1440);
        let sock = x11_socket_path(&disp);

        let mut guard = state_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.display = disp.clone();

        let xvfb_alive = guard
            .xvfb
            .as_mut()
            .is_some_and(|c| c.try_wait().ok().flatten().is_none());
        if xvfb_alive && Path::new(&sock).exists() {
            return Ok((ISOLATED_DISPLAY_NAME.to_owned(), guard.width, guard.height));
        }

        // If an external persistent Xvfb (e.g. `astmora-iso-x11.service`) is already alive on :99,
        // reuse it directly without spawning duplicate Xvfb/openbox or disturbing running apps.
        if Path::new(&sock).exists() {
            guard.width = w;
            guard.height = h;
            return Ok((ISOLATED_DISPLAY_NAME.to_owned(), guard.width, guard.height));
        }

        // Prefer starting the persistent user systemd service (`astmora-iso-x11.service`) so
        // `ISO-X11` survives `astmora-server` restarts & upgrades intact.
        if which_in_path("systemctl") {
            let started_unit = std::process::Command::new("systemctl")
                .args(["--user", "start", "astmora-iso-x11.service"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if started_unit {
                for _ in 0..40 {
                    if Path::new(&sock).exists() {
                        guard.width = w;
                        guard.height = h;
                        return Ok((ISOLATED_DISPLAY_NAME.to_owned(), guard.width, guard.height));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }

        // Fallback: spawn local Xvfb + openbox directly when systemd service is not installed.
        if !Path::new(&sock).exists() {
            let mut cmd = std::process::Command::new("Xvfb");
            cmd.args([
                &disp,
                "-screen",
                "0",
                &format!("{w}x{h}x24"),
                "-nolisten",
                "tcp",
                "-ac",
                "-noreset",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
            let child = cmd
                .spawn()
                .map_err(|e| format!("启动 Xvfb ({disp}) 失败: {e}"))?;
            guard.xvfb = Some(child);
            guard.width = w;
            guard.height = h;

            let mut ready = false;
            for _ in 0..40 {
                if Path::new(&sock).exists() {
                    ready = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if !ready {
                return Err(format!("Xvfb ({disp}) 启动超时，未创建 {sock}"));
            }
        } else {
            guard.width = w;
            guard.height = h;
        }

        let wm_alive = guard
            .wm
            .as_mut()
            .is_some_and(|c| c.try_wait().ok().flatten().is_none());
        if !wm_alive && which_in_path("openbox") {
            let mut wm = std::process::Command::new("openbox");
            apply_isolated_std_env(&mut wm);
            wm.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Ok(child) = wm.spawn() {
                guard.wm = Some(child);
                std::thread::sleep(Duration::from_millis(180));
            }
        }

        // Paint a clean dark-slate root background & arrow cursor so an empty virtual desktop
        // never looks like a dead black video stream in the PiP small window.
        if which_in_path("xsetroot") {
            let mut bg = std::process::Command::new("xsetroot");
            apply_isolated_std_env(&mut bg);
            bg.args(["-solid", "#16202a", "-cursor_name", "left_ptr"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let _ = bg.status();
        }

        Ok((ISOLATED_DISPLAY_NAME.to_owned(), guard.width, guard.height))
    }
}

#[cfg(target_os = "linux")]
async fn run_iso_cmd(program: &str, args: &[&str], timeout_secs: u64) -> Result<Vec<u8>, String> {
    let mut cmd = tokio::process::Command::new(program);
    apply_isolated_env(&mut cmd);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let out = tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output())
        .await
        .map_err(|_| format!("隔离桌面命令 {program} 超时"))?
        .map_err(|e| format!("执行隔离桌面命令 {program} 失败: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("{program} 退出码 {:?}", out.status.code())
        } else {
            format!("{program}: {stderr}")
        });
    }
    Ok(out.stdout)
}

/// Captures the isolated desktop as JPEG bytes (~15ms via ImageMagick `import -window root jpeg:-`).
pub async fn capture_jpeg(quality: u8) -> Result<(Vec<u8>, u32, u32), String> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = quality;
        return Err("isolated X11 capture is only supported on Linux".to_owned());
    }

    #[cfg(target_os = "linux")]
    {
        let (_, w, h) = tokio::task::spawn_blocking(|| ensure_started(None, None))
            .await
            .map_err(|e| e.to_string())??;
        let q = quality.clamp(35, 95).to_string();
        let bytes = run_iso_cmd("import", &["-window", "root", "-quality", &q, "jpeg:-"], 5).await?;
        if bytes.len() < 128 {
            return Err("隔离桌面截屏返回空数据".to_owned());
        }
        Ok((bytes, w, h))
    }
}

pub async fn clipboard_get() -> Result<Value, String> {
    #[cfg(not(target_os = "linux"))]
    {
        return Err("isolated X11 clipboard is only supported on Linux".to_owned());
    }
    #[cfg(target_os = "linux")]
    {
        let bytes = match run_iso_cmd("xclip", &["-selection", "clipboard", "-o", "-t", "UTF8_STRING"], 3).await {
            Ok(b) if !b.is_empty() => b,
            _ => run_iso_cmd("xclip", &["-selection", "clipboard", "-o"], 3)
                .await
                .unwrap_or_default(),
        };
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Ok(json!({ "ok": true, "text": text, "display": ISOLATED_DISPLAY_NAME }))
    }
}

pub async fn clipboard_set(text: &str) -> Result<Value, String> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = text;
        return Err("isolated X11 clipboard is only supported on Linux".to_owned());
    }
    #[cfg(target_os = "linux")]
    {
        use tokio::io::AsyncWriteExt;
        let mut cmd = tokio::process::Command::new("xclip");
        apply_isolated_env(&mut cmd);
        cmd.args(["-selection", "clipboard", "-in"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动隔离 xclip 失败: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
        Ok(json!({ "ok": true, "length": text.chars().count(), "display": ISOLATED_DISPLAY_NAME }))
    }
}

pub fn map_x11_key_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("按键名不能为空".to_owned());
    }
    let parts: Vec<String> = trimmed
        .split('+')
        .map(|part| match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => "ctrl".to_owned(),
            "alt" | "option" => "alt".to_owned(),
            "shift" => "shift".to_owned(),
            "super" | "meta" | "win" | "cmd" | "command" => "super".to_owned(),
            "enter" | "return" => "Return".to_owned(),
            "esc" | "escape" => "Escape".to_owned(),
            "tab" => "Tab".to_owned(),
            "space" => "space".to_owned(),
            "backspace" => "BackSpace".to_owned(),
            "delete" | "del" => "Delete".to_owned(),
            "up" | "arrowup" => "Up".to_owned(),
            "down" | "arrowdown" => "Down".to_owned(),
            "left" | "arrowleft" => "Left".to_owned(),
            "right" | "arrowright" => "Right".to_owned(),
            "home" => "Home".to_owned(),
            "end" => "End".to_owned(),
            "pageup" | "page_up" | "prior" => "Prior".to_owned(),
            "pagedown" | "page_down" | "next" => "Next".to_owned(),
            other if other.len() == 1 => other.to_owned(),
            other => {
                // Preserve F1..F12 and already-valid X11 keysyms (e.g. BackSpace, Return)
                if other.starts_with('f') && other[1..].chars().all(|c| c.is_ascii_digit()) {
                    format!("F{}", &other[1..])
                } else {
                    part.trim().to_owned()
                }
            }
        })
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return Err("按键名无效".to_owned());
    }
    Ok(parts.join("+"))
}

fn resolve_xy(params: &Value, x_key: &str, y_key: &str, w: u32, h: u32) -> Option<(i32, i32)> {
    let raw_x = params.get(x_key).and_then(Value::as_f64)?;
    let raw_y = params.get(y_key).and_then(Value::as_f64)?;
    if !raw_x.is_finite() || !raw_y.is_finite() {
        return None;
    }
    let norm = params
        .get("normalized")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (px, py) = if norm || (raw_x >= 0.0 && raw_x <= 1.0 && raw_y >= 0.0 && raw_y <= 1.0 && (raw_x != 0.0 || raw_y != 0.0) && (raw_x.fract() != 0.0 || raw_y.fract() != 0.0)) {
        (
            (raw_x.clamp(0.0, 1.0) * f64::from(w.saturating_sub(1))).round() as i32,
            (raw_y.clamp(0.0, 1.0) * f64::from(h.saturating_sub(1))).round() as i32,
        )
    } else {
        (
            raw_x.round().clamp(0.0, f64::from(w.saturating_sub(1))) as i32,
            raw_y.round().clamp(0.0, f64::from(h.saturating_sub(1))) as i32,
        )
    };
    Some((px, py))
}

fn x11_mouse_button(raw: Option<&str>) -> &'static str {
    match raw.unwrap_or("left").trim().to_ascii_lowercase().as_str() {
        "right" | "2" => "3",
        "middle" | "1" => "2",
        _ => "1",
    }
}

/// Dispatches desktop mouse / keyboard / clipboard text actions strictly inside `ISO-X11` (`:99`).
pub async fn dispatch_input(params: &Value) -> Result<Value, String> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = params;
        return Err("isolated X11 input is only supported on Linux".to_owned());
    }

    #[cfg(target_os = "linux")]
    {
        let (_, w, h) = tokio::task::spawn_blocking(|| ensure_started(None, None))
            .await
            .map_err(|e| e.to_string())??;

        let kind = params
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("mouse")
            .trim()
            .to_ascii_lowercase();

        match kind.as_str() {
            "key" | "hotkey" => {
                let raw_key = params
                    .get("key")
                    .or_else(|| params.get("keys"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let key = map_x11_key_name(raw_key)?;
                let op = params
                    .get("action")
                    .or_else(|| params.get("op"))
                    .and_then(Value::as_str)
                    .unwrap_or("press");
                match op {
                    "down" => {
                        run_iso_cmd("xdotool", &["keydown", "--", &key], 4).await?;
                    }
                    "up" => {
                        run_iso_cmd("xdotool", &["keyup", "--", &key], 4).await?;
                    }
                    _ => {
                        run_iso_cmd("xdotool", &["key", "--clearmodifiers", "--", &key], 4).await?;
                    }
                }
            }
            "text" => {
                let text = params
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "text 输入缺少 text 字段".to_owned())?;
                let mut pasted = false;
                if !text.is_empty() {
                    // fb_2e3b3638ff26: `xdotool type` delivers raw X keysym events that host
                    // IME engines (ibus/fcitx) inside already-running apps can still reinterpret
                    // and replace with random CJK. Route ALL text — ASCII included — through the
                    // isolated X clipboard + Ctrl+V paste, which bypasses the IME entirely and
                    // covers apps spawned before the env-strip fix (option A) landed.
                    if which_in_path("xclip") {
                        if clipboard_set(text).await.is_ok() {
                            tokio::time::sleep(Duration::from_millis(35)).await;
                            let paste = run_iso_cmd(
                                "xdotool",
                                &["key", "--clearmodifiers", "ctrl+v"],
                                4,
                            )
                            .await;
                            match paste {
                                Ok(_) => pasted = true,
                                Err(e) => tracing::warn!(
                                    "isolated_x11 clipboard paste failed, falling back to xdotool type: {e}"
                                ),
                            }
                        }
                    }
                    if !pasted {
                        // Fallback when xclip is unavailable: raw typing (may still be mangled
                        // by a live IME in the foreground app — warning only, never an error).
                        run_iso_cmd("xdotool", &["type", "--delay", "12", "--", text], 6).await?;
                    }
                }
                if params.get("submit").and_then(Value::as_bool).unwrap_or(false) {
                    // fb_5da02119ef5d B: the paste path sleeps 35ms then keys Return —
                    // but the focused app (Chrome omnibox, LibreOffice) can still be
                    // digesting the XClipboard paste event when Return lands, so the
                    // first Enter gets swallowed. Widen the paste→submit window to
                    // 200ms and re-issue Return once after 120ms (double-submit is a
                    // no-op on search boxes, while a swallowed Enter leaves the action
                    // silently unconfirmed).
                    let pasted_path = pasted;
                    let settle_ms: u64 = if pasted_path { 200 } else { 60 };
                    tokio::time::sleep(Duration::from_millis(settle_ms)).await;
                    run_iso_cmd("xdotool", &["key", "--clearmodifiers", "Return"], 4).await?;
                    if pasted_path {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        run_iso_cmd("xdotool", &["key", "--clearmodifiers", "Return"], 4).await?;
                    }
                }
            }
            _ => {
                let action = params
                    .get("action")
                    .or_else(|| params.get("op"))
                    .and_then(Value::as_str)
                    .unwrap_or("click")
                    .trim()
                    .to_ascii_lowercase();
                let btn = x11_mouse_button(params.get("button").and_then(Value::as_str));

                match action.as_str() {
                    "move" => {
                        if let Some((x, y)) = resolve_xy(params, "x", "y", w, h) {
                            let xs = x.to_string();
                            let ys = y.to_string();
                            run_iso_cmd("xdotool", &["mousemove", "--", &xs, &ys], 3).await?;
                        }
                    }
                    "down" | "press" => {
                        if let Some((x, y)) = resolve_xy(params, "x", "y", w, h) {
                            let xs = x.to_string();
                            let ys = y.to_string();
                            run_iso_cmd("xdotool", &["mousemove", "--", &xs, &ys, "mousedown", btn], 3).await?;
                        } else {
                            run_iso_cmd("xdotool", &["mousedown", btn], 3).await?;
                        }
                    }
                    "up" | "release" => {
                        if let Some((x, y)) = resolve_xy(params, "x", "y", w, h) {
                            let xs = x.to_string();
                            let ys = y.to_string();
                            run_iso_cmd("xdotool", &["mousemove", "--", &xs, &ys, "mouseup", btn], 3).await?;
                        } else {
                            run_iso_cmd("xdotool", &["mouseup", btn], 3).await?;
                        }
                    }
                    "double" | "double_click" => {
                        if let Some((x, y)) = resolve_xy(params, "x", "y", w, h) {
                            let xs = x.to_string();
                            let ys = y.to_string();
                            run_iso_cmd(
                                "xdotool",
                                &["mousemove", "--", &xs, &ys, "click", "--repeat", "2", "--delay", "60", btn],
                                4,
                            )
                            .await?;
                        } else {
                            run_iso_cmd("xdotool", &["click", "--repeat", "2", "--delay", "60", btn], 4).await?;
                        }
                    }
                    "right_click" => {
                        if let Some((x, y)) = resolve_xy(params, "x", "y", w, h) {
                            let xs = x.to_string();
                            let ys = y.to_string();
                            run_iso_cmd("xdotool", &["mousemove", "--", &xs, &ys, "click", "3"], 3).await?;
                        } else {
                            run_iso_cmd("xdotool", &["click", "3"], 3).await?;
                        }
                    }
                    "drag" => {
                        let (x1, y1) = resolve_xy(params, "x", "y", w, h)
                            .or_else(|| resolve_xy(params, "x1", "y1", w, h))
                            .ok_or_else(|| "drag 缺少起点坐标".to_owned())?;
                        let (x2, y2) = resolve_xy(params, "to_x", "to_y", w, h)
                            .or_else(|| resolve_xy(params, "x2", "y2", w, h))
                            .ok_or_else(|| "drag 缺少终点坐标".to_owned())?;
                        let x1s = x1.to_string();
                        let y1s = y1.to_string();
                        run_iso_cmd("xdotool", &["mousemove", "--", &x1s, &y1s, "mousedown", btn], 3).await?;
                        let steps = 8;
                        for s in 1..=steps {
                            let nx = x1 + ((x2 - x1) * s) / steps;
                            let ny = y1 + ((y2 - y1) * s) / steps;
                            let nxs = nx.to_string();
                            let nys = ny.to_string();
                            run_iso_cmd("xdotool", &["mousemove", "--", &nxs, &nys], 3).await?;
                            tokio::time::sleep(Duration::from_millis(18)).await;
                        }
                        run_iso_cmd("xdotool", &["mouseup", btn], 3).await?;
                    }
                    "scroll" | "wheel" => {
                        if let Some((x, y)) = resolve_xy(params, "x", "y", w, h) {
                            let xs = x.to_string();
                            let ys = y.to_string();
                            let _ = run_iso_cmd("xdotool", &["mousemove", "--", &xs, &ys], 3).await;
                        }
                        // fb_1f07e37832af: explicit `direction` is the single source of truth
                        // (up = X11 button4, down = button5); when absent, derive from `dy`
                        // using the repo-wide convention `dy > 0 = down` — see
                        // desktop.rs main-screen scroll arm (`dy < 0 → btn4`, and the
                        // "Web console sends `dy > 0` for scroll-down" comment) plus
                        // live_motor.rs ("astmora-control dy > 0 = down"). The pre-fix
                        // code here had it inverted (`dy > 0 → button4`), which turned
                        // `up` + `dy = -300` into a scroll to the very bottom.
                        // (fb_fc4fd8bf0137: the old citation of "super_control.rs
                        // (dy < 0 → down)" was removed — that phone arm was the
                        // repo's single inverted outlier and has since been flipped
                        // to `dy > 0 = down` to match this convention.)
                        let direction = params
                            .get("direction")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_ascii_lowercase())
                            .filter(|s| !s.is_empty());
                        let dy = params
                            .get("dy")
                            .or_else(|| params.get("delta_y"))
                            .or_else(|| params.get("deltaY"))
                            .and_then(Value::as_f64);
                        let go_up = match direction.as_deref() {
                            Some("up") | Some("upward") | Some("forward") => true,
                            Some("down") | Some("downward") | Some("backward") => false,
                            _ => match dy {
                                // dy > 0 = down (repo-wide convention), dy < 0 = up.
                                // Missing dy defaults to a 3-notch down scroll in this
                                // driver (None ⇒ go_up=false ⇒ button5). Note: desktop.rs's
                                // own default is `unwrap_or(-1)` ⇒ button4 (up) — the two
                                // defaults differ; this driver keeps its pre-fix
                                // down-default while desktop.rs's up-default is a
                                // separate, deliberate choice, NOT a matching reference.
                                Some(v) => v < 0.0,
                                None => false,
                            },
                        };
                        let clicks = dy
                            .map(|v| v.abs().round() as u32)
                            .unwrap_or(3)
                            .clamp(1, 10)
                            .to_string();
                        let scroll_btn = if go_up { "4" } else { "5" };
                        run_iso_cmd(
                            "xdotool",
                            &["click", "--repeat", &clicks, scroll_btn],
                            4,
                        )
                        .await?;
                    }
                    _ => {
                        // default click
                        if let Some((x, y)) = resolve_xy(params, "x", "y", w, h) {
                            let xs = x.to_string();
                            let ys = y.to_string();
                            run_iso_cmd("xdotool", &["mousemove", "--", &xs, &ys, "click", btn], 3).await?;
                        } else {
                            run_iso_cmd("xdotool", &["click", btn], 3).await?;
                        }
                    }
                }
            }
        }

        Ok(json!({ "ok": true, "backend": "isolated_x11", "display": ISOLATED_DISPLAY_NAME }))
    }
}

/// Searches visible windows inside `ISO-X11` (`:99`) matching `app_hint` (e.g. "微信"/"wechat",
/// "chrome"/"浏览器", "飞书", "libreoffice") and immediately activates + raises the window.
/// Returns `true` if an existing window was found and brought to the foreground (<50ms).
pub async fn focus_window_by_app(app_hint: &str) -> bool {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app_hint;
        false
    }
    #[cfg(target_os = "linux")]
    {
        if !is_active() {
            return false;
        }
        let hint_low = app_hint.trim().to_ascii_lowercase();
        if hint_low.is_empty() {
            return false;
        }
        let keywords: Vec<String> = match hint_low.as_str() {
            "微信" | "wechat" | "xwechat" => vec!["微信".to_owned(), "wechat".to_owned()],
            "浏览器" | "谷歌浏览器" | "chrome" | "google-chrome" | "google-chrome-stable"
            | "chromium" | "chromium-browser" => {
                vec!["chrome".to_owned(), "chromium".to_owned()]
            }
            "飞书" | "feishu" | "lark" => {
                vec!["飞书".to_owned(), "feishu".to_owned(), "lark".to_owned()]
            }
            "libreoffice" | "soffice" | "writer" | "lowriter" | "calc" | "localc"
            | "impress" | "loimpress" => vec![
                "libreoffice".to_owned(),
                "writer".to_owned(),
                "calc".to_owned(),
                "impress".to_owned(),
            ],
            "vscode" | "code" => vec!["visual studio code".to_owned(), "code".to_owned()],
            "终端" | "terminal" | "kitty" | "alacritty" | "foot" => vec![
                "terminal".to_owned(),
                "kitty".to_owned(),
                "alacritty".to_owned(),
                "终端".to_owned(),
            ],
            _ => vec![hint_low.clone()],
        };

        let Ok(raw) = run_iso_cmd("xdotool", &["search", "--onlyvisible", "--name", "."], 2).await
        else {
            return false;
        };

        let mut best: Option<(u32, String)> = None;
        for wid in String::from_utf8_lossy(&raw).lines() {
            let wid = wid.trim();
            if wid.is_empty() {
                continue;
            }
            let title = run_iso_cmd("xdotool", &["getwindowname", wid], 2)
                .await
                .ok()
                .map(|b| String::from_utf8_lossy(&b).trim().to_owned())
                .unwrap_or_default();
            let title_low = title.to_ascii_lowercase();
            let matched = keywords.iter().any(|k| !k.is_empty() && title_low.contains(k));
            if !matched {
                continue;
            }
            // Skip hidden/tray 1x1 helper windows (`wechat` helper / Qt selection owner) by checking geometry.
            let geom = run_iso_cmd("xdotool", &["getwindowgeometry", "--shell", wid], 2)
                .await
                .ok()
                .map(|b| String::from_utf8_lossy(&b).to_string())
                .unwrap_or_default();
            let mut gw = 0u32;
            let mut gh = 0u32;
            for line in geom.lines() {
                if let Some(v) = line.strip_prefix("WIDTH=") {
                    gw = v.trim().parse().unwrap_or(0);
                } else if let Some(v) = line.strip_prefix("HEIGHT=") {
                    gh = v.trim().parse().unwrap_or(0);
                }
            }
            if gw < 120 || gh < 80 {
                continue;
            }
            let area = gw.saturating_mul(gh);
            if best.as_ref().is_none_or(|(best_area, _)| area > *best_area) {
                best = Some((area, wid.to_owned()));
            }
        }

        if let Some((_, wid)) = best {
            let _ = run_iso_cmd("xdotool", &["windowactivate", "--sync", &wid], 2).await;
            let _ = run_iso_cmd("xdotool", &["windowraise", &wid], 2).await;
            return true;
        }
        false
    }
}

/// Launches an application inside the isolated X11 desktop (`:99`).
pub async fn spawn_app_in_isolated(argv: &[String]) -> Result<(), String> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = argv;
        return Err("isolated X11 app launch is only supported on Linux".to_owned());
    }
    #[cfg(target_os = "linux")]
    {
        let (_, w, h) = tokio::task::spawn_blocking(|| ensure_started(None, None))
            .await
            .map_err(|e| e.to_string())??;
        let Some(prog) = argv.first() else {
            return Err("启动命令为空".to_owned());
        };
        let base = Path::new(prog)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(prog)
            .to_ascii_lowercase();
        // Persistent isolated screen reuse: if launching an app with no extra URL/file arguments
        // and its window is already running on :99, raise & focus it immediately (<40ms) instead
        // of spawning a duplicate background instance behind other windows.
        if argv.len() == 1 && focus_window_by_app(&base).await {
            return Ok(());
        }
        let is_chromium = matches!(
            base.as_str(),
            "google-chrome"
                | "google-chrome-stable"
                | "chromium"
                | "chromium-browser"
                | "brave"
                | "microsoft-edge"
        );
        let is_libreoffice = matches!(
            base.as_str(),
            "libreoffice" | "soffice" | "lowriter" | "localc" | "loimpress"
        );
        let mut extra: Vec<String> = Vec::new();
        let data_root = std::env::var_os("HOME")
            .map(|h| std::path::PathBuf::from(h).join(".local/share/astmora"))
            .unwrap_or_else(std::env::temp_dir);
        if is_chromium {
            let profile = data_root.join("iso-x11-chrome");
            let _ = std::fs::create_dir_all(&profile);
            extra.extend([
                "--ozone-platform=x11".to_owned(),
                "--force-renderer-accessibility".to_owned(),
                format!("--user-data-dir={}", profile.display()),
                "--no-first-run".to_owned(),
                "--no-default-browser-check".to_owned(),
                "--window-position=0,0".to_owned(),
                format!("--window-size={w},{h}"),
            ]);
        } else if is_libreoffice {
            let profile = data_root.join("iso-x11-libreoffice");
            let _ = std::fs::create_dir_all(&profile);
            extra.extend([
                format!("-env:UserInstallation=file://{}", profile.display()),
                "--norestore".to_owned(),
                "--nologo".to_owned(),
            ]);
        }

        // Launch inside an independent systemd user unit (`systemd-run --user --collect`) when
        // available so apps (WeChat, Chrome, LibreOffice) survive `astmora-server` restarts!
        if which_in_path("systemd-run") {
            let slug: String = prog
                .rsplit('/')
                .next()
                .unwrap_or("app")
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(18)
                .collect();
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let unit = format!("astmora-iso-app-{}-{ts}", if slug.is_empty() { "app" } else { &slug });
            let disp = display_str();
            let mut srun = tokio::process::Command::new("systemd-run");
            srun.args([
                "--user",
                "--collect",
                "--quiet",
                &format!("--unit={unit}"),
                "--",
                "/usr/bin/env",
                "-u",
                "WAYLAND_DISPLAY",
                "-u",
                "NIRI_SOCKET",
                "-u",
                "XDG_SESSION_TYPE",
                // IME isolation (fb_2e3b3638ff26): same strip list as `apply_isolated_env`,
                // so systemd-launched apps never activate a host IME inside ISO-X11.
                "-u",
                "GTK_IM_MODULE",
                "-u",
                "QT_IM_MODULE",
                "-u",
                "XMODIFIERS",
                "-u",
                "SDL_IM_MODULE",
                "-u",
                "GLFW_IM_MODULE",
                "-u",
                "INPUT_METHOD",
                &format!("DISPLAY={disp}"),
                "GDK_BACKEND=x11",
                "QT_QPA_PLATFORM=xcb",
                "SAL_USE_VCLPLUGIN=gen",
                "NO_AT_BRIDGE=0",
                "ACCESSIBILITY_ENABLED=1",
                "GTK_MODULES=gail:atk-bridge",
                "QT_ACCESSIBILITY=1",
                "QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1",
                prog,
            ])
            .args(&extra)
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
            if srun.status().await.is_ok_and(|s| s.success()) {
                return Ok(());
            }
        }

        let mut cmd = tokio::process::Command::new(prog);
        apply_isolated_env(&mut cmd);
        cmd.args(&extra);
        cmd.args(&argv[1..]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(false);
        cmd.spawn()
            .map_err(|e| format!("在隔离桌面启动 {prog} 失败: {e}"))?;
        Ok(())
    }
}

/// Returns `(focused_pid, all_visible_pids)` for applications running inside `ISO-X11` (`:99`).
/// Used to scope Linux AT-SPI2 queries strictly to isolated-screen apps with zero host leakage.
pub async fn visible_window_pids() -> (Option<u32>, Vec<u32>) {
    #[cfg(not(target_os = "linux"))]
    {
        return (None, Vec::new());
    }
    #[cfg(target_os = "linux")]
    {
        if !is_active() {
            return (None, Vec::new());
        }
        let mut pids: Vec<u32> = Vec::new();
        let focused_pid = run_iso_cmd("xdotool", &["getactivewindow", "getwindowpid"], 2)
            .await
            .ok()
            .and_then(|b| String::from_utf8_lossy(&b).trim().parse::<u32>().ok())
            .filter(|&p| p > 1);
        if let Some(fp) = focused_pid {
            pids.push(fp);
        }
        if let Ok(raw) = run_iso_cmd("xdotool", &["search", "--onlyvisible", "--name", "."], 2).await {
            for wid in String::from_utf8_lossy(&raw).lines().take(20) {
                let wid = wid.trim();
                if wid.is_empty() {
                    continue;
                }
                if let Ok(pb) = run_iso_cmd("xdotool", &["getwindowpid", wid], 1).await {
                    if let Ok(pid) = String::from_utf8_lossy(&pb).trim().parse::<u32>() {
                        if pid > 1 && !pids.contains(&pid) {
                            pids.push(pid);
                        }
                    }
                }
            }
        }
        (focused_pid, pids)
    }
}

/// Lists focused & visible windows inside `ISO-X11` for planner grounding.
pub async fn snapshot_windows() -> Value {
    #[cfg(not(target_os = "linux"))]
    {
        return json!({ "focused": Value::Null, "windows": [] });
    }
    #[cfg(target_os = "linux")]
    {
        if !is_active() {
            return json!({ "focused": Value::Null, "windows": [] });
        }
        let active_id = run_iso_cmd("xdotool", &["getactivewindow"], 2)
            .await
            .ok()
            .map(|b| String::from_utf8_lossy(&b).trim().to_owned())
            .filter(|s| !s.is_empty());
        let focused = if let Some(ref wid) = active_id {
            let title = run_iso_cmd("xdotool", &["getwindowname", wid], 2)
                .await
                .ok()
                .map(|b| String::from_utf8_lossy(&b).trim().to_owned())
                .unwrap_or_default();
            json!({
                "id": wid,
                "app_id": "isolated-x11",
                "title": title,
                "is_floating": false,
                "display": ISOLATED_DISPLAY_NAME,
            })
        } else {
            Value::Null
        };

        let mut windows = Vec::new();
        if let Ok(raw) = run_iso_cmd("xdotool", &["search", "--onlyvisible", "--name", "."], 2).await {
            for wid in String::from_utf8_lossy(&raw).lines().take(10) {
                let wid = wid.trim();
                if wid.is_empty() {
                    continue;
                }
                let title = run_iso_cmd("xdotool", &["getwindowname", wid], 2)
                    .await
                    .ok()
                    .map(|b| String::from_utf8_lossy(&b).trim().to_owned())
                    .unwrap_or_default();
                if !title.is_empty() {
                    windows.push(json!({
                        "id": wid,
                        "title": title,
                        "is_focused": active_id.as_deref() == Some(wid),
                    }));
                }
            }
        }
        json!({ "focused": focused, "windows": windows })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_isolated_display_aliases() {
        assert!(is_isolated_display_alias(Some("ISO-X11")));
        assert!(is_isolated_display_alias(Some("iso-x11")));
        assert!(is_isolated_display_alias(Some("@isolated")));
        assert!(is_isolated_display_alias(Some("隔离屏")));
        assert!(is_isolated_display_alias(Some(":99")));
        assert!(!is_isolated_display_alias(Some("DP-4")));
        assert!(!is_isolated_display_alias(Some("auto")));
        assert!(!is_isolated_display_alias(None));

        assert!(is_main_screen_alias(Some("main")));
        assert!(is_main_screen_alias(Some("主屏")));
        assert!(is_main_screen_alias(Some("主屏幕")));
        assert!(!is_main_screen_alias(Some("ISO-X11")));
    }

    #[test]
    fn maps_x11_shortcuts_cleanly() {
        assert_eq!(map_x11_key_name("ctrl+shift+t").unwrap(), "ctrl+shift+t");
        assert_eq!(map_x11_key_name("Enter").unwrap(), "Return");
        assert_eq!(map_x11_key_name("Ctrl+V").unwrap(), "ctrl+v");
        assert_eq!(map_x11_key_name("esc").unwrap(), "Escape");
        assert_eq!(map_x11_key_name("f5").unwrap(), "F5");
    }

    #[test]
    fn resolves_pixel_and_normalized_coords() {
        assert_eq!(
            resolve_xy(&json!({"x": 640, "y": 360}), "x", "y", 1280, 720),
            Some((640, 360))
        );
        assert_eq!(
            resolve_xy(&json!({"x": 0.5, "y": 0.5, "normalized": true}), "x", "y", 1280, 720),
            Some((640, 360))
        );
    }
}
