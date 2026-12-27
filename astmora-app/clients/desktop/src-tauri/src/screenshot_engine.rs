//! Shared pure-Rust WeChat-style instant-freeze screenshot engine.
//!
//! Provides cross-platform geometry, 8-handle selection resizing, smart window hit-testing,
//! floating toolbar layout, fast PPM (`P6`) decoding for `grim`, and HiDPI pixel-accurate
//! annotation baking (rectangle, ellipse, arrow, freehand brush, real pixel-block mosaic).

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use chrono::Local;
use image::{Rgba, RgbaImage};
use serde::{Deserialize, Serialize};

pub const MIN_SELECTION_PX: f64 = 6.0;
pub const HANDLE_HIT_RADIUS: f64 = 9.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl RectF {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn from_points(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        let left = x0.min(x1);
        let top = y0.min(y1);
        Self {
            x: left,
            y: top,
            w: (x1 - x0).abs(),
            h: (y1 - y0).abs(),
        }
    }

    pub fn normalized(self) -> Self {
        let mut x = self.x;
        let mut y = self.y;
        let mut w = self.w;
        let mut h = self.h;
        if w < 0.0 {
            x += w;
            w = -w;
        }
        if h < 0.0 {
            y += h;
            h = -h;
        }
        Self { x, y, w, h }
    }

    pub fn right(self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(self) -> f64 {
        self.y + self.h
    }

    pub fn area(self) -> f64 {
        self.w.max(0.0) * self.h.max(0.0)
    }

    pub fn is_valid(self) -> bool {
        self.w.is_finite()
            && self.h.is_finite()
            && self.w >= MIN_SELECTION_PX
            && self.h >= MIN_SELECTION_PX
    }

    pub fn contains(self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }

    pub fn clamp_to_bounds(self, max_w: f64, max_h: f64) -> Self {
        let r = self.normalized();
        let x0 = r.x.clamp(0.0, max_w);
        let y0 = r.y.clamp(0.0, max_h);
        let x1 = r.right().clamp(0.0, max_w);
        let y1 = r.bottom().clamp(0.0, max_h);
        Self {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0.0),
            h: (y1 - y0).max(0.0),
        }
    }

    pub fn handle_points(self) -> [(ResizeHandle, f64, f64); 8] {
        let cx = self.x + self.w * 0.5;
        let cy = self.y + self.h * 0.5;
        let r = self.right();
        let b = self.bottom();
        [
            (ResizeHandle::Nw, self.x, self.y),
            (ResizeHandle::N, cx, self.y),
            (ResizeHandle::Ne, r, self.y),
            (ResizeHandle::E, r, cy),
            (ResizeHandle::Se, r, b),
            (ResizeHandle::S, cx, b),
            (ResizeHandle::Sw, self.x, b),
            (ResizeHandle::W, self.x, cy),
        ]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WindowHint {
    pub rect: RectF,
    pub title: String,
}

/// Picks the tightest visible window bounding box containing `(px, py)` (WeChat/Snipaste style).
/// When two windows have nearly identical area, earlier entries (frontmost in Z-order) win.
pub fn pick_window_hint(hints: &[WindowHint], px: f64, py: f64) -> Option<RectF> {
    let mut best: Option<(f64, RectF)> = None;
    for hint in hints {
        let r = hint.rect.normalized();
        if !r.is_valid() || !r.contains(px, py) {
            continue;
        }
        let area = r.area();
        match best {
            None => best = Some((area, r)),
            Some((best_area, _)) if area + 64.0 < best_area => best = Some((area, r)),
            _ => {}
        }
    }
    best.map(|(_, r)| r)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    Move,
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
}

pub fn hit_test_selection(sel: RectF, px: f64, py: f64, radius: f64) -> Option<ResizeHandle> {
    let r = sel.normalized();
    if !r.is_valid() {
        return None;
    }
    for (handle, hx, hy) in r.handle_points() {
        if (px - hx).abs() <= radius && (py - hy).abs() <= radius {
            return Some(handle);
        }
    }
    // Edge strips for effortless dragging even slightly away from midpoint dots.
    let edge = (radius * 0.65).max(4.0);
    if py >= r.y - edge && py <= r.bottom() + edge {
        if (px - r.x).abs() <= edge {
            return Some(ResizeHandle::W);
        }
        if (px - r.right()).abs() <= edge {
            return Some(ResizeHandle::E);
        }
    }
    if px >= r.x - edge && px <= r.right() + edge {
        if (py - r.y).abs() <= edge {
            return Some(ResizeHandle::N);
        }
        if (py - r.bottom()).abs() <= edge {
            return Some(ResizeHandle::S);
        }
    }
    if r.contains(px, py) {
        return Some(ResizeHandle::Move);
    }
    None
}

pub fn apply_resize(
    orig: RectF,
    handle: ResizeHandle,
    dx: f64,
    dy: f64,
    bounds_w: f64,
    bounds_h: f64,
) -> RectF {
    let o = orig.normalized();
    match handle {
        ResizeHandle::Move => {
            let nx = (o.x + dx).clamp(0.0, (bounds_w - o.w).max(0.0));
            let ny = (o.y + dy).clamp(0.0, (bounds_h - o.h).max(0.0));
            RectF::new(nx, ny, o.w, o.h)
        }
        _ => {
            let mut x0 = o.x;
            let mut y0 = o.y;
            let mut x1 = o.right();
            let mut y1 = o.bottom();
            match handle {
                ResizeHandle::Nw => {
                    x0 += dx;
                    y0 += dy;
                }
                ResizeHandle::N => {
                    y0 += dy;
                }
                ResizeHandle::Ne => {
                    x1 += dx;
                    y0 += dy;
                }
                ResizeHandle::E => {
                    x1 += dx;
                }
                ResizeHandle::Se => {
                    x1 += dx;
                    y1 += dy;
                }
                ResizeHandle::S => {
                    y1 += dy;
                }
                ResizeHandle::Sw => {
                    x0 += dx;
                    y1 += dy;
                }
                ResizeHandle::W => {
                    x0 += dx;
                }
                ResizeHandle::Move => {}
            }
            RectF::from_points(x0, y0, x1, y1).clamp_to_bounds(bounds_w, bounds_h)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Select,
    Rect,
    Ellipse,
    Arrow,
    Brush,
    Mosaic,
}

#[derive(Debug, Clone)]
pub enum Annotation {
    Rect {
        rect: RectF,
        color: [u8; 4],
        stroke: f64,
    },
    Ellipse {
        rect: RectF,
        color: [u8; 4],
        stroke: f64,
    },
    Arrow {
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
        color: [u8; 4],
        stroke: f64,
    },
    Brush {
        points: Vec<(f64, f64)>,
        color: [u8; 4],
        stroke: f64,
    },
    Mosaic {
        points: Vec<(f64, f64)>,
        radius: f64,
        block_size: u32,
    },
}

pub const DEFAULT_ANNOTATION_COLOR: [u8; 4] = [255, 77, 79, 255]; // Crisp WeChat-style red #FF4D4F

pub const ANNOTATION_PALETTE: [[u8; 4]; 5] = [
    [255, 77, 79, 255],   // 微信红 #FF4D4F
    [250, 204, 21, 255],  // 琥珀黄 #FACC15
    [34, 197, 94, 255],   // 翡翠绿 #22C55E
    [56, 189, 248, 255],  // 冰川蓝 #38BDF8
    [248, 250, 252, 255], // 陶瓷白 #F8FAFC
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarAction {
    Tool(ToolKind),
    Color(usize),
    Undo,
    Save,
    SendToAi,
    Cancel,
    Complete,
}

#[derive(Debug, Clone)]
pub struct ToolbarButton {
    pub rect: RectF,
    pub action: ToolbarAction,
    pub tooltip: &'static str,
    pub accent: bool,
    pub ai_accent: bool,
}

#[derive(Debug, Clone)]
pub struct ToolbarLayout {
    pub bar_rect: RectF,
    pub divider_x: f64,
    pub buttons: Vec<ToolbarButton>,
    pub palette_rect: Option<RectF>,
    pub color_buttons: Vec<(RectF, usize, [u8; 4])>,
}

/// Computes floating WeChat-style toolbar placement anchored to `sel` inside `(view_w, view_h)`.
/// When a colored drawing tool is active, also computes a sleek secondary color-swatch pill.
pub fn compute_toolbar_layout(sel: RectF, view_w: f64, view_h: f64) -> ToolbarLayout {
    compute_toolbar_layout_with_tool(sel, view_w, view_h, ToolKind::Select)
}

pub fn compute_toolbar_layout_with_tool(
    sel: RectF,
    view_w: f64,
    view_h: f64,
    active_tool: ToolKind,
) -> ToolbarLayout {
    let r = sel.normalized();
    let pad_x = 10.0;
    let pad_y = 6.0;
    let btn_h = 32.0;
    let gap = 4.0;
    let divider_w = 12.0;

    let specs: &[(ToolbarAction, &str, f64, bool, bool)] = &[
        (ToolbarAction::Tool(ToolKind::Rect), "矩形", 32.0, false, false),
        (ToolbarAction::Tool(ToolKind::Ellipse), "椭圆", 32.0, false, false),
        (ToolbarAction::Tool(ToolKind::Arrow), "箭头", 32.0, false, false),
        (ToolbarAction::Tool(ToolKind::Brush), "画笔", 32.0, false, false),
        (ToolbarAction::Tool(ToolKind::Mosaic), "马赛克", 32.0, false, false),
        (ToolbarAction::Undo, "撤销 (Ctrl+Z)", 32.0, false, false),
        // Divider inserted after index 5
        (ToolbarAction::Save, "保存 (Ctrl+S)", 32.0, false, false),
        (ToolbarAction::SendToAi, "发给 AI", 52.0, false, true),
        (ToolbarAction::Cancel, "取消 (Esc)", 32.0, false, false),
        (ToolbarAction::Complete, "复制完成 (Enter)", 68.0, true, false),
    ];

    let total_buttons_w: f64 = specs.iter().map(|s| s.2).sum::<f64>()
        + gap * (specs.len().saturating_sub(1) as f64)
        + divider_w;
    let bar_w = total_buttons_w + pad_x * 2.0;
    let bar_h = btn_h + pad_y * 2.0;

    let margin = 10.0;
    let mut bx = (r.right() - bar_w).max(margin);
    if bx + bar_w > view_w - margin {
        bx = (view_w - margin - bar_w).max(margin);
    }

    let below_y = r.bottom() + 10.0;
    let above_y = r.y - bar_h - 10.0;
    let placed_below = below_y + bar_h <= view_h - margin;
    let by = if placed_below {
        below_y
    } else if above_y >= margin {
        above_y
    } else {
        (r.bottom() - bar_h - 12.0).clamp(margin, (view_h - bar_h - margin).max(margin))
    };

    let mut cur_x = bx + pad_x;
    let mut divider_x = 0.0;
    let mut buttons = Vec::with_capacity(specs.len());
    for (idx, &(action, tooltip, w, accent, ai_accent)) in specs.iter().enumerate() {
        if idx == 6 {
            divider_x = cur_x + divider_w * 0.5 - gap * 0.5;
            cur_x += divider_w;
        }
        buttons.push(ToolbarButton {
            rect: RectF::new(cur_x, by + pad_y, w, btn_h),
            action,
            tooltip,
            accent,
            ai_accent,
        });
        cur_x += w + gap;
    }

    // Secondary sleek color swatch pill when a colored drawing tool is active
    let show_palette = matches!(
        active_tool,
        ToolKind::Rect | ToolKind::Ellipse | ToolKind::Arrow | ToolKind::Brush
    );
    let mut palette_rect = None;
    let mut color_buttons = Vec::new();
    if show_palette {
        let dot_box = 24.0;
        let p_gap = 4.0;
        let p_pad_x = 10.0;
        let p_pad_y = 5.0;
        let pw = p_pad_x * 2.0
            + dot_box * (ANNOTATION_PALETTE.len() as f64)
            + p_gap * ((ANNOTATION_PALETTE.len() - 1) as f64);
        let ph = dot_box + p_pad_y * 2.0;
        let px = bx.clamp(margin, (view_w - pw - margin).max(margin));
        let py = if placed_below && by + bar_h + 6.0 + ph <= view_h - margin {
            by + bar_h + 6.0
        } else if by - ph - 6.0 >= margin {
            by - ph - 6.0
        } else {
            (by + bar_h + 6.0).min((view_h - ph - margin).max(margin))
        };
        palette_rect = Some(RectF::new(px, py, pw, ph));
        let mut cx = px + p_pad_x;
        for (idx, &rgba) in ANNOTATION_PALETTE.iter().enumerate() {
            color_buttons.push((RectF::new(cx, py + p_pad_y, dot_box, dot_box), idx, rgba));
            cx += dot_box + p_gap;
        }
    }

    ToolbarLayout {
        bar_rect: RectF::new(bx, by, bar_w, bar_h),
        divider_x,
        buttons,
        palette_rect,
        color_buttons,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayOutcomeAction {
    Complete,
    SendToAi,
    Save,
    ColorPicked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayResult {
    pub action: OverlayOutcomeAction,
    pub path: Option<PathBuf>,
    pub saved_path: Option<PathBuf>,
    pub color_hex: Option<String>,
}

/// Fast binary PPM (`P6`) parser for zero-compression `grim -t ppm -` captures.
pub fn parse_ppm_p6(bytes: &[u8]) -> Result<RgbaImage, String> {
    let mut i = 0usize;
    let next_token = |idx: &mut usize| -> Result<String, String> {
        while *idx < bytes.len() {
            let b = bytes[*idx];
            if b == b'#' {
                while *idx < bytes.len() && bytes[*idx] != b'\n' {
                    *idx += 1;
                }
            } else if b.is_ascii_whitespace() {
                *idx += 1;
            } else {
                break;
            }
        }
        let start = *idx;
        while *idx < bytes.len() && !bytes[*idx].is_ascii_whitespace() && bytes[*idx] != b'#' {
            *idx += 1;
        }
        if start == *idx {
            return Err("PPM 文件头不完整".into());
        }
        std::str::from_utf8(&bytes[start..*idx])
            .map(|s| s.to_owned())
            .map_err(|_| "PPM 文件头编码无效".into())
    };

    let magic = next_token(&mut i)?;
    if magic != "P6" {
        return Err(format!("不支持的 PPM 格式：{magic}"));
    }
    let width: u32 = next_token(&mut i)?
        .parse()
        .map_err(|_| "PPM 宽度无效".to_string())?;
    let height: u32 = next_token(&mut i)?
        .parse()
        .map_err(|_| "PPM 高度无效".to_string())?;
    let maxval: u32 = next_token(&mut i)?
        .parse()
        .map_err(|_| "PPM 色深无效".to_string())?;
    if maxval != 255 {
        return Err(format!("不支持的 PPM 色深：{maxval}"));
    }
    // Exactly one whitespace byte follows maxval before raw RGB payload.
    if i >= bytes.len() || !bytes[i].is_ascii_whitespace() {
        return Err("PPM 头部缺少分隔符".into());
    }
    i += 1;

    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "PPM 尺寸溢出".to_string())?;
    let rgb_len = pixel_count
        .checked_mul(3)
        .ok_or_else(|| "PPM 数据长度溢出".to_string())?;
    let rgb = bytes
        .get(i..i + rgb_len)
        .ok_or_else(|| "PPM 像素数据截断".to_string())?;

    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for px in rgb.chunks_exact(3) {
        rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
    }
    RgbaImage::from_raw(width, height, rgba).ok_or_else(|| "构建 RGBA 图像失败".into())
}

/// Crops `source` according to `selection` in logical `(logical_w, logical_h)` space,
/// baking all annotations cleanly onto the full physical-resolution cropped image.
pub fn bake_and_crop_rgba(
    source: &RgbaImage,
    logical_w: f64,
    logical_h: f64,
    selection: RectF,
    annotations: &[Annotation],
) -> Result<RgbaImage, String> {
    let sel = selection.clamp_to_bounds(logical_w, logical_h);
    if !sel.is_valid() {
        return Err("截图区域过小".into());
    }
    if logical_w <= 0.0 || logical_h <= 0.0 {
        return Err("显示器逻辑尺寸无效".into());
    }
    let sx = f64::from(source.width()) / logical_w;
    let sy = f64::from(source.height()) / logical_h;
    let scale = (sx + sy) * 0.5;

    let px0 = (sel.x * sx).floor().clamp(0.0, f64::from(source.width())) as u32;
    let py0 = (sel.y * sy).floor().clamp(0.0, f64::from(source.height())) as u32;
    let px1 = (sel.right() * sx).ceil().clamp(0.0, f64::from(source.width())) as u32;
    let py1 = (sel.bottom() * sy)
        .ceil()
        .clamp(0.0, f64::from(source.height())) as u32;

    let cw = px1.saturating_sub(px0);
    let ch = py1.saturating_sub(py0);
    if cw < 2 || ch < 2 {
        return Err("截图区域过小".into());
    }

    let mut cropped = image::imageops::crop_imm(source, px0, py0, cw, ch).to_image();
    let ox = f64::from(px0);
    let oy = f64::from(py0);

    for ann in annotations {
        match ann {
            Annotation::Mosaic {
                points,
                radius,
                block_size,
            } => {
                let phys_pts: Vec<(f64, f64)> = points
                    .iter()
                    .map(|&(x, y)| (x * sx - ox, y * sy - oy))
                    .collect();
                let phys_radius = (*radius * scale).max(6.0);
                let phys_block = ((f64::from(*block_size) * scale).round() as u32).max(6);
                apply_mosaic_stroke(&mut cropped, &phys_pts, phys_radius, phys_block);
            }
            Annotation::Rect {
                rect,
                color,
                stroke,
            } => {
                let nr = rect.normalized();
                let rx0 = nr.x * sx - ox;
                let ry0 = nr.y * sy - oy;
                let rx1 = nr.right() * sx - ox;
                let ry1 = nr.bottom() * sy - oy;
                let sw = (*stroke * scale).max(2.0);
                draw_rect_outline(&mut cropped, rx0, ry0, rx1, ry1, sw, *color);
            }
            Annotation::Ellipse {
                rect,
                color,
                stroke,
            } => {
                let nr = rect.normalized();
                let rx0 = nr.x * sx - ox;
                let ry0 = nr.y * sy - oy;
                let rx1 = nr.right() * sx - ox;
                let ry1 = nr.bottom() * sy - oy;
                let sw = (*stroke * scale).max(2.0);
                draw_ellipse_outline(&mut cropped, rx0, ry0, rx1, ry1, sw, *color);
            }
            Annotation::Arrow {
                x0,
                y0,
                x1,
                y1,
                color,
                stroke,
            } => {
                let ax0 = *x0 * sx - ox;
                let ay0 = *y0 * sy - oy;
                let ax1 = *x1 * sx - ox;
                let ay1 = *y1 * sy - oy;
                let sw = (*stroke * scale).max(2.5);
                draw_arrow(&mut cropped, ax0, ay0, ax1, ay1, sw, *color);
            }
            Annotation::Brush {
                points,
                color,
                stroke,
            } => {
                let phys_pts: Vec<(f64, f64)> = points
                    .iter()
                    .map(|&(x, y)| (x * sx - ox, y * sy - oy))
                    .collect();
                let sw = (*stroke * scale).max(2.0);
                draw_polyline(&mut cropped, &phys_pts, sw, *color);
            }
        }
    }

    Ok(cropped)
}

/// Copies a PNG screenshot into the user's Pictures/Screenshots directory.
pub fn save_screenshot_to_pictures(png_path: &Path) -> Result<PathBuf, String> {
    let base_dir = directories::UserDirs::new()
        .and_then(|d| d.picture_dir().map(Path::to_path_buf))
        .or_else(|| {
            directories::UserDirs::new().map(|d| d.home_dir().join("Pictures"))
        })
        .ok_or_else(|| "无法定位图片保存目录".to_string())?;
    let shots_dir = base_dir.join("Screenshots");
    std::fs::create_dir_all(&shots_dir)
        .map_err(|error| format!("创建截图保存目录失败：{error}"))?;
    let dest = shots_dir.join(format!(
        "Astmora-{}.png",
        Local::now().format("%Y%m%d-%H%M%S")
    ));
    std::fs::copy(png_path, &dest).map_err(|error| format!("保存截图文件失败：{error}"))?;
    Ok(dest)
}

/// Formats pixel RGB color at `(logical_x, logical_y)` as `#RRGGBB` + `(r, g, b)`.
pub fn sample_pixel_rgb(
    source: &RgbaImage,
    logical_w: f64,
    logical_h: f64,
    logical_x: f64,
    logical_y: f64,
) -> (u8, u8, u8, String) {
    if source.width() == 0 || source.height() == 0 || logical_w <= 0.0 || logical_h <= 0.0 {
        return (0, 0, 0, "#000000".to_owned());
    }
    let px = ((logical_x / logical_w) * f64::from(source.width()))
        .floor()
        .clamp(0.0, f64::from(source.width() - 1)) as u32;
    let py = ((logical_y / logical_h) * f64::from(source.height()))
        .floor()
        .clamp(0.0, f64::from(source.height() - 1)) as u32;
    let p = source.get_pixel(px, py).0;
    (p[0], p[1], p[2], format!("#{:02X}{:02X}{:02X}", p[0], p[1], p[2]))
}

// ---------------------------------------------------------------------------
// Anti-aliased Software Rasterizers (shared by PNG bake & Windows GDI preview)
// ---------------------------------------------------------------------------

#[inline]
pub fn blend_pixel(img: &mut RgbaImage, x: i32, y: i32, color: [u8; 4], alpha_mul: f64) {
    if x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
        return;
    }
    let a = ((f64::from(color[3]) / 255.0) * alpha_mul).clamp(0.0, 1.0);
    if a <= 0.001 {
        return;
    }
    let dst = img.get_pixel_mut(x as u32, y as u32);
    let inv = 1.0 - a;
    dst.0[0] = (f64::from(color[0]) * a + f64::from(dst.0[0]) * inv).round() as u8;
    dst.0[1] = (f64::from(color[1]) * a + f64::from(dst.0[1]) * inv).round() as u8;
    dst.0[2] = (f64::from(color[2]) * a + f64::from(dst.0[2]) * inv).round() as u8;
    dst.0[3] = 255;
}

pub fn draw_capsule(
    img: &mut RgbaImage,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    radius: f64,
    color: [u8; 4],
) {
    let min_x = (x0.min(x1) - radius - 1.5).floor().max(0.0) as i32;
    let max_x = (x0.max(x1) + radius + 1.5)
        .ceil()
        .min(f64::from(img.width().saturating_sub(1))) as i32;
    let min_y = (y0.min(y1) - radius - 1.5).floor().max(0.0) as i32;
    let max_y = (y0.max(y1) + radius + 1.5)
        .ceil()
        .min(f64::from(img.height().saturating_sub(1))) as i32;

    let vx = x1 - x0;
    let vy = y1 - y0;
    let len_sq = vx * vx + vy * vy;

    for y in min_y..=max_y {
        let py = f64::from(y) + 0.5;
        for x in min_x..=max_x {
            let px = f64::from(x) + 0.5;
            let t = if len_sq > 1e-6 {
                (((px - x0) * vx + (py - y0) * vy) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = x0 + t * vx;
            let cy = y0 + t * vy;
            let dist = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
            let cov = (radius + 0.65 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_pixel(img, x, y, color, cov);
            }
        }
    }
}

pub fn draw_polyline(img: &mut RgbaImage, points: &[(f64, f64)], stroke: f64, color: [u8; 4]) {
    let radius = (stroke * 0.5).max(1.0);
    if points.is_empty() {
        return;
    }
    if points.len() == 1 {
        draw_capsule(img, points[0].0, points[0].1, points[0].0, points[0].1, radius, color);
        return;
    }
    for win in points.windows(2) {
        draw_capsule(img, win[0].0, win[0].1, win[1].0, win[1].1, radius, color);
    }
}

pub fn draw_rect_outline(
    img: &mut RgbaImage,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    stroke: f64,
    color: [u8; 4],
) {
    let l = x0.min(x1);
    let r = x0.max(x1);
    let t = y0.min(y1);
    let b = y0.max(y1);
    let half = (stroke * 0.5).max(1.0);
    draw_capsule(img, l, t, r, t, half, color);
    draw_capsule(img, r, t, r, b, half, color);
    draw_capsule(img, r, b, l, b, half, color);
    draw_capsule(img, l, b, l, t, half, color);
}

pub fn draw_ellipse_outline(
    img: &mut RgbaImage,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    stroke: f64,
    color: [u8; 4],
) {
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let rx = ((x1 - x0).abs() * 0.5).max(1.0);
    let ry = ((y1 - y0).abs() * 0.5).max(1.0);
    let segments = ((rx + ry) * 0.6).clamp(32.0, 180.0) as usize;
    let mut pts = Vec::with_capacity(segments + 1);
    for i in 0..=segments {
        let theta = (i as f64 / segments as f64) * std::f64::consts::TAU;
        pts.push((cx + rx * theta.cos(), cy + ry * theta.sin()));
    }
    draw_polyline(img, &pts, stroke, color);
}

pub fn draw_arrow(
    img: &mut RgbaImage,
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
    let head_len = (stroke * 4.2).clamp(12.0, 34.0).min(len * 0.7);
    let head_half_w = head_len * 0.48;
    let base_x = x1 - ux * head_len;
    let base_y = y1 - uy * head_len;
    let shaft_end_x = x1 - ux * (head_len * 0.65);
    let shaft_end_y = y1 - uy * (head_len * 0.65);

    draw_capsule(img, x0, y0, shaft_end_x, shaft_end_y, (stroke * 0.5).max(1.2), color);

    let px = -uy;
    let py = ux;
    let v0 = (x1, y1);
    let v1 = (base_x + px * head_half_w, base_y + py * head_half_w);
    let v2 = (base_x - px * head_half_w, base_y - py * head_half_w);
    fill_triangle(img, v0, v1, v2, color);
}

fn fill_triangle(
    img: &mut RgbaImage,
    v0: (f64, f64),
    v1: (f64, f64),
    v2: (f64, f64),
    color: [u8; 4],
) {
    let min_x = v0.0.min(v1.0).min(v2.0).floor().max(0.0) as i32;
    let max_x = v0
        .0
        .max(v1.0)
        .max(v2.0)
        .ceil()
        .min(f64::from(img.width().saturating_sub(1))) as i32;
    let min_y = v0.1.min(v1.1).min(v2.1).floor().max(0.0) as i32;
    let max_y = v0
        .1
        .max(v1.1)
        .max(v2.1)
        .ceil()
        .min(f64::from(img.height().saturating_sub(1))) as i32;

    let edge = |a: (f64, f64), b: (f64, f64), c: (f64, f64)| -> f64 {
        (c.0 - a.0) * (b.1 - a.1) - (c.1 - a.1) * (b.0 - a.0)
    };
    let area = edge(v0, v1, v2);
    if area.abs() < 1e-4 {
        return;
    }
    let sign = area.signum();

    for y in min_y..=max_y {
        let py = f64::from(y) + 0.5;
        for x in min_x..=max_x {
            let px = f64::from(x) + 0.5;
            let p = (px, py);
            let w0 = edge(v1, v2, p) * sign;
            let w1 = edge(v2, v0, p) * sign;
            let w2 = edge(v0, v1, p) * sign;
            if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                blend_pixel(img, x, y, color, 1.0);
            }
        }
    }
}

pub fn apply_mosaic_stroke(
    img: &mut RgbaImage,
    points: &[(f64, f64)],
    radius: f64,
    block_size: u32,
) {
    if points.is_empty() || block_size == 0 || img.width() == 0 || img.height() == 0 {
        return;
    }
    let bs = block_size.max(4) as i32;
    let w = img.width() as i32;
    let h = img.height() as i32;
    let bx_count = (w + bs - 1) / bs;
    let by_count = (h + bs - 1) / bs;
    let mut visited = vec![false; (bx_count * by_count) as usize];

    let mark_disc = |cx: f64, cy: f64, visited: &mut [bool]| {
        let min_bx = ((cx - radius).floor() as i32 / bs).clamp(0, bx_count - 1);
        let max_bx = ((cx + radius).ceil() as i32 / bs).clamp(0, bx_count - 1);
        let min_by = ((cy - radius).floor() as i32 / bs).clamp(0, by_count - 1);
        let max_by = ((cy + radius).ceil() as i32 / bs).clamp(0, by_count - 1);
        let r2 = (radius + f64::from(bs) * 0.35).powi(2);
        for by in min_by..=max_by {
            let bcy = f64::from(by * bs) + f64::from(bs) * 0.5;
            for bx in min_bx..=max_bx {
                let bcx = f64::from(bx * bs) + f64::from(bs) * 0.5;
                if (bcx - cx).powi(2) + (bcy - cy).powi(2) <= r2 {
                    visited[(by * bx_count + bx) as usize] = true;
                }
            }
        }
    };

    if points.len() == 1 {
        mark_disc(points[0].0, points[0].1, &mut visited);
    } else {
        for seg in points.windows(2) {
            let dx = seg[1].0 - seg[0].0;
            let dy = seg[1].1 - seg[0].1;
            let dist = (dx * dx + dy * dy).sqrt();
            let steps = (dist / (radius * 0.4).max(2.0)).ceil().max(1.0) as usize;
            for step in 0..=steps {
                let t = step as f64 / steps as f64;
                mark_disc(seg[0].0 + dx * t, seg[0].1 + dy * t, &mut visited);
            }
        }
    }

    for by in 0..by_count {
        for bx in 0..bx_count {
            if !visited[(by * bx_count + bx) as usize] {
                continue;
            }
            let x0 = bx * bs;
            let y0 = by * bs;
            let x1 = (x0 + bs).min(w);
            let y1 = (y0 + bs).min(h);
            let mut sr = 0u64;
            let mut sg = 0u64;
            let mut sb = 0u64;
            let mut count = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = img.get_pixel(x as u32, y as u32).0;
                    sr += u64::from(p[0]);
                    sg += u64::from(p[1]);
                    sb += u64::from(p[2]);
                    count += 1;
                }
            }
            if count == 0 {
                continue;
            }
            let avg = Rgba([(sr / count) as u8, (sg / count) as u8, (sb / count) as u8, 255]);
            for y in y0..y1 {
                for x in x0..x1 {
                    img.put_pixel(x as u32, y as u32, avg);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ppm_p6_with_comments() {
        let mut raw = b"P6\n# grim capture\n2 2\n255\n".to_vec();
        raw.extend_from_slice(&[
            255, 0, 0, // red
            0, 255, 0, // green
            0, 0, 255, // blue
            255, 255, 255, // white
        ]);
        let img = parse_ppm_p6(&raw).unwrap();
        assert_eq!(img.dimensions(), (2, 2));
        assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(1, 0).0, [0, 255, 0, 255]);
        assert_eq!(img.get_pixel(0, 1).0, [0, 0, 255, 255]);
        assert_eq!(img.get_pixel(1, 1).0, [255, 255, 255, 255]);
    }

    #[test]
    fn picks_smallest_containing_window_hint() {
        let hints = vec![
            WindowHint {
                rect: RectF::new(0.0, 0.0, 1920.0, 1080.0),
                title: "Desktop".into(),
            },
            WindowHint {
                rect: RectF::new(100.0, 100.0, 600.0, 400.0),
                title: "Browser".into(),
            },
            WindowHint {
                rect: RectF::new(200.0, 180.0, 220.0, 140.0),
                title: "Popup".into(),
            },
        ];
        assert_eq!(
            pick_window_hint(&hints, 250.0, 210.0),
            Some(RectF::new(200.0, 180.0, 220.0, 140.0))
        );
        assert_eq!(
            pick_window_hint(&hints, 120.0, 120.0),
            Some(RectF::new(100.0, 100.0, 600.0, 400.0))
        );
    }

    #[test]
    fn hit_tests_handles_and_clamps_move() {
        let sel = RectF::new(100.0, 100.0, 200.0, 150.0);
        assert_eq!(hit_test_selection(sel, 100.0, 100.0, 8.0), Some(ResizeHandle::Nw));
        assert_eq!(hit_test_selection(sel, 300.0, 250.0, 8.0), Some(ResizeHandle::Se));
        assert_eq!(hit_test_selection(sel, 200.0, 175.0, 8.0), Some(ResizeHandle::Move));
        assert_eq!(hit_test_selection(sel, 20.0, 20.0, 8.0), None);

        let moved = apply_resize(sel, ResizeHandle::Move, 2000.0, -500.0, 1000.0, 600.0);
        assert_eq!(moved, RectF::new(800.0, 0.0, 200.0, 150.0));
    }

    #[test]
    fn toolbar_flips_above_near_bottom_and_stays_in_viewport() {
        let low = RectF::new(50.0, 960.0, 300.0, 100.0);
        let layout = compute_toolbar_layout(low, 1920.0, 1080.0);
        assert!(layout.bar_rect.y < low.y);
        assert!(layout.bar_rect.x >= 8.0);
        assert!(layout.bar_rect.right() <= 1912.0);
    }

    #[test]
    fn bakes_hidpi_crop_with_rect_and_mosaic() {
        let mut src = RgbaImage::from_pixel(400, 300, Rgba([20, 30, 40, 255]));
        for y in 0..300 {
            for x in 0..400 {
                if (x + y) % 2 == 0 {
                    src.put_pixel(x, y, Rgba([240, 240, 240, 255]));
                }
            }
        }
        // Logical 200x150 (2x HiDPI)
        let cropped = bake_and_crop_rgba(
            &src,
            200.0,
            150.0,
            RectF::new(20.0, 20.0, 80.0, 60.0),
            &[
                Annotation::Mosaic {
                    points: vec![(40.0, 40.0), (50.0, 40.0)],
                    radius: 8.0,
                    block_size: 8,
                },
                Annotation::Rect {
                    rect: RectF::new(25.0, 25.0, 50.0, 30.0),
                    color: DEFAULT_ANNOTATION_COLOR,
                    stroke: 3.0,
                },
            ],
        )
        .unwrap();
        assert_eq!(cropped.dimensions(), (160, 120));
        // Top-left border of red rect at physical (10, 10) inside cropped image
        let border_px = cropped.get_pixel(10, 10).0;
        assert!(border_px[0] > 200 && border_px[1] < 120);
    }
}
