//! Isolated Windows hidden desktop (`CreateDesktopW("AstmoraIsolated")`) for 100% zero-driver,
//! zero-UAC, zero-mouse-hijack AI execution.
//!
//! Architecture:
//! - Creates/opens an invisible Win32 desktop `AstmoraIsolated` inside `WinSta0` without ever
//!   calling `SwitchDesktop`, so the user's primary `Default` desktop, taskbar, focus, and mouse
//!   cursor remain completely undisturbed.
//! - Owns a dedicated OS worker thread (`astmora-win-iso-desktop`) bound permanently to
//!   `AstmoraIsolated` via `SetThreadDesktop` before any GDI/UI calls occur.
//! - Captures frames by enumerating visible windows in `AstmoraIsolated` back-to-front and
//!   compositing them via `PrintWindow(PW_RENDERFULLCONTENT)` onto a persistent 32bpp DIB canvas,
//!   encoded directly to JPEG via WIC (`snapshot::encode_bgra_to_jpeg_wic`).
//! - Injects mouse/wheel/keyboard/Unicode text strictly via Win32 window messages (`PostMessageW` /
//!   `WM_CHAR` / `WM_MOUSEWHEEL` / `WM_KEYDOWN`), never calling `SendInput` and never moving the
//!   host cursor or polluting the host clipboard.
//! - Launches browsers & Win32 apps directly inside `WinSta0\AstmoraIsolated` via `CreateProcessW`
//!   with `STARTUPINFOW.lpDesktop`, giving Chromium/Edge an isolated `--user-data-dir` and
//!   software compositing flags (`--disable-gpu`, `--disable-gpu-compositing`) so `PrintWindow`
//!   renders every frame crisply.

use crate::snapshot::{downscale_bgra_if_needed, encode_bgra_to_jpeg_wic};
use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject,
    GetDC, ReleaseDC, ScreenToClient, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, EnumDesktopWindows, OpenDesktopW, SetThreadDesktop,
    DESKTOP_CONTROL_FLAGS, HDESK,
};
use windows::Win32::System::Threading::{
    CreateProcessW, OpenProcess, QueryFullProcessImageNameW, CREATE_NEW_PROCESS_GROUP,
    PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, STARTF_USEPOSITION, STARTF_USESIZE, STARTUPINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChildWindowFromPointEx, GetClientRect, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, PostMessageW,
    RealChildWindowFromPoint, SendMessageTimeoutW, SetWindowPos, ShowWindow, CWP_SKIPDISABLED,
    CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, GWL_EXSTYLE, GWL_STYLE, HWND_TOP, SMTO_ABORTIFHUNG,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_RESTORE, SW_SHOWNOACTIVATE,
    WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_PASTE, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    WS_DISABLED, WS_EX_TOOLWINDOW,
};

pub const ISOLATED_DESKTOP_NAME: &str = "AstmoraIsolated";
pub const ISOLATED_DISPLAY_NAME: &str = "ISO-WIN";
const ISOLATED_DESKTOP_FULL: &str = r"WinSta0\AstmoraIsolated";

const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 720;

const DESKTOP_ALL_ACCESS: u32 = 0x01FF;
const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;
const WA_CLICKACTIVE: usize = 2;
const MK_LBUTTON: usize = 0x0001;
const MK_RBUTTON: usize = 0x0002;
const MK_MBUTTON: usize = 0x0010;

static ACTIVE_FLAG: AtomicBool = AtomicBool::new(false);
static CANVAS_W: AtomicU32 = AtomicU32::new(DEFAULT_WIDTH);
static CANVAS_H: AtomicU32 = AtomicU32::new(DEFAULT_HEIGHT);

#[derive(Clone, Debug)]
pub struct IsolatedSnapshot {
    pub jpeg_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub screen_width: u32,
    pub screen_height: u32,
    pub window_count: usize,
}

#[derive(Clone, Debug)]
struct IsoWindowInfo {
    hwnd: isize,
    title: String,
    process_name: String,
    pid: u32,
    rect: RECT,
}

enum WorkerCmd {
    Resize {
        width: u32,
        height: u32,
        reply: mpsc::SyncSender<Result<(u32, u32)>>,
    },
    Capture {
        max_long_edge: u32,
        quality: u8,
        reply: mpsc::SyncSender<Result<IsolatedSnapshot>>,
    },
    Input {
        params: Value,
        reply: mpsc::SyncSender<Result<Value>>,
    },
    SnapshotWindows {
        reply: mpsc::SyncSender<Value>,
    },
    FocusApp {
        hint: String,
        reply: mpsc::SyncSender<bool>,
    },
    FitNewWindows {
        pid: u32,
    },
}

struct WorkerHandle {
    tx: mpsc::SyncSender<WorkerCmd>,
}

static WORKER: OnceLock<std::sync::Mutex<Option<WorkerHandle>>> = OnceLock::new();

fn worker_slot() -> &'static std::sync::Mutex<Option<WorkerHandle>> {
    WORKER.get_or_init(|| std::sync::Mutex::new(None))
}

fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_active() -> bool {
    ACTIVE_FLAG.load(Ordering::Acquire)
}

pub fn dimensions() -> (u32, u32) {
    (
        CANVAS_W.load(Ordering::Acquire).max(640),
        CANVAS_H.load(Ordering::Acquire).max(480),
    )
}

fn ensure_worker(width: Option<u16>, height: Option<u16>) -> Result<mpsc::SyncSender<WorkerCmd>> {
    let want_w = width.map(|v| (u32::from(v).clamp(640, 3840)) & !1);
    let want_h = height.map(|v| (u32::from(v).clamp(480, 2160)) & !1);

    let tx_opt = {
        let mut guard = worker_slot().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref handle) = *guard {
            Some(handle.tx.clone())
        } else {
            let init_w = want_w.unwrap_or(DEFAULT_WIDTH);
            let init_h = want_h.unwrap_or(DEFAULT_HEIGHT);
            let (tx, rx) = mpsc::sync_channel::<WorkerCmd>(32);
            let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(u32, u32)>>(1);
            std::thread::Builder::new()
                .name("astmora-win-iso-desktop".into())
                .spawn(move || isolated_desktop_thread_main(init_w, init_h, rx, ready_tx))
                .context("启动 Windows 隔离桌面工作线程失败")?;
            let (w, h) = ready_rx
                .recv_timeout(Duration::from_secs(6))
                .map_err(|_| anyhow!("初始化 Windows 隔离桌面线程超时"))??;
            CANVAS_W.store(w, Ordering::Release);
            CANVAS_H.store(h, Ordering::Release);
            ACTIVE_FLAG.store(true, Ordering::Release);
            *guard = Some(WorkerHandle { tx: tx.clone() });
            return Ok(tx);
        }
    };

    let tx = tx_opt.ok_or_else(|| anyhow!("Windows 隔离桌面工作线程不可用"))?;
    if let (Some(w), Some(h)) = (want_w, want_h) {
        if (w, h) != dimensions() {
            let (rtx, rrx) = mpsc::sync_channel(1);
            if tx.send(WorkerCmd::Resize { width: w, height: h, reply: rtx }).is_ok() {
                if let Ok(Ok((nw, nh))) = rrx.recv_timeout(Duration::from_secs(3)) {
                    CANVAS_W.store(nw, Ordering::Release);
                    CANVAS_H.store(nh, Ordering::Release);
                }
            }
        }
    }
    Ok(tx)
}

/// Ensures the hidden `AstmoraIsolated` Win32 desktop and its dedicated worker thread are running.
pub fn ensure_started(width: Option<u16>, height: Option<u16>) -> Result<(String, u32, u32)> {
    let _ = ensure_worker(width, height)?;
    let (w, h) = dimensions();
    Ok((ISOLATED_DISPLAY_NAME.to_owned(), w, h))
}

/// Captures a composited JPEG screenshot of all visible windows inside `AstmoraIsolated`.
pub fn capture_jpeg(max_long_edge: u32, quality: u8) -> Result<IsolatedSnapshot> {
    let tx = ensure_worker(None, None)?;
    let (rtx, rrx) = mpsc::sync_channel(1);
    tx.send(WorkerCmd::Capture {
        max_long_edge: max_long_edge.clamp(320, 3840),
        quality: quality.clamp(30, 95),
        reply: rtx,
    })
    .map_err(|_| anyhow!("Windows 隔离桌面通道已关闭"))?;
    rrx.recv_timeout(Duration::from_secs(6))
        .map_err(|_| anyhow!("Windows 隔离桌面截屏超时"))?
}

/// Dispatches zero-mouse-hijack mouse/wheel/keyboard/text actions inside `AstmoraIsolated`.
pub fn dispatch_input(params: &Value) -> Result<Value> {
    let tx = ensure_worker(None, None)?;
    let (rtx, rrx) = mpsc::sync_channel(1);
    tx.send(WorkerCmd::Input {
        params: params.clone(),
        reply: rtx,
    })
    .map_err(|_| anyhow!("Windows 隔离桌面通道已关闭"))?;
    rrx.recv_timeout(Duration::from_secs(6))
        .map_err(|_| anyhow!("Windows 隔离桌面输入执行超时"))?
}

/// Lists visible windows inside `AstmoraIsolated` for UI inspection and planner grounding.
pub fn snapshot_windows() -> Value {
    if !is_active() {
        return json!({
            "ok": true,
            "backend": "isolated_win",
            "display": ISOLATED_DISPLAY_NAME,
            "focused": Value::Null,
            "windows": [],
            "controls": [],
        });
    }
    let Ok(tx) = ensure_worker(None, None) else {
        return json!({
            "ok": true,
            "backend": "isolated_win",
            "display": ISOLATED_DISPLAY_NAME,
            "focused": Value::Null,
            "windows": [],
            "controls": [],
        });
    };
    let (rtx, rrx) = mpsc::sync_channel(1);
    if tx.send(WorkerCmd::SnapshotWindows { reply: rtx }).is_err() {
        return json!({
            "ok": true,
            "backend": "isolated_win",
            "display": ISOLATED_DISPLAY_NAME,
            "focused": Value::Null,
            "windows": [],
            "controls": [],
        });
    }
    rrx.recv_timeout(Duration::from_secs(3)).unwrap_or_else(|_| {
        json!({
            "ok": true,
            "backend": "isolated_win",
            "display": ISOLATED_DISPLAY_NAME,
            "focused": Value::Null,
            "windows": [],
            "controls": [],
        })
    })
}

/// Brings an existing visible window matching `app_hint` to the top of Z-order inside `AstmoraIsolated`.
pub fn focus_window_by_app(app_hint: &str) -> bool {
    if !is_active() || app_hint.trim().is_empty() {
        return false;
    }
    let Ok(tx) = ensure_worker(None, None) else {
        return false;
    };
    let (rtx, rrx) = mpsc::sync_channel(1);
    if tx
        .send(WorkerCmd::FocusApp {
            hint: app_hint.trim().to_owned(),
            reply: rtx,
        })
        .is_err()
    {
        return false;
    }
    rrx.recv_timeout(Duration::from_secs(2)).unwrap_or(false)
}

fn quote_win_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "\"\"".to_owned();
    }
    if !arg.chars().any(|c| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '"')) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 4);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

fn build_win_command_line(exe: &Path, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(1 + args.len());
    parts.push(quote_win_arg(&exe.to_string_lossy()));
    for a in args {
        parts.push(quote_win_arg(a));
    }
    parts.join(" ")
}

fn iso_data_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Astmora")
        .join("iso-win")
}

/// Spawns an arbitrary Windows executable + args directly inside `WinSta0\AstmoraIsolated`.
/// Returns the spawned child PID.
pub fn spawn_process_in_isolated(exe: &Path, args: &[String]) -> Result<u32> {
    let tx = ensure_worker(None, None)?;
    let (w, h) = dimensions();
    let cmd_line = build_win_command_line(exe, args);
    let mut cmd_wide = to_wide_z(&cmd_line);
    let mut desktop_wide = to_wide_z(ISOLATED_DESKTOP_FULL);
    let exe_wide = to_wide_z(&exe.to_string_lossy());

    let mut si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR(desktop_wide.as_mut_ptr()),
        dwX: 0,
        dwY: 0,
        dwXSize: w,
        dwYSize: h,
        dwFlags: STARTF_USEPOSITION | STARTF_USESIZE,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();

    unsafe {
        CreateProcessW(
            PCWSTR(exe_wide.as_ptr()),
            Some(PWSTR(cmd_wide.as_mut_ptr())),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(CREATE_NEW_PROCESS_GROUP.0),
            None,
            None,
            &mut si,
            &mut pi,
        )
        .with_context(|| format!("在 Windows 隔离桌面启动 {} 失败", exe.display()))?;
        let pid = pi.dwProcessId;
        if !pi.hThread.is_invalid() {
            let _ = CloseHandle(pi.hThread);
        }
        if !pi.hProcess.is_invalid() {
            let _ = CloseHandle(pi.hProcess);
        }
        // Background layout guard: once the app creates its top-level window, fit it cleanly
        // inside `(0, 0, w, h)` so off-canvas initial positions never clip.
        std::thread::spawn(move || {
            for delay in [350u64, 700, 1200, 2000] {
                std::thread::sleep(Duration::from_millis(delay));
                let _ = tx.try_send(WorkerCmd::FitNewWindows { pid });
            }
        });
        Ok(pid)
    }
}

fn find_chromium_exe() -> Option<PathBuf> {
    for env_key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
        if let Some(root) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
            let base = PathBuf::from(root);
            for rel in [
                r"Google\Chrome\Application\chrome.exe",
                r"Microsoft\Edge\Application\msedge.exe",
                r"BraveSoftware\Brave-Browser\Application\brave.exe",
            ] {
                let p = base.join(rel);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn is_chromium_exe(path: &Path) -> bool {
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(fname.as_str(), "chrome.exe" | "msedge.exe" | "brave.exe" | "chromium.exe")
}

/// Launches a URL inside an isolated Chromium/Edge instance running strictly on `AstmoraIsolated`.
pub fn spawn_url_in_isolated(url: &str) -> Result<u32> {
    let exe = find_chromium_exe()
        .ok_or_else(|| anyhow!("未找到 Chrome 或 Microsoft Edge，无法在 Windows 隔离屏打开网页"))?;
    let (w, h) = dimensions();
    let profile_dir = iso_data_root().join("chrome-profile");
    let _ = std::fs::create_dir_all(&profile_dir);
    let args = vec![
        format!("--user-data-dir={}", profile_dir.display()),
        "--disable-gpu".to_owned(),
        "--disable-gpu-compositing".to_owned(),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--window-position=0,0".to_owned(),
        format!("--window-size={w},{h}"),
        url.to_owned(),
    ];
    spawn_process_in_isolated(&exe, &args)
}

fn query_app_path_registry(exe_name: &str) -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;
    for hive in ["HKCU", "HKLM"] {
        let key = format!(
            r"{hive}\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{exe_name}"
        );
        let Ok(out) = std::process::Command::new("reg.exe")
            .args(["query", &key, "/ve"])
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .output()
        else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if let Some(idx) = line.find("REG_SZ").or_else(|| line.find("REG_EXPAND_SZ")) {
                let raw = line[idx..]
                    .split_once(char::is_whitespace)
                    .map(|(_, r)| r.trim().trim_matches('"'))
                    .unwrap_or("");
                if !raw.is_empty() {
                    let p = PathBuf::from(raw);
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

fn resolve_windows_app_exe(aliases: &[String]) -> Option<(String, PathBuf)> {
    let win_dir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let sys32 = win_dir.join("System32");
    let local_app = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let prog_files = std::env::var_os("PROGRAMFILES").map(PathBuf::from);
    let prog_x86 = std::env::var_os("PROGRAMFILES(X86)").map(PathBuf::from);

    let known_exe_candidates = |alias_low: &str| -> Vec<&'static str> {
        match alias_low {
            "chrome" | "google-chrome" | "google chrome" | "浏览器" | "谷歌浏览器" => {
                vec!["chrome.exe", "msedge.exe"]
            }
            "edge" | "msedge" | "microsoft-edge" | "microsoft edge" | "微软浏览器" => {
                vec!["msedge.exe"]
            }
            "firefox" | "火狐" => vec!["firefox.exe"],
            "notepad" | "记事本" => vec!["notepad.exe"],
            "paint" | "mspaint" | "画图" => vec!["mspaint.exe"],
            "cmd" | "命令行" => vec!["cmd.exe"],
            "powershell" | "终端" | "terminal" | "wt" => vec!["powershell.exe", "cmd.exe"],
            "explorer" | "文件" | "文件管理器" => vec!["explorer.exe"],
            "wechat" | "weixin" | "微信" => vec!["WeChat.exe", "Weixin.exe"],
            "wecom" | "wxwork" | "企业微信" => vec!["WXWork.exe"],
            "qq" => vec!["QQ.exe"],
            "feishu" | "lark" | "飞书" => vec!["Feishu.exe", "Lark.exe"],
            "dingtalk" | "钉钉" => vec!["DingTalk.exe"],
            "code" | "vscode" | "vs code" | "visual studio code" => vec!["Code.exe"],
            "excel" | "表格" => vec!["EXCEL.EXE", "et.exe"],
            "word" | "winword" | "文档" => vec!["WINWORD.EXE", "wps.exe"],
            "powerpoint" | "powerpnt" | "ppt" | "幻灯片" => vec!["POWERPNT.EXE", "wpp.exe"],
            "wps" | "office" => vec!["wps.exe", "ksolaunch.exe"],
            "calc" | "calculator" | "计算器" => vec!["calc.exe"],
            _ => vec![],
        }
    };

    let known_rel_paths = |exe_low: &str| -> Vec<&'static str> {
        match exe_low {
            "chrome.exe" => vec![r"Google\Chrome\Application\chrome.exe"],
            "msedge.exe" => vec![r"Microsoft\Edge\Application\msedge.exe"],
            "firefox.exe" => vec![r"Mozilla Firefox\firefox.exe"],
            "wechat.exe" => vec![r"Tencent\WeChat\WeChat.exe"],
            "weixin.exe" => vec![r"Tencent\Weixin\Weixin.exe"],
            "wxwork.exe" => vec![r"WXWork\WXWork.exe"],
            "qq.exe" => vec![r"Tencent\QQNT\QQ.exe", r"Tencent\QQ\Bin\QQ.exe"],
            "feishu.exe" => vec![r"Feishu\Feishu.exe", r"Programs\Feishu\Feishu.exe"],
            "dingtalk.exe" => vec![r"DingDing\DingtalkLauncher.exe"],
            "code.exe" => vec![
                r"Programs\Microsoft VS Code\Code.exe",
                r"Microsoft VS Code\Code.exe",
            ],
            "excel.exe" => vec![
                r"Microsoft Office\root\Office16\EXCEL.EXE",
                r"Microsoft Office\Office16\EXCEL.EXE",
            ],
            "winword.exe" => vec![
                r"Microsoft Office\root\Office16\WINWORD.EXE",
                r"Microsoft Office\Office16\WINWORD.EXE",
            ],
            "powerpnt.exe" => vec![
                r"Microsoft Office\root\Office16\POWERPNT.EXE",
                r"Microsoft Office\Office16\POWERPNT.EXE",
            ],
            _ => vec![],
        }
    };

    let mut exe_names: Vec<String> = Vec::new();
    for a in aliases {
        let low = a.trim().to_ascii_lowercase();
        for c in known_exe_candidates(&low) {
            if !exe_names.iter().any(|x| x.eq_ignore_ascii_case(c)) {
                exe_names.push(c.to_owned());
            }
        }
        if low.ends_with(".exe") {
            if !exe_names.iter().any(|x| x.eq_ignore_ascii_case(a.trim())) {
                exe_names.push(a.trim().to_owned());
            }
        } else if a
            .trim()
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            && !a.trim().is_empty()
        {
            let with_exe = format!("{}.exe", a.trim());
            if !exe_names.iter().any(|x| x.eq_ignore_ascii_case(&with_exe)) {
                exe_names.push(with_exe);
            }
        }
    }

    for exe_name in &exe_names {
        if let Some(p) = query_app_path_registry(exe_name) {
            return Some((exe_name.clone(), p));
        }
        let sys_cand = sys32.join(exe_name);
        if sys_cand.is_file() {
            return Some((exe_name.clone(), sys_cand));
        }
        let low = exe_name.to_ascii_lowercase();
        for rel in known_rel_paths(&low) {
            for base in [&prog_files, &prog_x86, &local_app].into_iter().flatten() {
                let p = base.join(rel);
                if p.is_file() {
                    return Some((exe_name.clone(), p));
                }
            }
        }
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let p = dir.join(exe_name);
                if p.is_file() {
                    return Some((exe_name.clone(), p));
                }
            }
        }
    }

    // Fallback: resolve Start Menu `.lnk` shortcut targets matching any alias.
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;
    let joined = aliases.join("\n");
    let ps = r#"
$ErrorActionPreference = 'SilentlyContinue'
$cands = ($env:ASTMORA_ISO_APP_CANDS -split "`n") | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne '' }
$dirs = @(
  "$env:ProgramData\Microsoft\Windows\Start Menu\Programs",
  "$env:APPDATA\Microsoft\Windows\Start Menu\Programs"
)
$wsh = New-Object -ComObject WScript.Shell
$links = foreach ($d in $dirs) { if (Test-Path $d) { Get-ChildItem -Path $d -Recurse -Filter *.lnk } }
foreach ($c in $cands) {
  $hit = $links | Where-Object { $_.BaseName -ieq $c -or $_.BaseName -like "*$c*" } | Select-Object -First 1
  if ($hit) {
    $sc = $wsh.CreateShortcut($hit.FullName)
    if ($sc.TargetPath -and (Test-Path $sc.TargetPath) -and $sc.TargetPath.ToLower().EndsWith('.exe')) {
      Write-Output "$($hit.BaseName)|$($sc.TargetPath)"
      exit 0
    }
  }
}
exit 1
"#;
    if let Ok(out) = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .env("ASTMORA_ISO_APP_CANDS", joined)
        .creation_flags(CREATE_NO_WINDOW_FLAG)
        .output()
    {
        if out.status.success() {
            let line = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if let Some((name, target)) = line.split_once('|') {
                let p = PathBuf::from(target.trim());
                if p.is_file() {
                    return Some((name.trim().to_owned(), p));
                }
            }
        }
    }

    None
}

/// Launches an application directly inside `AstmoraIsolated` (focusing an existing instance inside
/// `AstmoraIsolated` first so persistent apps are reused seamlessly).
pub fn spawn_app_in_isolated(app: &str, aliases: &[String]) -> Result<(String, u32)> {
    let _ = ensure_worker(None, None)?;
    if focus_window_by_app(app) {
        return Ok((app.to_owned(), 0));
    }
    let Some((resolved_name, exe_path)) = resolve_windows_app_exe(aliases) else {
        anyhow::bail!(
            "未在 Windows 找到应用「{app}」的可执行文件（UWP 商店应用暂不支持隐藏桌面，请尝试桌面版应用或浏览器）"
        );
    };
    let (w, h) = dimensions();
    let mut args = Vec::new();
    if is_chromium_exe(&exe_path) {
        let profile_dir = iso_data_root().join("chrome-profile");
        let _ = std::fs::create_dir_all(&profile_dir);
        args.extend([
            format!("--user-data-dir={}", profile_dir.display()),
            "--disable-gpu".to_owned(),
            "--disable-gpu-compositing".to_owned(),
            "--no-first-run".to_owned(),
            "--no-default-browser-check".to_owned(),
            "--window-position=0,0".to_owned(),
            format!("--window-size={w},{h}"),
        ]);
    } else if exe_path
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("code.exe"))
    {
        let profile_dir = iso_data_root().join("vscode-profile");
        let _ = std::fs::create_dir_all(&profile_dir);
        args.extend([
            format!("--user-data-dir={}", profile_dir.display()),
            "--disable-gpu".to_owned(),
        ]);
    }
    let pid = spawn_process_in_isolated(&exe_path, &args)?;
    Ok((resolved_name, pid))
}

// ============================================================================
// Dedicated `AstmoraIsolated` Desktop Worker Thread
// ============================================================================

struct IsoWorkerState {
    hdesk: HDESK,
    width: u32,
    height: u32,
    last_x: i32,
    last_y: i32,
    focused_top_hwnd: Option<isize>,
    focused_child_hwnd: Option<isize>,
    held_buttons: usize,
}

fn isolated_desktop_thread_main(
    init_w: u32,
    init_h: u32,
    rx: mpsc::Receiver<WorkerCmd>,
    ready: mpsc::SyncSender<Result<(u32, u32)>>,
) {
    crate::desktop::ensure_dpi_awareness();

    let hdesk = match open_or_create_isolated_desktop() {
        Ok(h) => h,
        Err(err) => {
            let _ = ready.send(Err(err));
            return;
        }
    };

    if let Err(err) = unsafe { SetThreadDesktop(hdesk) } {
        let _ = unsafe { CloseDesktop(hdesk) };
        let _ = ready.send(Err(anyhow!("SetThreadDesktop(AstmoraIsolated) 失败: {err}")));
        return;
    }

    let mut state = IsoWorkerState {
        hdesk,
        width: init_w.clamp(640, 3840) & !1,
        height: init_h.clamp(480, 2160) & !1,
        last_x: (init_w / 2) as i32,
        last_y: (init_h / 2) as i32,
        focused_top_hwnd: None,
        focused_child_hwnd: None,
        held_buttons: 0,
    };

    let _ = ready.send(Ok((state.width, state.height)));

    while let Ok(cmd) = rx.recv() {
        match cmd {
            WorkerCmd::Resize {
                width,
                height,
                reply,
            } => {
                state.width = width.clamp(640, 3840) & !1;
                state.height = height.clamp(480, 2160) & !1;
                let _ = reply.send(Ok((state.width, state.height)));
            }
            WorkerCmd::Capture {
                max_long_edge,
                quality,
                reply,
            } => {
                let res = state.capture_jpeg(max_long_edge, quality);
                let _ = reply.send(res);
            }
            WorkerCmd::Input { params, reply } => {
                let res = state.handle_input(&params);
                let _ = reply.send(res);
            }
            WorkerCmd::SnapshotWindows { reply } => {
                let val = state.snapshot_windows_json();
                let _ = reply.send(val);
            }
            WorkerCmd::FocusApp { hint, reply } => {
                let ok = state.focus_window_by_hint(&hint);
                let _ = reply.send(ok);
            }
            WorkerCmd::FitNewWindows { pid } => {
                state.fit_pid_windows_to_canvas(pid);
            }
        }
    }

    let _ = unsafe { CloseDesktop(state.hdesk) };
}

fn open_or_create_isolated_desktop() -> Result<HDESK> {
    let name_wide = to_wide_z(ISOLATED_DESKTOP_NAME);
    unsafe {
        if let Ok(existing) = OpenDesktopW(
            PCWSTR(name_wide.as_ptr()),
            DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_ALL_ACCESS,
        ) {
            if !existing.is_invalid() {
                return Ok(existing);
            }
        }
        let created = CreateDesktopW(
            PCWSTR(name_wide.as_ptr()),
            PCWSTR::null(),
            None,
            DESKTOP_CONTROL_FLAGS(0),
            DESKTOP_ALL_ACCESS,
            None,
        )
        .context("CreateDesktopW(AstmoraIsolated) 失败")?;
        if created.is_invalid() {
            anyhow::bail!("CreateDesktopW 返回无效句柄");
        }
        Ok(created)
    }
}

fn read_window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 2];
        let written = GetWindowTextW(hwnd, &mut buf);
        if written <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..written as usize])
            .trim()
            .to_owned()
    }
}

fn read_process_name(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_owned()
    }
}

impl IsoWorkerState {
    fn enumerate_visible_windows(&self) -> Vec<IsoWindowInfo> {
        unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
            let list = unsafe { &mut *(data.0 as *mut Vec<IsoWindowInfo>) };
            if hwnd.is_invalid() || !unsafe { IsWindowVisible(hwnd) }.as_bool() {
                return true.into();
            }
            if unsafe { IsIconic(hwnd) }.as_bool() {
                return true.into();
            }
            let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            if (style & WS_DISABLED.0) != 0 && (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
                return true.into();
            }
            let mut rect = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
                return true.into();
            }
            let w = rect.right.saturating_sub(rect.left);
            let h = rect.bottom.saturating_sub(rect.top);
            if w < 16 || h < 16 {
                return true.into();
            }
            let mut pid = 0u32;
            unsafe {
                let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            let title = read_window_title(hwnd);
            let process_name = read_process_name(pid);
            if title.is_empty() && process_name.is_empty() && (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
                return true.into();
            }
            list.push(IsoWindowInfo {
                hwnd: hwnd.0 as isize,
                title,
                process_name,
                pid,
                rect,
            });
            true.into()
        }

        let mut windows: Vec<IsoWindowInfo> = Vec::new();
        unsafe {
            let _ = EnumDesktopWindows(
                Some(self.hdesk),
                Some(collect),
                LPARAM((&mut windows as *mut Vec<IsoWindowInfo>) as isize),
            );
        }
        windows
    }

    fn fit_pid_windows_to_canvas(&mut self, pid: u32) {
        if pid == 0 {
            return;
        }
        let wins = self.enumerate_visible_windows();
        let cw = self.width as i32;
        let ch = self.height as i32;
        for w in wins {
            if w.pid != pid {
                continue;
            }
            let ww = w.rect.right.saturating_sub(w.rect.left);
            let wh = w.rect.bottom.saturating_sub(w.rect.top);
            let needs_fit = w.rect.left < 0
                || w.rect.top < 0
                || w.rect.right > cw
                || w.rect.bottom > ch
                || ww > cw
                || wh > ch;
            if needs_fit {
                let new_w = ww.clamp(320, cw);
                let new_h = wh.clamp(240, ch);
                let new_x = w.rect.left.clamp(0, (cw - new_w).max(0));
                let new_y = w.rect.top.clamp(0, (ch - new_h).max(0));
                let hwnd = HWND(w.hwnd as *mut _);
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOP),
                        new_x,
                        new_y,
                        new_w,
                        new_h,
                        SWP_NOACTIVATE,
                    );
                }
            }
            self.focused_top_hwnd = Some(w.hwnd);
            self.focused_child_hwnd = Some(w.hwnd);
        }
    }

    fn capture_jpeg(&self, max_long_edge: u32, quality: u8) -> Result<IsolatedSnapshot> {
        let w = self.width;
        let h = self.height;
        let windows = self.enumerate_visible_windows();
        let window_count = windows.len();

        let bgra = unsafe { self.composite_desktop_bgra(w, h, &windows)? };
        let (out_w, out_h, scaled) = downscale_bgra_if_needed(&bgra, w, h, max_long_edge);
        let jpeg_bytes = encode_bgra_to_jpeg_wic(scaled.as_ref(), out_w, out_h, quality)?;
        Ok(IsolatedSnapshot {
            jpeg_bytes,
            width: out_w,
            height: out_h,
            screen_width: w,
            screen_height: h,
            window_count,
        })
    }

    unsafe fn composite_desktop_bgra(
        &self,
        w: u32,
        h: u32,
        windows: &[IsoWindowInfo],
    ) -> Result<Vec<u8>> {
        let screen_dc = GetDC(Some(HWND::default()));
        if screen_dc.is_invalid() {
            anyhow::bail!("GetDC(isolated desktop) 失败");
        }
        let canvas_dc = CreateCompatibleDC(Some(screen_dc));
        if canvas_dc.is_invalid() {
            let _ = ReleaseDC(Some(HWND::default()), screen_dc);
            anyhow::bail!("CreateCompatibleDC(canvas) 失败");
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down BGRA
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let canvas_bmp = match CreateDIBSection(
            Some(screen_dc),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        ) {
            Ok(b) if !b.is_invalid() && !bits.is_null() => b,
            _ => {
                let _ = DeleteDC(canvas_dc);
                let _ = ReleaseDC(Some(HWND::default()), screen_dc);
                anyhow::bail!("CreateDIBSection(canvas) 失败");
            }
        };
        let prev_canvas = SelectObject(canvas_dc, HGDIOBJ(canvas_bmp.0));

        // Paint clean dark-slate background (`#0F172A`) with subtle 48px grid lines so an empty
        // `ISO-WIN` canvas is visually unmistakable (never confused with black crash or main screen).
        let pixel_bytes = (w as usize) * (h as usize) * 4;
        let canvas_slice = std::slice::from_raw_parts_mut(bits.cast::<u8>(), pixel_bytes);
        paint_isolated_backdrop(canvas_slice, w, h, windows.is_empty());

        // `EnumDesktopWindows` returns top-to-bottom Z-order; composite back-to-front.
        for win in windows.iter().rev() {
            let ww = win.rect.right.saturating_sub(win.rect.left);
            let wh = win.rect.bottom.saturating_sub(win.rect.top);
            if ww <= 0 || wh <= 0 || ww > 8192 || wh > 8192 {
                continue;
            }
            let win_dc = CreateCompatibleDC(Some(screen_dc));
            if win_dc.is_invalid() {
                continue;
            }
            let win_bmp = CreateCompatibleBitmap(screen_dc, ww, wh);
            if win_bmp.is_invalid() {
                let _ = DeleteDC(win_dc);
                continue;
            }
            let prev_win = SelectObject(win_dc, HGDIOBJ(win_bmp.0));
            let hwnd = HWND(win.hwnd as *mut _);
            let mut rendered =
                PrintWindow(hwnd, win_dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
            if !rendered {
                rendered = PrintWindow(hwnd, win_dc, PRINT_WINDOW_FLAGS(0)).as_bool();
            }
            if rendered {
                let _ = BitBlt(
                    canvas_dc,
                    win.rect.left,
                    win.rect.top,
                    ww,
                    wh,
                    Some(win_dc),
                    0,
                    0,
                    SRCCOPY,
                );
            }
            let _ = SelectObject(win_dc, prev_win);
            let _ = DeleteObject(HGDIOBJ(win_bmp.0));
            let _ = DeleteDC(win_dc);
        }

        let out = std::slice::from_raw_parts(bits.cast::<u8>(), pixel_bytes).to_vec();

        let _ = SelectObject(canvas_dc, prev_canvas);
        let _ = DeleteObject(HGDIOBJ(canvas_bmp.0));
        let _ = DeleteDC(canvas_dc);
        let _ = ReleaseDC(Some(HWND::default()), screen_dc);
        Ok(out)
    }

    fn snapshot_windows_json(&self) -> Value {
        let wins = self.enumerate_visible_windows();
        let top_hwnd = self
            .focused_top_hwnd
            .filter(|&h| wins.iter().any(|w| w.hwnd == h))
            .or_else(|| wins.first().map(|w| w.hwnd));

        let mut focused = Value::Null;
        let mut items = Vec::with_capacity(wins.len());
        for w in &wins {
            let is_focused = top_hwnd == Some(w.hwnd);
            let entry = json!({
                "id": w.hwnd as u64,
                "hwnd": w.hwnd,
                "title": w.title,
                "app_id": w.process_name,
                "appId": w.process_name,
                "pid": w.pid,
                "output": ISOLATED_DISPLAY_NAME,
                "onVirtual": true,
                "is_focused": is_focused,
                "isFocused": is_focused,
                "bounds": {
                    "left": w.rect.left,
                    "top": w.rect.top,
                    "right": w.rect.right,
                    "bottom": w.rect.bottom,
                    "width": w.rect.right.saturating_sub(w.rect.left),
                    "height": w.rect.bottom.saturating_sub(w.rect.top),
                }
            });
            if is_focused {
                focused = entry.clone();
            }
            items.push(entry);
        }
        let win_title = focused
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let app_id = focused
            .get("app_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        json!({
            "ok": true,
            "backend": "isolated_win",
            "display": ISOLATED_DISPLAY_NAME,
            "window": win_title,
            "app_id": app_id,
            "focused": focused,
            "focused_window": focused,
            "windows": items,
            "controls": [],
        })
    }

    fn focus_window_by_hint(&mut self, hint: &str) -> bool {
        let needle = hint.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return false;
        }
        let wins = self.enumerate_visible_windows();
        let matched = wins.iter().find(|w| {
            let t = w.title.to_ascii_lowercase();
            let p = w.process_name.to_ascii_lowercase();
            t.contains(&needle) || p.contains(&needle)
        });
        let Some(win) = matched else {
            return false;
        };
        let hwnd = HWND(win.hwnd as *mut _);
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = PostMessageW(Some(hwnd), WM_ACTIVATE, WPARAM(WA_CLICKACTIVE), LPARAM(0));
        }
        self.focused_top_hwnd = Some(win.hwnd);
        self.focused_child_hwnd = Some(win.hwnd);
        true
    }

    fn map_param_coord(&self, params: &Value, x: i32, y: i32) -> (i32, i32) {
        let ref_w = params
            .get("image_width")
            .or_else(|| params.get("screen_width"))
            .and_then(Value::as_u64)
            .filter(|&v| v > 1 && v <= 20_000)
            .map(|v| v as f64);
        let ref_h = params
            .get("image_height")
            .or_else(|| params.get("screen_height"))
            .and_then(Value::as_u64)
            .filter(|&v| v > 1 && v <= 20_000)
            .map(|v| v as f64);
        let sx = if let Some(rw) = ref_w {
            ((f64::from(x) / rw) * f64::from(self.width)).round() as i32
        } else {
            x
        };
        let sy = if let Some(rh) = ref_h {
            ((f64::from(y) / rh) * f64::from(self.height)).round() as i32
        } else {
            y
        };
        (
            sx.clamp(0, (self.width as i32).saturating_sub(1)),
            sy.clamp(0, (self.height as i32).saturating_sub(1)),
        )
    }

    /// Finds `(top_hwnd, deepest_child_hwnd, client_x, client_y)` at desktop pixel `(sx, sy)`.
    fn hit_test(&self, sx: i32, sy: i32) -> Option<(HWND, HWND, i32, i32)> {
        let wins = self.enumerate_visible_windows();
        let top = wins.into_iter().find(|w| {
            sx >= w.rect.left && sx < w.rect.right && sy >= w.rect.top && sy < w.rect.bottom
        })?;
        let top_hwnd = HWND(top.hwnd as *mut _);
        let mut cur = top_hwnd;
        unsafe {
            for _ in 0..8 {
                let mut pt = POINT { x: sx, y: sy };
                if !ScreenToClient(cur, &mut pt).as_bool() {
                    break;
                }
                let next = ChildWindowFromPointEx(
                    cur,
                    pt,
                    CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
                );
                let next = if next.is_invalid() || next == cur {
                    RealChildWindowFromPoint(cur, pt)
                } else {
                    next
                };
                if next.is_invalid() || next == cur {
                    break;
                }
                cur = next;
            }
            let mut client_pt = POINT { x: sx, y: sy };
            if !ScreenToClient(cur, &mut client_pt).as_bool() {
                client_pt = POINT {
                    x: sx.saturating_sub(top.rect.left),
                    y: sy.saturating_sub(top.rect.top),
                };
            }
            let mut crect = RECT::default();
            if GetClientRect(cur, &mut crect).is_ok() {
                client_pt.x = client_pt.x.clamp(0, crect.right.max(1));
                client_pt.y = client_pt.y.clamp(0, crect.bottom.max(1));
            }
            Some((top_hwnd, cur, client_pt.x, client_pt.y))
        }
    }

    fn resolve_keyboard_target(&mut self) -> Option<HWND> {
        if let Some(ch) = self.focused_child_hwnd {
            let hwnd = HWND(ch as *mut _);
            if unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                return Some(hwnd);
            }
        }
        if let Some(top) = self.focused_top_hwnd {
            let hwnd = HWND(top as *mut _);
            if unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                return Some(hwnd);
            }
        }
        let wins = self.enumerate_visible_windows();
        let first = wins.first()?;
        self.focused_top_hwnd = Some(first.hwnd);
        self.focused_child_hwnd = Some(first.hwnd);
        Some(HWND(first.hwnd as *mut _))
    }

    fn handle_input(&mut self, params: &Value) -> Result<Value> {
        let kind = params
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("mouse")
            .trim()
            .to_ascii_lowercase();

        match kind.as_str() {
            "reset" => {
                self.held_buttons = 0;
                Ok(json!({ "ok": true, "backend": "isolated_win", "display": ISOLATED_DISPLAY_NAME }))
            }
            "text" => {
                let text = params
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty() && s.len() <= 8_000)
                    .ok_or_else(|| anyhow!("missing text"))?;
                let submit = params
                    .get("submit")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let target = self
                    .resolve_keyboard_target()
                    .ok_or_else(|| anyhow!("隔离屏当前没有可接收输入的窗口，请先打开应用或网页"))?;
                unsafe {
                    for unit in text.encode_utf16() {
                        let _ = PostMessageW(Some(target), WM_CHAR, WPARAM(usize::from(unit)), LPARAM(1));
                    }
                    if submit {
                        post_vk_tap(target, 0x0D, false);
                    }
                }
                Ok(json!({
                    "ok": true,
                    "backend": "isolated_win",
                    "method": "wm_char",
                    "display": ISOLATED_DISPLAY_NAME,
                }))
            }
            "key" | "hotkey" => {
                let raw_key = params
                    .get("key")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        params.get("keys").and_then(Value::as_array).map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join("+")
                        })
                    })
                    .ok_or_else(|| anyhow!("missing key"))?;
                let target = self
                    .resolve_keyboard_target()
                    .ok_or_else(|| anyhow!("隔离屏当前没有可接收按键的窗口"))?;
                self.dispatch_key_expr(target, &raw_key)?;
                Ok(json!({
                    "ok": true,
                    "backend": "isolated_win",
                    "method": "wm_key",
                    "key": raw_key,
                    "display": ISOLATED_DISPLAY_NAME,
                }))
            }
            "button" => {
                let btn = params
                    .get("button")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                if let Some(target) = self.resolve_keyboard_target() {
                    if btn == "back" {
                        let _ = self.dispatch_key_expr(target, "alt+left");
                    }
                }
                Ok(json!({ "ok": true, "backend": "isolated_win", "display": ISOLATED_DISPLAY_NAME }))
            }
            "swipe" | "drag" => {
                let x1 = read_coord(params, "x")
                    .or_else(|| read_coord(params, "x1"))
                    .ok_or_else(|| anyhow!("missing x"))?;
                let y1 = read_coord(params, "y")
                    .or_else(|| read_coord(params, "y1"))
                    .ok_or_else(|| anyhow!("missing y"))?;
                let x2 = read_coord(params, "x2").ok_or_else(|| anyhow!("missing x2"))?;
                let y2 = read_coord(params, "y2").ok_or_else(|| anyhow!("missing y2"))?;
                let (sx1, sy1) = self.map_param_coord(params, x1, y1);
                let (sx2, sy2) = self.map_param_coord(params, x2, y2);
                let button = params.get("button").and_then(Value::as_str).unwrap_or("left");
                let (down_msg, up_msg, _, mk) = mouse_messages_for(button);
                if let Some((top, child, cx1, cy1)) = self.hit_test(sx1, sy1) {
                    self.activate_window(top, child);
                    unsafe {
                        let _ = PostMessageW(Some(child), WM_MOUSEMOVE, WPARAM(0), make_lparam(cx1, cy1));
                        let _ = PostMessageW(Some(child), down_msg, WPARAM(mk), make_lparam(cx1, cy1));
                    }
                    let steps = 8i32;
                    for step in 1..=steps {
                        std::thread::sleep(Duration::from_millis(16));
                        let mx = sx1 + (sx2 - sx1) * step / steps;
                        let my = sy1 + (sy2 - sy1) * step / steps;
                        let mut pt = POINT { x: mx, y: my };
                        unsafe {
                            let _ = ScreenToClient(child, &mut pt);
                            let _ = PostMessageW(
                                Some(child),
                                WM_MOUSEMOVE,
                                WPARAM(mk),
                                make_lparam(pt.x, pt.y),
                            );
                        }
                    }
                    let mut end_pt = POINT { x: sx2, y: sy2 };
                    unsafe {
                        let _ = ScreenToClient(child, &mut end_pt);
                        let _ = PostMessageW(Some(child), up_msg, WPARAM(0), make_lparam(end_pt.x, end_pt.y));
                    }
                }
                self.last_x = sx2;
                self.last_y = sy2;
                Ok(json!({ "ok": true, "backend": "isolated_win", "display": ISOLATED_DISPLAY_NAME }))
            }
            "tap" | "mouse" => {
                let action = params
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("click")
                    .trim()
                    .to_ascii_lowercase();
                let button = params.get("button").and_then(Value::as_str).unwrap_or("left");
                let (sx, sy) = match (read_coord(params, "x"), read_coord(params, "y")) {
                    (Some(x), Some(y)) => {
                        let p = self.map_param_coord(params, x, y);
                        self.last_x = p.0;
                        self.last_y = p.1;
                        p
                    }
                    _ => (self.last_x, self.last_y),
                };
                let (down_msg, up_msg, dbl_msg, mk) = mouse_messages_for(button);

                if let Some((top, child, cx, cy)) = self.hit_test(sx, sy) {
                    let lp = make_lparam(cx, cy);
                    match action.as_str() {
                        "move" => unsafe {
                            let _ = PostMessageW(Some(child), WM_MOUSEMOVE, WPARAM(self.held_buttons), lp);
                        },
                        "down" => {
                            self.activate_window(top, child);
                            self.held_buttons |= mk;
                            unsafe {
                                let _ = PostMessageW(Some(child), WM_MOUSEMOVE, WPARAM(0), lp);
                                let _ = PostMessageW(Some(child), down_msg, WPARAM(self.held_buttons), lp);
                            }
                        }
                        "up" => {
                            self.held_buttons &= !mk;
                            unsafe {
                                let _ = PostMessageW(Some(child), up_msg, WPARAM(self.held_buttons), lp);
                            }
                        }
                        "double" | "double_click" => {
                            self.activate_window(top, child);
                            unsafe {
                                let _ = PostMessageW(Some(child), WM_MOUSEMOVE, WPARAM(0), lp);
                                let _ = PostMessageW(Some(child), down_msg, WPARAM(mk), lp);
                                let _ = PostMessageW(Some(child), up_msg, WPARAM(0), lp);
                                std::thread::sleep(Duration::from_millis(12));
                                let _ = PostMessageW(Some(child), dbl_msg, WPARAM(mk), lp);
                                let _ = PostMessageW(Some(child), up_msg, WPARAM(0), lp);
                            }
                        }
                        "scroll" | "wheel" => {
                            let delta: i16 = if let Some(raw_delta) =
                                params.get("delta").and_then(Value::as_i64)
                            {
                                raw_delta.clamp(-2400, 2400) as i16
                            } else {
                                let dy = params.get("dy").and_then(Value::as_i64).unwrap_or(1);
                                let notches = dy.clamp(-20, 20) as i16;
                                -(notches.saturating_mul(120))
                            };
                            let wp = WPARAM((((delta as u16) as usize) << 16) | self.held_buttons);
                            // WM_MOUSEWHEEL lParam uses screen coordinates!
                            let screen_lp = make_lparam(sx, sy);
                            unsafe {
                                let _ = PostMessageW(Some(child), WM_MOUSEWHEEL, wp, screen_lp);
                            }
                        }
                        _ => {
                            self.activate_window(top, child);
                            unsafe {
                                let _ = PostMessageW(Some(child), WM_MOUSEMOVE, WPARAM(0), lp);
                                let _ = PostMessageW(Some(child), down_msg, WPARAM(mk), lp);
                                std::thread::sleep(Duration::from_millis(10));
                                let _ = PostMessageW(Some(child), up_msg, WPARAM(0), lp);
                            }
                        }
                    }
                }
                Ok(json!({
                    "ok": true,
                    "backend": "isolated_win",
                    "method": "wm_mouse",
                    "display": ISOLATED_DISPLAY_NAME,
                }))
            }
            other => anyhow::bail!("unsupported isolated_win input kind '{other}'"),
        }
    }

    fn activate_window(&mut self, top: HWND, child: HWND) {
        self.focused_top_hwnd = Some(top.0 as isize);
        self.focused_child_hwnd = Some(child.0 as isize);
        unsafe {
            let _ = SetWindowPos(
                top,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let mut res = 0usize;
            let _ = SendMessageTimeoutW(
                top,
                WM_ACTIVATE,
                WPARAM(WA_CLICKACTIVE),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                120,
                Some(&mut res),
            );
        }
    }

    fn dispatch_key_expr(&self, target: HWND, raw: &str) -> Result<()> {
        let parts: Vec<String> = raw
            .split('+')
            .map(|p| p.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        if parts.is_empty() {
            anyhow::bail!("empty key expression");
        }
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut main_tok = String::new();
        for (i, part) in parts.iter().enumerate() {
            let is_last = i + 1 == parts.len();
            if !is_last {
                match part.as_str() {
                    "ctrl" | "control" | "lctrl" | "rctrl" | "control_l" | "control_r" => {
                        ctrl = true;
                        continue;
                    }
                    "alt" | "lalt" | "ralt" | "alt_l" | "alt_r" => {
                        alt = true;
                        continue;
                    }
                    "shift" | "lshift" | "rshift" | "shift_l" | "shift_r" => {
                        shift = true;
                        continue;
                    }
                    _ => {}
                }
            }
            main_tok = part.clone();
        }
        if alt && main_tok == "f4" {
            if let Some(top) = self.focused_top_hwnd {
                unsafe {
                    let _ = PostMessageW(Some(HWND(top as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                return Ok(());
            }
        }
        if ctrl && !alt && !shift && main_tok == "v" {
            unsafe {
                let _ = PostMessageW(Some(target), WM_PASTE, WPARAM(0), LPARAM(0));
            }
        }
        let (vk, printable) = map_token_to_vk(&main_tok)
            .ok_or_else(|| anyhow!("unsupported key '{raw}' in isolated_win"))?;
        unsafe {
            if ctrl {
                let _ = PostMessageW(Some(target), WM_KEYDOWN, WPARAM(0x11), LPARAM(1));
            }
            if shift {
                let _ = PostMessageW(Some(target), WM_KEYDOWN, WPARAM(0x10), LPARAM(1));
            }
            if alt {
                let _ = PostMessageW(Some(target), WM_SYSKEYDOWN, WPARAM(0x12), LPARAM(1));
            }
            post_vk_tap(target, vk, alt);
            if !ctrl && !alt {
                if let Some(ch) = printable {
                    let final_ch = if shift && ch.is_ascii_alphabetic() {
                        ch.to_ascii_uppercase()
                    } else {
                        ch
                    };
                    let _ = PostMessageW(
                        Some(target),
                        WM_CHAR,
                        WPARAM(usize::from(final_ch as u16)),
                        LPARAM(1),
                    );
                }
            }
            if alt {
                let _ = PostMessageW(Some(target), WM_SYSKEYUP, WPARAM(0x12), LPARAM(1));
            }
            if shift {
                let _ = PostMessageW(Some(target), WM_KEYUP, WPARAM(0x10), LPARAM(1));
            }
            if ctrl {
                let _ = PostMessageW(Some(target), WM_KEYUP, WPARAM(0x11), LPARAM(1));
            }
        }
        Ok(())
    }
}

unsafe fn post_vk_tap(target: HWND, vk: u16, is_sys: bool) {
    let down = if is_sys { WM_SYSKEYDOWN } else { WM_KEYDOWN };
    let up = if is_sys { WM_SYSKEYUP } else { WM_KEYUP };
    let _ = PostMessageW(Some(target), down, WPARAM(usize::from(vk)), LPARAM(1));
    let _ = PostMessageW(
        Some(target),
        up,
        WPARAM(usize::from(vk)),
        LPARAM((0xC000_0001u32) as isize),
    );
}

fn mouse_messages_for(button: &str) -> (u32, u32, u32, usize) {
    match button.trim().to_ascii_lowercase().as_str() {
        "right" | "secondary" => (WM_RBUTTONDOWN, WM_RBUTTONUP, WM_RBUTTONDBLCLK, MK_RBUTTON),
        "middle" | "wheel" => (WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MBUTTONDBLCLK, MK_MBUTTON),
        _ => (WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, MK_LBUTTON),
    }
}

fn make_lparam(x: i32, y: i32) -> LPARAM {
    let lo = (x as i16) as u16 as usize;
    let hi = ((y as i16) as u16 as usize) << 16;
    LPARAM((hi | lo) as isize)
}

fn read_coord(params: &Value, key: &str) -> Option<i32> {
    params
        .get(key)
        .and_then(Value::as_f64)
        .or_else(|| params.get(key).and_then(Value::as_i64).map(|v| v as f64))
        .filter(|v| v.is_finite() && *v >= -32_000.0 && *v <= 32_000.0)
        .map(|v| v.round() as i32)
}

fn map_token_to_vk(lower: &str) -> Option<(u16, Option<char>)> {
    match lower {
        "return" | "enter" | "ret" => Some((0x0D, None)),
        "backspace" | "bs" | "back" => Some((0x08, None)),
        "tab" => Some((0x09, None)),
        "escape" | "esc" => Some((0x1B, None)),
        "space" | " " => Some((0x20, Some(' '))),
        "pageup" | "page_up" | "pgup" | "prior" => Some((0x21, None)),
        "pagedown" | "page_down" | "pgdn" | "next" => Some((0x22, None)),
        "end" => Some((0x23, None)),
        "home" => Some((0x24, None)),
        "left" | "arrowleft" => Some((0x25, None)),
        "up" | "arrowup" => Some((0x26, None)),
        "right" | "arrowright" => Some((0x27, None)),
        "down" | "arrowdown" => Some((0x28, None)),
        "insert" | "ins" => Some((0x2D, None)),
        "delete" | "del" => Some((0x2E, None)),
        "f1" => Some((0x70, None)),
        "f2" => Some((0x71, None)),
        "f3" => Some((0x72, None)),
        "f4" => Some((0x73, None)),
        "f5" => Some((0x74, None)),
        "f6" => Some((0x75, None)),
        "f7" => Some((0x76, None)),
        "f8" => Some((0x77, None)),
        "f9" => Some((0x78, None)),
        "f10" => Some((0x79, None)),
        "f11" => Some((0x7A, None)),
        "f12" => Some((0x7B, None)),
        "-" | "minus" => Some((0xBD, Some('-'))),
        "=" | "equal" => Some((0xBB, Some('='))),
        "[" | "bracketleft" => Some((0xDB, Some('['))),
        "]" | "bracketright" => Some((0xDD, Some(']'))),
        ";" | "semicolon" => Some((0xBA, Some(';'))),
        "'" | "apostrophe" => Some((0xDE, Some('\''))),
        "," | "comma" => Some((0xBC, Some(','))),
        "." | "period" => Some((0xBE, Some('.'))),
        "/" | "slash" => Some((0xBF, Some('/'))),
        "\\" | "backslash" => Some((0xDC, Some('\\'))),
        "`" | "grave" => Some((0xC0, Some('`'))),
        s if s.len() == 1 => {
            let ch = s.chars().next()?;
            if ch.is_ascii_alphabetic() {
                let up = ch.to_ascii_uppercase() as u16;
                Some((up, Some(ch)))
            } else if ch.is_ascii_digit() {
                Some((ch as u16, Some(ch)))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Paints a dark slate backdrop (`#0F172A`) with a subtle 48px grid and an emerald top-border
/// status accent bar when empty so the isolated desktop is immediately distinguishable from the
/// user's physical main screen.
fn paint_isolated_backdrop(bgra: &mut [u8], w: u32, h: u32, empty: bool) {
    let w_us = w as usize;
    let h_us = h as usize;
    for y in 0..h_us {
        let row_off = y * w_us * 4;
        let is_top_accent = empty && y < 3;
        let is_grid_y = empty && (y % 48 == 0);
        for x in 0..w_us {
            let off = row_off + x * 4;
            let (b, g, r) = if is_top_accent {
                (129u8, 185u8, 16u8) // emerald-500 (#10B981)
            } else if is_grid_y || (empty && x % 48 == 0) {
                (52u8, 36u8, 24u8)
            } else {
                (42u8, 23u8, 15u8) // slate-900 (#0F172A)
            };
            bgra[off] = b;
            bgra[off + 1] = g;
            bgra[off + 2] = r;
            bgra[off + 3] = 255;
        }
    }
}

/// Keeps `Instant` import used when measuring timings in future extensions.
#[allow(dead_code)]
fn _touch_instant() -> Instant {
    Instant::now()
}
