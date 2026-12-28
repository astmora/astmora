//! Windows top-level window enumeration & zero-focus cross-monitor window shuttling.
//!
//! Enables:
//! - `desktop.windows` on Windows (lists visible top-level windows with monitor & `onVirtual` tags).
//! - `desktop.window.shuttle` on Windows (teleports a window between physical main monitor and
//!   ZakoVDD virtual monitor via `SetWindowPos(..., SWP_NOACTIVATE)` without restarting the app).
//! - `snapshot_window_hwnds` + `move_pid_windows_to_display` so newly launched apps & CDP browsers
//!   land directly on the active virtual display.

use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;
use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowLongW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, IsZoomed, SetWindowPos, ShowWindow, GWL_EXSTYLE, SWP_NOACTIVATE,
    SWP_NOZORDER, SW_RESTORE, SW_SHOWNOACTIVATE, WS_EX_TOOLWINDOW,
};

#[derive(Clone, Debug)]
pub struct WinTopWindow {
    pub hwnd: u64,
    pub title: String,
    pub app_id: String,
    pub pid: u32,
    pub output: Option<String>,
    pub on_virtual: bool,
    pub is_focused: bool,
    pub rect: RECT,
}

fn read_title(hwnd: HWND) -> String {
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

fn monitor_device_name_for_window(hwnd: HWND) -> Option<String> {
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if mon.is_invalid() {
            return None;
        }
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(mon, &mut info.monitorInfo).as_bool() {
            return None;
        }
        let len = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        let name = String::from_utf16_lossy(&info.szDevice[..len]);
        (!name.is_empty()).then_some(name)
    }
}

/// Lists visible top-level windows on the calling thread's active Windows desktop.
pub fn list_top_windows(virtual_displays: &[String]) -> Vec<WinTopWindow> {
    crate::desktop::ensure_dpi_awareness();
    let fg = unsafe { GetForegroundWindow() };
    let shell = unsafe { GetShellWindow() };
    let desk = unsafe { GetDesktopWindow() };

    struct Ctx<'a> {
        fg: HWND,
        shell: HWND,
        desk: HWND,
        virtuals: &'a [String],
        out: Vec<WinTopWindow>,
    }

    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(data.0 as *mut Ctx<'_>) };
        if hwnd.is_invalid() || hwnd == ctx.shell || hwnd == ctx.desk {
            return true.into();
        }
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return true.into();
        }
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return true.into();
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
            return true.into();
        }
        let w = rect.right.saturating_sub(rect.left);
        let h = rect.bottom.saturating_sub(rect.top);
        if w < 48 || h < 32 {
            return true.into();
        }
        let title = read_title(hwnd);
        if title.is_empty() {
            return true.into();
        }
        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        let app_id = read_process_name(pid);
        let output = monitor_device_name_for_window(hwnd);
        let on_virtual = output
            .as_deref()
            .is_some_and(|o| ctx.virtuals.iter().any(|v| v.eq_ignore_ascii_case(o)));
        ctx.out.push(WinTopWindow {
            hwnd: hwnd.0 as usize as u64,
            title,
            app_id,
            pid,
            output,
            on_virtual,
            is_focused: hwnd == ctx.fg,
            rect,
        });
        true.into()
    }

    let mut ctx = Ctx {
        fg,
        shell,
        desk,
        virtuals: virtual_displays,
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM((&mut ctx as *mut Ctx<'_>) as isize));
    }
    ctx.out
}

pub fn snapshot_window_hwnds() -> HashSet<u64> {
    list_top_windows(&[])
        .into_iter()
        .map(|w| w.hwnd)
        .collect()
}

/// Moves a window `hwnd` onto the target display (`\\.\DISPLAYx`) cleanly without stealing focus
/// when `no_focus == true`.
pub fn move_window_to_display(hwnd_raw: u64, target_display: &str, no_focus: bool) -> Result<()> {
    crate::desktop::ensure_dpi_awareness();
    let displays = crate::capture_displays()?;
    let target = displays
        .iter()
        .find(|d| d.device_name.eq_ignore_ascii_case(target_display.trim()))
        .ok_or_else(|| anyhow!("未找到目标 Windows 显示器 `{target_display}`"))?;
    let hwnd = HWND(hwnd_raw as usize as *mut _);
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        anyhow::bail!("窗口句柄 {hwnd_raw} 已失效");
    }

    unsafe {
        if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, if no_focus { SW_SHOWNOACTIVATE } else { SW_RESTORE });
        }
        let mut rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rect);
        let cur_w = rect.right.saturating_sub(rect.left).max(640);
        let cur_h = rect.bottom.saturating_sub(rect.top).max(480);
        let max_w = (target.width as i32).max(640);
        let max_h = (target.height as i32).max(480);
        let dst_w = cur_w.min(max_w);
        let dst_h = cur_h.min(max_h);
        let dst_x = target.left + ((max_w - dst_w) / 2).max(0);
        let dst_y = target.top + ((max_h - dst_h) / 2).max(0);
        let flags = if no_focus {
            SWP_NOACTIVATE | SWP_NOZORDER
        } else {
            SWP_NOZORDER
        };
        SetWindowPos(hwnd, None, dst_x, dst_y, dst_w, dst_h, flags)
            .map_err(|e| anyhow!("SetWindowPos 移动窗口到 {} 失败: {e}", target.device_name))?;
    }
    Ok(())
}

/// Moves every visible top-level window belonging to `pid` onto `target_display` without stealing focus.
pub fn move_pid_windows_to_display(pid: u32, target_display: &str) -> usize {
    if pid == 0 || target_display.trim().is_empty() {
        return 0;
    }
    let mut moved = 0usize;
    for win in list_top_windows(&[]) {
        if win.pid != pid {
            continue;
        }
        if win
            .output
            .as_deref()
            .is_some_and(|o| o.eq_ignore_ascii_case(target_display.trim()))
        {
            continue;
        }
        if move_window_to_display(win.hwnd, target_display, true).is_ok() {
            moved += 1;
        }
    }
    moved
}

/// Moves any newly created top-level windows (not present in `before_hwnds`) onto `target_display`.
pub fn move_new_windows_to_display(before_hwnds: &HashSet<u64>, target_display: &str) -> usize {
    let target = target_display.trim();
    if target.is_empty() {
        return 0;
    }
    let mut moved = 0usize;
    for win in list_top_windows(&[]) {
        if before_hwnds.contains(&win.hwnd) {
            continue;
        }
        if win
            .output
            .as_deref()
            .is_some_and(|o| o.eq_ignore_ascii_case(target))
        {
            moved += 1;
            continue;
        }
        if move_window_to_display(win.hwnd, target, true).is_ok() {
            moved += 1;
        }
    }
    moved
}

pub fn windows_list_json(virtual_displays: &[String]) -> Vec<Value> {
    list_top_windows(virtual_displays)
        .into_iter()
        .map(|w| {
            json!({
                "id": w.hwnd,
                "title": w.title,
                "appId": w.app_id,
                "pid": w.pid,
                "output": w.output,
                "onVirtual": w.on_virtual,
                "isFocused": w.is_focused,
            })
        })
        .collect()
}
