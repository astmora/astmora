//! Native Linux GTK3 + Cairo + `zwlr_layer_shell_v1` WeChat-style instant-freeze screenshot overlay.
//!
//! Architecture (zero focus loss before capture + 100% pure Cairo vector icons):
//! 1. BEFORE calling `gtk::init()` or creating any Wayland/X11 surface, captures every active
//!    monitor into RAM via `grim -o <output> -t ppm -` (raw uncompressed PPM, ~14ms) or `xcap`
//!    on X11, plus queries Niri window geometries for smart hover window-snapping.
//! 2. Maps one fullscreen `Layer::Overlay` GTK3+Cairo window per monitor displaying the frozen
//!    HiDPI 1:1 snapshot with Obsidian Liquid Glass chrome, 100% hand-drawn Cairo vector icons
//!    (zero missing Unicode/emoji tofu glyphs), 5-color annotation swatch bar, live 4x pixel
//!    magnifier loupe + `#RRGGBB` color picker, 8-handle selection adjustment, 5 live annotation
//!    tools (Rect / Ellipse / Arrow / Brush / Mosaic) + Undo, and floating action bar.

use std::{
    cell::RefCell,
    collections::HashMap,
    f64::consts::PI,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    rc::Rc,
    sync::Arc,
};

use gdk::EventMask;
use gtk::prelude::*;
use gtk::{DrawingArea, Window, WindowType};
use image::RgbaImage;
use serde::Deserialize;

use crate::native_pet::layer_shell::{self, Edge, KeyboardMode, Layer};
use crate::screenshot_engine::{
    apply_mosaic_stroke, apply_resize, bake_and_crop_rgba, compute_toolbar_layout_with_tool,
    hit_test_selection, parse_ppm_p6, pick_window_hint, sample_pixel_rgb,
    save_screenshot_to_pictures, Annotation, OverlayOutcomeAction, OverlayResult, RectF,
    ResizeHandle, ToolKind, ToolbarAction, WindowHint, ANNOTATION_PALETTE, HANDLE_HIT_RADIUS,
};

const CJK_FONT: &str = "Noto Sans CJK SC";
const MONO_FONT: &str = "Monospace";

#[derive(Debug, Clone)]
struct CapturedMonitor {
    logical_x: i32,
    logical_y: i32,
    logical_w: f64,
    logical_h: f64,
    focused: bool,
    image: Arc<RgbaImage>,
    window_hints: Vec<WindowHint>,
}

#[derive(Debug, Deserialize)]
struct NiriOutputLogical {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

#[derive(Debug, Deserialize)]
struct NiriOutput {
    name: String,
    logical: Option<NiriOutputLogical>,
}

#[derive(Debug, Deserialize)]
struct NiriWorkspace {
    id: u64,
    output: Option<String>,
    is_active: bool,
    is_focused: bool,
}

#[derive(Debug, Deserialize)]
struct NiriWindowLayout {
    tile_size: Option<(f64, f64)>,
    tile_pos_in_workspace_view: Option<(f64, f64)>,
}

#[derive(Debug, Deserialize)]
struct NiriWindow {
    title: Option<String>,
    workspace_id: Option<u64>,
    is_focused: bool,
    layout: Option<NiriWindowLayout>,
}

fn query_niri_metadata()
-> Option<(Vec<(String, i32, i32, f64, f64, bool)>, HashMap<String, Vec<WindowHint>>)> {
    std::env::var_os("NIRI_SOCKET")?;

    let out_raw = Command::new("niri")
        .args(["msg", "-j", "outputs"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out_raw.status.success() {
        return None;
    }
    let outputs_map: HashMap<String, NiriOutput> = serde_json::from_slice(&out_raw.stdout).ok()?;
    if outputs_map.is_empty() {
        return None;
    }

    let mut active_ws_to_output: HashMap<u64, String> = HashMap::new();
    let mut focused_output: Option<String> = None;
    if let Ok(ws_raw) = Command::new("niri")
        .args(["msg", "-j", "workspaces"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        && ws_raw.status.success()
        && let Ok(workspaces) = serde_json::from_slice::<Vec<NiriWorkspace>>(&ws_raw.stdout)
    {
        for ws in workspaces {
            if let Some(ref out_name) = ws.output {
                if ws.is_active {
                    active_ws_to_output.insert(ws.id, out_name.clone());
                }
                if ws.is_focused {
                    focused_output = Some(out_name.clone());
                }
            }
        }
    }

    let mut hints_by_output: HashMap<String, Vec<WindowHint>> = HashMap::new();
    if let Ok(win_raw) = Command::new("niri")
        .args(["msg", "-j", "windows"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        && win_raw.status.success()
        && let Ok(windows) = serde_json::from_slice::<Vec<NiriWindow>>(&win_raw.stdout)
    {
        let mut sorted: Vec<NiriWindow> = windows;
        sorted.sort_by_key(|w| !w.is_focused);
        for w in sorted {
            let Some(ws_id) = w.workspace_id else { continue };
            let Some(out_name) = active_ws_to_output.get(&ws_id) else {
                continue;
            };
            let Some(layout) = w.layout else { continue };
            let (Some((tx, ty)), Some((tw, th))) =
                (layout.tile_pos_in_workspace_view, layout.tile_size)
            else {
                continue;
            };
            let rect = RectF::new(tx, ty, tw, th);
            if rect.is_valid() {
                hints_by_output
                    .entry(out_name.clone())
                    .or_default()
                    .push(WindowHint {
                        rect,
                        title: w.title.unwrap_or_default(),
                    });
            }
        }
    }

    let mut outputs = Vec::new();
    for (_, o) in outputs_map {
        let Some(logical) = o.logical else { continue };
        if logical.width == 0 || logical.height == 0 {
            continue;
        }
        let is_focused = focused_output.as_deref() == Some(o.name.as_str());
        outputs.push((
            o.name,
            logical.x,
            logical.y,
            f64::from(logical.width),
            f64::from(logical.height),
            is_focused,
        ));
    }
    outputs.sort_by_key(|item| (item.1, item.2));
    if outputs.is_empty() {
        return None;
    }
    Some((outputs, hints_by_output))
}

fn grim_capture_ppm(output_name: Option<&str>) -> Result<RgbaImage, String> {
    let mut cmd = Command::new("grim");
    if let Some(out) = output_name {
        cmd.args(["-o", out]);
    }
    let out = cmd
        .args(["-t", "ppm", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("启动 grim 快照失败：{error}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "grim 快照失败".into()
        } else {
            format!("grim 快照失败：{err}")
        });
    }
    parse_ppm_p6(&out.stdout)
}

/// Captures frozen snapshots of all active monitors BEFORE `gtk::init()` creates any window.
fn capture_all_monitors_pre_gtk() -> Result<(Vec<CapturedMonitor>, Option<Arc<RgbaImage>>), String> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        if let Some((outputs, mut hints_map)) = query_niri_metadata() {
            let mut handles = Vec::with_capacity(outputs.len());
            for (name, lx, ly, lw, lh, focused) in outputs {
                let hints = hints_map.remove(&name).unwrap_or_default();
                let handle = std::thread::spawn(move || -> Result<CapturedMonitor, String> {
                    let img = grim_capture_ppm(Some(&name))?;
                    Ok(CapturedMonitor {
                        logical_x: lx,
                        logical_y: ly,
                        logical_w: lw,
                        logical_h: lh,
                        focused,
                        image: Arc::new(img),
                        window_hints: hints,
                    })
                });
                handles.push(handle);
            }
            let mut captured = Vec::new();
            for h in handles {
                if let Ok(Ok(mon)) = h.join() {
                    captured.push(mon);
                }
            }
            if !captured.is_empty() {
                return Ok((captured, None));
            }
        }

        if let Ok(full_img) = grim_capture_ppm(None) {
            return Ok((Vec::new(), Some(Arc::new(full_img))));
        }
    }

    let monitors = xcap::Monitor::all().map_err(|error| format!("枚举显示器失败：{error}"))?;
    let mut captured = Vec::new();
    for mon in monitors {
        let Ok(img) = mon.capture_image() else { continue };
        let lx = mon.x().unwrap_or(0);
        let ly = mon.y().unwrap_or(0);
        let lw = f64::from(mon.width().unwrap_or(img.width()));
        let lh = f64::from(mon.height().unwrap_or(img.height()));
        let focused = mon.is_primary().unwrap_or(false);
        captured.push(CapturedMonitor {
            logical_x: lx,
            logical_y: ly,
            logical_w: lw.max(1.0),
            logical_h: lh.max(1.0),
            focused,
            image: Arc::new(img),
            window_hints: Vec::new(),
        });
    }
    if captured.is_empty() {
        return Err("未检测到可用的显示器".into());
    }
    Ok((captured, None))
}

fn rgba_to_cairo_surface(
    img: &RgbaImage,
    logical_w: f64,
    logical_h: f64,
) -> Result<gtk::cairo::ImageSurface, String> {
    let w = img.width() as i32;
    let h = img.height() as i32;
    let mut surface = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, w, h)
        .map_err(|error| format!("创建 Cairo 图像缓冲失败：{error}"))?;
    let stride = surface.stride() as usize;
    {
        let mut data = surface
            .data()
            .map_err(|error| format!("锁定 Cairo 图像缓冲失败：{error}"))?;
        let raw = img.as_raw();
        let row_bytes = (w as usize) * 4;
        for y in 0..(h as usize) {
            let src_row = &raw[y * row_bytes..(y + 1) * row_bytes];
            let dst_row = &mut data[y * stride..y * stride + row_bytes];
            for x in 0..(w as usize) {
                let s = x * 4;
                dst_row[s] = src_row[s + 2];
                dst_row[s + 1] = src_row[s + 1];
                dst_row[s + 2] = src_row[s];
                dst_row[s + 3] = 255;
            }
        }
    }
    surface.mark_dirty();
    if logical_w > 0.0 && logical_h > 0.0 {
        surface.set_device_scale(
            f64::from(img.width()) / logical_w,
            f64::from(img.height()) / logical_h,
        );
    }
    Ok(surface)
}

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

struct SharedOverlayState {
    active_monitor: Option<usize>,
    selection: Option<RectF>,
    hover_monitor: usize,
    pointer_known: bool,
    pointer_x: f64,
    pointer_y: f64,
    hovered_window: Option<RectF>,
    hovered_toolbar: Option<ToolbarAction>,
    active_tool: ToolKind,
    color_idx: usize,
    annotations: Vec<Annotation>,
    mosaic_cache_monitor: Option<usize>,
    mosaic_cache_count: usize,
    mosaic_preview_surface: Option<gtk::cairo::ImageSurface>,
    drag: DragMode,
    last_click_time_ms: u32,
    last_click_pos: (f64, f64),
    finished: bool,
    output_path: PathBuf,
    result: Option<Result<OverlayResult, String>>,
    drawings: Vec<DrawingArea>,
    windows: Vec<Window>,
}

impl SharedOverlayState {
    fn current_color(&self) -> [u8; 4] {
        ANNOTATION_PALETTE[self.color_idx.min(ANNOTATION_PALETTE.len() - 1)]
    }
}

struct MonitorView {
    idx: usize,
    logical_w: f64,
    logical_h: f64,
    image: Arc<RgbaImage>,
    surface: gtk::cairo::ImageSurface,
    hints: Vec<WindowHint>,
}

fn queue_all_draws(state: &SharedOverlayState) {
    for d in &state.drawings {
        d.queue_draw();
    }
}

fn rebuild_mosaic_preview_if_needed(state: &mut SharedOverlayState, view: &MonitorView) {
    let mosaic_count = state
        .annotations
        .iter()
        .filter(|a| matches!(a, Annotation::Mosaic { .. }))
        .count()
        + usize::from(matches!(state.drag, DragMode::DrawingMosaic { .. }));
    if mosaic_count == 0 {
        state.mosaic_preview_surface = None;
        state.mosaic_cache_count = 0;
        state.mosaic_cache_monitor = None;
        return;
    }
    let live_mosaic = matches!(state.drag, DragMode::DrawingMosaic { .. });
    if !live_mosaic
        && state.mosaic_cache_monitor == Some(view.idx)
        && state.mosaic_cache_count == mosaic_count
        && state.mosaic_preview_surface.is_some()
    {
        return;
    }

    let mut working = (*view.image).clone();
    let sx = f64::from(working.width()) / view.logical_w.max(1.0);
    let sy = f64::from(working.height()) / view.logical_h.max(1.0);
    let scale = (sx + sy) * 0.5;
    for ann in &state.annotations {
        if let Annotation::Mosaic {
            points,
            radius,
            block_size,
        } = ann
        {
            let pts: Vec<(f64, f64)> = points.iter().map(|&(x, y)| (x * sx, y * sy)).collect();
            apply_mosaic_stroke(
                &mut working,
                &pts,
                (*radius * scale).max(6.0),
                ((f64::from(*block_size) * scale).round() as u32).max(6),
            );
        }
    }
    if let DragMode::DrawingMosaic { ref points } = state.drag {
        let pts: Vec<(f64, f64)> = points.iter().map(|&(x, y)| (x * sx, y * sy)).collect();
        apply_mosaic_stroke(
            &mut working,
            &pts,
            (13.0 * scale).max(6.0),
            ((12.0 * scale).round() as u32).max(6),
        );
    }
    if let Ok(surf) = rgba_to_cairo_surface(&working, view.logical_w, view.logical_h) {
        state.mosaic_preview_surface = Some(surf);
        state.mosaic_cache_monitor = Some(view.idx);
        state.mosaic_cache_count = mosaic_count;
    }
}

fn finish_with_action(
    state: &mut SharedOverlayState,
    views: &[Rc<MonitorView>],
    action: OverlayOutcomeAction,
) {
    if state.finished {
        return;
    }
    let Some(mon_idx) = state.active_monitor else {
        cancel_overlay(state);
        return;
    };
    let Some(sel) = state.selection else {
        cancel_overlay(state);
        return;
    };
    let Some(view) = views.get(mon_idx) else {
        cancel_overlay(state);
        return;
    };

    let outcome = (|| -> Result<OverlayResult, String> {
        let cropped = bake_and_crop_rgba(
            &view.image,
            view.logical_w,
            view.logical_h,
            sel,
            &state.annotations,
        )?;
        cropped
            .save(&state.output_path)
            .map_err(|error| format!("保存截图失败：{error}"))?;
        let saved_path = if action == OverlayOutcomeAction::Save {
            Some(save_screenshot_to_pictures(&state.output_path)?)
        } else {
            None
        };
        Ok(OverlayResult {
            action,
            path: Some(state.output_path.clone()),
            saved_path,
            color_hex: None,
        })
    })();

    state.finished = true;
    state.result = Some(outcome);
    for w in &state.windows {
        w.hide();
    }
    gtk::main_quit();
}

fn finish_with_color_pick(state: &mut SharedOverlayState, views: &[Rc<MonitorView>]) {
    if state.finished {
        return;
    }
    let Some(view) = views.get(state.hover_monitor) else {
        return;
    };
    let (_, _, _, hex) = sample_pixel_rgb(
        &view.image,
        view.logical_w,
        view.logical_h,
        state.pointer_x,
        state.pointer_y,
    );
    state.finished = true;
    state.result = Some(Ok(OverlayResult {
        action: OverlayOutcomeAction::ColorPicked,
        path: None,
        saved_path: None,
        color_hex: Some(hex),
    }));
    for w in &state.windows {
        w.hide();
    }
    gtk::main_quit();
}

fn cancel_overlay(state: &mut SharedOverlayState) {
    if state.finished {
        return;
    }
    state.finished = true;
    state.result = None;
    for w in &state.windows {
        w.hide();
    }
    gtk::main_quit();
}

// ---------------------------------------------------------------------------
// Obsidian Liquid Glass & Pure Cairo Vector Icon Primitives
// ---------------------------------------------------------------------------

fn draw_rounded_rect(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rad = r.min(w * 0.5).min(h * 0.5).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - rad, y + rad, rad, -PI * 0.5, 0.0);
    cr.arc(x + w - rad, y + h - rad, rad, 0.0, PI * 0.5);
    cr.arc(x + rad, y + h - rad, rad, PI * 0.5, PI);
    cr.arc(x + rad, y + rad, rad, PI, PI * 1.5);
    cr.close_path();
}

fn draw_obsidian_panel(cr: &gtk::cairo::Context, r: RectF, radius: f64) {
    // Soft multi-layer elevation shadow
    draw_rounded_rect(cr, r.x - 1.5, r.y + 5.0, r.w + 3.0, r.h + 2.0, radius + 1.5);
    cr.set_source_rgba(0.0, 0.01, 0.04, 0.48);
    let _ = cr.fill();

    // Obsidian glass gradient body
    let bg = gtk::cairo::LinearGradient::new(r.x, r.y, r.x, r.bottom());
    bg.add_color_stop_rgba(0.0, 0.086, 0.114, 0.180, 0.95);
    bg.add_color_stop_rgba(1.0, 0.047, 0.067, 0.118, 0.96);
    draw_rounded_rect(cr, r.x, r.y, r.w, r.h, radius);
    let _ = cr.set_source(&bg);
    let _ = cr.fill_preserve();

    // Specular rim highlight
    let rim = gtk::cairo::LinearGradient::new(r.x, r.y, r.x, r.bottom());
    rim.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.24);
    rim.add_color_stop_rgba(0.45, 0.45, 0.78, 0.98, 0.14);
    rim.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.08);
    let _ = cr.set_source(&rim);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

fn draw_toolbar_icon(
    cr: &gtk::cairo::Context,
    action: ToolbarAction,
    rect: RectF,
    r: f64,
    g: f64,
    b: f64,
    alpha: f64,
) {
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let _ = cr.save();
    cr.set_source_rgba(r, g, b, alpha);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.set_line_join(gtk::cairo::LineJoin::Round);

    match action {
        ToolbarAction::Tool(ToolKind::Rect) => {
            cr.set_line_width(1.7);
            draw_rounded_rect(cr, cx - 7.0, cy - 5.2, 14.0, 10.4, 2.0);
            let _ = cr.stroke();
        }
        ToolbarAction::Tool(ToolKind::Ellipse) => {
            cr.set_line_width(1.7);
            cr.new_sub_path();
            cr.arc(cx, cy, 6.2, 0.0, 2.0 * PI);
            let _ = cr.stroke();
        }
        ToolbarAction::Tool(ToolKind::Arrow) => {
            cr.set_line_width(1.8);
            cr.move_to(cx - 5.8, cy + 5.8);
            cr.line_to(cx + 4.2, cy - 4.2);
            let _ = cr.stroke();
            // Filled crisp arrowhead
            cr.move_to(cx + 6.4, cy - 6.4);
            cr.line_to(cx + 0.6, cy - 5.4);
            cr.line_to(cx + 5.4, cy - 0.6);
            cr.close_path();
            let _ = cr.fill();
        }
        ToolbarAction::Tool(ToolKind::Brush) => {
            // Angled pen silhouette + subtle stroke trail
            cr.set_line_width(1.6);
            cr.move_to(cx - 5.8, cy + 5.8);
            cr.line_to(cx - 4.2, cy + 1.4);
            cr.line_to(cx + 2.8, cy - 5.6);
            cr.line_to(cx + 5.8, cy - 2.6);
            cr.line_to(cx - 1.2, cy + 4.4);
            cr.close_path();
            let _ = cr.stroke();
            cr.move_to(cx + 0.8, cy - 3.6);
            cr.line_to(cx + 3.8, cy - 0.6);
            let _ = cr.stroke();
        }
        ToolbarAction::Tool(ToolKind::Mosaic) => {
            // 3x3 alternating pixel mosaic tiles
            let cell = 4.0;
            let gap = 0.9;
            let step = cell + gap;
            let start_x = cx - step * 1.5 + gap * 0.5;
            let start_y = cy - step * 1.5 + gap * 0.5;
            for row in 0..3 {
                for col in 0..3 {
                    let a = if (row + col) % 2 == 0 {
                        alpha * 0.96
                    } else {
                        alpha * 0.28
                    };
                    cr.set_source_rgba(r, g, b, a);
                    draw_rounded_rect(
                        cr,
                        start_x + f64::from(col) * step,
                        start_y + f64::from(row) * step,
                        cell,
                        cell,
                        0.8,
                    );
                    let _ = cr.fill();
                }
            }
        }
        ToolbarAction::Undo => {
            // Smooth counter-clockwise curved undo arrow
            cr.set_line_width(1.7);
            cr.move_to(cx - 5.2, cy - 2.2);
            cr.line_to(cx + 1.6, cy - 2.2);
            cr.arc(cx + 1.6, cy + 2.0, 4.2, -PI * 0.5, PI * 0.5);
            cr.line_to(cx - 1.4, cy + 6.2);
            let _ = cr.stroke();
            // Left chevron tip
            cr.move_to(cx - 2.2, cy - 5.4);
            cr.line_to(cx - 5.6, cy - 2.2);
            cr.line_to(cx - 2.2, cy + 1.0);
            let _ = cr.stroke();
        }
        ToolbarAction::Save => {
            // Modern download-to-tray icon
            cr.set_line_width(1.7);
            cr.move_to(cx, cy - 6.0);
            cr.line_to(cx, cy + 2.2);
            let _ = cr.stroke();
            cr.move_to(cx - 3.6, cy - 0.8);
            cr.line_to(cx, cy + 2.8);
            cr.line_to(cx + 3.6, cy - 0.8);
            let _ = cr.stroke();
            // Bottom tray U-shape
            cr.move_to(cx - 6.2, cy + 2.2);
            cr.line_to(cx - 6.2, cy + 5.6);
            cr.line_to(cx + 6.2, cy + 5.6);
            cr.line_to(cx + 6.2, cy + 2.2);
            let _ = cr.stroke();
        }
        ToolbarAction::SendToAi => {
            // 4-point sparkle star + crisp bold "AI"
            let sx = rect.x + 14.0;
            let sy = cy;
            cr.move_to(sx, sy - 5.8);
            cr.curve_to(sx + 0.6, sy - 1.4, sx + 1.4, sy - 0.6, sx + 5.8, sy);
            cr.curve_to(sx + 1.4, sy + 0.6, sx + 0.6, sy + 1.4, sx, sy + 5.8);
            cr.curve_to(sx - 0.6, sy + 1.4, sx - 1.4, sy + 0.6, sx - 5.8, sy);
            cr.curve_to(sx - 1.4, sy - 0.6, sx - 0.6, sy - 1.4, sx, sy - 5.8);
            cr.close_path();
            let _ = cr.fill();

            cr.select_font_face(CJK_FONT, gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
            cr.set_font_size(12.2);
            cr.move_to(rect.x + 24.0, cy + 4.5);
            let _ = cr.show_text("AI");
        }
        ToolbarAction::Cancel => {
            cr.set_line_width(1.85);
            cr.move_to(cx - 4.8, cy - 4.8);
            cr.line_to(cx + 4.8, cy + 4.8);
            cr.move_to(cx + 4.8, cy - 4.8);
            cr.line_to(cx - 4.8, cy + 4.8);
            let _ = cr.stroke();
        }
        ToolbarAction::Complete => {
            // Crisp vector checkmark + bold "完成"
            let kx = rect.x + 12.5;
            cr.set_line_width(2.0);
            cr.move_to(kx - 3.8, cy + 0.3);
            cr.line_to(kx - 1.0, cy + 3.4);
            cr.line_to(kx + 4.6, cy - 3.4);
            let _ = cr.stroke();

            cr.select_font_face(CJK_FONT, gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
            cr.set_font_size(12.5);
            cr.move_to(rect.x + 23.0, cy + 4.6);
            let _ = cr.show_text("完成");
        }
        ToolbarAction::Tool(ToolKind::Select) | ToolbarAction::Color(_) => {}
    }

    let _ = cr.restore();
}

fn draw_cairo_arrow(
    cr: &gtk::cairo::Context,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    stroke: f64,
    color: [u8; 4],
) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 2.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let head_len = (stroke * 4.2).clamp(12.0, 30.0).min(len * 0.7);
    let head_hw = head_len * 0.48;
    let bx = x1 - ux * head_len;
    let by = y1 - uy * head_len;
    let px = -uy;
    let py = ux;

    cr.set_source_rgba(
        f64::from(color[0]) / 255.0,
        f64::from(color[1]) / 255.0,
        f64::from(color[2]) / 255.0,
        f64::from(color[3]) / 255.0,
    );
    cr.set_line_width(stroke);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.move_to(x0, y0);
    cr.line_to(x1 - ux * head_len * 0.65, y1 - uy * head_len * 0.65);
    let _ = cr.stroke();

    cr.move_to(x1, y1);
    cr.line_to(bx + px * head_hw, by + py * head_hw);
    cr.line_to(bx - px * head_hw, by - py * head_hw);
    cr.close_path();
    let _ = cr.fill();
}

fn draw_annotation_cairo(cr: &gtk::cairo::Context, ann: &Annotation) {
    match ann {
        Annotation::Rect {
            rect,
            color,
            stroke,
        } => {
            let r = rect.normalized();
            cr.set_source_rgba(
                f64::from(color[0]) / 255.0,
                f64::from(color[1]) / 255.0,
                f64::from(color[2]) / 255.0,
                f64::from(color[3]) / 255.0,
            );
            cr.set_line_width(*stroke);
            cr.set_line_join(gtk::cairo::LineJoin::Round);
            cr.rectangle(r.x, r.y, r.w, r.h);
            let _ = cr.stroke();
        }
        Annotation::Ellipse {
            rect,
            color,
            stroke,
        } => {
            let r = rect.normalized();
            if r.w < 1.0 || r.h < 1.0 {
                return;
            }
            let _ = cr.save();
            cr.translate(r.x + r.w * 0.5, r.y + r.h * 0.5);
            cr.scale(r.w * 0.5, r.h * 0.5);
            cr.arc(0.0, 0.0, 1.0, 0.0, std::f64::consts::TAU);
            let _ = cr.restore();
            cr.set_source_rgba(
                f64::from(color[0]) / 255.0,
                f64::from(color[1]) / 255.0,
                f64::from(color[2]) / 255.0,
                f64::from(color[3]) / 255.0,
            );
            cr.set_line_width(*stroke);
            let _ = cr.stroke();
        }
        Annotation::Arrow {
            x0,
            y0,
            x1,
            y1,
            color,
            stroke,
        } => draw_cairo_arrow(cr, *x0, *y0, *x1, *y1, *stroke, *color),
        Annotation::Brush {
            points,
            color,
            stroke,
        } => {
            if points.is_empty() {
                return;
            }
            cr.set_source_rgba(
                f64::from(color[0]) / 255.0,
                f64::from(color[1]) / 255.0,
                f64::from(color[2]) / 255.0,
                f64::from(color[3]) / 255.0,
            );
            cr.set_line_width(*stroke);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.set_line_join(gtk::cairo::LineJoin::Round);
            cr.move_to(points[0].0, points[0].1);
            for &(px, py) in points.iter().skip(1) {
                cr.line_to(px, py);
            }
            let _ = cr.stroke();
        }
        Annotation::Mosaic { .. } => {}
    }
}

fn draw_magnifier_loupe(
    cr: &gtk::cairo::Context,
    view: &MonitorView,
    px: f64,
    py: f64,
    sel_dims: Option<(u32, u32)>,
) {
    let loupe_w = 136.0;
    let preview_h = 98.0;
    let footer_h = 42.0;
    let total_h = preview_h + footer_h;

    let mut lx = px + 22.0;
    let mut ly = py + 22.0;
    if lx + loupe_w > view.logical_w - 10.0 {
        lx = (px - loupe_w - 22.0).max(10.0);
    }
    if ly + total_h > view.logical_h - 10.0 {
        ly = (py - total_h - 22.0).max(10.0);
    }

    let _ = cr.save();
    draw_obsidian_panel(cr, RectF::new(lx, ly, loupe_w, total_h), 11.0);

    // Clipped 4x nearest-neighbor zoomed pixel preview
    let _ = cr.save();
    draw_rounded_rect(cr, lx + 2.0, ly + 2.0, loupe_w - 4.0, preview_h - 2.0, 9.0);
    cr.clip();

    let zoom = 4.0;
    let cx = lx + loupe_w * 0.5;
    let cy = ly + preview_h * 0.5;
    cr.translate(cx - px * zoom, cy - py * zoom);
    cr.scale(zoom, zoom);
    let _ = cr.set_source_surface(&view.surface, 0.0, 0.0);
    cr.source().set_filter(gtk::cairo::Filter::Nearest);
    let _ = cr.paint();
    let _ = cr.restore();

    // Center pixel crosshair
    cr.set_source_rgba(0.22, 0.74, 0.97, 0.85);
    cr.set_line_width(1.1);
    cr.move_to(lx + 2.0, cy);
    cr.line_to(lx + loupe_w - 2.0, cy);
    cr.move_to(cx, ly + 2.0);
    cr.line_to(cx, ly + preview_h);
    let _ = cr.stroke();

    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    cr.set_line_width(1.0);
    cr.rectangle(cx - 2.5, cy - 2.5, 5.0, 5.0);
    let _ = cr.stroke();

    // Divider between zoomed view and color info footer
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
    cr.set_line_width(1.0);
    cr.move_to(lx + 2.0, ly + preview_h);
    cr.line_to(lx + loupe_w - 2.0, ly + preview_h);
    let _ = cr.stroke();

    // Info footer: color swatch + HEX + coords / dims
    let (r, g, b, hex) = sample_pixel_rgb(&view.image, view.logical_w, view.logical_h, px, py);
    let fy = ly + preview_h + 7.0;
    draw_rounded_rect(cr, lx + 9.0, fy + 1.0, 12.0, 12.0, 3.0);
    cr.set_source_rgb(f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.45);
    cr.set_line_width(0.8);
    let _ = cr.stroke();

    cr.select_font_face(MONO_FONT, gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
    cr.set_font_size(11.0);
    cr.set_source_rgba(0.95, 0.97, 1.0, 0.96);
    cr.move_to(lx + 26.0, fy + 11.0);
    let _ = cr.show_text(&format!("{hex}  C"));

    cr.select_font_face(MONO_FONT, gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal);
    cr.set_font_size(10.2);
    cr.set_source_rgba(0.68, 0.75, 0.86, 0.92);
    let sub = match sel_dims {
        Some((sw, sh)) => format!("{sw} × {sh} px"),
        None => format!("({}, {})", px.round() as i32, py.round() as i32),
    };
    cr.move_to(lx + 9.0, fy + 28.0);
    let _ = cr.show_text(&sub);
    let _ = cr.restore();
}

fn render_monitor(cr: &gtk::cairo::Context, view: &MonitorView, state: &mut SharedOverlayState) {
    let w = view.logical_w;
    let h = view.logical_h;

    // 1. Frozen snapshot background (100% crisp HiDPI)
    let _ = cr.set_source_surface(&view.surface, 0.0, 0.0);
    let _ = cr.paint();

    let is_active_mon = state.active_monitor == Some(view.idx);
    let has_selection = is_active_mon && state.selection.is_some_and(RectF::is_valid);
    let cutout = if has_selection {
        state.selection.map(RectF::normalized)
    } else if state.active_monitor.is_none() && state.hover_monitor == view.idx {
        state.hovered_window
    } else {
        None
    };

    // 2. Mosaic preview clipped to selection
    if has_selection
        && let Some(sel) = cutout
    {
        rebuild_mosaic_preview_if_needed(state, view);
        if let Some(ref mosaic_surf) = state.mosaic_preview_surface {
            let _ = cr.save();
            cr.rectangle(sel.x, sel.y, sel.w, sel.h);
            cr.clip();
            let _ = cr.set_source_surface(mosaic_surf, 0.0, 0.0);
            let _ = cr.paint();
            let _ = cr.restore();
        }
    }

    // 3. Dark scrim outside selection / hovered window
    let _ = cr.save();
    cr.set_fill_rule(gtk::cairo::FillRule::EvenOdd);
    cr.rectangle(0.0, 0.0, w, h);
    if let Some(r) = cutout {
        cr.rectangle(r.x, r.y, r.w, r.h);
    }
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.44);
    let _ = cr.fill();
    let _ = cr.restore();

    // 4. Subtle top hint pill before selection starts
    if state.active_monitor.is_none() && state.hover_monitor == view.idx {
        let hint_text = if state.hovered_window.is_some() {
            "画面已冻结 · 单击选窗口 · 拖拽框选 · 右键 / Esc 取消"
        } else {
            "画面已冻结 · 拖拽框选截图区域 · C 吸色 · 右键 / Esc 取消"
        };
        cr.select_font_face(CJK_FONT, gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal);
        cr.set_font_size(12.2);
        let tw = cr.text_extents(hint_text).map(|e| e.width()).unwrap_or(330.0);
        let pw = tw + 30.0;
        let ph = 32.0;
        let px = (w - pw) * 0.5;
        let py = 16.0;
        draw_obsidian_panel(cr, RectF::new(px, py, pw, ph), 16.0);
        cr.set_source_rgba(0.95, 0.97, 1.0, 0.95);
        cr.move_to(px + 15.0, py + 20.4);
        let _ = cr.show_text(hint_text);
    }

    // 5. Cutout border, handles, dimensions badge, live annotations, & toolbar
    if let Some(r) = cutout {
        // Outer subtle shadow stroke + crisp cyan selection border
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.55);
        cr.set_line_width(3.2);
        cr.rectangle(r.x, r.y, r.w, r.h);
        let _ = cr.stroke();

        cr.set_source_rgba(0.22, 0.74, 0.97, 0.98);
        cr.set_line_width(1.8);
        cr.rectangle(r.x, r.y, r.w, r.h);
        let _ = cr.stroke();

        if has_selection {
            let draw_color = state.current_color();
            let _ = cr.save();
            cr.rectangle(r.x, r.y, r.w, r.h);
            cr.clip();
            for ann in &state.annotations {
                draw_annotation_cairo(cr, ann);
            }
            match &state.drag {
                DragMode::DrawingRect {
                    start_x,
                    start_y,
                    cur_x,
                    cur_y,
                } => draw_annotation_cairo(
                    cr,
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
                } => draw_annotation_cairo(
                    cr,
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
                } => draw_annotation_cairo(
                    cr,
                    &Annotation::Arrow {
                        x0: *start_x,
                        y0: *start_y,
                        x1: *cur_x,
                        y1: *cur_y,
                        color: draw_color,
                        stroke: 3.0,
                    },
                ),
                DragMode::DrawingBrush { points } => draw_annotation_cairo(
                    cr,
                    &Annotation::Brush {
                        points: points.clone(),
                        color: draw_color,
                        stroke: 3.5,
                    },
                ),
                _ => {}
            }
            let _ = cr.restore();

            if state.active_tool == ToolKind::Select {
                for (_, hx, hy) in r.handle_points() {
                    cr.arc(hx, hy, 4.5, 0.0, std::f64::consts::TAU);
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.98);
                    let _ = cr.fill_preserve();
                    cr.set_source_rgba(0.22, 0.74, 0.97, 1.0);
                    cr.set_line_width(1.8);
                    let _ = cr.stroke();
                }
            }
        }

        // Physical pixel size pill
        let sx = f64::from(view.image.width()) / w.max(1.0);
        let sy = f64::from(view.image.height()) / h.max(1.0);
        let phys_w = (r.w * sx).round().max(1.0) as u32;
        let phys_h = (r.h * sy).round().max(1.0) as u32;
        let dim_label = format!("{phys_w} × {phys_h}");
        cr.select_font_face(MONO_FONT, gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
        cr.set_font_size(11.4);
        let dw = cr.text_extents(&dim_label).map(|e| e.width()).unwrap_or(78.0) + 16.0;
        let dh = 23.0;
        let dx = r.x.clamp(8.0, (w - dw - 8.0).max(8.0));
        let dy = if r.y >= dh + 10.0 {
            r.y - dh - 6.0
        } else {
            r.y + 6.0
        };
        draw_obsidian_panel(cr, RectF::new(dx, dy, dw, dh), 6.5);
        cr.set_source_rgba(0.95, 0.97, 1.0, 0.96);
        cr.move_to(dx + 8.0, dy + 15.5);
        let _ = cr.show_text(&dim_label);

        // Floating Obsidian Liquid Glass Toolbar + Optional 5-Color Swatch Strip
        let dragging_box =
            matches!(state.drag, DragMode::Creating { .. } | DragMode::Adjusting { .. });
        if has_selection && !dragging_box {
            let layout = compute_toolbar_layout_with_tool(r, w, h, state.active_tool);
            let b = layout.bar_rect;
            draw_obsidian_panel(cr, b, 12.0);

            // Hairline divider
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.14);
            cr.set_line_width(1.0);
            cr.move_to(layout.divider_x, b.y + 9.0);
            cr.line_to(layout.divider_x, b.bottom() - 9.0);
            let _ = cr.stroke();

            let mut hovered_tip: Option<(RectF, &str)> = None;
            for btn in &layout.buttons {
                let is_hovered = state.hovered_toolbar == Some(btn.action);
                let is_selected_tool = matches!(
                    btn.action,
                    ToolbarAction::Tool(t) if t == state.active_tool
                );
                let is_undo_disabled =
                    btn.action == ToolbarAction::Undo && state.annotations.is_empty();

                if btn.accent {
                    let grad = gtk::cairo::LinearGradient::new(
                        btn.rect.x,
                        btn.rect.y,
                        btn.rect.x,
                        btn.rect.bottom(),
                    );
                    if is_hovered {
                        grad.add_color_stop_rgba(0.0, 0.08, 0.85, 0.46, 1.0);
                        grad.add_color_stop_rgba(1.0, 0.03, 0.72, 0.36, 1.0);
                    } else {
                        grad.add_color_stop_rgba(0.0, 0.04, 0.79, 0.41, 0.98);
                        grad.add_color_stop_rgba(1.0, 0.02, 0.67, 0.33, 0.98);
                    }
                    draw_rounded_rect(cr, btn.rect.x, btn.rect.y, btn.rect.w, btn.rect.h, 8.0);
                    let _ = cr.set_source(&grad);
                    let _ = cr.fill();
                    draw_toolbar_icon(cr, btn.action, btn.rect, 1.0, 1.0, 1.0, 1.0);
                } else if btn.ai_accent {
                    draw_rounded_rect(cr, btn.rect.x, btn.rect.y, btn.rect.w, btn.rect.h, 8.0);
                    if is_hovered {
                        cr.set_source_rgba(0.22, 0.74, 0.97, 0.32);
                    } else {
                        cr.set_source_rgba(0.22, 0.74, 0.97, 0.16);
                    }
                    let _ = cr.fill_preserve();
                    cr.set_source_rgba(0.22, 0.74, 0.97, 0.68);
                    cr.set_line_width(1.0);
                    let _ = cr.stroke();
                    draw_toolbar_icon(cr, btn.action, btn.rect, 0.54, 0.88, 1.0, 1.0);
                } else if is_selected_tool {
                    draw_rounded_rect(cr, btn.rect.x, btn.rect.y, btn.rect.w, btn.rect.h, 8.0);
                    cr.set_source_rgba(0.22, 0.74, 0.97, 0.24);
                    let _ = cr.fill_preserve();
                    cr.set_source_rgba(0.22, 0.74, 0.97, 0.78);
                    cr.set_line_width(1.0);
                    let _ = cr.stroke();
                    draw_toolbar_icon(cr, btn.action, btn.rect, 0.45, 0.85, 1.0, 1.0);
                } else {
                    if is_hovered && !is_undo_disabled {
                        draw_rounded_rect(cr, btn.rect.x, btn.rect.y, btn.rect.w, btn.rect.h, 8.0);
                        if btn.action == ToolbarAction::Cancel {
                            cr.set_source_rgba(0.96, 0.25, 0.37, 0.24);
                        } else {
                            cr.set_source_rgba(1.0, 1.0, 1.0, 0.12);
                        }
                        let _ = cr.fill();
                    }
                    let (ir, ig, ib, ia) = if is_undo_disabled {
                        (0.85, 0.90, 0.98, 0.30)
                    } else if btn.action == ToolbarAction::Cancel && is_hovered {
                        (1.0, 0.56, 0.62, 1.0)
                    } else {
                        (0.92, 0.95, 1.0, 0.92)
                    };
                    draw_toolbar_icon(cr, btn.action, btn.rect, ir, ig, ib, ia);
                }

                if is_hovered && !is_undo_disabled {
                    hovered_tip = Some((btn.rect, btn.tooltip));
                }
            }

            // Secondary 5-color swatch pill when drawing tool active
            if let Some(pr) = layout.palette_rect {
                draw_obsidian_panel(cr, pr, 11.0);
                for (dot_rect, idx, rgba) in &layout.color_buttons {
                    let dcx = dot_rect.x + dot_rect.w * 0.5;
                    let dcy = dot_rect.y + dot_rect.h * 0.5;
                    let active = state.color_idx == *idx;
                    let hov = state.hovered_toolbar == Some(ToolbarAction::Color(*idx));
                    if active || hov {
                        cr.new_sub_path();
                        cr.arc(dcx, dcy, 9.2, 0.0, 2.0 * PI);
                        cr.set_source_rgba(1.0, 1.0, 1.0, if active { 0.92 } else { 0.42 });
                        cr.set_line_width(1.6);
                        let _ = cr.stroke();
                    }
                    cr.new_sub_path();
                    cr.arc(dcx, dcy, if active { 6.2 } else { 5.8 }, 0.0, 2.0 * PI);
                    cr.set_source_rgba(
                        f64::from(rgba[0]) / 255.0,
                        f64::from(rgba[1]) / 255.0,
                        f64::from(rgba[2]) / 255.0,
                        1.0,
                    );
                    let _ = cr.fill();
                }
            }

            if let Some((btn_r, tip)) = hovered_tip {
                cr.select_font_face(CJK_FONT, gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal);
                cr.set_font_size(11.0);
                let tw = cr.text_extents(tip).map(|e| e.width()).unwrap_or(48.0) + 16.0;
                let th = 24.0;
                let tx = (btn_r.x + (btn_r.w - tw) * 0.5).clamp(8.0, (w - tw - 8.0).max(8.0));
                let overlaps_palette = layout
                    .palette_rect
                    .is_some_and(|p| tx < p.right() + 4.0 && tx + tw > p.x - 4.0);
                let avoid_y = if overlaps_palette {
                    layout.palette_rect.map(|p| p.bottom()).unwrap_or(b.bottom())
                } else {
                    b.bottom()
                };
                let ty = if avoid_y + th + 6.0 <= h - 6.0 {
                    avoid_y + 5.0
                } else {
                    (b.y - th - 6.0).max(6.0)
                };
                draw_obsidian_panel(cr, RectF::new(tx, ty, tw, th), 7.0);
                cr.set_source_rgba(0.94, 0.97, 1.0, 0.96);
                cr.move_to(tx + 8.0, ty + 15.8);
                let _ = cr.show_text(tip);
            }
        }
    }

    // 6. Live 4x Pixel Magnifier Loupe (only when real pointer position is known!)
    let show_loupe = state.pointer_known
        && state.hover_monitor == view.idx
        && (state.active_monitor.is_none()
            || matches!(state.drag, DragMode::Creating { .. } | DragMode::Adjusting { .. }));
    if show_loupe {
        let sel_dims = if has_selection {
            state.selection.map(|s| {
                let nr = s.normalized();
                let sx = f64::from(view.image.width()) / w.max(1.0);
                let sy = f64::from(view.image.height()) / h.max(1.0);
                (
                    (nr.w * sx).round().max(1.0) as u32,
                    (nr.h * sy).round().max(1.0) as u32,
                )
            })
        } else {
            None
        };
        draw_magnifier_loupe(cr, view, state.pointer_x, state.pointer_y, sel_dims);
    }
}

fn update_cursor_for(win: &Window, name: &str) {
    if let Some(gdk_win) = win.window()
        && let Some(display) = gdk::Display::default()
    {
        let cursor = gdk::Cursor::from_name(&display, name);
        gdk_win.set_cursor(cursor.as_ref());
    }
}

fn cursor_name_for_handle(handle: ResizeHandle) -> &'static str {
    match handle {
        ResizeHandle::Move => "move",
        ResizeHandle::Nw | ResizeHandle::Se => "nwse-resize",
        ResizeHandle::Ne | ResizeHandle::Sw => "nesw-resize",
        ResizeHandle::N | ResizeHandle::S => "ns-resize",
        ResizeHandle::E | ResizeHandle::W => "ew-resize",
    }
}

/// Entrypoint for `--native-screenshot-overlay <output_png_path>`.
pub fn run_overlay_cli(output_path: &Path) -> i32 {
    let (pre_monitors, fallback_full) = match capture_all_monitors_pre_gtk() {
        Ok(res) => res,
        Err(err) => {
            eprintln!("[native_screenshot] {err}");
            return 2;
        }
    };

    if let Err(err) = gtk::init() {
        eprintln!("[native_screenshot] gtk::init failed: {err}");
        return 2;
    }

    let Some(display) = gdk::Display::default() else {
        eprintln!("[native_screenshot] no GDK display");
        return 2;
    };

    let gdk_mon_count = display.n_monitors();
    if gdk_mon_count <= 0 {
        eprintln!("[native_screenshot] no active GDK monitors");
        return 2;
    }

    let mut views: Vec<Rc<MonitorView>> = Vec::new();
    let mut gdk_monitors: Vec<gdk::Monitor> = Vec::new();
    let mut focused_mon_idx: Option<usize> = None;

    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_r = i32::MIN;
    let mut max_b = i32::MIN;
    for i in 0..gdk_mon_count {
        if let Some(m) = display.monitor(i) {
            let g = m.geometry();
            min_x = min_x.min(g.x());
            min_y = min_y.min(g.y());
            max_r = max_r.max(g.x() + g.width());
            max_b = max_b.max(g.y() + g.height());
        }
    }
    let virt_w = (max_r - min_x).max(1) as f64;
    let virt_h = (max_b - min_y).max(1) as f64;

    for i in 0..gdk_mon_count {
        let Some(mon) = display.monitor(i) else { continue };
        let geom = mon.geometry();
        let lw = f64::from(geom.width().max(1));
        let lh = f64::from(geom.height().max(1));

        let matched = pre_monitors
            .iter()
            .find(|c| {
                c.logical_x == geom.x()
                    && c.logical_y == geom.y()
                    && (c.logical_w - lw).abs() <= 2.0
                    && (c.logical_h - lh).abs() <= 2.0
            })
            .or_else(|| pre_monitors.get(i as usize));

        let (img, hints, is_focused) = if let Some(cap) = matched {
            (cap.image.clone(), cap.window_hints.clone(), cap.focused)
        } else if let Some(ref full) = fallback_full {
            let sx = f64::from(full.width()) / virt_w;
            let sy = f64::from(full.height()) / virt_h;
            let px0 = (((geom.x() - min_x) as f64) * sx)
                .floor()
                .clamp(0.0, f64::from(full.width().saturating_sub(1))) as u32;
            let py0 = (((geom.y() - min_y) as f64) * sy)
                .floor()
                .clamp(0.0, f64::from(full.height().saturating_sub(1))) as u32;
            let pw = (lw * sx)
                .round()
                .clamp(1.0, f64::from(full.width().saturating_sub(px0))) as u32;
            let ph = (lh * sy)
                .round()
                .clamp(1.0, f64::from(full.height().saturating_sub(py0))) as u32;
            let cropped = image::imageops::crop_imm(full.as_ref(), px0, py0, pw, ph).to_image();
            (Arc::new(cropped), Vec::new(), mon.is_primary())
        } else {
            continue;
        };

        let Ok(surface) = rgba_to_cairo_surface(&img, lw, lh) else {
            continue;
        };
        let idx = views.len();
        if is_focused || (focused_mon_idx.is_none() && mon.is_primary()) {
            focused_mon_idx = Some(idx);
        }
        views.push(Rc::new(MonitorView {
            idx,
            logical_w: lw,
            logical_h: lh,
            image: img,
            surface,
            hints,
        }));
        gdk_monitors.push(mon);
    }

    if views.is_empty() {
        eprintln!("[native_screenshot] failed to build any monitor snapshot view");
        return 2;
    }
    let primary_idx = focused_mon_idx.unwrap_or(0);
    let layer_supported = layer_shell::is_supported();

    let state = Rc::new(RefCell::new(SharedOverlayState {
        active_monitor: None,
        selection: None,
        hover_monitor: primary_idx,
        pointer_known: false,
        pointer_x: views[primary_idx].logical_w * 0.5,
        pointer_y: views[primary_idx].logical_h * 0.5,
        hovered_window: None,
        hovered_toolbar: None,
        active_tool: ToolKind::Select,
        color_idx: 0,
        annotations: Vec::new(),
        mosaic_cache_monitor: None,
        mosaic_cache_count: 0,
        mosaic_preview_surface: None,
        drag: DragMode::None,
        last_click_time_ms: 0,
        last_click_pos: (0.0, 0.0),
        finished: false,
        output_path: output_path.to_path_buf(),
        result: None,
        drawings: Vec::new(),
        windows: Vec::new(),
    }));

    let views_rc = Rc::new(views);

    for (idx, mon) in gdk_monitors.iter().enumerate() {
        let view = views_rc[idx].clone();
        let geom = mon.geometry();

        let win = Window::new(WindowType::Toplevel);
        win.set_title("Astmora 截图");
        win.set_decorated(false);
        win.set_resizable(false);
        win.set_skip_taskbar_hint(true);
        win.set_skip_pager_hint(true);
        win.set_app_paintable(true);

        if layer_supported {
            layer_shell::init_for_window(&win);
            layer_shell::set_namespace(&win, "astmora-screenshot");
            layer_shell::set_layer(&win, Layer::Overlay);
            layer_shell::set_monitor(&win, mon);
            layer_shell::set_anchor(&win, Edge::Top, true);
            layer_shell::set_anchor(&win, Edge::Bottom, true);
            layer_shell::set_anchor(&win, Edge::Left, true);
            layer_shell::set_anchor(&win, Edge::Right, true);
            layer_shell::set_exclusive_zone(&win, -1);
            layer_shell::set_keyboard_mode(
                &win,
                if idx == primary_idx {
                    KeyboardMode::Exclusive
                } else {
                    KeyboardMode::OnDemand
                },
            );
        } else {
            win.set_keep_above(true);
            win.move_(geom.x(), geom.y());
            win.set_default_size(geom.width(), geom.height());
            win.fullscreen();
        }

        let drawing = DrawingArea::new();
        drawing.set_size_request(geom.width(), geom.height());
        win.add(&drawing);
        win.add_events(
            EventMask::BUTTON_PRESS_MASK
                | EventMask::BUTTON_RELEASE_MASK
                | EventMask::POINTER_MOTION_MASK
                | EventMask::ENTER_NOTIFY_MASK
                | EventMask::KEY_PRESS_MASK,
        );

        {
            let st = state.clone();
            let vw = view.clone();
            drawing.connect_draw(move |_, cr| {
                let mut s = st.borrow_mut();
                render_monitor(cr, &vw, &mut s);
                glib::Propagation::Stop
            });
        }

        {
            let st = state.clone();
            let vw = view.clone();
            win.connect_enter_notify_event(move |w, ev| {
                let (px, py) = ev.position();
                let mut s = st.borrow_mut();
                s.hover_monitor = vw.idx;
                s.pointer_known = true;
                s.pointer_x = px;
                s.pointer_y = py;
                if s.active_monitor.is_none() {
                    s.hovered_window = pick_window_hint(&vw.hints, px, py);
                }
                if layer_supported {
                    for (other_idx, other_win) in s.windows.iter().enumerate() {
                        if other_idx != vw.idx {
                            layer_shell::set_keyboard_mode(other_win, KeyboardMode::OnDemand);
                        }
                    }
                    layer_shell::set_keyboard_mode(w, KeyboardMode::Exclusive);
                }
                queue_all_draws(&s);
                glib::Propagation::Proceed
            });
        }

        {
            let st = state.clone();
            let vw = view.clone();
            win.connect_motion_notify_event(move |w, ev| {
                let (px, py) = ev.position();
                let px = px.clamp(0.0, vw.logical_w);
                let py = py.clamp(0.0, vw.logical_h);
                let mut s = st.borrow_mut();
                s.hover_monitor = vw.idx;
                s.pointer_known = true;
                s.pointer_x = px;
                s.pointer_y = py;

                let mut cursor = "crosshair";
                match s.drag.clone() {
                    DragMode::None => {
                        if s.active_monitor.is_none() {
                            s.hovered_window = pick_window_hint(&vw.hints, px, py);
                            s.hovered_toolbar = None;
                        } else if s.active_monitor == Some(vw.idx)
                            && let Some(sel) = s.selection
                        {
                            let layout = compute_toolbar_layout_with_tool(
                                sel,
                                vw.logical_w,
                                vw.logical_h,
                                s.active_tool,
                            );
                            let mut hit_tb = None;
                            for btn in &layout.buttons {
                                if btn.rect.contains(px, py) {
                                    hit_tb = Some(btn.action);
                                    break;
                                }
                            }
                            if hit_tb.is_none() {
                                for (dot_r, c_idx, _) in &layout.color_buttons {
                                    if dot_r.contains(px, py) {
                                        hit_tb = Some(ToolbarAction::Color(*c_idx));
                                        break;
                                    }
                                }
                            }
                            s.hovered_toolbar = hit_tb;
                            if hit_tb.is_some() {
                                cursor = "pointer";
                            } else if s.active_tool == ToolKind::Select {
                                if let Some(handle) =
                                    hit_test_selection(sel, px, py, HANDLE_HIT_RADIUS)
                                {
                                    cursor = cursor_name_for_handle(handle);
                                }
                            } else if sel.contains(px, py) {
                                cursor = "crosshair";
                            }
                        }
                    }
                    DragMode::Creating { start_x, start_y } => {
                        let rect = RectF::from_points(start_x, start_y, px, py)
                            .clamp_to_bounds(vw.logical_w, vw.logical_h);
                        s.selection = Some(rect);
                    }
                    DragMode::Adjusting {
                        handle,
                        orig,
                        start_x,
                        start_y,
                    } => {
                        let next = apply_resize(
                            orig,
                            handle,
                            px - start_x,
                            py - start_y,
                            vw.logical_w,
                            vw.logical_h,
                        );
                        s.selection = Some(next);
                        cursor = cursor_name_for_handle(handle);
                    }
                    DragMode::DrawingRect { start_x, start_y, .. } => {
                        s.drag = DragMode::DrawingRect {
                            start_x,
                            start_y,
                            cur_x: px,
                            cur_y: py,
                        };
                    }
                    DragMode::DrawingEllipse { start_x, start_y, .. } => {
                        s.drag = DragMode::DrawingEllipse {
                            start_x,
                            start_y,
                            cur_x: px,
                            cur_y: py,
                        };
                    }
                    DragMode::DrawingArrow { start_x, start_y, .. } => {
                        s.drag = DragMode::DrawingArrow {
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
                        s.drag = DragMode::DrawingBrush { points };
                    }
                    DragMode::DrawingMosaic { mut points } => {
                        if points.last().is_none_or(|&(lx, ly)| (px - lx).hypot(py - ly) >= 4.0) {
                            points.push((px, py));
                        }
                        s.drag = DragMode::DrawingMosaic { points };
                    }
                }
                update_cursor_for(w, cursor);
                queue_all_draws(&s);
                glib::Propagation::Stop
            });
        }

        {
            let st = state.clone();
            let vw = view.clone();
            let all_views = views_rc.clone();
            win.connect_button_press_event(move |_, ev| {
                let (px, py) = ev.position();
                let px = px.clamp(0.0, vw.logical_w);
                let py = py.clamp(0.0, vw.logical_h);
                let mut s = st.borrow_mut();

                if ev.button() == 3 {
                    if s.selection.is_some() {
                        s.active_monitor = None;
                        s.selection = None;
                        s.annotations.clear();
                        s.active_tool = ToolKind::Select;
                        s.drag = DragMode::None;
                        s.hovered_toolbar = None;
                        s.hovered_window = pick_window_hint(&vw.hints, px, py);
                        queue_all_draws(&s);
                    } else {
                        cancel_overlay(&mut s);
                    }
                    return glib::Propagation::Stop;
                }

                if ev.button() != 1 {
                    return glib::Propagation::Stop;
                }

                s.hover_monitor = vw.idx;
                s.pointer_known = true;
                s.pointer_x = px;
                s.pointer_y = py;

                if s.active_monitor == Some(vw.idx)
                    && let Some(sel) = s.selection
                    && sel.is_valid()
                {
                    let layout = compute_toolbar_layout_with_tool(
                        sel,
                        vw.logical_w,
                        vw.logical_h,
                        s.active_tool,
                    );
                    for (dot_r, c_idx, _) in &layout.color_buttons {
                        if dot_r.contains(px, py) {
                            s.color_idx = *c_idx;
                            queue_all_draws(&s);
                            return glib::Propagation::Stop;
                        }
                    }
                    for btn in &layout.buttons {
                        if btn.rect.contains(px, py) {
                            match btn.action {
                                ToolbarAction::Tool(tool) => {
                                    s.active_tool = if s.active_tool == tool {
                                        ToolKind::Select
                                    } else {
                                        tool
                                    };
                                    queue_all_draws(&s);
                                }
                                ToolbarAction::Color(c_idx) => {
                                    s.color_idx = c_idx;
                                    queue_all_draws(&s);
                                }
                                ToolbarAction::Undo => {
                                    s.annotations.pop();
                                    s.mosaic_cache_count = usize::MAX;
                                    queue_all_draws(&s);
                                }
                                ToolbarAction::Save => {
                                    finish_with_action(&mut s, &all_views, OverlayOutcomeAction::Save);
                                }
                                ToolbarAction::SendToAi => {
                                    finish_with_action(&mut s, &all_views, OverlayOutcomeAction::SendToAi);
                                }
                                ToolbarAction::Cancel => {
                                    cancel_overlay(&mut s);
                                }
                                ToolbarAction::Complete => {
                                    finish_with_action(&mut s, &all_views, OverlayOutcomeAction::Complete);
                                }
                            }
                            return glib::Propagation::Stop;
                        }
                    }

                    let now_ms = ev.time();
                    let is_double = now_ms.saturating_sub(s.last_click_time_ms) <= 340
                        && (px - s.last_click_pos.0).hypot(py - s.last_click_pos.1) <= 10.0;
                    s.last_click_time_ms = now_ms;
                    s.last_click_pos = (px, py);

                    if s.active_tool == ToolKind::Select {
                        if is_double && sel.contains(px, py) {
                            finish_with_action(&mut s, &all_views, OverlayOutcomeAction::Complete);
                            return glib::Propagation::Stop;
                        }
                        if let Some(handle) = hit_test_selection(sel, px, py, HANDLE_HIT_RADIUS) {
                            s.drag = DragMode::Adjusting {
                                handle,
                                orig: sel,
                                start_x: px,
                                start_y: py,
                            };
                            queue_all_draws(&s);
                            return glib::Propagation::Stop;
                        }
                    } else if sel.contains(px, py) {
                        s.drag = match s.active_tool {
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
                        queue_all_draws(&s);
                        return glib::Propagation::Stop;
                    }
                }

                s.active_monitor = Some(vw.idx);
                s.annotations.clear();
                s.mosaic_preview_surface = None;
                s.active_tool = ToolKind::Select;
                s.selection = Some(RectF::new(px, py, 0.0, 0.0));
                s.drag = DragMode::Creating {
                    start_x: px,
                    start_y: py,
                };
                queue_all_draws(&s);
                glib::Propagation::Stop
            });
        }

        {
            let st = state.clone();
            let vw = view.clone();
            win.connect_button_release_event(move |_, ev| {
                if ev.button() != 1 {
                    return glib::Propagation::Stop;
                }
                let (px, py) = ev.position();
                let px = px.clamp(0.0, vw.logical_w);
                let py = py.clamp(0.0, vw.logical_h);
                let mut s = st.borrow_mut();
                let color = s.current_color();

                let drag = std::mem::replace(&mut s.drag, DragMode::None);
                match drag {
                    DragMode::Creating { start_x, start_y } => {
                        let rect = RectF::from_points(start_x, start_y, px, py)
                            .clamp_to_bounds(vw.logical_w, vw.logical_h);
                        if rect.is_valid() {
                            s.selection = Some(rect);
                        } else if let Some(win_rect) = pick_window_hint(&vw.hints, px, py) {
                            s.selection = Some(win_rect.clamp_to_bounds(vw.logical_w, vw.logical_h));
                        } else {
                            s.selection = Some(RectF::new(0.0, 0.0, vw.logical_w, vw.logical_h));
                        }
                    }
                    DragMode::Adjusting { .. } => {}
                    DragMode::DrawingRect {
                        start_x,
                        start_y,
                        cur_x,
                        cur_y,
                    } => {
                        let r = RectF::from_points(start_x, start_y, cur_x, cur_y);
                        if r.w >= 3.0 || r.h >= 3.0 {
                            s.annotations.push(Annotation::Rect {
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
                            s.annotations.push(Annotation::Ellipse {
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
                            s.annotations.push(Annotation::Arrow {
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
                            s.annotations.push(Annotation::Brush {
                                points,
                                color,
                                stroke: 3.5,
                            });
                        }
                    }
                    DragMode::DrawingMosaic { points } => {
                        if !points.is_empty() {
                            s.annotations.push(Annotation::Mosaic {
                                points,
                                radius: 13.0,
                                block_size: 12,
                            });
                            s.mosaic_cache_count = usize::MAX;
                        }
                    }
                    DragMode::None => {}
                }
                queue_all_draws(&s);
                glib::Propagation::Stop
            });
        }

        {
            let st = state.clone();
            let all_views = views_rc.clone();
            win.connect_key_press_event(move |_, ev| {
                let key = ev.keyval();
                let mods = ev.state();
                let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
                let mut s = st.borrow_mut();

                if key == gdk::keys::constants::Escape {
                    cancel_overlay(&mut s);
                    return glib::Propagation::Stop;
                }
                if key == gdk::keys::constants::Return || key == gdk::keys::constants::KP_Enter {
                    if s.selection.is_some_and(RectF::is_valid) {
                        finish_with_action(&mut s, &all_views, OverlayOutcomeAction::Complete);
                    }
                    return glib::Propagation::Stop;
                }
                if ctrl && (key == gdk::keys::constants::z || key == gdk::keys::constants::Z) {
                    s.annotations.pop();
                    s.mosaic_cache_count = usize::MAX;
                    queue_all_draws(&s);
                    return glib::Propagation::Stop;
                }
                if ctrl && (key == gdk::keys::constants::c || key == gdk::keys::constants::C) {
                    if s.selection.is_some_and(RectF::is_valid) {
                        finish_with_action(&mut s, &all_views, OverlayOutcomeAction::Complete);
                    } else {
                        finish_with_color_pick(&mut s, &all_views);
                    }
                    return glib::Propagation::Stop;
                }
                if !ctrl && (key == gdk::keys::constants::c || key == gdk::keys::constants::C) {
                    if s.active_monitor.is_none() {
                        finish_with_color_pick(&mut s, &all_views);
                        return glib::Propagation::Stop;
                    }
                }
                if ctrl && (key == gdk::keys::constants::s || key == gdk::keys::constants::S) {
                    if s.selection.is_some_and(RectF::is_valid) {
                        finish_with_action(&mut s, &all_views, OverlayOutcomeAction::Save);
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Stop
            });
        }

        win.connect_realize(|w| {
            update_cursor_for(w, "crosshair");
        });

        state.borrow_mut().drawings.push(drawing);
        state.borrow_mut().windows.push(win);
    }

    {
        let s = state.borrow();
        for w in &s.windows {
            w.show_all();
        }
    }

    gtk::main();

    let result = state.borrow_mut().result.take();
    match result {
        Some(Ok(meta)) => {
            if let Ok(line) = serde_json::to_string(&meta) {
                println!("{line}");
            }
            0
        }
        Some(Err(err)) => {
            eprintln!("[native_screenshot] {err}");
            2
        }
        None => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn renders_wechat_screenshot_overlay_preview_cleanly() {
        let w = 960u32;
        let h = 600u32;
        let mut bg = RgbaImage::from_pixel(w, h, Rgba([22, 27, 38, 255]));
        for y in 0..h {
            for x in 0..w {
                if (x / 48 + y / 48) % 2 == 0 {
                    bg.put_pixel(x, y, Rgba([30, 38, 54, 255]));
                }
            }
        }
        let surface = rgba_to_cairo_surface(&bg, f64::from(w), f64::from(h)).unwrap();
        let view = MonitorView {
            idx: 0,
            logical_w: f64::from(w),
            logical_h: f64::from(h),
            image: Arc::new(bg),
            surface,
            hints: Vec::new(),
        };
        let mut state = SharedOverlayState {
            active_monitor: Some(0),
            selection: Some(RectF::new(140.0, 90.0, 560.0, 320.0)),
            hover_monitor: 0,
            pointer_known: true,
            pointer_x: 520.0,
            pointer_y: 260.0,
            hovered_window: None,
            hovered_toolbar: Some(ToolbarAction::Complete),
            active_tool: ToolKind::Arrow,
            color_idx: 0,
            annotations: vec![
                Annotation::Rect {
                    rect: RectF::new(190.0, 140.0, 180.0, 110.0),
                    color: ANNOTATION_PALETTE[0],
                    stroke: 3.0,
                },
                Annotation::Arrow {
                    x0: 410.0,
                    y0: 270.0,
                    x1: 540.0,
                    y1: 185.0,
                    color: ANNOTATION_PALETTE[3],
                    stroke: 3.2,
                },
            ],
            mosaic_cache_monitor: None,
            mosaic_cache_count: 0,
            mosaic_preview_surface: None,
            drag: DragMode::None,
            last_click_time_ms: 0,
            last_click_pos: (0.0, 0.0),
            finished: false,
            output_path: PathBuf::from("/tmp/unused.png"),
            result: None,
            drawings: Vec::new(),
            windows: Vec::new(),
        };

        let out_surf =
            gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, w as i32, h as i32)
                .unwrap();
        let cr = gtk::cairo::Context::new(&out_surf).unwrap();
        render_monitor(&cr, &view, &mut state);
        cr.status().expect("cairo render ok");

        if let Ok(path) = std::env::var("ASTMORA_SHOT_PREVIEW_PNG") {
            let mut file = std::fs::File::create(&path).unwrap();
            out_surf.write_to_png(&mut file).unwrap();
        }
    }
}
