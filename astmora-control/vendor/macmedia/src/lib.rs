//! Native macOS ScreenCaptureKit + VideoToolbox Hardware H.264 + System Audio Loopback
//! + CoreGraphics CGEvent remote input stack for `astmora-control`.

#![cfg(target_os = "macos")]

use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use serde::Serialize;
use serde_json::{json, Value};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct RawMacDisplayInfo {
    display_id: u32,
    x: i32,
    y: i32,
    logical_w: u32,
    logical_h: u32,
    pixel_w: u32,
    pixel_h: u32,
    hz: u32,
    is_primary: i32,
}

type MacVideoCallback = unsafe extern "C" fn(
    ctx: *mut c_void,
    data: *const u8,
    len: usize,
    width: u32,
    height: u32,
    is_keyframe: i32,
    pts_us: u64,
);

type MacCanEncodeCallback = unsafe extern "C" fn(ctx: *mut c_void, is_idr: i32) -> i32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct RawMacDirtyRect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

type MacAudioCallback = unsafe extern "C" fn(ctx: *mut c_void, pcm_bytes: *const u8, len: usize);

unsafe extern "C" {
    fn macmedia_has_screen_permission() -> i32;
    fn macmedia_request_screen_permission() -> i32;
    fn macmedia_has_accessibility_permission() -> i32;
    fn macmedia_is_opd2515_host() -> i32;
    fn macmedia_free_buf(ptr: *mut u8);
    fn macmedia_list_displays(out: *mut RawMacDisplayInfo, max_count: i32) -> i32;
    fn macmedia_display_virtual_id() -> u32;
    fn macmedia_display_set_resolution(
        target_display_id: u32,
        pixel_w: u32,
        pixel_h: u32,
        scale_percent: u32,
        out_active_display_id: *mut u32,
        out_logical_w: *mut u32,
        out_logical_h: *mut u32,
        out_pixel_w: *mut u32,
        out_pixel_h: *mut u32,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> i32;
    fn macmedia_display_restore_resolution() -> i32;
    fn macmedia_mouse_move(x: f64, y: f64, dragged_button: i32) -> i32;
    fn macmedia_mouse_button(
        x: f64,
        y: f64,
        button: i32,
        pressed: i32,
        click_count: i32,
    ) -> i32;
    fn macmedia_mouse_scroll(x: f64, y: f64, dy: i32, dx: i32) -> i32;
    fn macmedia_key_event(keycode: u16, flags: u64, pressed: i32) -> i32;
    fn macmedia_type_unicode(utf16: *const u16, len: usize) -> i32;
    fn macmedia_release_all_inputs() -> i32;
    fn macmedia_capture_jpeg(
        display_id: u32,
        max_edge: u32,
        quality: u8,
        out_buf: *mut *mut u8,
        out_len: *mut usize,
        out_w: *mut u32,
        out_h: *mut u32,
        out_screen_w: *mut u32,
        out_screen_h: *mut u32,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> i32;
    fn macmedia_stream_start(
        display_id: u32,
        out_w: u32,
        out_h: u32,
        fps: u32,
        bitrate_bps: u32,
        hide_cursor: i32,
        cb: MacVideoCallback,
        can_encode_cb: Option<MacCanEncodeCallback>,
        user_ctx: *mut c_void,
        out_actual_w: *mut u32,
        out_actual_h: *mut u32,
        out_src_w: *mut u32,
        out_src_h: *mut u32,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> *mut c_void;
    fn macmedia_stream_force_keyframe(handle: *mut c_void);
    fn macmedia_stream_set_bitrate(handle: *mut c_void, bitrate_bps: u32);
    fn macmedia_stream_set_fps(handle: *mut c_void, fps: u32);
    fn macmedia_stream_is_stopped(handle: *mut c_void) -> i32;
    fn macmedia_stream_frame_seq(handle: *mut c_void) -> u64;
    fn macmedia_stream_copy_latest_bgra(
        handle: *mut c_void,
        dst: *mut u8,
        dst_cap: usize,
        out_w: *mut u32,
        out_h: *mut u32,
        out_seq: *mut u64,
        out_rects: *mut RawMacDirtyRect,
        max_rects: u32,
        out_rect_count: *mut u32,
        out_full_dirty: *mut i32,
    ) -> i32;
    fn macmedia_stream_lock_latest_bgra(
        handle: *mut c_void,
        consume_dirty: i32,
        out_lock_handle: *mut *mut c_void,
        out_ptr: *mut *const u8,
        out_stride: *mut usize,
        out_w: *mut u32,
        out_h: *mut u32,
        out_seq: *mut u64,
        out_rects: *mut RawMacDirtyRect,
        max_rects: u32,
        out_rect_count: *mut u32,
        out_full_dirty: *mut i32,
    ) -> i32;
    fn macmedia_stream_unlock_bgra(lock_handle: *mut c_void);
    fn macmedia_stream_take_dirty_rects(
        handle: *mut c_void,
        out_seq: *mut u64,
        out_rects: *mut RawMacDirtyRect,
        max_rects: u32,
        out_rect_count: *mut u32,
        out_full_dirty: *mut i32,
    ) -> i32;
    fn macmedia_encode_bgra_to_png(
        bgra: *const u8,
        width: u32,
        height: u32,
        out_buf: *mut *mut u8,
        out_len: *mut usize,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> i32;
    fn macmedia_stream_stop(handle: *mut c_void);
    fn macmedia_audio_start(
        cb: MacAudioCallback,
        user_ctx: *mut c_void,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> *mut c_void;
    fn macmedia_audio_is_stopped(handle: *mut c_void) -> i32;
    fn macmedia_audio_stop(handle: *mut c_void);
}

#[derive(Clone, Debug, Serialize)]
pub struct MacDisplay {
    pub id: u32,
    pub name: String,
    pub description: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub hz: u32,
    pub primary: bool,
    pub is_virtual: bool,
}

#[derive(Clone, Debug)]
pub struct MacJpegCapture {
    pub jpeg_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub screen_width: u32,
    pub screen_height: u32,
    pub display: MacDisplay,
}

#[derive(Clone, Debug)]
pub struct MacEncodedFrame {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub keyframe: bool,
    pub pts_us: u64,
}

pub fn has_screen_permission() -> bool {
    unsafe { macmedia_has_screen_permission() != 0 }
}

pub fn request_screen_permission() -> bool {
    unsafe { macmedia_request_screen_permission() != 0 }
}

pub fn has_accessibility_permission() -> bool {
    unsafe { macmedia_has_accessibility_permission() != 0 }
}

pub fn list_displays() -> Vec<MacDisplay> {
    let mut raw = [RawMacDisplayInfo::default(); 16];
    let n = unsafe { macmedia_list_displays(raw.as_mut_ptr(), raw.len() as i32) };
    let count = n.max(0) as usize;
    let virtual_id = unsafe { macmedia_display_virtual_id() };
    let mut out = Vec::with_capacity(count);
    for (idx, item) in raw[..count].iter().enumerate() {
        let primary = item.is_primary != 0;
        let is_virtual = virtual_id != 0 && item.display_id == virtual_id;
        let name = format!("display-{}", item.display_id);
        let desc = if is_virtual {
            format!("虚拟屏 ({}×{})", item.pixel_w.max(item.logical_w), item.pixel_h.max(item.logical_h))
        } else if primary {
            format!("主显示器 {} ({}×{})", idx + 1, item.logical_w, item.logical_h)
        } else {
            format!("显示器 {} ({}×{})", idx + 1, item.logical_w, item.logical_h)
        };
        out.push(MacDisplay {
            id: item.display_id,
            name,
            description: desc,
            x: item.x,
            y: item.y,
            width: item.logical_w,
            height: item.logical_h,
            pixel_width: item.pixel_w,
            pixel_height: item.pixel_h,
            hz: item.hz,
            primary,
            is_virtual,
        });
    }
    out
}

pub fn invalidate_display_cache() {
    if let Ok(mut guard) = DISPLAY_CACHE.lock() {
        *guard = None;
    }
}

#[derive(Clone, Debug)]
pub struct MacResolutionApplied {
    pub display_id: u32,
    pub display_name: String,
    pub logical_width: u32,
    pub logical_height: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub target_capture_max_edge: u32,
    pub is_virtual: bool,
}

/// RAII guard for session-scoped macOS resolution changes (native mode switch or `CGVirtualDisplay`).
/// Automatically restores the original display topology and destroys any virtual display on `Drop`.
pub struct MacResolutionGuard {
    active: bool,
    target_capture_max_edge: Option<u32>,
}

impl MacResolutionGuard {
    pub fn new() -> Self {
        Self {
            active: false,
            target_capture_max_edge: None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn target_capture_max_edge(&self) -> Option<u32> {
        self.target_capture_max_edge
    }

    pub fn set_resolution(
        &mut self,
        target_display_id: u32,
        pixel_w: u32,
        pixel_h: u32,
        scale_percent: Option<u16>,
    ) -> Result<MacResolutionApplied> {
        let mut active_id = 0u32;
        let mut log_w = 0u32;
        let mut log_h = 0u32;
        let mut px_w = 0u32;
        let mut px_h = 0u32;
        let mut err_buf = [0 as c_char; 512];
        let rc = unsafe {
            macmedia_display_set_resolution(
                target_display_id,
                pixel_w,
                pixel_h,
                u32::from(scale_percent.unwrap_or(0)),
                &mut active_id,
                &mut log_w,
                &mut log_h,
                &mut px_w,
                &mut px_h,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        invalidate_display_cache();
        if rc != 0 || active_id == 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .trim()
                .to_owned();
            anyhow::bail!(
                "{}",
                if msg.is_empty() {
                    "macOS display resolution switch failed".to_owned()
                } else {
                    msg
                }
            );
        }
        let capture_cap = pixel_w.max(pixel_h).clamp(800, 3840);
        self.active = true;
        self.target_capture_max_edge = Some(capture_cap);
        let vid = unsafe { macmedia_display_virtual_id() };
        Ok(MacResolutionApplied {
            display_id: active_id,
            display_name: format!("display-{active_id}"),
            logical_width: log_w,
            logical_height: log_h,
            pixel_width: px_w,
            pixel_height: px_h,
            target_capture_max_edge: capture_cap,
            is_virtual: vid != 0 && active_id == vid,
        })
    }

    pub fn restore(&mut self) {
        if !self.active {
            return;
        }
        unsafe {
            macmedia_display_restore_resolution();
        }
        invalidate_display_cache();
        self.active = false;
        self.target_capture_max_edge = None;
    }
}

impl Default for MacResolutionGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MacResolutionGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

static DISPLAY_CACHE: Mutex<Option<(Instant, Vec<MacDisplay>)>> = Mutex::new(None);

fn list_displays_cached() -> Vec<MacDisplay> {
    if let Ok(guard) = DISPLAY_CACHE.lock() {
        if let Some((at, ref cached)) = *guard {
            if !cached.is_empty() && at.elapsed() < Duration::from_secs(2) {
                return cached.clone();
            }
        }
    }
    let fresh = list_displays();
    if !fresh.is_empty() {
        if let Ok(mut guard) = DISPLAY_CACHE.lock() {
            *guard = Some((Instant::now(), fresh.clone()));
        }
    }
    fresh
}

pub fn resolve_display(requested: Option<&str>) -> Result<MacDisplay> {
    let displays = list_displays_cached();
    if displays.is_empty() {
        anyhow::bail!("no active macOS display detected");
    }
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto")) {
        if let Some(d) = displays.iter().find(|d| {
            d.name.eq_ignore_ascii_case(raw)
                || d.id.to_string() == raw
                || d.description.eq_ignore_ascii_case(raw)
        }) {
            return Ok(d.clone());
        }
        if let Ok(idx) = raw.parse::<usize>() {
            if let Some(d) = displays.get(idx) {
                return Ok(d.clone());
            }
        }
    }
    Ok(displays
        .iter()
        .find(|d| d.primary)
        .cloned()
        .unwrap_or_else(|| displays[0].clone()))
}

pub fn capture_display_jpeg(
    display: Option<&str>,
    max_edge: u32,
    quality: u8,
) -> Result<MacJpegCapture> {
    let disp = resolve_display(display)?;
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len: usize = 0;
    let mut w: u32 = 0;
    let mut h: u32 = 0;
    let mut sw: u32 = 0;
    let mut sh: u32 = 0;
    let mut err_buf = [0 as c_char; 512];

    let rc = unsafe {
        macmedia_capture_jpeg(
            disp.id,
            max_edge,
            quality,
            &mut ptr,
            &mut len,
            &mut w,
            &mut h,
            &mut sw,
            &mut sh,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc != 0 || ptr.is_null() || len == 0 {
        if !ptr.is_null() {
            unsafe { macmedia_free_buf(ptr) };
        }
        let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
            .to_string_lossy()
            .trim()
            .to_owned();
        anyhow::bail!(
            "{}",
            if msg.is_empty() {
                "macOS native JPEG screen capture failed".to_owned()
            } else {
                msg
            }
        );
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len).to_vec() };
    unsafe { macmedia_free_buf(ptr) };
    Ok(MacJpegCapture {
        jpeg_bytes: bytes,
        width: w,
        height: h,
        screen_width: sw.max(disp.width),
        screen_height: sh.max(disp.height),
        display: disp,
    })
}

// ---------------------------------------------------------------------------
// Hardware VideoToolbox H.264 Stream Wrapper
// ---------------------------------------------------------------------------

pub type CanEncodeFn = Arc<dyn Fn(bool) -> bool + Send + Sync>;

struct VideoCallbackState {
    tx: mpsc::SyncSender<MacEncodedFrame>,
    can_encode: Option<CanEncodeFn>,
    channel_dropped: Arc<AtomicBool>,
}

unsafe extern "C" fn can_encode_trampoline(ctx: *mut c_void, is_idr: i32) -> i32 {
    if ctx.is_null() {
        return 1;
    }
    let state = unsafe { &*(ctx as *const VideoCallbackState) };
    if let Some(ref f) = state.can_encode {
        if f(is_idr != 0) { 1 } else { 0 }
    } else {
        1
    }
}

unsafe extern "C" fn video_trampoline(
    ctx: *mut c_void,
    data: *const u8,
    len: usize,
    width: u32,
    height: u32,
    is_keyframe: i32,
    pts_us: u64,
) {
    if ctx.is_null() || data.is_null() || len == 0 {
        return;
    }
    let state = unsafe { &*(ctx as *const VideoCallbackState) };
    let slice = unsafe { std::slice::from_raw_parts(data, len) };
    let frame = MacEncodedFrame {
        data: slice.to_vec(),
        width,
        height,
        keyframe: is_keyframe != 0,
        pts_us,
    };
    if state.tx.try_send(frame).is_err() {
        state.channel_dropped.store(true, Ordering::Release);
    }
}

struct MacStreamInner {
    handle: *mut c_void,
    _cb_state: Box<VideoCallbackState>,
}

// Objective-C stream handle uses atomic flags + `os_unfair_lock` for safe concurrent reads/teardown.
unsafe impl Send for MacStreamInner {}
unsafe impl Sync for MacStreamInner {}

impl Drop for MacStreamInner {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            let h = self.handle;
            self.handle = std::ptr::null_mut();
            // `Drop::drop` executes before `_cb_state` is dropped, so C callbacks are drained
            // completely before `VideoCallbackState` is freed.
            unsafe { macmedia_stream_stop(h) };
        }
    }
}

#[derive(Clone, Debug)]
pub struct MacBgraSnapshot {
    pub width: u32,
    pub height: u32,
    pub seq: u64,
    pub dirty_rects: Option<Vec<[u32; 4]>>,
}

/// Pure-CPU dirty-rect metadata snapshot consumed without locking the GPU-backed `CVPixelBuffer`
/// (avoids synchronous IOSurface VRAM->RAM DMA readbacks during active desktop motion).
#[derive(Clone, Debug)]
pub struct MacDirtySnapshot {
    pub seq: u64,
    pub dirty_rects: Option<Vec<[u32; 4]>>,
}

/// Zero-copy read-only guard over a retained, base-address-locked `CVPixelBuffer` (`32BGRA`).
/// Unlocks and releases the buffer deterministically on `Drop`.
pub struct MacLockedBgraFrame {
    lock_handle: *mut c_void,
    ptr: *const u8,
    pub stride: usize,
    pub width: u32,
    pub height: u32,
    pub seq: u64,
    pub dirty_rects: Option<Vec<[u32; 4]>>,
}

impl MacLockedBgraFrame {
    pub fn bytes(&self) -> &[u8] {
        let len = self.stride.saturating_mul(self.height as usize);
        if self.ptr.is_null() || len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.ptr, len) }
        }
    }
}

impl Drop for MacLockedBgraFrame {
    fn drop(&mut self) {
        if !self.lock_handle.is_null() {
            let h = self.lock_handle;
            self.lock_handle = std::ptr::null_mut();
            self.ptr = std::ptr::null();
            unsafe { macmedia_stream_unlock_bgra(h) };
        }
    }
}

#[derive(Clone)]
pub struct MacFrameSampler {
    inner: Arc<MacStreamInner>,
}

impl MacFrameSampler {
    pub fn frame_seq(&self) -> u64 {
        if self.inner.handle.is_null() {
            return 0;
        }
        unsafe { macmedia_stream_frame_seq(self.inner.handle) }
    }

    pub fn is_stopped(&self) -> bool {
        self.inner.handle.is_null()
            || unsafe { macmedia_stream_is_stopped(self.inner.handle) != 0 }
    }

    /// Consumes accumulated WindowServer dirty rects & latest `frame_seq` without locking the
    /// GPU-backed `CVPixelBuffer`. Use this to invalidate stale 4:4:4 tiles at 60 Hz with zero
    /// GPU readback overhead, deferring `lock_latest_bgra` until tiles settle.
    pub fn take_dirty_rects(&self) -> Option<MacDirtySnapshot> {
        if self.inner.handle.is_null() {
            return None;
        }
        let mut seq = 0u64;
        let mut raw_rects = [RawMacDirtyRect::default(); 64];
        let mut rect_count = 0u32;
        let mut full_dirty = 1i32;

        let rc = unsafe {
            macmedia_stream_take_dirty_rects(
                self.inner.handle,
                &mut seq,
                raw_rects.as_mut_ptr(),
                raw_rects.len() as u32,
                &mut rect_count,
                &mut full_dirty,
            )
        };
        if rc != 1 {
            return None;
        }
        let dirty_rects = if full_dirty == 0 && rect_count > 0 {
            let count = (rect_count as usize).min(raw_rects.len());
            Some(
                raw_rects[..count]
                    .iter()
                    .map(|r| [r.x, r.y, r.w, r.h])
                    .collect(),
            )
        } else {
            None
        };
        Some(MacDirtySnapshot { seq, dirty_rects })
    }

    pub fn copy_latest_bgra(&self, dst: &mut Vec<u8>) -> Option<MacBgraSnapshot> {
        if self.inner.handle.is_null() {
            return None;
        }
        let mut w = 0u32;
        let mut h = 0u32;
        let mut seq = 0u64;
        let mut raw_rects = [RawMacDirtyRect::default(); 64];
        let mut rect_count = 0u32;
        let mut full_dirty = 1i32;

        let rc = unsafe {
            macmedia_stream_copy_latest_bgra(
                self.inner.handle,
                dst.as_mut_ptr(),
                dst.len(),
                &mut w,
                &mut h,
                &mut seq,
                raw_rects.as_mut_ptr(),
                raw_rects.len() as u32,
                &mut rect_count,
                &mut full_dirty,
            )
        };
        if rc != 1 || w == 0 || h == 0 {
            return None;
        }
        let dirty_rects = if full_dirty == 0 && rect_count > 0 {
            let count = (rect_count as usize).min(raw_rects.len());
            Some(
                raw_rects[..count]
                    .iter()
                    .map(|r| [r.x, r.y, r.w, r.h])
                    .collect(),
            )
        } else {
            None
        };
        Some(MacBgraSnapshot {
            width: w,
            height: h,
            seq,
            dirty_rects,
        })
    }

    /// Zero-copy read-only lock on the latest retained `32BGRA` `CVPixelBuffer`.
    /// Set `consume_dirty = true` during dirty-tile hashing and `false` when peeking pixels to
    /// extract settled sub-rectangles for PNG encoding.
    pub fn lock_latest_bgra(&self, consume_dirty: bool) -> Option<MacLockedBgraFrame> {
        if self.inner.handle.is_null() {
            return None;
        }
        let mut lock_handle: *mut c_void = std::ptr::null_mut();
        let mut ptr: *const u8 = std::ptr::null();
        let mut stride: usize = 0;
        let mut w = 0u32;
        let mut h = 0u32;
        let mut seq = 0u64;
        let mut raw_rects = [RawMacDirtyRect::default(); 64];
        let mut rect_count = 0u32;
        let mut full_dirty = 1i32;

        let rc = unsafe {
            macmedia_stream_lock_latest_bgra(
                self.inner.handle,
                if consume_dirty { 1 } else { 0 },
                &mut lock_handle,
                &mut ptr,
                &mut stride,
                &mut w,
                &mut h,
                &mut seq,
                raw_rects.as_mut_ptr(),
                raw_rects.len() as u32,
                &mut rect_count,
                &mut full_dirty,
            )
        };
        if rc != 1 || lock_handle.is_null() || ptr.is_null() || w == 0 || h == 0 || stride < (w as usize) * 4 {
            if !lock_handle.is_null() {
                unsafe { macmedia_stream_unlock_bgra(lock_handle) };
            }
            return None;
        }
        let dirty_rects = if full_dirty == 0 && rect_count > 0 {
            let count = (rect_count as usize).min(raw_rects.len());
            Some(
                raw_rects[..count]
                    .iter()
                    .map(|r| [r.x, r.y, r.w, r.h])
                    .collect(),
            )
        } else {
            None
        };
        Some(MacLockedBgraFrame {
            lock_handle,
            ptr,
            stride,
            width: w,
            height: h,
            seq,
            dirty_rects,
        })
    }
}

/// Encodes a tightly-packed 32bpp BGRA rectangle to a lossless sRGB PNG via macOS ImageIO.
pub fn encode_bgra_to_png(bgra: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let needed = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if width == 0 || height == 0 || bgra.len() < needed {
        anyhow::bail!("invalid BGRA buffer dimensions ({width}x{height}, len={})", bgra.len());
    }
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len: usize = 0;
    let mut err_buf = [0 as c_char; 512];
    let rc = unsafe {
        macmedia_encode_bgra_to_png(
            bgra.as_ptr(),
            width,
            height,
            &mut ptr,
            &mut len,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc != 0 || ptr.is_null() || len == 0 {
        if !ptr.is_null() {
            unsafe { macmedia_free_buf(ptr) };
        }
        let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
            .to_string_lossy()
            .trim()
            .to_owned();
        anyhow::bail!(
            "{}",
            if msg.is_empty() {
                "macOS ImageIO BGRA->PNG encode failed".to_owned()
            } else {
                msg
            }
        );
    }
    let out = unsafe { std::slice::from_raw_parts(ptr, len).to_vec() };
    unsafe { macmedia_free_buf(ptr) };
    Ok(out)
}

/// Computes even H.264 capture dimensions for a macOS display.
/// Preserves native 1:1 pixels (preventing blurry non-integer downscaling and enabling lossless
/// RGB 4:4:4 text refinement) for standard <= 2560px displays on T0–T2 (`max_edge >= 1920`),
/// while downscaling cleanly on weak-network T3/T4 tiers (`max_edge <= 1600`) or 4K/5K displays.
pub fn compute_capture_dims(src_w: u32, src_h: u32, max_edge: u32) -> (u32, u32) {
    let sw = src_w.max(2);
    let sh = src_h.max(2);
    let opd_capped = unsafe { macmedia_is_opd2515_host() != 0 };
    let max_e = if opd_capped {
        max_edge.clamp(320, 1680)
    } else {
        max_edge.clamp(320, 3840)
    };
    if !opd_capped && max_e >= 1920 && sw <= 2560 && sh <= 2560 {
        return ((sw & !1).max(2), (sh & !1).max(2));
    }
    let long_edge = sw.max(sh);
    let scale = if long_edge > max_e {
        f64::from(max_e) / f64::from(long_edge)
    } else {
        1.0
    };
    let req_w = (((f64::from(sw) * scale).round() as u32).max(2)) & !1;
    let req_h = (((f64::from(sh) * scale).round() as u32).max(2)) & !1;
    (req_w, req_h)
}

pub struct MacVideoStream {
    inner: Arc<MacStreamInner>,
    rx: mpsc::Receiver<MacEncodedFrame>,
    channel_dropped: Arc<AtomicBool>,
    pub width: u32,
    pub height: u32,
    pub src_width: u32,
    pub src_height: u32,
    pub src_pixel_width: u32,
    pub src_pixel_height: u32,
    pub display: MacDisplay,
}

impl MacVideoStream {
    pub fn start(
        display: Option<&str>,
        max_edge: u32,
        fps: u32,
        bitrate_bps: u32,
        hide_cursor: bool,
    ) -> Result<Self> {
        Self::start_with_pacer(display, max_edge, fps, bitrate_bps, hide_cursor, None)
    }

    pub fn start_with_pacer(
        display: Option<&str>,
        max_edge: u32,
        fps: u32,
        bitrate_bps: u32,
        hide_cursor: bool,
        can_encode: Option<CanEncodeFn>,
    ) -> Result<Self> {
        let disp = resolve_display(display)?;
        let src_w = disp.width.max(2);
        let src_h = disp.height.max(2);
        let src_px_w = disp.pixel_width.max(src_w).max(2);
        let src_px_h = disp.pixel_height.max(src_h).max(2);
        let (req_w, req_h) = compute_capture_dims(src_px_w, src_px_h, max_edge);

        let (tx, rx) = mpsc::sync_channel::<MacEncodedFrame>(2);
        let channel_dropped = Arc::new(AtomicBool::new(false));
        let has_pacer = can_encode.is_some();
        let mut cb_state = Box::new(VideoCallbackState {
            tx,
            can_encode,
            channel_dropped: Arc::clone(&channel_dropped),
        });
        let ctx_ptr: *mut c_void = (&mut *cb_state as *mut VideoCallbackState).cast();

        let mut actual_w = 0u32;
        let mut actual_h = 0u32;
        let mut s_w = 0u32;
        let mut s_h = 0u32;
        let mut err_buf = [0 as c_char; 512];

        let handle = unsafe {
            macmedia_stream_start(
                disp.id,
                req_w,
                req_h,
                fps.clamp(5, 120),
                bitrate_bps,
                i32::from(hide_cursor),
                video_trampoline,
                if has_pacer {
                    Some(can_encode_trampoline)
                } else {
                    None
                },
                ctx_ptr,
                &mut actual_w,
                &mut actual_h,
                &mut s_w,
                &mut s_h,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        if handle.is_null() {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .trim()
                .to_owned();
            anyhow::bail!(
                "{}",
                if msg.is_empty() {
                    "failed to start ScreenCaptureKit + VideoToolbox H.264 stream".to_owned()
                } else {
                    msg
                }
            );
        }

        let inner = Arc::new(MacStreamInner {
            handle,
            _cb_state: cb_state,
        });
        Ok(Self {
            inner,
            rx,
            channel_dropped,
            width: actual_w.max(req_w),
            height: actual_h.max(req_h),
            src_width: s_w.max(src_w),
            src_height: s_h.max(src_h),
            src_pixel_width: src_px_w,
            src_pixel_height: src_px_h,
            display: disp,
        })
    }

    pub fn frame_sampler(&self) -> MacFrameSampler {
        MacFrameSampler {
            inner: Arc::clone(&self.inner),
        }
    }

    pub fn take_channel_dropped(&self) -> bool {
        self.channel_dropped.swap(false, Ordering::AcqRel)
    }

    pub fn recv_timeout(&self, timeout: Duration) -> std::result::Result<MacEncodedFrame, mpsc::RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }

    pub fn force_keyframe(&self) {
        if !self.inner.handle.is_null() {
            unsafe { macmedia_stream_force_keyframe(self.inner.handle) };
        }
    }

    pub fn set_bitrate(&self, bitrate_bps: u32) {
        if !self.inner.handle.is_null() {
            unsafe { macmedia_stream_set_bitrate(self.inner.handle, bitrate_bps) };
        }
    }

    pub fn set_fps(&self, fps: u32) {
        if !self.inner.handle.is_null() {
            unsafe { macmedia_stream_set_fps(self.inner.handle, fps) };
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.inner.handle.is_null()
            || unsafe { macmedia_stream_is_stopped(self.inner.handle) != 0 }
    }
}

// ---------------------------------------------------------------------------
// System Audio Loopback Capture (48 kHz Stereo PCM16LE)
// ---------------------------------------------------------------------------

struct AudioCallbackState {
    tx: mpsc::SyncSender<Vec<u8>>,
}

unsafe extern "C" fn audio_trampoline(ctx: *mut c_void, pcm_bytes: *const u8, len: usize) {
    if ctx.is_null() || pcm_bytes.is_null() || len == 0 {
        return;
    }
    let state = unsafe { &*(ctx as *const AudioCallbackState) };
    let slice = unsafe { std::slice::from_raw_parts(pcm_bytes, len) };
    let _ = state.tx.try_send(slice.to_vec());
}

pub fn capture_system_audio_loopback<F>(stop: &Arc<AtomicBool>, mut on_pcm: F) -> Result<()>
where
    F: FnMut(&[u8]) -> bool,
{
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(32);
    let mut cb_state = Box::new(AudioCallbackState { tx });
    let ctx_ptr: *mut c_void = (&mut *cb_state as *mut AudioCallbackState).cast();
    let mut err_buf = [0 as c_char; 512];

    let handle = unsafe {
        macmedia_audio_start(
            audio_trampoline,
            ctx_ptr,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if handle.is_null() {
        let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
            .to_string_lossy()
            .trim()
            .to_owned();
        anyhow::bail!(
            "{}",
            if msg.is_empty() {
                "failed to start macOS ScreenCaptureKit audio loopback".to_owned()
            } else {
                msg
            }
        );
    }

    struct Guard(*mut c_void);
    impl Drop for Guard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { macmedia_audio_stop(self.0) };
            }
        }
    }
    let _guard = Guard(handle);

    while !stop.load(Ordering::Acquire) {
        if unsafe { macmedia_audio_is_stopped(handle) != 0 } {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(80)) {
            Ok(chunk) => {
                if !on_pcm(&chunk) {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// CoreGraphics CGEvent Remote Mouse / Keyboard Input Dispatcher
// ---------------------------------------------------------------------------

const CG_EVENT_FLAG_ALPHA_SHIFT: u64 = 0x0001_0000;
const CG_EVENT_FLAG_SHIFT: u64 = 0x0002_0000;
const CG_EVENT_FLAG_CONTROL: u64 = 0x0004_0000;
const CG_EVENT_FLAG_ALTERNATE: u64 = 0x0008_0000;
const CG_EVENT_FLAG_COMMAND: u64 = 0x0010_0000;

fn parse_mouse_button(raw: Option<&str>) -> i32 {
    match raw.unwrap_or("left").trim().to_ascii_lowercase().as_str() {
        "right" | "2" | "secondary" => 2,
        "middle" | "3" | "center" => 3,
        _ => 1,
    }
}

fn read_coord(params: &Value, key: &str) -> Option<f64> {
    params.get(key).and_then(|v| {
        v.as_f64()
            .or_else(|| v.as_i64().map(|i| i as f64))
            .or_else(|| v.as_u64().map(|u| u as f64))
    })
}

/// Maps incoming coordinates (normalized `[0, 1]`, image-scaled `(x, y)` with `screen_width`/`screen_height`,
/// or raw logical coordinates) into global macOS CoreGraphics logical coordinates on `display`.
fn map_point_to_display(display: &MacDisplay, params: &Value, x: f64, y: f64) -> (f64, f64) {
    let normalized = params
        .get("normalized")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || (x >= 0.0 && x <= 1.0 && y >= 0.0 && y <= 1.0 && (x.fract() != 0.0 || y.fract() != 0.0));

    let (local_x, local_y) = if normalized {
        (
            x.clamp(0.0, 1.0) * f64::from(display.width.saturating_sub(1)),
            y.clamp(0.0, 1.0) * f64::from(display.height.saturating_sub(1)),
        )
    } else {
        let ref_w = read_coord(params, "screen_width")
            .or_else(|| read_coord(params, "screenWidth"))
            .or_else(|| read_coord(params, "image_width"))
            .or_else(|| read_coord(params, "width"))
            .filter(|v| *v > 1.0);
        let ref_h = read_coord(params, "screen_height")
            .or_else(|| read_coord(params, "screenHeight"))
            .or_else(|| read_coord(params, "image_height"))
            .or_else(|| read_coord(params, "height"))
            .filter(|v| *v > 1.0);
        match (ref_w, ref_h) {
            (Some(rw), Some(rh)) => (
                (x / rw).clamp(0.0, 1.0) * f64::from(display.width.saturating_sub(1)),
                (y / rh).clamp(0.0, 1.0) * f64::from(display.height.saturating_sub(1)),
            ),
            _ => (
                x.clamp(0.0, f64::from(display.width.saturating_sub(1))),
                y.clamp(0.0, f64::from(display.height.saturating_sub(1))),
            ),
        }
    };

    (
        f64::from(display.x) + local_x,
        f64::from(display.y) + local_y,
    )
}

/// Maps key token names (ASCII, Web KeyboardEvent names, X11/Win aliases) to macOS virtual keycode
/// (`kVK_*`) plus optional implied Shift flag.
pub fn lookup_macos_keycode(token: &str) -> Option<(u16, u64)> {
    let lower = token.trim().to_ascii_lowercase();
    let code = match lower.as_str() {
        "a" | "keya" => 0x00,
        "s" | "keys" => 0x01,
        "d" | "keyd" => 0x02,
        "f" | "keyf" => 0x03,
        "h" | "keyh" => 0x04,
        "g" | "keyg" => 0x05,
        "z" | "keyz" => 0x06,
        "x" | "keyx" => 0x07,
        "c" | "keyc" => 0x08,
        "v" | "keyv" => 0x09,
        "b" | "keyb" => 0x0B,
        "q" | "keyq" => 0x0C,
        "w" | "keyw" => 0x0D,
        "e" | "keye" => 0x0E,
        "r" | "keyr" => 0x0F,
        "y" | "keyy" => 0x10,
        "t" | "keyt" => 0x11,
        "1" | "digit1" => 0x12,
        "2" | "digit2" => 0x13,
        "3" | "digit3" => 0x14,
        "4" | "digit4" => 0x15,
        "6" | "digit6" => 0x16,
        "5" | "digit5" => 0x17,
        "=" | "equal" => 0x18,
        "9" | "digit9" => 0x19,
        "7" | "digit7" => 0x1A,
        "-" | "minus" => 0x1B,
        "8" | "digit8" => 0x1C,
        "0" | "digit0" => 0x1D,
        "]" | "bracketright" => 0x1E,
        "o" | "keyo" => 0x1F,
        "u" | "keyu" => 0x20,
        "[" | "bracketleft" => 0x21,
        "i" | "keyi" => 0x22,
        "p" | "keyp" => 0x23,
        "return" | "enter" => 0x24,
        "l" | "keyl" => 0x25,
        "j" | "keyj" => 0x26,
        "'" | "quote" => 0x27,
        "k" | "keyk" => 0x28,
        ";" | "semicolon" => 0x29,
        "\\" | "backslash" => 0x2A,
        "," | "comma" => 0x2B,
        "/" | "slash" => 0x2C,
        "n" | "keyn" => 0x2D,
        "m" | "keym" => 0x2E,
        "." | "period" => 0x2F,
        "tab" => 0x30,
        " " | "space" => 0x31,
        "`" | "backquote" | "grave" => 0x32,
        "backspace" | "delete" => 0x33,
        "escape" | "esc" => 0x35,
        "cmd" | "command" | "meta" | "super" | "win" | "os" => 0x37,
        "shift" | "shiftleft" => 0x38,
        "capslock" => 0x39,
        "alt" | "option" | "altleft" => 0x3A,
        "ctrl" | "control" | "controlleft" => 0x3B,
        "shiftright" => 0x3C,
        "altright" | "optionright" => 0x3D,
        "controlright" => 0x3E,
        "f1" => 0x7A,
        "f2" => 0x78,
        "f3" => 0x63,
        "f4" => 0x76,
        "f5" => 0x60,
        "f6" => 0x61,
        "f7" => 0x62,
        "f8" => 0x64,
        "f9" => 0x65,
        "f10" => 0x6D,
        "f11" => 0x67,
        "f12" => 0x6F,
        "home" => 0x73,
        "pageup" | "pgup" => 0x74,
        "forwarddelete" | "del" => 0x75,
        "end" => 0x77,
        "pagedown" | "pgdn" => 0x79,
        "left" | "arrowleft" => 0x7B,
        "right" | "arrowright" => 0x7C,
        "down" | "arrowdown" => 0x7D,
        "up" | "arrowup" => 0x7E,
        _ => return None,
    };
    let implied_shift = if token.len() == 1 && token.chars().all(|c| c.is_ascii_uppercase()) {
        CG_EVENT_FLAG_SHIFT
    } else {
        0
    };
    Some((code, implied_shift))
}

fn modifier_flag_for(token: &str) -> Option<(u64, u16)> {
    match token.trim().to_ascii_lowercase().as_str() {
        "cmd" | "command" | "meta" | "super" | "win" | "os" => Some((CG_EVENT_FLAG_COMMAND, 0x37)),
        "ctrl" | "control" => Some((CG_EVENT_FLAG_CONTROL, 0x3B)),
        "alt" | "opt" | "option" => Some((CG_EVENT_FLAG_ALTERNATE, 0x3A)),
        "shift" => Some((CG_EVENT_FLAG_SHIFT, 0x38)),
        "capslock" => Some((CG_EVENT_FLAG_ALPHA_SHIFT, 0x39)),
        _ => None,
    }
}

pub fn send_key_chord(chord: &str) -> Result<()> {
    let parts: Vec<&str> = chord
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        anyhow::bail!("empty key chord");
    }

    let mut flags = 0u64;
    let mut mod_codes: Vec<u16> = Vec::new();
    let mut main_key: Option<(u16, u64)> = None;

    for (i, part) in parts.iter().enumerate() {
        let is_last = i + 1 == parts.len();
        if !is_last {
            if let Some((flag, mc)) = modifier_flag_for(part) {
                flags |= flag;
                mod_codes.push(mc);
                continue;
            }
        }
        if let Some(pair) = lookup_macos_keycode(part) {
            main_key = Some(pair);
        } else if let Some((flag, mc)) = modifier_flag_for(part) {
            flags |= flag;
            main_key = Some((mc, 0));
        } else {
            anyhow::bail!("unsupported macOS key '{part}' in '{chord}'");
        }
    }

    let (keycode, implied_shift) = main_key.ok_or_else(|| anyhow!("missing key in '{chord}'"))?;
    flags |= implied_shift;

    unsafe {
        for &mc in &mod_codes {
            let _ = macmedia_key_event(mc, flags, 1);
        }
        if macmedia_key_event(keycode, flags, 1) != 0 {
            anyhow::bail!("CGEvent keydown failed");
        }
        std::thread::sleep(Duration::from_millis(8));
        let _ = macmedia_key_event(keycode, flags, 0);
        for &mc in mod_codes.iter().rev() {
            let _ = macmedia_key_event(mc, 0, 0);
        }
    }
    Ok(())
}

pub fn type_unicode(text: &str, submit: bool) -> Result<()> {
    let utf16: Vec<u16> = text.encode_utf16().collect();
    if !utf16.is_empty() {
        let rc = unsafe { macmedia_type_unicode(utf16.as_ptr(), utf16.len()) };
        if rc != 0 {
            anyhow::bail!("CGEvent Unicode typing failed");
        }
    }
    if submit {
        send_key_chord("return")?;
    }
    Ok(())
}

struct MacMouseState {
    x: f64,
    y: f64,
    held_button: i32,
    last_down_at: Option<Instant>,
    last_down_x: f64,
    last_down_y: f64,
    last_down_button: i32,
    click_count: i32,
}

impl MacMouseState {
    const fn new() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            held_button: 0,
            last_down_at: None,
            last_down_x: 0.0,
            last_down_y: 0.0,
            last_down_button: 0,
            click_count: 1,
        }
    }
}

static MOUSE_STATE: Mutex<MacMouseState> = Mutex::new(MacMouseState::new());

pub fn release_all_inputs() -> bool {
    if let Ok(mut st) = MOUSE_STATE.lock() {
        if st.held_button != 0 {
            let (lx, ly, btn) = (st.x, st.y, st.held_button);
            st.held_button = 0;
            unsafe {
                let _ = macmedia_mouse_button(lx, ly, btn, 0, 1);
            }
        }
    }
    unsafe { macmedia_release_all_inputs() == 0 }
}

pub fn dispatch_input(params: &Value) -> Result<Value> {
    let kind = params
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("mouse")
        .trim()
        .to_ascii_lowercase();

    if kind == "reset" {
        let ok = release_all_inputs();
        return Ok(json!({ "ok": ok, "kind": "reset", "method": "macos_cgevent" }));
    }

    if !has_accessibility_permission() {
        anyhow::bail!(
            "macOS 远程输入需要「辅助功能」权限：请在 系统设置 → 隐私与安全性 → 辅助功能 中勾选 Astmora"
        );
    }

    let explicit_display = params.get("display").and_then(Value::as_str);

    match kind.as_str() {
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
            type_unicode(text, submit)?;
            Ok(json!({ "ok": true, "method": "macos_cgevent_unicode" }))
        }
        "key" | "hotkey" => {
            let key = params
                .get("key")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("missing key"))?;
            send_key_chord(key)?;
            Ok(json!({ "ok": true, "method": "macos_cgevent_key", "key": key }))
        }
        "button" => {
            let button = params
                .get("button")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let chord = match button.as_str() {
                "back" => "cmd+[",
                "home" => "f11",
                "recents" | "overview" => "ctrl+up",
                other => anyhow::bail!("unsupported button '{other}'"),
            };
            send_key_chord(chord)?;
            Ok(json!({ "ok": true, "method": "macos_cgevent_key", "mappedKey": chord }))
        }
        "swipe" | "drag" => {
            let display = resolve_display(explicit_display)?;
            let x1 = read_coord(params, "x")
                .or_else(|| read_coord(params, "x1"))
                .ok_or_else(|| anyhow!("missing x"))?;
            let y1 = read_coord(params, "y")
                .or_else(|| read_coord(params, "y1"))
                .ok_or_else(|| anyhow!("missing y"))?;
            let x2 = read_coord(params, "x2").ok_or_else(|| anyhow!("missing x2"))?;
            let y2 = read_coord(params, "y2").ok_or_else(|| anyhow!("missing y2"))?;
            let button = parse_mouse_button(params.get("button").and_then(Value::as_str));
            let duration_ms = params
                .get("duration_ms")
                .or_else(|| params.get("durationMs"))
                .and_then(Value::as_u64)
                .unwrap_or(220)
                .clamp(40, 2000);
            let steps = ((duration_ms / 16).clamp(4, 30)) as u32;
            let step_sleep = Duration::from_millis((duration_ms / u64::from(steps)).max(8));

            let (sx, sy) = map_point_to_display(&display, params, x1, y1);
            let (ex, ey) = map_point_to_display(&display, params, x2, y2);

            unsafe {
                let _ = macmedia_mouse_move(sx, sy, 0);
                let _ = macmedia_mouse_button(sx, sy, button, 1, 1);
            }
            for step in 1..=steps {
                std::thread::sleep(step_sleep);
                let t = f64::from(step) / f64::from(steps);
                let mx = sx + (ex - sx) * t;
                let my = sy + (ey - sy) * t;
                unsafe {
                    let _ = macmedia_mouse_move(mx, my, button);
                }
            }
            unsafe {
                let _ = macmedia_mouse_button(ex, ey, button, 0, 1);
            }
            Ok(json!({ "ok": true, "method": "macos_cgevent_drag", "display": display.name }))
        }
        "tap" | "mouse" => {
            let display = resolve_display(explicit_display)?;
            let action = params
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("click")
                .trim()
                .to_ascii_lowercase();
            let button = parse_mouse_button(params.get("button").and_then(Value::as_str));
            let point = match (read_coord(params, "x"), read_coord(params, "y")) {
                (Some(x), Some(y)) => Some(map_point_to_display(&display, params, x, y)),
                _ => None,
            };

            match action.as_str() {
                "move" => {
                    let (px, py) = point.ok_or_else(|| anyhow!("missing x/y"))?;
                    let dragged = if let Ok(mut st) = MOUSE_STATE.lock() {
                        st.x = px;
                        st.y = py;
                        st.held_button
                    } else {
                        0
                    };
                    unsafe { macmedia_mouse_move(px, py, dragged) };
                }
                "down" => {
                    let (px, py) = point.ok_or_else(|| anyhow!("missing x/y"))?;
                    let click_count = if let Ok(mut st) = MOUSE_STATE.lock() {
                        let now = Instant::now();
                        let same_spot = st.last_down_button == button
                            && st
                                .last_down_at
                                .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(450))
                            && (px - st.last_down_x).hypot(py - st.last_down_y) <= 6.0;
                        st.click_count = if same_spot {
                            (st.click_count + 1).min(3)
                        } else {
                            1
                        };
                        st.last_down_at = Some(now);
                        st.last_down_x = px;
                        st.last_down_y = py;
                        st.last_down_button = button;
                        st.x = px;
                        st.y = py;
                        st.held_button = button;
                        st.click_count
                    } else {
                        1
                    };
                    unsafe {
                        let _ = macmedia_mouse_move(px, py, 0);
                        let _ = macmedia_mouse_button(px, py, button, 1, click_count);
                    }
                }
                "up" => {
                    let (px, py, click_count) = if let Some(p) = point {
                        if let Ok(mut st) = MOUSE_STATE.lock() {
                            st.x = p.0;
                            st.y = p.1;
                            st.held_button = 0;
                            (p.0, p.1, st.click_count.max(1))
                        } else {
                            (p.0, p.1, 1)
                        }
                    } else if let Ok(mut st) = MOUSE_STATE.lock() {
                        st.held_button = 0;
                        (st.x, st.y, st.click_count.max(1))
                    } else {
                        anyhow::bail!("missing x/y");
                    };
                    unsafe {
                        let _ = macmedia_mouse_button(px, py, button, 0, click_count);
                    }
                }
                "double" | "double_click" => {
                    let (px, py) = point.ok_or_else(|| anyhow!("missing x/y"))?;
                    if let Ok(mut st) = MOUSE_STATE.lock() {
                        st.x = px;
                        st.y = py;
                        st.held_button = 0;
                        st.click_count = 2;
                    }
                    unsafe {
                        let _ = macmedia_mouse_move(px, py, 0);
                        let _ = macmedia_mouse_button(px, py, button, 1, 1);
                        let _ = macmedia_mouse_button(px, py, button, 0, 1);
                        std::thread::sleep(Duration::from_millis(25));
                        let _ = macmedia_mouse_button(px, py, button, 1, 2);
                        let _ = macmedia_mouse_button(px, py, button, 0, 2);
                    }
                }
                "right" | "right_click" => {
                    let (px, py) = point.ok_or_else(|| anyhow!("missing x/y"))?;
                    if let Ok(mut st) = MOUSE_STATE.lock() {
                        st.x = px;
                        st.y = py;
                        st.held_button = 0;
                        st.click_count = 1;
                    }
                    unsafe {
                        let _ = macmedia_mouse_move(px, py, 0);
                        let _ = macmedia_mouse_button(px, py, 2, 1, 1);
                        let _ = macmedia_mouse_button(px, py, 2, 0, 1);
                    }
                }
                "scroll" | "wheel" => {
                    let (px, py) = point.unwrap_or((f64::NAN, f64::NAN));
                    let dy = if let Some(raw_delta) = params.get("delta").and_then(Value::as_i64) {
                        ((raw_delta as f64) / 40.0).round().clamp(-30.0, 30.0) as i32
                    } else {
                        // Web sends dy > 0 for scroll-down; CGEvent negative dy scrolls down.
                        let raw_dy = params.get("dy").and_then(Value::as_i64).unwrap_or(1);
                        -(raw_dy.clamp(-20, 20) as i32 * 3)
                    };
                    let dx = params
                        .get("dx")
                        .and_then(Value::as_i64)
                        .map(|v| -(v.clamp(-20, 20) as i32 * 3))
                        .unwrap_or(0);
                    unsafe {
                        let _ = macmedia_mouse_scroll(px, py, dy, dx);
                    }
                }
                _ => {
                    let (px, py) = point.ok_or_else(|| anyhow!("missing x/y"))?;
                    if let Ok(mut st) = MOUSE_STATE.lock() {
                        st.x = px;
                        st.y = py;
                        st.held_button = 0;
                        st.click_count = 1;
                    }
                    unsafe {
                        let _ = macmedia_mouse_move(px, py, 0);
                        let _ = macmedia_mouse_button(px, py, button, 1, 1);
                        let _ = macmedia_mouse_button(px, py, button, 0, 1);
                    }
                }
            }
            Ok(json!({ "ok": true, "method": "macos_cgevent_mouse", "display": display.name }))
        }
        other => anyhow::bail!("unsupported input kind '{other}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_common_macos_virtual_keycodes() {
        assert_eq!(lookup_macos_keycode("a"), Some((0x00, 0)));
        assert_eq!(lookup_macos_keycode("A"), Some((0x00, CG_EVENT_FLAG_SHIFT)));
        assert_eq!(lookup_macos_keycode("Return"), Some((0x24, 0)));
        assert_eq!(lookup_macos_keycode("Escape"), Some((0x35, 0)));
        assert_eq!(lookup_macos_keycode("ArrowUp"), Some((0x7E, 0)));
        assert_eq!(lookup_macos_keycode("F11"), Some((0x67, 0)));
    }

    #[test]
    fn enumerates_active_macos_displays() {
        let displays = list_displays();
        assert!(!displays.is_empty(), "expected at least one active macOS display");
        assert!(displays.iter().any(|d| d.primary));
        assert!(displays[0].width > 0 && displays[0].height > 0);
    }

    #[test]
    fn capture_dims_preserve_native_text_on_standard_tiers_and_scale_on_weak_tiers() {
        // 1872x2058 stays native 1:1 on T0 (3840), T1 (2560), and T2 (1920).
        assert_eq!(compute_capture_dims(1872, 2058, 3840), (1872, 2058));
        assert_eq!(compute_capture_dims(1872, 2058, 2560), (1872, 2058));
        assert_eq!(compute_capture_dims(1872, 2058, 1920), (1872, 2058));
        // Weak network T3 (1600) & T4 (1280) downscale cleanly to even dimensions.
        assert_eq!(compute_capture_dims(1872, 2058, 1600), (1454, 1600));
        assert_eq!(compute_capture_dims(1872, 2058, 1280), (1164, 1280));
        // 4K displays still respect T1/T2 edge limits.
        assert_eq!(compute_capture_dims(3840, 2160, 2560), (2560, 1440));
    }

    #[test]
    fn encodes_bgra_rect_to_valid_png() {
        let mut bgra = vec![0u8; 32 * 24 * 4];
        for px in bgra.chunks_exact_mut(4) {
            px[0] = 0xEE;
            px[1] = 0x88;
            px[2] = 0x22;
            px[3] = 0xFF;
        }
        let png = encode_bgra_to_png(&bgra, 32, 24).expect("BGRA->PNG encode");
        assert!(png.len() > 24);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }
}
