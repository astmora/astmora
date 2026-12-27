//! Native Windows Win32 zero-focus-loss WeChat-style instant-freeze screenshot overlay.
//!
//! Architecture:
//! 1. Captures the entire multi-monitor virtual desktop (`SM_XVIRTUALSCREEN..SM_CYVIRTUALSCREEN`)
//!    via `BitBlt(SRCCOPY | CAPTUREBLT)` into a 32bpp DIB in ~8–15ms BEFORE creating any window,
//!    plus enumerates visible window rects via `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)`
//!    for smart hover window snapping.
//! 2. Creates a single borderless fullscreen popup covering the entire virtual desktop with
//!    `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` and handles `WM_MOUSEACTIVATE =>
//!    MA_NOACTIVATE`, so the active desktop application LITERALLY NEVER loses focus (`WM_KILLFOCUS`
//!    is never sent) before, during, or after screenshot!
//! 3. Installs a scoped `WH_KEYBOARD_LL` hook while open so `Esc`, `Enter`, `Ctrl+C`, `Ctrl+Z`,
//!    `Ctrl+S`, and `C` (color picker) control the overlay cleanly without leaking keys to the
//!    still-focused background app.

use std::{
    cell::RefCell,
    ffi::c_void,
    path::{Path, PathBuf},
    ptr,
    sync::atomic::{AtomicIsize, Ordering},
};

use image::RgbaImage;

use crate::screenshot_engine::{
    apply_mosaic_stroke, apply_resize, bake_and_crop_rgba, compute_toolbar_layout_with_tool,
    draw_arrow, draw_ellipse_outline, draw_polyline, draw_rect_outline, hit_test_selection,
    pick_window_hint, sample_pixel_rgb, save_screenshot_to_pictures, Annotation,
    OverlayOutcomeAction, OverlayResult, RectF, ResizeHandle, ToolKind, ToolbarAction, WindowHint,
    ANNOTATION_PALETTE, HANDLE_HIT_RADIUS,
};

// ---------------------------------------------------------------------------
// Minimal Win32 FFI bindings (user32, gdi32, dwmapi, kernel32)
// ---------------------------------------------------------------------------

const SM_XVIRTUALSCREEN: i32 = 76;
const SM_YVIRTUALSCREEN: i32 = 77;
const SM_CXVIRTUALSCREEN: i32 = 78;
const SM_CYVIRTUALSCREEN: i32 = 79;

const SRCCOPY: u32 = 0x00CC_0020;
const CAPTUREBLT: u32 = 0x4000_0000;
const BI_RGB: u32 = 0;
const DIB_RGB_COLORS: u32 = 0;

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOPMOST: u32 = 0x0000_0008;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const SW_SHOWNOACTIVATE: i32 = 4;

const CS_DBLCLKS: u32 = 0x0008;
const TRANSPARENT_BK: i32 = 1;
const NULL_BRUSH: i32 = 5;
const NULL_PEN: i32 = 8;

const WM_DESTROY: u32 = 0x0002;
const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_SETCURSOR: u32 = 0x0020;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const WM_KEYDOWN: u32 = 0x0100;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_APP_HOTKEY: u32 = 0x8001;

const MA_NOACTIVATE: isize = 3;
const HTCLIENT: isize = 1;

const WH_KEYBOARD_LL: i32 = 13;
const VK_RETURN: u32 = 0x0D;
const VK_CONTROL: i32 = 0x11;
const VK_ESCAPE: u32 = 0x1B;
const VK_C: u32 = 0x43;
const VK_S: u32 = 0x53;
const VK_Z: u32 = 0x5A;

const IDC_ARROW: usize = 32512;
const IDC_CROSS: usize = 32515;
const IDC_SIZENWSE: usize = 32642;
const IDC_SIZENESW: usize = 32643;
const IDC_SIZEWE: usize = 32644;
const IDC_SIZENS: usize = 32645;
const IDC_SIZEALL: usize = 32646;
const IDC_HAND: usize = 32649;

const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
const DWMWA_CLOAKED: u32 = 14;

const DT_CENTER: u32 = 0x0000_0001;
const DT_VCENTER: u32 = 0x0000_0004;
const DT_SINGLELINE: u32 = 0x0000_0020;
const DT_NOPREFIX: u32 = 0x0000_0800;

const CLEARTYPE_QUALITY: u32 = 5;
const FW_NORMAL: i32 = 400;
const FW_BOLD: i32 = 700;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: Point,
}

#[repr(C)]
struct PaintStruct {
    hdc: *mut c_void,
    f_erase: i32,
    rc_paint: WinRect,
    f_restore: i32,
    f_inc_update: i32,
    rgb_reserved: [u8; 32],
}

#[repr(C)]
struct WndClassExW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: WndProc,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: *mut c_void,
    h_icon: *mut c_void,
    h_cursor: *mut c_void,
    hbr_background: *mut c_void,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BitmapInfo {
    bmi_header: BitmapInfoHeader,
    bmi_colors: [u32; 1],
}

#[repr(C)]
struct KbdLlHookStruct {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    dw_extra_info: usize,
}

type WndProc = unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize;
type EnumWindowsProc = unsafe extern "system" fn(*mut c_void, isize) -> i32;
type HookProc = unsafe extern "system" fn(i32, usize, isize) -> isize;

#[allow(clashing_extern_declarations)]
#[link(name = "user32")]
unsafe extern "system" {
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetDC(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
    fn RegisterClassExW(wc: *const WndClassExW) -> u16;
    fn UnregisterClassW(class_name: *const u16, h_instance: *mut c_void) -> i32;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: *mut c_void,
        menu: *mut c_void,
        instance: *mut c_void,
        param: *mut c_void,
    ) -> *mut c_void;
    fn ShowWindow(hwnd: *mut c_void, cmd_show: i32) -> i32;
    fn DestroyWindow(hwnd: *mut c_void) -> i32;
    fn DefWindowProcW(hwnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> isize;
    fn InvalidateRect(hwnd: *mut c_void, rect: *const WinRect, erase: i32) -> i32;
    fn BeginPaint(hwnd: *mut c_void, ps: *mut PaintStruct) -> *mut c_void;
    fn EndPaint(hwnd: *mut c_void, ps: *const PaintStruct) -> i32;
    fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn PostQuitMessage(exit_code: i32);
    fn PostMessageW(hwnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> i32;
    fn SetCapture(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseCapture() -> i32;
    fn LoadCursorW(h_instance: *mut c_void, cursor_name: *const u16) -> *mut c_void;
    fn SetCursor(h_cursor: *mut c_void) -> *mut c_void;
    fn GetCursorPos(pt: *mut Point) -> i32;
    fn EnumWindows(lp_enum_func: EnumWindowsProc, l_param: isize) -> i32;
    fn IsWindowVisible(hwnd: *mut c_void) -> i32;
    fn IsIconic(hwnd: *mut c_void) -> i32;
    fn GetWindowRect(hwnd: *mut c_void, rect: *mut WinRect) -> i32;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, pid: *mut u32) -> u32;
    fn SetWindowsHookExW(id_hook: i32, lpfn: HookProc, hmod: *mut c_void, thread_id: u32) -> *mut c_void;
    fn UnhookWindowsHookEx(hhk: *mut c_void) -> i32;
    fn CallNextHookEx(hhk: *mut c_void, n_code: i32, w_param: usize, l_param: isize) -> isize;
    fn GetAsyncKeyState(vkey: i32) -> i16;
    fn DrawTextW(hdc: *mut c_void, text: *const u16, count: i32, rect: *mut WinRect, format: u32) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn CreateDIBSection(
        hdc: *mut c_void,
        pbmi: *const BitmapInfo,
        usage: u32,
        ppv_bits: *mut *mut c_void,
        h_section: *mut c_void,
        offset: u32,
    ) -> *mut c_void;
    fn SelectObject(hdc: *mut c_void, h: *mut c_void) -> *mut c_void;
    fn DeleteObject(h: *mut c_void) -> i32;
    fn BitBlt(
        hdc_dest: *mut c_void,
        x_dest: i32,
        y_dest: i32,
        w: i32,
        h: i32,
        hdc_src: *mut c_void,
        x_src: i32,
        y_src: i32,
        rop: u32,
    ) -> i32;
    fn CreateSolidBrush(color: u32) -> *mut c_void;
    fn CreatePen(style: i32, width: i32, color: u32) -> *mut c_void;
    fn GetStockObject(i: i32) -> *mut c_void;
    fn RoundRect(
        hdc: *mut c_void,
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        width: i32,
        height: i32,
    ) -> i32;
    fn Ellipse(hdc: *mut c_void, left: i32, top: i32, right: i32, bottom: i32) -> i32;
    fn Polygon(hdc: *mut c_void, apt: *const Point, cpt: i32) -> i32;
    fn MoveToEx(hdc: *mut c_void, x: i32, y: i32, lppt: *mut Point) -> i32;
    fn LineTo(hdc: *mut c_void, x: i32, y: i32) -> i32;
    fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
    fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_and_family: u32,
        face_name: *const u16,
    ) -> *mut c_void;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmGetWindowAttribute(
        hwnd: *mut c_void,
        attr: u32,
        pv_attr: *mut c_void,
        cb_attr: u32,
    ) -> i32;
    fn DwmFlush() -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(module_name: *const u16) -> *mut c_void;
    fn GetCurrentProcessId() -> u32;
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[inline]
const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

/// Flushes one DWM composition frame (~16ms) after hiding a floating window so the snapshot
/// never catches stale window remnants.
pub fn flush_dwm_frame() {
    unsafe {
        let _ = DwmFlush();
    }
}

// ---------------------------------------------------------------------------
// Instant Virtual Desktop Capture & Window Hint Enumeration
// ---------------------------------------------------------------------------

struct VirtualSnapshot {
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
    frozen_bgra: Vec<u8>,
    dimmed_bgra: Vec<u8>,
    rgba: RgbaImage,
    hints: Vec<WindowHint>,
}

struct EnumContext {
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
    self_pid: u32,
    hints: Vec<WindowHint>,
}

unsafe extern "system" fn enum_windows_cb(hwnd: *mut c_void, l_param: isize) -> i32 {
    let ctx = unsafe { &mut *(l_param as *mut EnumContext) };
    if unsafe { IsWindowVisible(hwnd) } == 0 || unsafe { IsIconic(hwnd) } != 0 {
        return 1;
    }
    let mut pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    // Ignore our own overlay windows if any; user may still screenshot other Astmora windows
    // via freeform drag.
    let mut cloaked: u32 = 0;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
    };
    if hr == 0 && cloaked != 0 {
        return 1;
    }

    let mut rect = WinRect::default();
    let got_dwm = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut WinRect as *mut c_void,
            std::mem::size_of::<WinRect>() as u32,
        ) == 0
    };
    if !got_dwm && unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return 1;
    }

    let x0 = (rect.left - ctx.vx).clamp(0, ctx.vw);
    let y0 = (rect.top - ctx.vy).clamp(0, ctx.vh);
    let x1 = (rect.right - ctx.vx).clamp(0, ctx.vw);
    let y1 = (rect.bottom - ctx.vy).clamp(0, ctx.vh);
    let w = x1 - x0;
    let h = y1 - y0;
    // Skip tiny invisible helper windows and the entire desktop background window
    if w >= 24 && h >= 24 && !(w >= ctx.vw && h >= ctx.vh) && (pid != ctx.self_pid || w > 420) {
        ctx.hints.push(WindowHint {
            rect: RectF::new(f64::from(x0), f64::from(y0), f64::from(w), f64::from(h)),
            title: String::new(),
        });
    }
    1
}

fn capture_virtual_desktop_instant() -> Result<VirtualSnapshot, String> {
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
    if vw <= 0 || vh <= 0 {
        return Err("未检测到可用的 Windows 显示器".into());
    }

    let screen_dc = unsafe { GetDC(ptr::null_mut()) };
    if screen_dc.is_null() {
        return Err("获取屏幕设备上下文失败".into());
    }
    let mem_dc = unsafe { CreateCompatibleDC(screen_dc) };
    if mem_dc.is_null() {
        unsafe { ReleaseDC(ptr::null_mut(), screen_dc) };
        return Err("创建兼容内存上下文失败".into());
    }

    let bmi = BitmapInfo {
        bmi_header: BitmapInfoHeader {
            bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            bi_width: vw,
            bi_height: -vh, // top-down DIB
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: BI_RGB,
            ..Default::default()
        },
        bmi_colors: [0],
    };

    let mut bits_ptr: *mut c_void = ptr::null_mut();
    let hbm = unsafe {
        CreateDIBSection(
            screen_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            ptr::null_mut(),
            0,
        )
    };
    if hbm.is_null() || bits_ptr.is_null() {
        unsafe {
            DeleteDC(mem_dc);
            ReleaseDC(ptr::null_mut(), screen_dc);
        }
        return Err("创建屏幕快照 DIB 失败".into());
    }

    let old = unsafe { SelectObject(mem_dc, hbm) };
    let ok = unsafe { BitBlt(mem_dc, 0, 0, vw, vh, screen_dc, vx, vy, SRCCOPY | CAPTUREBLT) };
    let byte_len = (vw as usize) * (vh as usize) * 4;
    let frozen_bgra = if ok != 0 {
        unsafe { std::slice::from_raw_parts(bits_ptr as *const u8, byte_len).to_vec() }
    } else {
        Vec::new()
    };

    unsafe {
        SelectObject(mem_dc, old);
        DeleteObject(hbm);
        DeleteDC(mem_dc);
        ReleaseDC(ptr::null_mut(), screen_dc);
    }

    if frozen_bgra.is_empty() {
        return Err("捕获 Windows 屏幕快照失败".into());
    }

    // Build pre-dimmed 56% brightness background + RGBA image in a single tight pass!
    let mut dimmed_bgra = vec![0u8; byte_len];
    let mut rgba_bytes = vec![0u8; byte_len];
    for (idx, px) in frozen_bgra.chunks_exact(4).enumerate() {
        let o = idx * 4;
        let b = px[0];
        let g = px[1];
        let r = px[2];
        dimmed_bgra[o] = ((u16::from(b) * 143) >> 8) as u8;
        dimmed_bgra[o + 1] = ((u16::from(g) * 143) >> 8) as u8;
        dimmed_bgra[o + 2] = ((u16::from(r) * 143) >> 8) as u8;
        dimmed_bgra[o + 3] = 255;

        rgba_bytes[o] = r;
        rgba_bytes[o + 1] = g;
        rgba_bytes[o + 2] = b;
        rgba_bytes[o + 3] = 255;
    }
    let rgba = RgbaImage::from_raw(vw as u32, vh as u32, rgba_bytes)
        .ok_or_else(|| "构建快照像素缓冲失败".to_string())?;

    let mut enum_ctx = EnumContext {
        vx,
        vy,
        vw,
        vh,
        self_pid: unsafe { GetCurrentProcessId() },
        hints: Vec::new(),
    };
    unsafe {
        EnumWindows(enum_windows_cb, &mut enum_ctx as *mut EnumContext as isize);
    }

    Ok(VirtualSnapshot {
        vx,
        vy,
        vw,
        vh,
        frozen_bgra,
        dimmed_bgra,
        rgba,
        hints: enum_ctx.hints,
    })
}

// ---------------------------------------------------------------------------
// Scoped WH_KEYBOARD_LL hook (zero-focus shortcut interception)
// ---------------------------------------------------------------------------

static ACTIVE_OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);

const HK_ESC: usize = 1;
const HK_ENTER: usize = 2;
const HK_UNDO: usize = 3;
const HK_COPY: usize = 4;
const HK_SAVE: usize = 5;
const HK_COLOR: usize = 6;

unsafe extern "system" fn ll_screenshot_kbd_proc(
    n_code: i32,
    w_param: usize,
    l_param: isize,
) -> isize {
    if n_code >= 0 && (w_param == WM_KEYDOWN as usize || w_param == WM_SYSKEYDOWN as usize) {
        let hwnd = ACTIVE_OVERLAY_HWND.load(Ordering::Acquire) as *mut c_void;
        if !hwnd.is_null() {
            let kb = unsafe { &*(l_param as *const KbdLlHookStruct) };
            let ctrl = (unsafe { GetAsyncKeyState(VK_CONTROL) } as u16 & 0x8000) != 0;
            let action = match kb.vk_code {
                VK_ESCAPE => Some(HK_ESC),
                VK_RETURN => Some(HK_ENTER),
                VK_Z if ctrl => Some(HK_UNDO),
                VK_C if ctrl => Some(HK_COPY),
                VK_S if ctrl => Some(HK_SAVE),
                VK_C if !ctrl => Some(HK_COLOR),
                _ => None,
            };
            if let Some(code) = action {
                unsafe { PostMessageW(hwnd, WM_APP_HOTKEY, code, 0) };
                return 1; // Swallow key so it never leaks to the still-focused background app!
            }
        }
    }
    unsafe { CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param) }
}

// ---------------------------------------------------------------------------
// Interactive Overlay State & Double-Buffered GDI Painting
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum DragMode {
    None,
    Creating { start_x: f64, start_y: f64 },
    Adjusting { handle: ResizeHandle, orig: RectF, start_x: f64, start_y: f64 },
    DrawingRect { start_x: f64, start_y: f64, cur_x: f64, cur_y: f64 },
    DrawingEllipse { start_x: f64, start_y: f64, cur_x: f64, cur_y: f64 },
    DrawingArrow { start_x: f64, start_y: f64, cur_x: f64, cur_y: f64 },
    DrawingBrush { points: Vec<(f64, f64)> },
    DrawingMosaic { points: Vec<(f64, f64)> },
}

struct BackBuffer {
    hdc: *mut c_void,
    hbm: *mut c_void,
    old_obj: *mut c_void,
    bits: *mut u8,
    font_ui: *mut c_void,
    font_bold: *mut c_void,
    font_mono: *mut c_void,
}

impl BackBuffer {
    fn new(w: i32, h: i32) -> Result<Self, String> {
        let screen_dc = unsafe { GetDC(ptr::null_mut()) };
        let hdc = unsafe { CreateCompatibleDC(screen_dc) };
        let bmi = BitmapInfo {
            bmi_header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: w,
                bi_height: -h,
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: BI_RGB,
                ..Default::default()
            },
            bmi_colors: [0],
        };
        let mut bits: *mut c_void = ptr::null_mut();
        let hbm = unsafe {
            CreateDIBSection(screen_dc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0)
        };
        unsafe { ReleaseDC(ptr::null_mut(), screen_dc) };
        if hdc.is_null() || hbm.is_null() || bits.is_null() {
            if !hbm.is_null() {
                unsafe { DeleteObject(hbm) };
            }
            if !hdc.is_null() {
                unsafe { DeleteDC(hdc) };
            }
            return Err("创建截图双缓冲失败".into());
        }
        let old_obj = unsafe { SelectObject(hdc, hbm) };
        let ui_face = to_wide("Microsoft YaHei UI");
        let mono_face = to_wide("Consolas");
        let font_ui = unsafe {
            CreateFontW(
                -14, 0, 0, 0, FW_NORMAL, 0, 0, 0, 1, 0, 0, CLEARTYPE_QUALITY, 0, ui_face.as_ptr(),
            )
        };
        let font_bold = unsafe {
            CreateFontW(
                -13, 0, 0, 0, FW_BOLD, 0, 0, 0, 1, 0, 0, CLEARTYPE_QUALITY, 0, ui_face.as_ptr(),
            )
        };
        let font_mono = unsafe {
            CreateFontW(
                -13, 0, 0, 0, FW_BOLD, 0, 0, 0, 1, 0, 0, CLEARTYPE_QUALITY, 0, mono_face.as_ptr(),
            )
        };
        Ok(Self {
            hdc,
            hbm,
            old_obj,
            bits: bits as *mut u8,
            font_ui,
            font_bold,
            font_mono,
        })
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_obj);
            if !self.font_ui.is_null() {
                DeleteObject(self.font_ui);
            }
            if !self.font_bold.is_null() {
                DeleteObject(self.font_bold);
            }
            if !self.font_mono.is_null() {
                DeleteObject(self.font_mono);
            }
            DeleteObject(self.hbm);
            DeleteDC(self.hdc);
        }
    }
}

struct OverlayState {
    snap: VirtualSnapshot,
    back: BackBuffer,
    output_path: PathBuf,
    pointer_x: f64,
    pointer_y: f64,
    selection: Option<RectF>,
    hovered_window: Option<RectF>,
    hovered_toolbar: Option<ToolbarAction>,
    active_tool: ToolKind,
    color_idx: usize,
    annotations: Vec<Annotation>,
    drag: DragMode,
    cursor_id: usize,
    finished: bool,
    result: Option<Result<OverlayResult, String>>,
}

impl OverlayState {
    fn current_color(&self) -> [u8; 4] {
        ANNOTATION_PALETTE[self.color_idx.min(ANNOTATION_PALETTE.len() - 1)]
    }
}

thread_local! {
    static WIN_OVERLAY_STATE: RefCell<Option<OverlayState>> = const { RefCell::new(None) };
}

fn fill_gdi_round_rect(
    hdc: *mut c_void,
    r: RectF,
    radius: i32,
    fill_color: u32,
    border_color: Option<u32>,
) {
    unsafe {
        let brush = CreateSolidBrush(fill_color);
        let pen = match border_color {
            Some(c) => CreatePen(0, 1, c),
            None => GetStockObject(NULL_PEN),
        };
        let old_b = SelectObject(hdc, brush);
        let old_p = SelectObject(hdc, pen);
        RoundRect(
            hdc,
            r.x.round() as i32,
            r.y.round() as i32,
            r.right().round() as i32,
            r.bottom().round() as i32,
            radius * 2,
            radius * 2,
        );
        SelectObject(hdc, old_b);
        SelectObject(hdc, old_p);
        DeleteObject(brush);
        if border_color.is_some() {
            DeleteObject(pen);
        }
    }
}

fn draw_gdi_text(hdc: *mut c_void, font: *mut c_void, r: RectF, text: &str, color: u32) {
    let wide = to_wide(text);
    let mut rc = WinRect {
        left: r.x.round() as i32,
        top: r.y.round() as i32,
        right: r.right().round() as i32,
        bottom: r.bottom().round() as i32,
    };
    unsafe {
        let old_f = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT_BK);
        SetTextColor(hdc, color);
        DrawTextW(
            hdc,
            wide.as_ptr(),
            (wide.len().saturating_sub(1)) as i32,
            &mut rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, old_f);
    }
}

fn draw_gdi_toolbar_icon(
    hdc: *mut c_void,
    font_bold: *mut c_void,
    action: ToolbarAction,
    rect: RectF,
    color: u32,
) {
    let cx = (rect.x + rect.w * 0.5).round() as i32;
    let cy = (rect.y + rect.h * 0.5).round() as i32;
    unsafe {
        let pen = CreatePen(0, 2, color);
        let brush = CreateSolidBrush(color);
        let null_b = GetStockObject(NULL_BRUSH);
        let null_p = GetStockObject(NULL_PEN);
        let old_p = SelectObject(hdc, pen);
        let old_b = SelectObject(hdc, null_b);

        match action {
            ToolbarAction::Tool(ToolKind::Rect) => {
                RoundRect(hdc, cx - 7, cy - 5, cx + 7, cy + 5, 3, 3);
            }
            ToolbarAction::Tool(ToolKind::Ellipse) => {
                Ellipse(hdc, cx - 6, cy - 6, cx + 6, cy + 6);
            }
            ToolbarAction::Tool(ToolKind::Arrow) => {
                MoveToEx(hdc, cx - 6, cy + 6, ptr::null_mut());
                LineTo(hdc, cx + 4, cy - 4);
                SelectObject(hdc, null_p);
                SelectObject(hdc, brush);
                let tri = [
                    Point { x: cx + 7, y: cy - 7 },
                    Point { x: cx + 1, y: cy - 6 },
                    Point { x: cx + 6, y: cy - 1 },
                ];
                Polygon(hdc, tri.as_ptr(), 3);
            }
            ToolbarAction::Tool(ToolKind::Brush) => {
                let pts = [
                    Point { x: cx - 6, y: cy + 6 },
                    Point { x: cx - 4, y: cy + 1 },
                    Point { x: cx + 3, y: cy - 6 },
                    Point { x: cx + 6, y: cy - 3 },
                    Point { x: cx - 1, y: cy + 4 },
                ];
                Polygon(hdc, pts.as_ptr(), 5);
            }
            ToolbarAction::Tool(ToolKind::Mosaic) => {
                SelectObject(hdc, null_p);
                SelectObject(hdc, brush);
                let cell = 4;
                let step = 5;
                let sx = cx - 7;
                let sy = cy - 7;
                for row in 0..3 {
                    for col in 0..3 {
                        if (row + col) % 2 == 0 {
                            RoundRect(
                                hdc,
                                sx + col * step,
                                sy + row * step,
                                sx + col * step + cell,
                                sy + row * step + cell,
                                1,
                                1,
                            );
                        }
                    }
                }
            }
            ToolbarAction::Undo => {
                MoveToEx(hdc, cx - 5, cy - 2, ptr::null_mut());
                LineTo(hdc, cx + 3, cy - 2);
                LineTo(hdc, cx + 6, cy + 1);
                LineTo(hdc, cx + 6, cy + 4);
                LineTo(hdc, cx + 3, cy + 6);
                LineTo(hdc, cx - 2, cy + 6);
                MoveToEx(hdc, cx - 2, cy - 5, ptr::null_mut());
                LineTo(hdc, cx - 6, cy - 2);
                LineTo(hdc, cx - 2, cy + 1);
            }
            ToolbarAction::Save => {
                MoveToEx(hdc, cx, cy - 6, ptr::null_mut());
                LineTo(hdc, cx, cy + 2);
                MoveToEx(hdc, cx - 4, cy - 1, ptr::null_mut());
                LineTo(hdc, cx, cy + 3);
                LineTo(hdc, cx + 4, cy - 1);
                MoveToEx(hdc, cx - 6, cy + 2, ptr::null_mut());
                LineTo(hdc, cx - 6, cy + 6);
                LineTo(hdc, cx + 6, cy + 6);
                LineTo(hdc, cx + 6, cy + 2);
            }
            ToolbarAction::SendToAi => {
                SelectObject(hdc, null_p);
                SelectObject(hdc, brush);
                let sx = (rect.x + 13.0).round() as i32;
                let star = [
                    Point { x: sx, y: cy - 5 },
                    Point { x: sx + 2, y: cy - 2 },
                    Point { x: sx + 5, y: cy },
                    Point { x: sx + 2, y: cy + 2 },
                    Point { x: sx, y: cy + 5 },
                    Point { x: sx - 2, y: cy + 2 },
                    Point { x: sx - 5, y: cy },
                    Point { x: sx - 2, y: cy - 2 },
                ];
                Polygon(hdc, star.as_ptr(), 8);
                draw_gdi_text(
                    hdc,
                    font_bold,
                    RectF::new(rect.x + 20.0, rect.y, rect.w - 22.0, rect.h),
                    "AI",
                    color,
                );
            }
            ToolbarAction::Cancel => {
                MoveToEx(hdc, cx - 5, cy - 5, ptr::null_mut());
                LineTo(hdc, cx + 5, cy + 5);
                MoveToEx(hdc, cx + 5, cy - 5, ptr::null_mut());
                LineTo(hdc, cx - 5, cy + 5);
            }
            ToolbarAction::Complete => {
                let kx = (rect.x + 12.0).round() as i32;
                MoveToEx(hdc, kx - 4, cy, ptr::null_mut());
                LineTo(hdc, kx - 1, cy + 3);
                LineTo(hdc, kx + 5, cy - 3);
                draw_gdi_text(
                    hdc,
                    font_bold,
                    RectF::new(rect.x + 18.0, rect.y, rect.w - 20.0, rect.h),
                    "完成",
                    color,
                );
            }
            ToolbarAction::Tool(ToolKind::Select) | ToolbarAction::Color(_) => {}
        }

        SelectObject(hdc, old_p);
        SelectObject(hdc, old_b);
        DeleteObject(pen);
        DeleteObject(brush);
    }
}

fn blit_bgra_region(dst: &mut [u8], src: &[u8], stride: usize, x0: usize, y0: usize, x1: usize, y1: usize) {
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let copy_bytes = (x1 - x0) * 4;
    for y in y0..y1 {
        let off = y * stride + x0 * 4;
        dst[off..off + copy_bytes].copy_from_slice(&src[off..off + copy_bytes]);
    }
}

fn render_overlay_frame(st: &mut OverlayState) {
    let vw = st.snap.vw as usize;
    let vh = st.snap.vh as usize;
    let stride = vw * 4;
    let total_bytes = stride * vh;
    let frame = unsafe { std::slice::from_raw_parts_mut(st.back.bits, total_bytes) };

    // 1. Copy pre-dimmed desktop
    frame.copy_from_slice(&st.snap.dimmed_bgra);

    let has_sel = st.selection.is_some_and(RectF::is_valid);
    let cutout = if has_sel {
        st.selection.map(RectF::normalized)
    } else {
        st.hovered_window
    };

    // 2. Restore bright crisp pixels inside cutout (and bake live annotations into cutout!)
    if let Some(r) = cutout {
        let x0 = (r.x.floor().max(0.0) as usize).min(vw);
        let y0 = (r.y.floor().max(0.0) as usize).min(vh);
        let x1 = (r.right().ceil().max(0.0) as usize).min(vw);
        let y1 = (r.bottom().ceil().max(0.0) as usize).min(vh);

        let has_live_ann = has_sel
            && (!st.annotations.is_empty()
                || matches!(
                    st.drag,
                    DragMode::DrawingRect { .. }
                        | DragMode::DrawingEllipse { .. }
                        | DragMode::DrawingArrow { .. }
                        | DragMode::DrawingBrush { .. }
                        | DragMode::DrawingMosaic { .. }
                ));

        if !has_live_ann {
            blit_bgra_region(frame, &st.snap.frozen_bgra, stride, x0, y0, x1, y1);
        } else if x1 > x0 && y1 > y0 {
            let cw = (x1 - x0) as u32;
            let ch = (y1 - y0) as u32;
            let mut sub =
                image::imageops::crop_imm(&st.snap.rgba, x0 as u32, y0 as u32, cw, ch).to_image();
            let ox = x0 as f64;
            let oy = y0 as f64;

            let render_ann = |img: &mut RgbaImage, ann: &Annotation| match ann {
                Annotation::Mosaic {
                    points,
                    radius,
                    block_size,
                } => {
                    let pts: Vec<(f64, f64)> = points.iter().map(|&(x, y)| (x - ox, y - oy)).collect();
                    apply_mosaic_stroke(img, &pts, *radius, *block_size);
                }
                Annotation::Rect {
                    rect,
                    color,
                    stroke,
                } => {
                    let nr = rect.normalized();
                    draw_rect_outline(
                        img,
                        nr.x - ox,
                        nr.y - oy,
                        nr.right() - ox,
                        nr.bottom() - oy,
                        *stroke,
                        *color,
                    );
                }
                Annotation::Ellipse {
                    rect,
                    color,
                    stroke,
                } => {
                    let nr = rect.normalized();
                    draw_ellipse_outline(
                        img,
                        nr.x - ox,
                        nr.y - oy,
                        nr.right() - ox,
                        nr.bottom() - oy,
                        *stroke,
                        *color,
                    );
                }
                Annotation::Arrow {
                    x0: ax0,
                    y0: ay0,
                    x1: ax1,
                    y1: ay1,
                    color,
                    stroke,
                } => draw_arrow(img, ax0 - ox, ay0 - oy, ax1 - ox, ay1 - oy, *stroke, *color),
                Annotation::Brush {
                    points,
                    color,
                    stroke,
                } => {
                    let pts: Vec<(f64, f64)> = points.iter().map(|&(x, y)| (x - ox, y - oy)).collect();
                    draw_polyline(img, &pts, *stroke, *color);
                }
            };

            let draw_color = st.current_color();
            for ann in &st.annotations {
                render_ann(&mut sub, ann);
            }
            match &st.drag {
                DragMode::DrawingRect {
                    start_x,
                    start_y,
                    cur_x,
                    cur_y,
                } => render_ann(
                    &mut sub,
                    &Annotation::Rect {
                        rect: RectF::from_points(*start_x, *start_y, *cur_x, *cur_y),
                        color: draw_color,
                        stroke: 3.0,
                    },
                ),
                DragMode::DrawingEllipse {
                    start_x,
                    start_y,
                    cur_x,
                    cur_y,
                } => render_ann(
                    &mut sub,
                    &Annotation::Ellipse {
                        rect: RectF::from_points(*start_x, *start_y, *cur_x, *cur_y),
                        color: draw_color,
                        stroke: 3.0,
                    },
                ),
                DragMode::DrawingArrow {
                    start_x,
                    start_y,
                    cur_x,
                    cur_y,
                } => render_ann(
                    &mut sub,
                    &Annotation::Arrow {
                        x0: *start_x,
                        y0: *start_y,
                        x1: *cur_x,
                        y1: *cur_y,
                        color: draw_color,
                        stroke: 3.0,
                    },
                ),
                DragMode::DrawingBrush { points } => render_ann(
                    &mut sub,
                    &Annotation::Brush {
                        points: points.clone(),
                        color: draw_color,
                        stroke: 3.5,
                    },
                ),
                DragMode::DrawingMosaic { points } => render_ann(
                    &mut sub,
                    &Annotation::Mosaic {
                        points: points.clone(),
                        radius: 13.0,
                        block_size: 12,
                    },
                ),
                _ => {}
            }

            let raw = sub.as_raw();
            for row in 0..(ch as usize) {
                let dst_off = (y0 + row) * stride + x0 * 4;
                let src_off = row * (cw as usize) * 4;
                for col in 0..(cw as usize) {
                    let d = dst_off + col * 4;
                    let s = src_off + col * 4;
                    frame[d] = raw[s + 2];
                    frame[d + 1] = raw[s + 1];
                    frame[d + 2] = raw[s];
                    frame[d + 3] = 255;
                }
            }
        }
    }

    // 3. Draw 4x Pixel Magnifier Loupe pixels directly into DIB when hovering or resizing
    let show_loupe = !has_sel
        || matches!(st.drag, DragMode::Creating { .. } | DragMode::Adjusting { .. });
    let mut loupe_box: Option<RectF> = None;
    if show_loupe {
        let lw = 132i32;
        let preview_h = 96i32;
        let footer_h = 40i32;
        let total_h = preview_h + footer_h;
        let px = st.pointer_x.round() as i32;
        let py = st.pointer_y.round() as i32;
        let mut lx = px + 22;
        let mut ly = py + 22;
        if lx + lw > st.snap.vw - 10 {
            lx = (px - lw - 22).max(10);
        }
        if ly + total_h > st.snap.vh - 10 {
            ly = (py - total_h - 22).max(10);
        }
        loupe_box = Some(RectF::new(
            f64::from(lx),
            f64::from(ly),
            f64::from(lw),
            f64::from(total_h),
        ));

        let zoom = 4i32;
        let half_w = lw / 2;
        let half_h = preview_h / 2;
        for dy in 2..(preview_h - 2) {
            let sy = (py + (dy - half_h).div_euclid(zoom)).clamp(0, st.snap.vh - 1) as usize;
            let ty = (ly + dy).clamp(0, st.snap.vh - 1) as usize;
            for dx in 2..(lw - 2) {
                let sx = (px + (dx - half_w).div_euclid(zoom)).clamp(0, st.snap.vw - 1) as usize;
                let tx = (lx + dx).clamp(0, st.snap.vw - 1) as usize;
                let s = sy * stride + sx * 4;
                let d = ty * stride + tx * 4;
                frame[d..d + 4].copy_from_slice(&st.snap.frozen_bgra[s..s + 4]);
            }
        }
    }

    // 4. Vector UI chrome via GDI on the backbuffer HDC
    let hdc = st.back.hdc;

    if !has_sel {
        let hint = if st.hovered_window.is_some() {
            "画面已冻结 · 单击选窗口 · 拖拽自由框选 · 右键 / Esc 取消"
        } else {
            "画面已冻结 · 拖拽框选截图区域 · C 吸色 · 右键 / Esc 取消"
        };
        let pw = 420.0;
        let ph = 30.0;
        let pill = RectF::new((f64::from(st.snap.vw) - pw) * 0.5, 16.0, pw, ph);
        fill_gdi_round_rect(hdc, pill, 14, rgb(15, 20, 32), Some(rgb(56, 189, 248)));
        draw_gdi_text(hdc, st.back.font_ui, pill, hint, rgb(242, 247, 255));
    }

    if let Some(r) = cutout {
        // Crisp ice-cyan selection border
        unsafe {
            let null_b = GetStockObject(NULL_BRUSH);
            let old_b = SelectObject(hdc, null_b);
            let pen = CreatePen(0, 2, rgb(56, 189, 248));
            let old_p = SelectObject(hdc, pen);
            RoundRect(
                hdc,
                r.x.round() as i32,
                r.y.round() as i32,
                r.right().round() as i32,
                r.bottom().round() as i32,
                0,
                0,
            );
            SelectObject(hdc, old_p);
            SelectObject(hdc, old_b);
            DeleteObject(pen);
        }

        // 8 resize handles
        if has_sel && st.active_tool == ToolKind::Select {
            for (_, hx, hy) in r.handle_points() {
                fill_gdi_round_rect(
                    hdc,
                    RectF::new(hx - 4.5, hy - 4.5, 9.0, 9.0),
                    4,
                    rgb(255, 255, 255),
                    Some(rgb(56, 189, 248)),
                );
            }
        }

        // Dimension pill
        let dim = format!("{} × {}", r.w.round().max(1.0) as u32, r.h.round().max(1.0) as u32);
        let dw = 92.0;
        let dh = 24.0;
        let dx = r.x.clamp(8.0, (f64::from(st.snap.vw) - dw - 8.0).max(8.0));
        let dy = if r.y >= dh + 10.0 { r.y - dh - 6.0 } else { r.y + 6.0 };
        let dim_rect = RectF::new(dx, dy, dw, dh);
        fill_gdi_round_rect(hdc, dim_rect, 6, rgb(15, 20, 32), Some(rgb(52, 66, 88)));
        draw_gdi_text(hdc, st.back.font_mono, dim_rect, &dim, rgb(245, 248, 255));

        // Floating WeChat-style toolbar (pure vector icons + 5-color palette)
        let dragging_box =
            matches!(st.drag, DragMode::Creating { .. } | DragMode::Adjusting { .. });
        if has_sel && !dragging_box {
            let layout = compute_toolbar_layout_with_tool(
                r,
                f64::from(st.snap.vw),
                f64::from(st.snap.vh),
                st.active_tool,
            );
            fill_gdi_round_rect(
                hdc,
                layout.bar_rect,
                12,
                rgb(16, 22, 34),
                Some(rgb(64, 80, 106)),
            );

            unsafe {
                let pen = CreatePen(0, 1, rgb(64, 78, 102));
                let old_p = SelectObject(hdc, pen);
                MoveToEx(
                    hdc,
                    layout.divider_x.round() as i32,
                    (layout.bar_rect.y + 9.0).round() as i32,
                    ptr::null_mut(),
                );
                LineTo(
                    hdc,
                    layout.divider_x.round() as i32,
                    (layout.bar_rect.bottom() - 9.0).round() as i32,
                );
                SelectObject(hdc, old_p);
                DeleteObject(pen);
            }

            for btn in &layout.buttons {
                let is_hov = st.hovered_toolbar == Some(btn.action);
                let is_sel_tool =
                    matches!(btn.action, ToolbarAction::Tool(t) if t == st.active_tool);
                let undo_disabled =
                    btn.action == ToolbarAction::Undo && st.annotations.is_empty();

                if btn.accent {
                    let bg = if is_hov { rgb(14, 210, 112) } else { rgb(7, 193, 96) };
                    fill_gdi_round_rect(hdc, btn.rect, 8, bg, None);
                    draw_gdi_toolbar_icon(hdc, st.back.font_bold, btn.action, btn.rect, rgb(255, 255, 255));
                } else if btn.ai_accent {
                    let bg = if is_hov { rgb(26, 78, 108) } else { rgb(20, 50, 74) };
                    fill_gdi_round_rect(hdc, btn.rect, 8, bg, Some(rgb(56, 189, 248)));
                    draw_gdi_toolbar_icon(hdc, st.back.font_bold, btn.action, btn.rect, rgb(132, 222, 255));
                } else if is_sel_tool {
                    fill_gdi_round_rect(hdc, btn.rect, 8, rgb(24, 66, 92), Some(rgb(56, 189, 248)));
                    draw_gdi_toolbar_icon(hdc, st.back.font_bold, btn.action, btn.rect, rgb(132, 222, 255));
                } else {
                    if is_hov && !undo_disabled {
                        let bg = if btn.action == ToolbarAction::Cancel {
                            rgb(82, 28, 38)
                        } else {
                            rgb(42, 52, 70)
                        };
                        fill_gdi_round_rect(hdc, btn.rect, 8, bg, None);
                    }
                    let fg = if undo_disabled {
                        rgb(95, 106, 126)
                    } else if btn.action == ToolbarAction::Cancel && is_hov {
                        rgb(255, 145, 160)
                    } else {
                        rgb(236, 242, 252)
                    };
                    draw_gdi_toolbar_icon(hdc, st.back.font_bold, btn.action, btn.rect, fg);
                }
            }

            if let Some(pr) = layout.palette_rect {
                fill_gdi_round_rect(hdc, pr, 11, rgb(16, 22, 34), Some(rgb(64, 80, 106)));
                for (dot_r, idx, rgba) in &layout.color_buttons {
                    let dcx = (dot_r.x + dot_r.w * 0.5).round() as i32;
                    let dcy = (dot_r.y + dot_r.h * 0.5).round() as i32;
                    let active = st.color_idx == *idx;
                    let hov = st.hovered_toolbar == Some(ToolbarAction::Color(*idx));
                    if active || hov {
                        fill_gdi_round_rect(
                            hdc,
                            RectF::new(f64::from(dcx - 9), f64::from(dcy - 9), 18.0, 18.0),
                            9,
                            rgb(16, 22, 34),
                            Some(if active { rgb(255, 255, 255) } else { rgb(140, 155, 175) }),
                        );
                    }
                    fill_gdi_round_rect(
                        hdc,
                        RectF::new(f64::from(dcx - 6), f64::from(dcy - 6), 12.0, 12.0),
                        6,
                        rgb(rgba[0], rgba[1], rgba[2]),
                        None,
                    );
                }
            }
        }
    }

    // Finish magnifier loupe border, crosshair, and color footer via GDI
    if let Some(lb) = loupe_box {
        let preview_h = 96.0;
        let footer = RectF::new(lb.x, lb.y + preview_h, lb.w, lb.h - preview_h);
        fill_gdi_round_rect(hdc, footer, 4, rgb(14, 18, 28), Some(rgb(64, 76, 98)));
        unsafe {
            let null_b = GetStockObject(NULL_BRUSH);
            let old_b = SelectObject(hdc, null_b);
            let border = CreatePen(0, 1, rgb(110, 130, 160));
            let old_p = SelectObject(hdc, border);
            RoundRect(
                hdc,
                lb.x.round() as i32,
                lb.y.round() as i32,
                lb.right().round() as i32,
                lb.bottom().round() as i32,
                8,
                8,
            );
            let cross = CreatePen(0, 1, rgb(56, 189, 248));
            SelectObject(hdc, cross);
            let cx = (lb.x + lb.w * 0.5).round() as i32;
            let cy = (lb.y + preview_h * 0.5).round() as i32;
            MoveToEx(hdc, (lb.x + 2.0).round() as i32, cy, ptr::null_mut());
            LineTo(hdc, (lb.right() - 2.0).round() as i32, cy);
            MoveToEx(hdc, cx, (lb.y + 2.0).round() as i32, ptr::null_mut());
            LineTo(hdc, cx, (lb.y + preview_h - 2.0).round() as i32);
            SelectObject(hdc, old_p);
            SelectObject(hdc, old_b);
            DeleteObject(border);
            DeleteObject(cross);
        }

        let (r, g, b, hex) = sample_pixel_rgb(
            &st.snap.rgba,
            f64::from(st.snap.vw),
            f64::from(st.snap.vh),
            st.pointer_x,
            st.pointer_y,
        );
        fill_gdi_round_rect(
            hdc,
            RectF::new(footer.x + 8.0, footer.y + 6.0, 12.0, 12.0),
            3,
            rgb(r, g, b),
            Some(rgb(180, 195, 215)),
        );
        draw_gdi_text(
            hdc,
            st.back.font_mono,
            RectF::new(footer.x + 22.0, footer.y + 3.0, footer.w - 26.0, 18.0),
            &format!("{hex} [C]"),
            rgb(242, 247, 255),
        );
        let coord = format!(
            "({}, {})",
            st.pointer_x.round() as i32,
            st.pointer_y.round() as i32
        );
        draw_gdi_text(
            hdc,
            st.back.font_ui,
            RectF::new(footer.x + 4.0, footer.y + 20.0, footer.w - 8.0, 18.0),
            &coord,
            rgb(175, 190, 215),
        );
    }
}

fn cursor_id_for_handle(handle: ResizeHandle) -> usize {
    match handle {
        ResizeHandle::Move => IDC_SIZEALL,
        ResizeHandle::Nw | ResizeHandle::Se => IDC_SIZENWSE,
        ResizeHandle::Ne | ResizeHandle::Sw => IDC_SIZENESW,
        ResizeHandle::N | ResizeHandle::S => IDC_SIZENS,
        ResizeHandle::E | ResizeHandle::W => IDC_SIZEWE,
    }
}

fn complete_overlay(hwnd: *mut c_void, st: &mut OverlayState, action: OverlayOutcomeAction) {
    if st.finished {
        return;
    }
    let Some(sel) = st.selection.filter(|s| s.is_valid()) else {
        cancel_overlay(hwnd, st);
        return;
    };
    let outcome = (|| -> Result<OverlayResult, String> {
        let cropped = bake_and_crop_rgba(
            &st.snap.rgba,
            f64::from(st.snap.vw),
            f64::from(st.snap.vh),
            sel,
            &st.annotations,
        )?;
        cropped
            .save(&st.output_path)
            .map_err(|error| format!("保存截图失败：{error}"))?;
        let saved_path = if action == OverlayOutcomeAction::Save {
            Some(save_screenshot_to_pictures(&st.output_path)?)
        } else {
            None
        };
        Ok(OverlayResult {
            action,
            path: Some(st.output_path.clone()),
            saved_path,
            color_hex: None,
        })
    })();
    st.finished = true;
    st.result = Some(outcome);
    unsafe { DestroyWindow(hwnd) };
}

fn finish_color_pick(hwnd: *mut c_void, st: &mut OverlayState) {
    if st.finished {
        return;
    }
    let (_, _, _, hex) = sample_pixel_rgb(
        &st.snap.rgba,
        f64::from(st.snap.vw),
        f64::from(st.snap.vh),
        st.pointer_x,
        st.pointer_y,
    );
    st.finished = true;
    st.result = Some(Ok(OverlayResult {
        action: OverlayOutcomeAction::ColorPicked,
        path: None,
        saved_path: None,
        color_hex: Some(hex),
    }));
    unsafe { DestroyWindow(hwnd) };
}

fn cancel_overlay(hwnd: *mut c_void, st: &mut OverlayState) {
    if st.finished {
        return;
    }
    st.finished = true;
    st.result = None;
    unsafe { DestroyWindow(hwnd) };
}

#[inline]
fn lparam_xy(l_param: isize) -> (f64, f64) {
    let x = (l_param & 0xFFFF) as i16;
    let y = ((l_param >> 16) & 0xFFFF) as i16;
    (f64::from(x), f64::from(y))
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: *mut c_void,
    msg: u32,
    w_param: usize,
    l_param: isize,
) -> isize {
    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE,
        WM_ERASEBKGND => return 1,
        WM_SETCURSOR => {
            if (l_param & 0xFFFF) == HTCLIENT {
                let cid = WIN_OVERLAY_STATE.with(|cell| {
                    cell.borrow().as_ref().map(|s| s.cursor_id).unwrap_or(IDC_CROSS)
                });
                unsafe { SetCursor(LoadCursorW(ptr::null_mut(), cid as *const u16)) };
                return 1;
            }
        }
        WM_PAINT => {
            let mut ps = unsafe { std::mem::zeroed::<PaintStruct>() };
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            WIN_OVERLAY_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    render_overlay_frame(st);
                    unsafe {
                        BitBlt(hdc, 0, 0, st.snap.vw, st.snap.vh, st.back.hdc, 0, 0, SRCCOPY);
                    }
                }
            });
            unsafe { EndPaint(hwnd, &ps) };
            return 0;
        }
        WM_MOUSEMOVE => {
            let (px, py) = lparam_xy(l_param);
            WIN_OVERLAY_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let vw = f64::from(st.snap.vw);
                    let vh = f64::from(st.snap.vh);
                    let px = px.clamp(0.0, vw);
                    let py = py.clamp(0.0, vh);
                    st.pointer_x = px;
                    st.pointer_y = py;
                    let mut cid = IDC_CROSS;
                    match st.drag.clone() {
                        DragMode::None => {
                            if let Some(sel) = st.selection.filter(|s| s.is_valid()) {
                                let layout = compute_toolbar_layout_with_tool(sel, vw, vh, st.active_tool);
                                let hit = layout
                                    .buttons
                                    .iter()
                                    .find(|b| b.rect.contains(px, py))
                                    .map(|b| b.action)
                                    .or_else(|| {
                                        layout
                                            .color_buttons
                                            .iter()
                                            .find(|(dr, _, _)| dr.contains(px, py))
                                            .map(|(_, idx, _)| ToolbarAction::Color(*idx))
                                    });
                                st.hovered_toolbar = hit;
                                if hit.is_some() {
                                    cid = IDC_HAND;
                                } else if st.active_tool == ToolKind::Select {
                                    if let Some(handle) =
                                        hit_test_selection(sel, px, py, HANDLE_HIT_RADIUS)
                                    {
                                        cid = cursor_id_for_handle(handle);
                                    } else {
                                        cid = IDC_ARROW;
                                    }
                                }
                            } else {
                                st.hovered_window = pick_window_hint(&st.snap.hints, px, py);
                                st.hovered_toolbar = None;
                            }
                        }
                        DragMode::Creating { start_x, start_y } => {
                            st.selection = Some(
                                RectF::from_points(start_x, start_y, px, py).clamp_to_bounds(vw, vh),
                            );
                        }
                        DragMode::Adjusting {
                            handle,
                            orig,
                            start_x,
                            start_y,
                        } => {
                            st.selection = Some(apply_resize(
                                orig,
                                handle,
                                px - start_x,
                                py - start_y,
                                vw,
                                vh,
                            ));
                            cid = cursor_id_for_handle(handle);
                        }
                        DragMode::DrawingRect { start_x, start_y, .. } => {
                            st.drag = DragMode::DrawingRect {
                                start_x,
                                start_y,
                                cur_x: px,
                                cur_y: py,
                            };
                        }
                        DragMode::DrawingEllipse { start_x, start_y, .. } => {
                            st.drag = DragMode::DrawingEllipse {
                                start_x,
                                start_y,
                                cur_x: px,
                                cur_y: py,
                            };
                        }
                        DragMode::DrawingArrow { start_x, start_y, .. } => {
                            st.drag = DragMode::DrawingArrow {
                                start_x,
                                start_y,
                                cur_x: px,
                                cur_y: py,
                            };
                        }
                        DragMode::DrawingBrush { mut points } => {
                            if points.last().is_none_or(|&(lx, ly)| (px - lx).hypot(py - ly) >= 2.0) {
                                points.push((px, py));
                            }
                            st.drag = DragMode::DrawingBrush { points };
                        }
                        DragMode::DrawingMosaic { mut points } => {
                            if points.last().is_none_or(|&(lx, ly)| (px - lx).hypot(py - ly) >= 4.0) {
                                points.push((px, py));
                            }
                            st.drag = DragMode::DrawingMosaic { points };
                        }
                    }
                    st.cursor_id = cid;
                }
            });
            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            return 0;
        }
        WM_LBUTTONDOWN => {
            let (px, py) = lparam_xy(l_param);
            WIN_OVERLAY_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let vw = f64::from(st.snap.vw);
                    let vh = f64::from(st.snap.vh);
                    let px = px.clamp(0.0, vw);
                    let py = py.clamp(0.0, vh);
                    st.pointer_x = px;
                    st.pointer_y = py;

                    if let Some(sel) = st.selection.filter(|s| s.is_valid()) {
                        let layout = compute_toolbar_layout_with_tool(sel, vw, vh, st.active_tool);
                        for (dot_r, c_idx, _) in &layout.color_buttons {
                            if dot_r.contains(px, py) {
                                st.color_idx = *c_idx;
                                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                                return;
                            }
                        }
                        for btn in &layout.buttons {
                            if btn.rect.contains(px, py) {
                                match btn.action {
                                    ToolbarAction::Tool(t) => {
                                        st.active_tool = if st.active_tool == t {
                                            ToolKind::Select
                                        } else {
                                            t
                                        };
                                    }
                                    ToolbarAction::Color(c_idx) => {
                                        st.color_idx = c_idx;
                                    }
                                    ToolbarAction::Undo => {
                                        st.annotations.pop();
                                    }
                                    ToolbarAction::Save => {
                                        complete_overlay(hwnd, st, OverlayOutcomeAction::Save);
                                        return;
                                    }
                                    ToolbarAction::SendToAi => {
                                        complete_overlay(hwnd, st, OverlayOutcomeAction::SendToAi);
                                        return;
                                    }
                                    ToolbarAction::Cancel => {
                                        cancel_overlay(hwnd, st);
                                        return;
                                    }
                                    ToolbarAction::Complete => {
                                        complete_overlay(hwnd, st, OverlayOutcomeAction::Complete);
                                        return;
                                    }
                                }
                                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                                return;
                            }
                        }

                        if st.active_tool == ToolKind::Select {
                            if let Some(handle) =
                                hit_test_selection(sel, px, py, HANDLE_HIT_RADIUS)
                            {
                                st.drag = DragMode::Adjusting {
                                    handle,
                                    orig: sel,
                                    start_x: px,
                                    start_y: py,
                                };
                                unsafe { SetCapture(hwnd) };
                                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                                return;
                            }
                        } else if sel.contains(px, py) {
                            st.drag = match st.active_tool {
                                ToolKind::Rect => DragMode::DrawingRect {
                                    start_x: px,
                                    start_y: py,
                                    cur_x: px,
                                    cur_y: py,
                                },
                                ToolKind::Ellipse => DragMode::DrawingEllipse {
                                    start_x: px,
                                    start_y: py,
                                    cur_x: px,
                                    cur_y: py,
                                },
                                ToolKind::Arrow => DragMode::DrawingArrow {
                                    start_x: px,
                                    start_y: py,
                                    cur_x: px,
                                    cur_y: py,
                                },
                                ToolKind::Brush => DragMode::DrawingBrush {
                                    points: vec![(px, py)],
                                },
                                ToolKind::Mosaic => DragMode::DrawingMosaic {
                                    points: vec![(px, py)],
                                },
                                ToolKind::Select => DragMode::None,
                            };
                            unsafe { SetCapture(hwnd) };
                            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                            return;
                        }
                    }

                    st.annotations.clear();
                    st.active_tool = ToolKind::Select;
                    st.selection = Some(RectF::new(px, py, 0.0, 0.0));
                    st.drag = DragMode::Creating {
                        start_x: px,
                        start_y: py,
                    };
                    unsafe { SetCapture(hwnd) };
                }
            });
            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            return 0;
        }
        WM_LBUTTONDBLCLK => {
            let (px, py) = lparam_xy(l_param);
            WIN_OVERLAY_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut()
                    && st.active_tool == ToolKind::Select
                    && let Some(sel) = st.selection.filter(|s| s.is_valid())
                    && sel.contains(px, py)
                {
                    complete_overlay(hwnd, st, OverlayOutcomeAction::Complete);
                }
            });
            return 0;
        }
        WM_LBUTTONUP => {
            let (px, py) = lparam_xy(l_param);
            unsafe { ReleaseCapture() };
            WIN_OVERLAY_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let vw = f64::from(st.snap.vw);
                    let vh = f64::from(st.snap.vh);
                    let px = px.clamp(0.0, vw);
                    let py = py.clamp(0.0, vh);
                    let color = st.current_color();
                    let drag = std::mem::replace(&mut st.drag, DragMode::None);
                    match drag {
                        DragMode::Creating { start_x, start_y } => {
                            let rect = RectF::from_points(start_x, start_y, px, py)
                                .clamp_to_bounds(vw, vh);
                            if rect.is_valid() {
                                st.selection = Some(rect);
                            } else if let Some(win_r) = pick_window_hint(&st.snap.hints, px, py) {
                                st.selection = Some(win_r.clamp_to_bounds(vw, vh));
                            } else {
                                st.selection = Some(RectF::new(0.0, 0.0, vw, vh));
                            }
                        }
                        DragMode::DrawingRect {
                            start_x,
                            start_y,
                            cur_x,
                            cur_y,
                        } => {
                            let r = RectF::from_points(start_x, start_y, cur_x, cur_y);
                            if r.w >= 3.0 || r.h >= 3.0 {
                                st.annotations.push(Annotation::Rect {
                                    rect: r,
                                    color,
                                    stroke: 3.0,
                                });
                            }
                        }
                        DragMode::DrawingEllipse {
                            start_x,
                            start_y,
                            cur_x,
                            cur_y,
                        } => {
                            let r = RectF::from_points(start_x, start_y, cur_x, cur_y);
                            if r.w >= 3.0 || r.h >= 3.0 {
                                st.annotations.push(Annotation::Ellipse {
                                    rect: r,
                                    color,
                                    stroke: 3.0,
                                });
                            }
                        }
                        DragMode::DrawingArrow {
                            start_x,
                            start_y,
                            cur_x,
                            cur_y,
                        } => {
                            if (cur_x - start_x).hypot(cur_y - start_y) >= 4.0 {
                                st.annotations.push(Annotation::Arrow {
                                    x0: start_x,
                                    y0: start_y,
                                    x1: cur_x,
                                    y1: cur_y,
                                    color,
                                    stroke: 3.0,
                                });
                            }
                        }
                        DragMode::DrawingBrush { points } => {
                            if !points.is_empty() {
                                st.annotations.push(Annotation::Brush {
                                    points,
                                    color,
                                    stroke: 3.5,
                                });
                            }
                        }
                        DragMode::DrawingMosaic { points } => {
                            if !points.is_empty() {
                                st.annotations.push(Annotation::Mosaic {
                                    points,
                                    radius: 13.0,
                                    block_size: 12,
                                });
                            }
                        }
                        DragMode::Adjusting { .. } | DragMode::None => {}
                    }
                }
            });
            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            return 0;
        }
        WM_RBUTTONDOWN => {
            let (px, py) = lparam_xy(l_param);
            WIN_OVERLAY_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if st.selection.is_some() {
                        st.selection = None;
                        st.annotations.clear();
                        st.active_tool = ToolKind::Select;
                        st.drag = DragMode::None;
                        st.hovered_toolbar = None;
                        st.hovered_window = pick_window_hint(&st.snap.hints, px, py);
                        unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                    } else {
                        cancel_overlay(hwnd, st);
                    }
                }
            });
            return 0;
        }
        WM_APP_HOTKEY => {
            WIN_OVERLAY_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    match w_param {
                        HK_ESC => cancel_overlay(hwnd, st),
                        HK_ENTER => {
                            if st.selection.is_some_and(RectF::is_valid) {
                                complete_overlay(hwnd, st, OverlayOutcomeAction::Complete);
                            }
                        }
                        HK_UNDO => {
                            st.annotations.pop();
                            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                        }
                        HK_COPY => {
                            if st.selection.is_some_and(RectF::is_valid) {
                                complete_overlay(hwnd, st, OverlayOutcomeAction::Complete);
                            } else {
                                finish_color_pick(hwnd, st);
                            }
                        }
                        HK_SAVE => {
                            if st.selection.is_some_and(RectF::is_valid) {
                                complete_overlay(hwnd, st, OverlayOutcomeAction::Save);
                            }
                        }
                        HK_COLOR => {
                            if st.selection.is_none() {
                                finish_color_pick(hwnd, st);
                            }
                        }
                        _ => {}
                    }
                }
            });
            return 0;
        }
        WM_DESTROY => {
            ACTIVE_OVERLAY_HWND.store(0, Ordering::Release);
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, w_param, l_param) }
}

/// Runs the native zero-focus-loss WeChat-style frozen screenshot overlay synchronously on a
/// dedicated Win32 GUI thread. Returns `Ok(Some(OverlayResult))` on capture/save/AI/color pick,
/// or `Ok(None)` when cancelled.
pub fn capture_frozen_overlay(output_path: &Path) -> Result<Option<OverlayResult>, String> {
    // Prevent re-entrant duplicate overlays.
    if ACTIVE_OVERLAY_HWND.load(Ordering::Acquire) != 0 {
        return Ok(None);
    }

    // STEP 1: Instant virtual-desktop snapshot BEFORE any overlay window exists!
    let snap = capture_virtual_desktop_instant()?;
    let back = BackBuffer::new(snap.vw, snap.vh)?;

    let mut cur_pt = Point::default();
    unsafe { GetCursorPos(&mut cur_pt) };
    let init_px = f64::from(cur_pt.x - snap.vx).clamp(0.0, f64::from(snap.vw));
    let init_py = f64::from(cur_pt.y - snap.vy).clamp(0.0, f64::from(snap.vh));
    let init_hover = pick_window_hint(&snap.hints, init_px, init_py);

    let vx = snap.vx;
    let vy = snap.vy;
    let vw = snap.vw;
    let vh = snap.vh;

    WIN_OVERLAY_STATE.with(|cell| {
        *cell.borrow_mut() = Some(OverlayState {
            snap,
            back,
            output_path: output_path.to_path_buf(),
            pointer_x: init_px,
            pointer_y: init_py,
            selection: None,
            hovered_window: init_hover,
            hovered_toolbar: None,
            active_tool: ToolKind::Select,
            color_idx: 0,
            annotations: Vec::new(),
            drag: DragMode::None,
            cursor_id: IDC_CROSS,
            finished: false,
            result: None,
        });
    });

    let h_instance = unsafe { GetModuleHandleW(ptr::null()) };
    let class_name = to_wide("AstmoraFrozenScreenshotOverlay");
    let title = to_wide("Astmora 截图");
    let wc = WndClassExW {
        cb_size: std::mem::size_of::<WndClassExW>() as u32,
        style: CS_DBLCLKS,
        lpfn_wnd_proc: overlay_wnd_proc,
        cb_cls_extra: 0,
        cb_wnd_extra: 0,
        h_instance,
        h_icon: ptr::null_mut(),
        h_cursor: unsafe { LoadCursorW(ptr::null_mut(), IDC_CROSS as *const u16) },
        hbr_background: ptr::null_mut(),
        lpsz_menu_name: ptr::null(),
        lpsz_class_name: class_name.as_ptr(),
        h_icon_sm: ptr::null_mut(),
    };
    let _ = unsafe { RegisterClassExW(&wc) };

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            ptr::null_mut(),
            ptr::null_mut(),
            h_instance,
            ptr::null_mut(),
        )
    };
    if hwnd.is_null() {
        WIN_OVERLAY_STATE.with(|cell| *cell.borrow_mut() = None);
        unsafe { UnregisterClassW(class_name.as_ptr(), h_instance) };
        return Err("创建 Windows 截图冻结遮罩窗口失败".into());
    }

    ACTIVE_OVERLAY_HWND.store(hwnd as isize, Ordering::Release);
    let kbd_hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, ll_screenshot_kbd_proc, ptr::null_mut(), 0) };

    unsafe {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        InvalidateRect(hwnd, ptr::null(), 0);
    }

    let mut msg = unsafe { std::mem::zeroed::<Msg>() };
    while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    ACTIVE_OVERLAY_HWND.store(0, Ordering::Release);
    if !kbd_hook.is_null() {
        unsafe { UnhookWindowsHookEx(kbd_hook) };
    }
    unsafe { UnregisterClassW(class_name.as_ptr(), h_instance) };

    let res = WIN_OVERLAY_STATE.with(|cell| cell.borrow_mut().take().and_then(|s| s.result));
    match res {
        Some(Ok(meta)) => Ok(Some(meta)),
        Some(Err(err)) => Err(err),
        None => Ok(None),
    }
}
