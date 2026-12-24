//! Flagship Unified Ceramic-White × Obsidian-Visor Desktop Robot Renderer (Cairo 2D).
//!
//! Shares exact visual DNA with the Android Astmora Intelligence Hub:
//! - Photorealistic transparent-cutout ceramic robot bust embedded via `include_bytes!`.
//! - Pixel-locked 60fps EVE × Atlas Volumetric OLED Capsule Eyes inside the obsidian visor
//!   (multi-pass soft bloom, vertical phosphor gradients, smooth eyelid blinking/smiling/sleepy
//!   expressions, faint OLED micro-scanlines, cursor gaze tracking, and curved glass sheen).
//! - Ultra-clean Hover Quick-Action Pill (replaces the old antivirus-style RAM ring).
//! - Custom-drawn Obsidian Liquid Glass Right-Click Command Card (replaces the native grey GTK3 menu).

use std::{cell::RefCell, f64::consts::PI, io::Cursor};

use gtk::cairo::{
    self, Context, FontSlant, FontWeight, ImageSurface, LineCap, LineJoin, Operator, RectangleInt,
    Region,
};

use super::live_client::ControlMode;
use super::sys_metrics::{format_speed_parts, SystemMetrics};

pub const ROBOT_CANVAS_W: i32 = 404;
pub const ROBOT_CANVAS_H: i32 = 388;

const ROBOT_PNG_BYTES: &[u8] = include_bytes!("../../assets/astmora_core_robot.png");

// Calibrated exact 3/4 optical visor plane inside 384x384 astmora_core_robot.png (Atlas 3/4 Luxury Hardware Core)
const VISOR_CX_FRAC: f64 = 0.4520;
const VISOR_CY_FRAC: f64 = 0.4680;
const VISOR_W_FRAC: f64 = 0.3050;
const VISOR_H_FRAC: f64 = 0.4400;
const VISOR_TILT_RAD: f64 = -0.078; // ~ -4.5° matching the 3/4 curved optical glass plane

thread_local! {
    static ROBOT_SURFACE: RefCell<Option<ImageSurface>> = const { RefCell::new(None) };
}

fn with_robot_surface<F: FnOnce(&ImageSurface)>(f: F) -> bool {
    ROBOT_SURFACE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if borrow.is_none() {
            let mut cursor = Cursor::new(ROBOT_PNG_BYTES);
            if let Ok(surf) = ImageSurface::create_from_png(&mut cursor) {
                *borrow = Some(surf);
            }
        }
        if let Some(ref surf) = *borrow {
            f(surf);
            true
        } else {
            false
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RobotMood {
    Guide,
    DryRun,
    Background,
    Drive,
    Listening,
    Thinking,
    Speaking,
    Confirm,
    Stopped,
    Sleeping,
}

impl RobotMood {
    pub fn from_mode(mode: ControlMode) -> Self {
        match mode {
            ControlMode::Guide => Self::Guide,
            ControlMode::DryRun => Self::DryRun,
            ControlMode::Background => Self::Background,
            ControlMode::Drive => Self::Drive,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RobotHit {
    None,
    Robot,
    // Hover floating quick-action pill
    DockTelemetry,
    DockCommandHub,
    DockVoice,
    DockScreenshot,
    DockPip,
    DockBody,
    // Custom Obsidian Liquid Glass right-click command card
    MenuBody,
    MenuClose,
    MenuSwitchMonitor,
    MenuConfirmApprove,
    MenuConfirmDeny,
    MenuModeBackground,
    MenuModeDrive,
    MenuOpenWorkbench,
    MenuCommandHub,
    MenuScreenshot,
    MenuTogglePip,
    MenuToggleTts,
    MenuToggleWake,
    MenuToggleProactive,
    MenuCycleDevice,
    MenuEmergencyStop,
    MenuToggleSleep,
    MenuHide,
    MenuQuit,
}

#[derive(Clone, Copy, Debug)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl RectF {
    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MenuLayout {
    pub card: RectF,
    pub close_btn: RectF,
    pub switch_mon_btn: RectF,
    pub confirm_approve: Option<RectF>,
    pub confirm_deny: Option<RectF>,
    pub mode_bg: RectF,
    pub mode_drive: RectF,
    pub tile_workbench: RectF,
    pub tile_hub: RectF,
    pub tile_screenshot: RectF,
    pub tile_pip: RectF,
    pub row_tts: RectF,
    pub row_wake: RectF,
    pub row_proactive: RectF,
    pub row_device: RectF,
    pub btn_stop: RectF,
    pub btn_sleep: RectF,
    pub btn_hide: RectF,
    pub btn_quit: RectF,
}

#[derive(Clone, Copy, Debug)]
pub struct RobotLayout {
    pub dock_on_left: bool,
    pub robot_rect: RectF,
    pub dock_rect: RectF,
    pub dock_telemetry: RectF,
    pub dock_hub: RectF,
    pub dock_voice: RectF,
    pub dock_screenshot: RectF,
    pub dock_pip: RectF,
    pub menu: MenuLayout,
}

impl RobotLayout {
    pub fn for_canvas_with_confirm(
        width: f64,
        height: f64,
        dock_on_left: bool,
        has_confirm: bool,
    ) -> Self {
        let robot_size = 144.0;
        let robot_y = (height - robot_size - 16.0).max(80.0);

        let dock_w = 66.0;
        let dock_h = 248.0;
        let dock_y = (height - dock_h - 14.0).max(14.0);

        let menu_w = 234.0;
        let menu_h = if has_confirm { 366.0 } else { 320.0 };
        let menu_y = (height - menu_h - 12.0).max(10.0);

        let (robot_x, dock_x, menu_x) = if dock_on_left {
            let rx = (width - robot_size - 12.0).max(244.0);
            let dx = (rx - dock_w - 10.0).max(10.0);
            let mx = (rx - menu_w - 10.0).max(8.0);
            (rx, dx, mx)
        } else {
            let rx = 12.0;
            let dx = (rx + robot_size + 10.0).min(width - dock_w - 10.0);
            let mx = (rx + robot_size + 10.0).min(width - menu_w - 8.0);
            (rx, dx, mx)
        };

        let btn_x = dock_x + 6.0;
        let btn_w = dock_w - 12.0;
        let dock_telemetry = RectF {
            x: btn_x,
            y: dock_y + 10.0,
            w: btn_w,
            h: 44.0,
        };
        let dock_hub = RectF {
            x: btn_x,
            y: dock_y + 64.0,
            w: btn_w,
            h: 42.0,
        };
        let dock_voice = RectF {
            x: btn_x,
            y: dock_y + 109.0,
            w: btn_w,
            h: 42.0,
        };
        let dock_screenshot = RectF {
            x: btn_x,
            y: dock_y + 154.0,
            w: btn_w,
            h: 42.0,
        };
        let dock_pip = RectF {
            x: btn_x,
            y: dock_y + 199.0,
            w: btn_w,
            h: 42.0,
        };

        // Custom Obsidian Right-Click Command Card geometry
        let pad = 12.0;
        let inner_w = menu_w - pad * 2.0;
        let mut cursor_y = menu_y + 12.0;

        let close_btn = RectF {
            x: menu_x + menu_w - 30.0,
            y: cursor_y - 2.0,
            w: 22.0,
            h: 22.0,
        };
        let switch_mon_btn = RectF {
            x: menu_x + menu_w - 74.0,
            y: cursor_y - 2.0,
            w: 38.0,
            h: 22.0,
        };
        cursor_y += 34.0;

        let (confirm_approve, confirm_deny) = if has_confirm {
            let bw = (inner_w - 8.0) * 0.5;
            let row_y = cursor_y + 18.0;
            let appr = RectF {
                x: menu_x + pad,
                y: row_y,
                w: bw,
                h: 22.0,
            };
            let deny = RectF {
                x: menu_x + pad + bw + 8.0,
                y: row_y,
                w: bw,
                h: 22.0,
            };
            cursor_y += 46.0;
            (Some(appr), Some(deny))
        } else {
            (None, None)
        };

        // Segmented control: 隔离屏 | 主屏幕
        let seg_h = 28.0;
        let seg_half = (inner_w - 4.0) * 0.5;
        let mode_bg = RectF {
            x: menu_x + pad + 2.0,
            y: cursor_y + 2.0,
            w: seg_half - 2.0,
            h: seg_h - 4.0,
        };
        let mode_drive = RectF {
            x: menu_x + pad + seg_half + 2.0,
            y: cursor_y + 2.0,
            w: seg_half - 2.0,
            h: seg_h - 4.0,
        };
        cursor_y += seg_h + 10.0;

        // 2x2 Core Action Tiles
        let tile_gap = 7.0;
        let tile_w = (inner_w - tile_gap) * 0.5;
        let tile_h = 34.0;
        let tile_workbench = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: tile_w,
            h: tile_h,
        };
        let tile_hub = RectF {
            x: menu_x + pad + tile_w + tile_gap,
            y: cursor_y,
            w: tile_w,
            h: tile_h,
        };
        cursor_y += tile_h + tile_gap;
        let tile_screenshot = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: tile_w,
            h: tile_h,
        };
        let tile_pip = RectF {
            x: menu_x + pad + tile_w + tile_gap,
            y: cursor_y,
            w: tile_w,
            h: tile_h,
        };
        cursor_y += tile_h + 10.0;

        // 4 Inline Toggle / Device Rows
        let row_h = 26.0;
        let row_tts = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: inner_w,
            h: row_h,
        };
        cursor_y += row_h + 2.0;
        let row_wake = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: inner_w,
            h: row_h,
        };
        cursor_y += row_h + 2.0;
        let row_proactive = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: inner_w,
            h: row_h,
        };
        cursor_y += row_h + 2.0;
        let row_device = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: inner_w,
            h: row_h,
        };
        cursor_y += row_h + 10.0;

        // Bottom 4-button compact footer strip
        let foot_gap = 5.0;
        let foot_w = (inner_w - foot_gap * 3.0) / 4.0;
        let foot_h = 26.0;
        let btn_stop = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: foot_w,
            h: foot_h,
        };
        let btn_sleep = RectF {
            x: menu_x + pad + (foot_w + foot_gap),
            y: cursor_y,
            w: foot_w,
            h: foot_h,
        };
        let btn_hide = RectF {
            x: menu_x + pad + (foot_w + foot_gap) * 2.0,
            y: cursor_y,
            w: foot_w,
            h: foot_h,
        };
        let btn_quit = RectF {
            x: menu_x + pad + (foot_w + foot_gap) * 3.0,
            y: cursor_y,
            w: foot_w,
            h: foot_h,
        };

        Self {
            dock_on_left,
            robot_rect: RectF {
                x: robot_x,
                y: robot_y,
                w: robot_size,
                h: robot_size,
            },
            dock_rect: RectF {
                x: dock_x,
                y: dock_y,
                w: dock_w,
                h: dock_h,
            },
            dock_telemetry,
            dock_hub,
            dock_voice,
            dock_screenshot,
            dock_pip,
            menu: MenuLayout {
                card: RectF {
                    x: menu_x,
                    y: menu_y,
                    w: menu_w,
                    h: menu_h,
                },
                close_btn,
                switch_mon_btn,
                confirm_approve,
                confirm_deny,
                mode_bg,
                mode_drive,
                tile_workbench,
                tile_hub,
                tile_screenshot,
                tile_pip,
                row_tts,
                row_wake,
                row_proactive,
                row_device,
                btn_stop,
                btn_sleep,
                btn_hide,
                btn_quit,
            },
        }
    }

    pub fn hit_test(&self, px: f64, py: f64, dock_open: f64, menu_open: bool) -> RobotHit {
        if menu_open {
            let m = &self.menu;
            if m.close_btn.contains(px, py) {
                return RobotHit::MenuClose;
            }
            if m.switch_mon_btn.contains(px, py) {
                return RobotHit::MenuSwitchMonitor;
            }
            if let Some(r) = m.confirm_approve {
                if r.contains(px, py) {
                    return RobotHit::MenuConfirmApprove;
                }
            }
            if let Some(r) = m.confirm_deny {
                if r.contains(px, py) {
                    return RobotHit::MenuConfirmDeny;
                }
            }
            if m.mode_bg.contains(px, py) {
                return RobotHit::MenuModeBackground;
            }
            if m.mode_drive.contains(px, py) {
                return RobotHit::MenuModeDrive;
            }
            if m.tile_workbench.contains(px, py) {
                return RobotHit::MenuOpenWorkbench;
            }
            if m.tile_hub.contains(px, py) {
                return RobotHit::MenuCommandHub;
            }
            if m.tile_screenshot.contains(px, py) {
                return RobotHit::MenuScreenshot;
            }
            if m.tile_pip.contains(px, py) {
                return RobotHit::MenuTogglePip;
            }
            if m.row_tts.contains(px, py) {
                return RobotHit::MenuToggleTts;
            }
            if m.row_wake.contains(px, py) {
                return RobotHit::MenuToggleWake;
            }
            if m.row_proactive.contains(px, py) {
                return RobotHit::MenuToggleProactive;
            }
            if m.row_device.contains(px, py) {
                return RobotHit::MenuCycleDevice;
            }
            if m.btn_stop.contains(px, py) {
                return RobotHit::MenuEmergencyStop;
            }
            if m.btn_sleep.contains(px, py) {
                return RobotHit::MenuToggleSleep;
            }
            if m.btn_hide.contains(px, py) {
                return RobotHit::MenuHide;
            }
            if m.btn_quit.contains(px, py) {
                return RobotHit::MenuQuit;
            }
            if m.card.contains(px, py) {
                return RobotHit::MenuBody;
            }
        } else if dock_open > 0.15 {
            if self.dock_hub.contains(px, py) {
                return RobotHit::DockCommandHub;
            }
            if self.dock_voice.contains(px, py) {
                return RobotHit::DockVoice;
            }
            if self.dock_screenshot.contains(px, py) {
                return RobotHit::DockScreenshot;
            }
            if self.dock_pip.contains(px, py) {
                return RobotHit::DockPip;
            }
            if self.dock_telemetry.contains(px, py) {
                return RobotHit::DockTelemetry;
            }
            if self.dock_rect.contains(px, py) {
                return RobotHit::DockBody;
            }
        }

        // Tight elliptical silhouette test for the ceramic robot
        let rcx = self.robot_rect.x + self.robot_rect.w * 0.5;
        let rcy = self.robot_rect.y + self.robot_rect.h * 0.52;
        let dx = (px - rcx) / 58.0;
        let dy = (py - rcy) / 64.0;
        if dx * dx + dy * dy <= 1.0 {
            return RobotHit::Robot;
        }

        // Hover bridge between robot and floating pill/menu so pointer never drops hover crossing the gap
        if menu_open || dock_open > 0.15 {
            let panel = if menu_open { self.menu.card } else { self.dock_rect };
            let (bx0, bx1) = if self.dock_on_left {
                (panel.x + panel.w - 4.0, self.robot_rect.x + 22.0)
            } else {
                (self.robot_rect.x + self.robot_rect.w - 22.0, panel.x + 4.0)
            };
            if px >= bx0
                && px <= bx1
                && py >= self.robot_rect.y + 8.0
                && py <= self.robot_rect.y + self.robot_rect.h - 8.0
            {
                return if menu_open { RobotHit::MenuBody } else { RobotHit::DockBody };
            }
        }
        RobotHit::None
    }
}

#[derive(Clone, Debug)]
pub struct RobotRenderState {
    pub mood: RobotMood,
    pub mode: ControlMode,
    pub ws_connected: bool,
    pub human_takeover: bool,
    pub phase: f64,
    pub gaze_x: f64,
    pub gaze_y: f64,
    pub blink: bool,
    pub voice_level: f64,
    pub hover_t: f64,
    pub dock_open: f64,
    pub dock_on_left: bool,
    pub hovered_hit: RobotHit,
    pub click_t: f64,
    pub menu_open: bool,
    pub metrics: SystemMetrics,
    pub telemetry_mode: u8, // 0=RAM/CPU, 1=NET
    pub voice_active: bool,
    pub pip_open: bool,
    pub tts_enabled: bool,
    pub wake_enabled: bool,
    pub proactive_enabled: bool,
    pub sleeping: bool,
    pub device_label: String,
    pub device_count: usize,
    pub monitor_count: usize,
    pub confirm_summary: Option<String>,
}

impl Default for RobotRenderState {
    fn default() -> Self {
        Self {
            mood: RobotMood::Background,
            mode: ControlMode::Background,
            ws_connected: true,
            human_takeover: false,
            phase: 0.0,
            gaze_x: 0.0,
            gaze_y: 0.0,
            blink: false,
            voice_level: 0.0,
            hover_t: 0.0,
            dock_open: 0.0,
            dock_on_left: true,
            hovered_hit: RobotHit::None,
            click_t: 0.0,
            menu_open: false,
            metrics: SystemMetrics::default(),
            telemetry_mode: 0,
            voice_active: false,
            pip_open: false,
            tts_enabled: true,
            wake_enabled: true,
            proactive_enabled: true,
            sleeping: false,
            device_label: "本机".to_owned(),
            device_count: 1,
            monitor_count: 1,
            confirm_summary: None,
        }
    }
}

fn rounded_rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rad = r.min(w * 0.5).min(h * 0.5).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - rad, y + rad, rad, -PI * 0.5, 0.0);
    cr.arc(x + w - rad, y + h - rad, rad, 0.0, PI * 0.5);
    cr.arc(x + rad, y + h - rad, rad, PI * 0.5, PI);
    cr.arc(x + rad, y + rad, rad, PI, PI * 1.5);
    cr.close_path();
}

fn fill_ellipse(cr: &Context, cx: f64, cy: f64, rx: f64, ry: f64) {
    let _ = cr.save();
    cr.translate(cx, cy);
    cr.scale(rx, ry);
    cr.new_sub_path();
    cr.arc(0.0, 0.0, 1.0, 0.0, 2.0 * PI);
    cr.close_path();
    let _ = cr.restore();
}

fn draw_centered_text(cr: &Context, cx: f64, baseline_y: f64, text: &str) {
    if let Ok(ext) = cr.text_extents(text) {
        let tx = cx - (ext.width() * 0.5 + ext.x_bearing());
        cr.move_to(tx, baseline_y);
        let _ = cr.show_text(text);
    }
}

fn draw_left_text(cr: &Context, x: f64, baseline_y: f64, text: &str) {
    cr.move_to(x, baseline_y);
    let _ = cr.show_text(text);
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in text.chars().enumerate() {
        if i >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn mood_color(mood: RobotMood) -> (f64, f64, f64) {
    match mood {
        RobotMood::Guide => (0.063, 0.725, 0.506),      // #10B981
        RobotMood::DryRun => (0.961, 0.620, 0.043),     // #F59E0B
        RobotMood::Background => (0.220, 0.741, 0.973), // #38BDF8 unified Astmora sky-cyan
        RobotMood::Drive => (0.204, 0.827, 0.600),      // #34D399 emerald-mint
        RobotMood::Listening => (0.231, 0.510, 0.965),  // #3B82F6 attentive blue
        RobotMood::Thinking => (0.506, 0.549, 0.973),   // #818CF8 indigo
        RobotMood::Speaking => (0.176, 0.831, 0.749),   // #2DD4BF teal
        RobotMood::Confirm => (0.961, 0.620, 0.043),    // #F59E0B amber
        RobotMood::Stopped => (0.957, 0.247, 0.369),    // #F43F5E crimson
        RobotMood::Sleeping => (0.506, 0.549, 0.973),   // #818CF8 soft night indigo
    }
}

#[allow(dead_code)]
pub fn build_robot_input_region(width: i32, height: i32) -> Region {
    build_robot_input_region_ex(width, height, true, false, false, false)
}

/// Dynamic shaped click-through region:
/// - Idle: ONLY the tight ceramic robot silhouette captures pointer input.
/// - Hover dock: expands strictly to the sleek vertical Obsidian Quick Pill + bridge.
/// - Right-click menu: expands strictly to the Obsidian Liquid Glass Command Card + bridge.
/// - Notification toast: adds the bubble strip above the robot while visible.
pub fn build_robot_input_region_ex(
    width: i32,
    height: i32,
    dock_on_left: bool,
    dock_active: bool,
    menu_open: bool,
    bubble_visible: bool,
) -> Region {
    let layout = RobotLayout::for_canvas_with_confirm(width as f64, height as f64, dock_on_left, true);
    let mut rects = Vec::with_capacity(4);

    let rx = (layout.robot_rect.x as i32 + 10).clamp(0, width);
    let ry = (layout.robot_rect.y as i32 + 8).clamp(0, height);
    let rw = (layout.robot_rect.w as i32 - 20).max(40).min(width - rx);
    let rh = (layout.robot_rect.h as i32 - 12).max(40).min(height - ry);
    rects.push(RectangleInt::new(rx, ry, rw, rh));

    if menu_open {
        let c = layout.menu.card;
        let mx = (c.x as i32 - 4).clamp(0, width);
        let my = (c.y as i32 - 4).clamp(0, height);
        let mw = (c.w as i32 + 8).max(40).min(width - mx);
        let mh = (c.h as i32 + 8).max(40).min(height - my);
        rects.push(RectangleInt::new(mx, my, mw, mh));

        let (bx, bw) = if dock_on_left {
            let start = (c.x + c.w) as i32;
            let end = rx + 8;
            (start.min(end), (end - start).abs().max(12))
        } else {
            let start = rx + rw - 8;
            let end = mx;
            (start.min(end), (end - start).abs().max(12))
        };
        let by = (ry + 10).clamp(0, height);
        let bh = (rh - 20).max(40).min(height - by);
        rects.push(RectangleInt::new(
            bx.clamp(0, width),
            by,
            bw.min(width - bx.clamp(0, width)),
            bh,
        ));
    } else if dock_active {
        let d = layout.dock_rect;
        let dx = (d.x as i32 - 4).clamp(0, width);
        let dy = (d.y as i32 - 4).clamp(0, height);
        let dw = (d.w as i32 + 8).max(40).min(width - dx);
        let dh = (d.h as i32 + 8).max(40).min(height - dy);
        rects.push(RectangleInt::new(dx, dy, dw, dh));

        let (bx, bw) = if dock_on_left {
            let start = (d.x + d.w) as i32;
            let end = rx + 8;
            (start.min(end), (end - start).abs().max(12))
        } else {
            let start = rx + rw - 8;
            let end = dx;
            (start.min(end), (end - start).abs().max(12))
        };
        let by = (ry + 10).clamp(0, height);
        let bh = (rh - 20).max(40).min(height - by);
        rects.push(RectangleInt::new(
            bx.clamp(0, width),
            by,
            bw.min(width - bx.clamp(0, width)),
            bh,
        ));
    }

    if bubble_visible && !menu_open {
        let by = 8.min(height);
        let bh = (ry - by + 6).clamp(32, 160).min(height - by);
        let (bx, bw) = if dock_on_left {
            let start = (layout.robot_rect.x as i32 - 54).clamp(8, width - 80);
            (start, (width - start - 8).max(80).min(width - start))
        } else {
            (8.min(width), 220.min(width - 8))
        };
        rects.push(RectangleInt::new(bx, by, bw, bh));
    }

    Region::create_rectangles(&rects)
}

pub fn draw_astmora_robot(cr: &Context, width: f64, height: f64, state: &RobotRenderState) {
    let _ = cr.save();
    cr.set_operator(Operator::Clear);
    let _ = cr.paint();
    let _ = cr.restore();

    cr.set_operator(Operator::Over);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);

    let has_confirm = state.confirm_summary.is_some();
    let layout = RobotLayout::for_canvas_with_confirm(width, height, state.dock_on_left, has_confirm);

    // 1. Custom Obsidian Liquid Glass Right-Click Command Card OR Hover Quick Pill
    if state.menu_open {
        draw_obsidian_command_menu(cr, &layout.menu, state);
    } else {
        let dock_t = state.dock_open.clamp(0.0, 1.0);
        if dock_t > 0.01 {
            draw_obsidian_hover_pill(cr, &layout, state, dock_t);
        }
    }

    // 2. Unified Photorealistic Ceramic-White Robot + 60fps Volumetric OLED Visor
    draw_unified_ceramic_robot(cr, &layout.robot_rect, state);
}

fn draw_obsidian_hover_pill(
    cr: &Context,
    layout: &RobotLayout,
    state: &RobotRenderState,
    dock_t: f64,
) {
    let eased = 1.0 - (1.0 - dock_t).powi(3);
    let slide_dx = if layout.dock_on_left {
        (1.0 - eased) * 20.0
    } else {
        -(1.0 - eased) * 20.0
    };
    let alpha = eased;
    let d = layout.dock_rect;
    let cx = d.x + d.w * 0.5;
    let radius = d.w * 0.5;

    let _ = cr.save();
    cr.translate(slide_dx, 0.0);

    // Soft ambient shadow
    rounded_rect(cr, d.x - 1.5, d.y + 4.0, d.w + 3.0, d.h + 2.0, radius + 1.0);
    cr.set_source_rgba(0.01, 0.02, 0.06, 0.46 * alpha);
    let _ = cr.fill();

    // Obsidian Liquid Glass capsule fill
    let bg = cairo::LinearGradient::new(d.x, d.y, d.x + d.w, d.y + d.h);
    bg.add_color_stop_rgba(0.0, 0.075, 0.106, 0.173, 0.94 * alpha); // #131B2C
    bg.add_color_stop_rgba(0.55, 0.047, 0.075, 0.133, 0.95 * alpha); // #0C1322
    bg.add_color_stop_rgba(1.0, 0.031, 0.051, 0.098, 0.96 * alpha); // #080D19
    rounded_rect(cr, d.x, d.y, d.w, d.h, radius);
    let _ = cr.set_source(&bg);
    let _ = cr.fill_preserve();

    // Specular glass hairline rim
    let rim = cairo::LinearGradient::new(d.x, d.y, d.x, d.y + d.h);
    rim.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.28 * alpha);
    rim.add_color_stop_rgba(0.5, 0.490, 0.827, 0.988, 0.16 * alpha);
    rim.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.08 * alpha);
    let _ = cr.set_source(&rim);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // Top compact status & micro telemetry badge (click to switch RAM/CPU <-> NET)
    let tel = layout.dock_telemetry;
    let tel_hovered = state.hovered_hit == RobotHit::DockTelemetry;
    if tel_hovered {
        rounded_rect(cr, tel.x, tel.y, tel.w, tel.h, 16.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.08 * alpha);
        let _ = cr.fill();
    }

    let (dot_r, dot_g, dot_b) = if state.human_takeover {
        (0.957, 0.247, 0.369)
    } else if state.ws_connected {
        (0.204, 0.827, 0.600)
    } else {
        (0.580, 0.639, 0.722)
    };
    cr.new_sub_path();
    cr.arc(cx - 14.0, tel.y + 13.0, 3.0, 0.0, 2.0 * PI);
    cr.set_source_rgba(dot_r, dot_g, dot_b, 0.95 * alpha);
    let _ = cr.fill();

    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Bold);
    cr.set_font_size(9.5);
    cr.set_source_rgba(0.92, 0.96, 1.0, 0.92 * alpha);
    let mode_short = if state.human_takeover {
        "暂停"
    } else if state.mode == ControlMode::Drive {
        "主屏"
    } else {
        "隔离"
    };
    draw_centered_text(cr, cx + 6.0, tel.y + 16.2, mode_short);

    cr.select_font_face("Monospace", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(9.2);
    cr.set_source_rgba(0.580, 0.665, 0.770, 0.92 * alpha);
    let sub_text = if state.telemetry_mode == 1 {
        let (rx_n, rx_u) = format_speed_parts(state.metrics.rx_bytes_per_sec);
        format!("↓{rx_n}{}", rx_u.chars().next().unwrap_or('K'))
    } else {
        format!("{}%/{}%", state.metrics.cpu_percent, state.metrics.mem_percent)
    };
    draw_centered_text(cr, cx, tel.y + 34.0, &sub_text);

    // Subtle hairline separator
    cr.move_to(d.x + 14.0, d.y + 58.0);
    cr.line_to(d.x + d.w - 14.0, d.y + 58.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.11 * alpha);
    cr.set_line_width(0.8);
    let _ = cr.stroke();

    // 4 Crisp Flagship Vector Quick Buttons
    draw_pill_action_btn(
        cr,
        layout.dock_hub,
        state.hovered_hit == RobotHit::DockCommandHub,
        false,
        (0.490, 0.827, 0.988),
        "指令",
        alpha,
        draw_icon_sparkle,
    );
    let voice_lbl = if state.mood == RobotMood::Speaking {
        "打断"
    } else if state.voice_active {
        "停止"
    } else {
        "语音"
    };
    let voice_acc = if state.mood == RobotMood::Speaking {
        (0.176, 0.831, 0.749)
    } else {
        (0.220, 0.741, 0.973)
    };
    draw_pill_action_btn(
        cr,
        layout.dock_voice,
        state.hovered_hit == RobotHit::DockVoice,
        state.voice_active,
        voice_acc,
        voice_lbl,
        alpha,
        |cr, icx, icy, a| draw_icon_mic(cr, icx, icy, state.voice_active, voice_acc, a),
    );
    draw_pill_action_btn(
        cr,
        layout.dock_screenshot,
        state.hovered_hit == RobotHit::DockScreenshot,
        false,
        (0.490, 0.827, 0.988),
        "截图",
        alpha,
        draw_icon_crop,
    );
    draw_pill_action_btn(
        cr,
        layout.dock_pip,
        state.hovered_hit == RobotHit::DockPip,
        state.pip_open,
        (0.506, 0.549, 0.973),
        "屏窗",
        alpha,
        draw_icon_monitor,
    );

    let _ = cr.restore();
}

#[allow(clippy::too_many_arguments)]
fn draw_pill_action_btn<F>(
    cr: &Context,
    rect: RectF,
    hovered: bool,
    active: bool,
    accent: (f64, f64, f64),
    label: &str,
    alpha: f64,
    draw_icon: F,
) where
    F: FnOnce(&Context, f64, f64, f64),
{
    let (ar, ag, ab) = accent;
    if active {
        rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, 15.0);
        cr.set_source_rgba(ar, ag, ab, 0.22 * alpha);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(ar, ag, ab, 0.56 * alpha);
        cr.set_line_width(0.9);
        let _ = cr.stroke();
    } else if hovered {
        rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, 15.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.11 * alpha);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(ar, ag, ab, 0.34 * alpha);
        cr.set_line_width(0.9);
        let _ = cr.stroke();
    }

    let cx = rect.x + rect.w * 0.5;
    draw_icon(cr, cx, rect.y + 15.0, if hovered || active { alpha } else { 0.88 * alpha });

    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(9.8);
    cr.set_source_rgba(
        0.92,
        0.96,
        1.0,
        (if hovered || active { 0.98 } else { 0.78 }) * alpha,
    );
    draw_centered_text(cr, cx, rect.y + 35.5, label);
}

/// Custom-drawn Obsidian Liquid Glass Right-Click Command Card (replaces ugly native grey GTK3 menu).
fn draw_obsidian_command_menu(cr: &Context, m: &MenuLayout, state: &RobotRenderState) {
    let c = m.card;
    let r = 20.0;

    // Deep ambient drop shadow
    rounded_rect(cr, c.x - 2.0, c.y + 5.0, c.w + 4.0, c.h + 3.0, r + 1.0);
    cr.set_source_rgba(0.01, 0.02, 0.06, 0.58);
    let _ = cr.fill();

    // Frosted obsidian glass background
    let bg = cairo::LinearGradient::new(c.x, c.y, c.x, c.y + c.h);
    bg.add_color_stop_rgba(0.0, 0.078, 0.110, 0.180, 0.96); // #141C2E
    bg.add_color_stop_rgba(0.5, 0.047, 0.075, 0.133, 0.96); // #0C1322
    bg.add_color_stop_rgba(1.0, 0.031, 0.051, 0.098, 0.97); // #080D19
    rounded_rect(cr, c.x, c.y, c.w, c.h, r);
    let _ = cr.set_source(&bg);
    let _ = cr.fill_preserve();

    // Specular liquid-glass border
    let rim = cairo::LinearGradient::new(c.x, c.y, c.x, c.y + c.h);
    rim.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.30);
    rim.add_color_stop_rgba(0.45, 0.490, 0.827, 0.988, 0.16);
    rim.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.08);
    let _ = cr.set_source(&rim);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // 1. Header: Status Dot + Astmora 智能中枢 + Live Telemetry + Close ✕
    let hdr_y = c.y + 22.0;
    let (dr, dg, db) = if state.human_takeover {
        (0.957, 0.247, 0.369)
    } else if state.ws_connected {
        (0.204, 0.827, 0.600)
    } else {
        (0.580, 0.639, 0.722)
    };
    cr.new_sub_path();
    cr.arc(c.x + 17.0, hdr_y - 3.5, 3.5, 0.0, 2.0 * PI);
    cr.set_source_rgba(dr, dg, db, 0.95);
    let _ = cr.fill();

    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Bold);
    cr.set_font_size(12.2);
    cr.set_source_rgba(0.96, 0.98, 1.0, 0.98);
    draw_left_text(cr, c.x + 26.0, hdr_y, "Astmora 智能中枢");

    cr.select_font_face("Monospace", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(9.4);
    cr.set_source_rgba(0.580, 0.665, 0.770, 0.92);
    let status_sub = format!(
        "CPU {}% · RAM {}% · {}",
        state.metrics.cpu_percent,
        state.metrics.mem_percent,
        if state.ws_connected { "在线" } else { "离线" }
    );
    draw_left_text(cr, c.x + 14.0, hdr_y + 15.0, &status_sub);

    // Quick monitor-hop pill (shown whenever multiple displays are attached)
    if state.monitor_count > 1 {
        let mon_hov = state.hovered_hit == RobotHit::MenuSwitchMonitor;
        rounded_rect(
            cr,
            m.switch_mon_btn.x,
            m.switch_mon_btn.y,
            m.switch_mon_btn.w,
            m.switch_mon_btn.h,
            11.0,
        );
        cr.set_source_rgba(0.220, 0.741, 0.973, if mon_hov { 0.28 } else { 0.14 });
        let _ = cr.fill_preserve();
        cr.set_source_rgba(0.490, 0.827, 0.988, if mon_hov { 0.65 } else { 0.30 });
        cr.set_line_width(0.8);
        let _ = cr.stroke();
        cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Bold);
        cr.set_font_size(9.5);
        cr.set_source_rgba(0.88, 0.96, 1.0, 0.96);
        draw_centered_text(
            cr,
            m.switch_mon_btn.x + m.switch_mon_btn.w * 0.5,
            m.switch_mon_btn.y + 14.2,
            "换屏",
        );
    }

    // Close button
    let close_hov = state.hovered_hit == RobotHit::MenuClose;
    rounded_rect(cr, m.close_btn.x, m.close_btn.y, m.close_btn.w, m.close_btn.h, 11.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, if close_hov { 0.16 } else { 0.06 });
    let _ = cr.fill();
    let ccx = m.close_btn.x + m.close_btn.w * 0.5;
    let ccy = m.close_btn.y + m.close_btn.h * 0.5;
    cr.set_source_rgba(0.82, 0.88, 0.96, if close_hov { 0.98 } else { 0.70 });
    cr.set_line_width(1.4);
    cr.move_to(ccx - 3.6, ccy - 3.6);
    cr.line_to(ccx + 3.6, ccy + 3.6);
    cr.move_to(ccx + 3.6, ccy - 3.6);
    cr.line_to(ccx - 3.6, ccy + 3.6);
    let _ = cr.stroke();

    // 2. Pending Confirmation Amber Strip (only when active)
    if let (Some(summary), Some(r_app), Some(r_deny)) =
        (state.confirm_summary.as_deref(), m.confirm_approve, m.confirm_deny)
    {
        let bx = r_app.x;
        let by = r_app.y - 18.0;
        let bw = (r_deny.x + r_deny.w) - r_app.x;
        rounded_rect(cr, bx, by, bw, 42.0, 11.0);
        cr.set_source_rgba(0.961, 0.620, 0.043, 0.16);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(0.961, 0.620, 0.043, 0.48);
        cr.set_line_width(0.9);
        let _ = cr.stroke();

        cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Bold);
        cr.set_font_size(10.0);
        cr.set_source_rgba(0.996, 0.930, 0.680, 0.98);
        draw_left_text(cr, bx + 8.0, by + 13.0, &format!("待确认：{}", truncate_chars(summary, 14)));

        // Approve pill
        rounded_rect(cr, r_app.x + 4.0, r_app.y + 1.0, r_app.w - 4.0, r_app.h - 4.0, 7.0);
        cr.set_source_rgba(
            0.204,
            0.827,
            0.600,
            if state.hovered_hit == RobotHit::MenuConfirmApprove { 0.42 } else { 0.28 },
        );
        let _ = cr.fill();
        cr.set_source_rgba(0.82, 0.99, 0.92, 0.98);
        draw_centered_text(cr, r_app.x + r_app.w * 0.5 + 2.0, r_app.y + 13.5, "确认执行");

        // Deny pill
        rounded_rect(cr, r_deny.x, r_deny.y + 1.0, r_deny.w - 4.0, r_deny.h - 4.0, 7.0);
        cr.set_source_rgba(
            0.957,
            0.247,
            0.369,
            if state.hovered_hit == RobotHit::MenuConfirmDeny { 0.36 } else { 0.22 },
        );
        let _ = cr.fill();
        cr.set_source_rgba(0.99, 0.82, 0.85, 0.96);
        draw_centered_text(cr, r_deny.x + r_deny.w * 0.5 - 2.0, r_deny.y + 13.5, "拒绝");
    }

    // 3. Mode Segmented Control: 隔离屏 | 主屏幕
    let seg_x = m.mode_bg.x - 2.0;
    let seg_y = m.mode_bg.y - 2.0;
    let seg_w = (m.mode_drive.x + m.mode_drive.w) - seg_x + 2.0;
    let seg_h = m.mode_bg.h + 4.0;
    rounded_rect(cr, seg_x, seg_y, seg_w, seg_h, 10.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.06);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
    cr.set_line_width(0.75);
    let _ = cr.stroke();

    draw_mode_segment(
        cr,
        m.mode_bg,
        state.mode == ControlMode::Background,
        state.hovered_hit == RobotHit::MenuModeBackground,
        (0.490, 0.827, 0.988),
        "隔离屏模式",
    );
    draw_mode_segment(
        cr,
        m.mode_drive,
        state.mode == ControlMode::Drive,
        state.hovered_hit == RobotHit::MenuModeDrive,
        (0.204, 0.827, 0.600),
        "物理主屏",
    );

    // 4. 2×2 Core Action Tiles
    draw_menu_tile(
        cr,
        m.tile_workbench,
        state.hovered_hit == RobotHit::MenuOpenWorkbench,
        false,
        (0.490, 0.827, 0.988),
        "工作台",
        draw_icon_grid,
    );
    draw_menu_tile(
        cr,
        m.tile_hub,
        state.hovered_hit == RobotHit::MenuCommandHub,
        false,
        (0.490, 0.827, 0.988),
        "指令栏",
        draw_icon_sparkle,
    );
    draw_menu_tile(
        cr,
        m.tile_screenshot,
        state.hovered_hit == RobotHit::MenuScreenshot,
        false,
        (0.490, 0.827, 0.988),
        "区域截图",
        draw_icon_crop,
    );
    draw_menu_tile(
        cr,
        m.tile_pip,
        state.hovered_hit == RobotHit::MenuTogglePip,
        state.pip_open,
        (0.506, 0.549, 0.973),
        if state.pip_open { "收起屏窗" } else { "屏幕小窗" },
        draw_icon_monitor,
    );

    // 5. Inline Voice & Duty Toggles (with clean iOS-style switch pills)
    draw_menu_toggle_row(
        cr,
        m.row_tts,
        state.hovered_hit == RobotHit::MenuToggleTts,
        "语音播报",
        state.tts_enabled,
    );
    draw_menu_toggle_row(
        cr,
        m.row_wake,
        state.hovered_hit == RobotHit::MenuToggleWake,
        "语音唤醒 · Astmora",
        state.wake_enabled,
    );
    draw_menu_toggle_row(
        cr,
        m.row_proactive,
        state.hovered_hit == RobotHit::MenuToggleProactive,
        "主动值守对话",
        state.proactive_enabled,
    );

    // Target Device Cycle Row
    let dev_hov = state.hovered_hit == RobotHit::MenuCycleDevice;
    if dev_hov {
        rounded_rect(cr, m.row_device.x, m.row_device.y, m.row_device.w, m.row_device.h, 8.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
        let _ = cr.fill();
    }
    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(10.8);
    cr.set_source_rgba(0.84, 0.89, 0.96, 0.92);
    draw_left_text(cr, m.row_device.x + 6.0, m.row_device.y + 16.8, "目标设备");

    let dev_badge = truncate_chars(&state.device_label, 11);
    cr.set_font_size(10.2);
    cr.set_source_rgba(0.490, 0.827, 0.988, 0.94);
    let chevron_space = if state.device_count > 1 { 12.0 } else { 0.0 };
    if let Ok(ext) = cr.text_extents(&dev_badge) {
        let tx = m.row_device.x + m.row_device.w - ext.width() - 6.0 - chevron_space;
        draw_left_text(cr, tx, m.row_device.y + 16.5, &dev_badge);
    }
    if state.device_count > 1 {
        let cx = m.row_device.x + m.row_device.w - 9.0;
        let cy = m.row_device.y + m.row_device.h * 0.5;
        cr.set_source_rgba(0.490, 0.827, 0.988, 0.82);
        cr.set_line_width(1.3);
        cr.move_to(cx - 2.4, cy - 3.4);
        cr.line_to(cx + 1.4, cy);
        cr.line_to(cx - 2.4, cy + 3.4);
        let _ = cr.stroke();
    }

    // Divider above footer
    let div_y = m.btn_stop.y - 6.0;
    cr.move_to(c.x + 14.0, div_y);
    cr.line_to(c.x + c.w - 14.0, div_y);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
    cr.set_line_width(0.8);
    let _ = cr.stroke();

    // 6. Compact Footer Action Strip: 急停 | 休眠 | 收起 | 退出
    draw_footer_pill(
        cr,
        m.btn_stop,
        state.hovered_hit == RobotHit::MenuEmergencyStop,
        true,
        "急停",
    );
    draw_footer_pill(
        cr,
        m.btn_sleep,
        state.hovered_hit == RobotHit::MenuToggleSleep,
        false,
        if state.sleeping { "唤醒" } else { "休眠" },
    );
    draw_footer_pill(
        cr,
        m.btn_hide,
        state.hovered_hit == RobotHit::MenuHide,
        false,
        "收起",
    );
    draw_footer_pill(
        cr,
        m.btn_quit,
        state.hovered_hit == RobotHit::MenuQuit,
        false,
        "退出",
    );
}

fn draw_mode_segment(
    cr: &Context,
    rect: RectF,
    selected: bool,
    hovered: bool,
    accent: (f64, f64, f64),
    label: &str,
) {
    let (ar, ag, ab) = accent;
    if selected {
        rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, 8.0);
        cr.set_source_rgba(ar, ag, ab, 0.24);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(ar, ag, ab, 0.55);
        cr.set_line_width(0.85);
        let _ = cr.stroke();
    } else if hovered {
        rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, 8.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
        let _ = cr.fill();
    }
    cr.select_font_face(
        "Noto Sans CJK SC",
        FontSlant::Normal,
        if selected { FontWeight::Bold } else { FontWeight::Normal },
    );
    cr.set_font_size(10.5);
    cr.set_source_rgba(0.95, 0.98, 1.0, if selected { 0.98 } else { 0.68 });
    draw_centered_text(cr, rect.x + rect.w * 0.5, rect.y + rect.h * 0.5 + 3.8, label);
}

fn draw_menu_tile<F>(
    cr: &Context,
    rect: RectF,
    hovered: bool,
    active: bool,
    accent: (f64, f64, f64),
    label: &str,
    draw_icon: F,
) where
    F: FnOnce(&Context, f64, f64, f64),
{
    let (ar, ag, ab) = accent;
    rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, 11.0);
    if active {
        cr.set_source_rgba(ar, ag, ab, 0.20);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(ar, ag, ab, 0.50);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, if hovered { 0.13 } else { 0.065 });
        let _ = cr.fill_preserve();
        cr.set_source_rgba(1.0, 1.0, 1.0, if hovered { 0.26 } else { 0.10 });
    }
    cr.set_line_width(0.8);
    let _ = cr.stroke();

    let icon_cx = rect.x + 18.0;
    let cy = rect.y + rect.h * 0.5;
    let _ = cr.save();
    cr.translate(icon_cx, cy);
    cr.scale(0.84, 0.84);
    draw_icon(cr, 0.0, 0.0, if hovered || active { 0.98 } else { 0.86 });
    let _ = cr.restore();

    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(11.0);
    cr.set_source_rgba(0.94, 0.97, 1.0, if hovered || active { 0.98 } else { 0.86 });
    draw_left_text(cr, rect.x + 32.0, cy + 4.0, label);
}

fn draw_menu_toggle_row(cr: &Context, rect: RectF, hovered: bool, label: &str, checked: bool) {
    if hovered {
        rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, 8.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
        let _ = cr.fill();
    }
    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(10.8);
    cr.set_source_rgba(0.86, 0.91, 0.97, if hovered { 0.98 } else { 0.90 });
    draw_left_text(cr, rect.x + 6.0, rect.y + 16.8, label);

    // Compact iOS-style switch pill
    let sw_w = 28.0;
    let sw_h = 15.0;
    let sw_x = rect.x + rect.w - sw_w - 5.0;
    let sw_y = rect.y + (rect.h - sw_h) * 0.5;
    rounded_rect(cr, sw_x, sw_y, sw_w, sw_h, sw_h * 0.5);
    if checked {
        cr.set_source_rgba(0.220, 0.741, 0.973, 0.82);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.16);
    }
    let _ = cr.fill();

    let knob_r = 5.6;
    let knob_cx = if checked {
        sw_x + sw_w - knob_r - 2.0
    } else {
        sw_x + knob_r + 2.0
    };
    cr.new_sub_path();
    cr.arc(knob_cx, sw_y + sw_h * 0.5, knob_r, 0.0, 2.0 * PI);
    cr.set_source_rgba(0.98, 0.99, 1.0, 0.98);
    let _ = cr.fill();
}

fn draw_footer_pill(cr: &Context, rect: RectF, hovered: bool, danger: bool, label: &str) {
    rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, 8.0);
    if danger {
        cr.set_source_rgba(0.957, 0.247, 0.369, if hovered { 0.34 } else { 0.20 });
        let _ = cr.fill_preserve();
        cr.set_source_rgba(0.957, 0.247, 0.369, 0.52);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, if hovered { 0.14 } else { 0.065 });
        let _ = cr.fill_preserve();
        cr.set_source_rgba(1.0, 1.0, 1.0, if hovered { 0.24 } else { 0.10 });
    }
    cr.set_line_width(0.75);
    let _ = cr.stroke();

    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(10.2);
    if danger {
        cr.set_source_rgba(0.996, 0.80, 0.84, 0.98);
    } else {
        cr.set_source_rgba(0.84, 0.90, 0.96, if hovered { 0.98 } else { 0.82 });
    }
    draw_centered_text(cr, rect.x + rect.w * 0.5, rect.y + rect.h * 0.5 + 3.6, label);
}

// --- Crisp Vector Icons (Zero Broken Emoji Tofu!) ---

fn draw_icon_sparkle(cr: &Context, cx: f64, cy: f64, alpha: f64) {
    cr.move_to(cx, cy - 7.5);
    cr.line_to(cx + 2.0, cy - 2.0);
    cr.line_to(cx + 7.5, cy);
    cr.line_to(cx + 2.0, cy + 2.0);
    cr.line_to(cx, cy + 7.5);
    cr.line_to(cx - 2.0, cy + 2.0);
    cr.line_to(cx - 7.5, cy);
    cr.line_to(cx - 2.0, cy - 2.0);
    cr.close_path();
    cr.set_source_rgba(0.490, 0.827, 0.988, 0.96 * alpha);
    let _ = cr.fill();
}

fn draw_icon_grid(cr: &Context, cx: f64, cy: f64, alpha: f64) {
    cr.set_source_rgba(0.93, 0.97, 1.0, alpha);
    cr.set_line_width(1.5);
    for (dx, dy) in [(-6.2, -6.2), (1.0, -6.2), (-6.2, 1.0), (1.0, 1.0)] {
        rounded_rect(cr, cx + dx, cy + dy, 5.2, 5.2, 1.4);
        let _ = cr.stroke();
    }
}

fn draw_icon_crop(cr: &Context, cx: f64, cy: f64, alpha: f64) {
    cr.set_source_rgba(0.93, 0.96, 1.0, alpha);
    cr.set_line_width(1.65);
    cr.move_to(cx - 4.8, cy - 7.4);
    cr.line_to(cx - 4.8, cy + 4.4);
    cr.line_to(cx + 7.4, cy + 4.4);
    let _ = cr.stroke();
    cr.move_to(cx - 7.4, cy - 4.6);
    cr.line_to(cx + 4.6, cy - 4.6);
    cr.line_to(cx + 4.6, cy + 7.4);
    let _ = cr.stroke();
}

fn draw_icon_monitor(cr: &Context, cx: f64, cy: f64, alpha: f64) {
    cr.set_source_rgba(0.93, 0.96, 1.0, alpha);
    cr.set_line_width(1.6);
    rounded_rect(cr, cx - 7.5, cy - 6.0, 15.0, 10.2, 2.2);
    let _ = cr.stroke();
    cr.move_to(cx - 3.6, cy + 7.0);
    cr.line_to(cx + 3.6, cy + 7.0);
    let _ = cr.stroke();
    cr.move_to(cx, cy + 4.2);
    cr.line_to(cx, cy + 7.0);
    let _ = cr.stroke();
}

fn draw_icon_mic(
    cr: &Context,
    cx: f64,
    cy: f64,
    active: bool,
    accent: (f64, f64, f64),
    alpha: f64,
) {
    let (ar, ag, ab) = accent;
    if active {
        cr.set_source_rgba(ar, ag, ab, alpha);
    } else {
        cr.set_source_rgba(0.93, 0.96, 1.0, alpha);
    }
    cr.set_line_width(1.65);
    rounded_rect(cr, cx - 2.8, cy - 7.2, 5.6, 9.2, 2.8);
    if active {
        let _ = cr.fill();
    } else {
        let _ = cr.stroke();
    }
    cr.new_sub_path();
    cr.arc(cx, cy - 0.5, 5.4, 0.15, PI - 0.15);
    let _ = cr.stroke();
    cr.move_to(cx, cy + 4.9);
    cr.line_to(cx, cy + 7.5);
    cr.move_to(cx - 2.6, cy + 7.5);
    cr.line_to(cx + 2.6, cy + 7.5);
    let _ = cr.stroke();
}

/// Renders the Unified Photorealistic Ceramic-White Robot Bust + 60fps Volumetric OLED Visor!
fn draw_unified_ceramic_robot(cr: &Context, rect: &RectF, state: &RobotRenderState) {
    let (ar, ag, ab) = mood_color(state.mood);
    let hover = state.hover_t.clamp(0.0, 1.0);
    let click = state.click_t.clamp(0.0, 1.0);
    let lvl = state.voice_level.clamp(0.0, 1.0);
    let is_sleeping = state.mood == RobotMood::Sleeping;
    let is_stopped = state.mood == RobotMood::Stopped;
    let is_confirm = state.mood == RobotMood::Confirm;
    let is_listening = state.mood == RobotMood::Listening;
    let is_thinking = state.mood == RobotMood::Thinking;
    let is_speaking = state.mood == RobotMood::Speaking;
    let is_voice_active = is_listening || is_speaking;
    let is_alert_or_active = is_voice_active || is_thinking || is_confirm || is_stopped;

    let rcx = rect.x + rect.w * 0.5;
    let rcy = rect.y + rect.h * 0.5;

    let bob_y = if is_stopped {
        0.0
    } else if is_sleeping {
        (state.phase * 0.65).sin() * 1.8
    } else {
        (state.phase * 1.25).sin() * 2.8
    };
    let hover_lift = -3.6 * hover;

    // 1. Subtle architectural ambient shadow beneath floating titanium collar ring
    let shadow_w = 34.0 * (1.0 - (bob_y + hover_lift) / 48.0).clamp(0.84, 1.12);
    fill_ellipse(cr, rcx - if state.dock_on_left { 3.0 } else { -3.0 }, rect.y + rect.h - 4.0, shadow_w, 4.8);
    cr.set_source_rgba(0.01, 0.02, 0.05, 0.30 + 0.06 * hover);
    let _ = cr.fill();

    // 2. Subtle Cinema Atmospheric Glacier-Aurora Halo behind the 3/4 ceramic sculpture (no wireframe rings!)
    let aura_strength = if is_sleeping {
        0.06
    } else if is_alert_or_active {
        0.26 + lvl * 0.16
    } else {
        0.08 + 0.16 * hover
    };
    let aura_r = rect.w * (0.48 + 0.05 * hover + if is_voice_active { lvl * 0.06 } else { 0.0 });
    let aura = cairo::RadialGradient::new(rcx, rcy - 2.0, 14.0, rcx, rcy - 2.0, aura_r);
    aura.add_color_stop_rgba(0.0, ar, ag, ab, aura_strength);
    aura.add_color_stop_rgba(0.58, ar, ag, ab, aura_strength * 0.24);
    aura.add_color_stop_rgba(1.0, ar, ag, ab, 0.0);
    cr.new_sub_path();
    cr.arc(rcx, rcy - 2.0, aura_r, 0.0, 2.0 * PI);
    let _ = cr.set_source(&aura);
    let _ = cr.fill();

    // 3. Tactile Click Ripple Wave
    if click > 0.02 {
        let progress = 1.0 - click;
        let ripple_r = rect.w * 0.34 + progress * 24.0;
        cr.new_sub_path();
        cr.arc(rcx, rcy - 2.0, ripple_r, 0.0, 2.0 * PI);
        cr.set_source_rgba(ar, ag, ab, click * 0.55);
        cr.set_line_width(1.6 * click + 0.5);
        let _ = cr.stroke();
    }

    // 4. Transform 3/4 Atlas sculpture: organic float, hover lift/scale, spring click bounce, auto-flip to face desktop center
    let click_wave = if click > 0.01 {
        ((1.0 - click) * PI * 2.0).sin() * click
    } else {
        0.0
    };
    let s_base = 1.0 + 0.038 * hover;
    let sx = s_base * (1.0 + 0.045 * click_wave);
    let sy = s_base * (1.0 - 0.045 * click_wave);
    let sway = if is_stopped {
        0.0
    } else if state.menu_open {
        if state.dock_on_left { -0.028 } else { 0.028 }
    } else {
        (state.phase * 0.58).sin() * 0.014 + state.gaze_x.clamp(-3.0, 3.0) * 0.006
    };

    let _ = cr.save();
    cr.translate(rcx, rcy + bob_y + hover_lift);
    cr.rotate(sway);
    // Naturally face LEFT when docked on right side of monitor, smoothly mirror to face RIGHT when dragged to left edge!
    let flip_x = if state.dock_on_left { 1.0 } else { -1.0 };
    cr.scale(sx * flip_x, sy);
    cr.translate(-rect.w * 0.5, -rect.h * 0.5);

    // Paint embedded 3/4 museum-grade Atlas ceramic head sculpture
    let painted = with_robot_surface(|surf| {
        let sw = surf.width() as f64;
        let sh = surf.height() as f64;
        if sw > 1.0 && sh > 1.0 {
            let _ = cr.save();
            cr.scale(rect.w / sw, rect.h / sh);
            let _ = cr.set_source_surface(surf, 0.0, 0.0);
            cr.source().set_filter(cairo::Filter::Best);
            let _ = cr.paint();
            let _ = cr.restore();
        }
    });
    if !painted {
        rounded_rect(cr, rect.w * 0.16, rect.h * 0.10, rect.w * 0.68, rect.h * 0.78, rect.w * 0.34);
        cr.set_source_rgb(0.92, 0.94, 0.97);
        let _ = cr.fill();
    }

    // 5. Pixel-Locked Perspective-Matched 60fps Atlas Optical Visor HUD
    let v_cx = rect.w * VISOR_CX_FRAC;
    let v_cy = rect.h * VISOR_CY_FRAC;
    let v_w = rect.w * VISOR_W_FRAC;
    let v_h = rect.h * VISOR_H_FRAC;
    draw_atlas_optical_visor(cr, v_cx, v_cy, v_w, v_h, state, (ar, ag, ab), lvl, flip_x);

    let _ = cr.restore();
}

/// Renders a single razor-sleek Atlas optical light filament with 3-tier incandescent bloom
/// (wide atmospheric bloom + tight optical halo + pure ice-white incandescent core).
#[allow(clippy::too_many_arguments)]
fn draw_optical_slit(
    cr: &Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    bloom_rgb: (f64, f64, f64),
    core_rgb: (f64, f64, f64),
    intensity: f64,
) {
    let (br, bg, bb) = bloom_rgb;
    let (cr_r, cr_g, cr_b) = core_rgb;
    let safe_w = w.max(1.2);
    let safe_h = h.max(safe_w);
    let r = (safe_w * 0.5).min(safe_h * 0.5);

    // Layer 1: Wide soft optical bloom
    let wide_r = safe_h.max(safe_w) * 1.05;
    let wide = cairo::RadialGradient::new(x, y, safe_w * 0.25, x, y, wide_r);
    wide.add_color_stop_rgba(0.0, br, bg, bb, 0.34 * intensity);
    wide.add_color_stop_rgba(0.45, br, bg, bb, 0.14 * intensity);
    wide.add_color_stop_rgba(1.0, br, bg, bb, 0.0);
    fill_ellipse(cr, x, y, safe_w * 3.8, safe_h * 0.96);
    let _ = cr.set_source(&wide);
    let _ = cr.fill();

    // Layer 2: Tight crisp optical glow halo
    let hw = safe_w * 1.95;
    let hh = safe_h + safe_w * 0.9;
    rounded_rect(cr, x - hw * 0.5, y - hh * 0.5, hw, hh, hw * 0.5);
    cr.set_source_rgba(br, bg, bb, 0.42 * intensity);
    let _ = cr.fill();

    // Layer 3: Pure incandescent filament core
    rounded_rect(cr, x - safe_w * 0.5, y - safe_h * 0.5, safe_w, safe_h, r);
    cr.set_source_rgba(cr_r, cr_g, cr_b, 0.98 * intensity.min(1.0));
    let _ = cr.fill();
}

/// Perspective-matched twin Atlas optical slits for the 3/4 curved obsidian visor:
/// far (left) slit subtly foreshortened (0.86x), near (right) slit full scale (1.0x), tilted -4.5°.
#[allow(clippy::too_many_arguments)]
fn draw_atlas_optical_pair(
    cr: &Context,
    cx: f64,
    cy: f64,
    visor_w: f64,
    visor_h: f64,
    blink: bool,
    height_scale: f64,
    bloom_rgb: (f64, f64, f64),
    core_rgb: (f64, f64, f64),
    intensity: f64,
) {
    let base_w = (visor_w * 0.072).clamp(2.2, 4.4);
    let base_h = if blink {
        (base_w * 1.05).max(2.2)
    } else {
        (visor_h * 0.255 * height_scale).max(base_w * 2.2)
    };

    let _ = cr.save();
    cr.translate(cx, cy);
    cr.rotate(VISOR_TILT_RAD);

    // Far-side optical slit (left in 3/4 view — natural perspective foreshortening)
    let far_x = -visor_w * 0.165;
    let far_y = -visor_h * 0.018;
    draw_optical_slit(
        cr,
        far_x,
        far_y,
        base_w * 0.85,
        if blink { base_h } else { base_h * 0.88 },
        bloom_rgb,
        core_rgb,
        intensity * 0.90,
    );

    // Near-side optical slit (right in 3/4 view — primary hero optical gleam)
    let near_x = visor_w * 0.155;
    let near_y = visor_h * 0.012;
    draw_optical_slit(
        cr,
        near_x,
        near_y,
        base_w,
        base_h,
        bloom_rgb,
        core_rgb,
        intensity,
    );

    let _ = cr.restore();
}

#[allow(clippy::too_many_arguments)]
fn draw_atlas_optical_visor(
    cr: &Context,
    cx: f64,
    cy: f64,
    visor_w: f64,
    visor_h: f64,
    state: &RobotRenderState,
    accent: (f64, f64, f64),
    lvl: f64,
    flip_x: f64,
) {
    let (ar, ag, ab) = accent;
    let gx = state.gaze_x.clamp(-3.2, 3.2) * flip_x * (visor_w * 0.022);
    let gy = state.gaze_y.clamp(-2.4, 2.4) * (visor_h * 0.016);
    let ocx = cx + gx;
    let ocy = cy + gy;

    // Subtle joyous luminous pulse immediately after click
    if state.click_t > 0.35
        && !matches!(
            state.mood,
            RobotMood::Stopped | RobotMood::Confirm | RobotMood::Sleeping | RobotMood::Listening | RobotMood::Thinking
        )
    {
        draw_atlas_optical_pair(
            cr,
            ocx,
            ocy,
            visor_w,
            visor_h,
            false,
            1.16,
            (0.45, 0.72, 1.0),
            (0.96, 0.99, 1.0),
            1.15,
        );
        return;
    }

    match state.mood {
        RobotMood::Stopped => {
            draw_atlas_optical_pair(
                cr,
                cx,
                cy,
                visor_w,
                visor_h,
                false,
                0.96,
                (0.957, 0.247, 0.369),
                (1.0, 0.88, 0.90),
                1.05,
            );
        }
        RobotMood::Confirm => {
            let pulse = 0.88 + 0.14 * (state.phase * 3.4).sin();
            let _ = cr.save();
            cr.translate(cx, cy);
            cr.rotate(VISOR_TILT_RAD);
            let bw = (visor_w * 0.075).clamp(2.4, 4.4);
            let bh = visor_h * 0.24 * pulse;
            draw_optical_slit(
                cr,
                0.0,
                -visor_h * 0.04,
                bw,
                bh,
                (0.961, 0.620, 0.043),
                (1.0, 0.96, 0.82),
                1.10,
            );
            draw_optical_slit(
                cr,
                0.0,
                visor_h * 0.14,
                bw,
                bw,
                (0.961, 0.620, 0.043),
                (1.0, 0.97, 0.86),
                1.05,
            );
            let _ = cr.restore();
        }
        RobotMood::Thinking => {
            // Iconic Atlas single razor scanning optical beam sweeping across the curved 3/4 glass
            let scan_dx = (state.phase * 2.2).cos() * (visor_w * 0.22);
            let _ = cr.save();
            cr.translate(cx, cy);
            cr.rotate(VISOR_TILT_RAD);
            let bw = (visor_w * 0.068).clamp(2.2, 4.0);
            let bh = visor_h * 0.27;
            draw_optical_slit(
                cr,
                scan_dx,
                0.0,
                bw,
                bh,
                (0.506, 0.549, 0.973),
                (0.96, 0.99, 1.0),
                1.12,
            );
            let _ = cr.restore();
        }
        RobotMood::Listening => {
            // Sleek perspective-tilted 5-filament liquid voice waveform nestled inside the deep optical zone
            let _ = cr.save();
            cr.translate(cx + visor_w * 0.035 + gx * 0.4, cy + gy * 0.4);
            cr.rotate(VISOR_TILT_RAD);
            draw_visor_equalizer(
                cr,
                0.0,
                0.0,
                visor_w * 0.44,
                visor_h * 0.16,
                5,
                lvl.max(0.18),
                state.phase,
                (0.278, 0.616, 1.0),
            );
            let _ = cr.restore();
        }
        RobotMood::Speaking => {
            // Sleek perspective-tilted 7-filament teal-white speech waveform
            let _ = cr.save();
            cr.translate(cx + visor_w * 0.035 + gx * 0.3, cy + gy * 0.3);
            cr.rotate(VISOR_TILT_RAD);
            draw_visor_equalizer(
                cr,
                0.0,
                0.0,
                visor_w * 0.48,
                visor_h * 0.16,
                7,
                lvl.max(0.28),
                state.phase * 1.35,
                (0.176, 0.831, 0.749),
            );
            let _ = cr.restore();
        }
        RobotMood::Sleeping => {
            // Ultra-minimal calm breathing whisper-thin optical light bar
            let breath = 0.55 + 0.25 * (state.phase * 0.9).sin();
            let _ = cr.save();
            cr.translate(cx, cy + visor_h * 0.02);
            cr.rotate(VISOR_TILT_RAD);
            let sw = visor_w * 0.34;
            let sh = (visor_w * 0.042).clamp(1.6, 2.8);
            draw_optical_slit(
                cr,
                0.0,
                0.0,
                sw,
                sh,
                (0.388, 0.400, 0.945),
                (0.84, 0.88, 1.0),
                breath,
            );
            let _ = cr.restore();
        }
        RobotMood::Guide | RobotMood::DryRun | RobotMood::Background | RobotMood::Drive => {
            let breath_scale = 0.96 + 0.06 * (state.phase * 1.4).sin();
            let (bloom, core) = match state.mood {
                RobotMood::Drive | RobotMood::Guide => ((0.176, 0.831, 0.749), (0.93, 1.0, 0.98)),
                RobotMood::DryRun => ((0.961, 0.620, 0.043), (1.0, 0.97, 0.88)),
                _ => ((ar, ag, ab), (0.95, 0.99, 1.0)),
            };
            draw_atlas_optical_pair(
                cr,
                ocx,
                ocy,
                visor_w,
                visor_h,
                state.blink,
                breath_scale,
                bloom,
                core,
                1.0,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_visor_equalizer(
    cr: &Context,
    cx: f64,
    cy: f64,
    span_w: f64,
    max_hh: f64,
    bars: usize,
    lvl: f64,
    phase: f64,
    accent: (f64, f64, f64),
) {
    let (ar, ag, ab) = accent;
    let start_x = cx - span_w * 0.5;
    let step = span_w / (bars.saturating_sub(1).max(1) as f64);
    let mid = (bars as f64 - 1.0) * 0.5;
    let bw = (span_w / (bars as f64 * 2.4)).clamp(1.6, 2.8);
    for i in 0..bars {
        let bx = start_x + (i as f64) * step;
        let taper = (1.0 - ((i as f64 - mid).abs() / (mid + 0.65))).clamp(0.32, 1.0);
        let osc = 0.5 + 0.5 * (phase * 3.8 + i as f64 * 1.05).sin();
        let amp = (0.28 + lvl * 0.58 + osc * 0.26) * taper;
        let hh = (max_hh * amp).max(bw * 1.1);
        let (r, g, b) = if i % 2 == 0 { (ar, ag, ab) } else { (0.60, 0.80, 1.0) };
        draw_optical_slit(cr, bx, cy, bw, hh * 2.0, (r, g, b), (0.95, 0.99, 1.0), 0.98);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_control_modes_and_voice_mood_colors() {
        assert_eq!(RobotMood::from_mode(ControlMode::Guide), RobotMood::Guide);
        assert_eq!(RobotMood::from_mode(ControlMode::Drive), RobotMood::Drive);
        assert_eq!(mood_color(RobotMood::Background), (0.220, 0.741, 0.973));
        assert_eq!(mood_color(RobotMood::Thinking), (0.506, 0.549, 0.973));
        assert_eq!(mood_color(RobotMood::Speaking), (0.176, 0.831, 0.749));
    }

    #[test]
    fn robot_input_region_handles_idle_hover_and_obsidian_menu() {
        let layout = RobotLayout::for_canvas_with_confirm(
            ROBOT_CANVAS_W as f64,
            ROBOT_CANVAS_H as f64,
            true,
            true,
        );
        let rcx = (layout.robot_rect.x + layout.robot_rect.w * 0.5) as i32;
        let rcy = (layout.robot_rect.y + layout.robot_rect.h * 0.5) as i32;
        let dcx = (layout.dock_rect.x + layout.dock_rect.w * 0.5) as i32;
        let dcy = (layout.dock_rect.y + layout.dock_rect.h * 0.5) as i32;
        let mcx = (layout.menu.card.x + layout.menu.card.w * 0.5) as i32;
        let mcy = (layout.menu.card.y + layout.menu.card.h * 0.5) as i32;

        // Idle: ONLY robot silhouette captures input
        let idle = build_robot_input_region_ex(ROBOT_CANVAS_W, ROBOT_CANVAS_H, true, false, false, false);
        assert!(idle.contains_point(rcx, rcy));
        assert!(!idle.contains_point(dcx, dcy));
        assert!(!idle.contains_point(10, 10));

        // Hover pill active: robot + pill capture input
        let hover_reg = build_robot_input_region_ex(ROBOT_CANVAS_W, ROBOT_CANVAS_H, true, true, false, false);
        assert!(hover_reg.contains_point(rcx, rcy));
        assert!(hover_reg.contains_point(dcx, dcy));

        // Right-click Obsidian Command Card open: card + robot capture input
        let menu_reg = build_robot_input_region_ex(ROBOT_CANVAS_W, ROBOT_CANVAS_H, true, false, true, false);
        assert!(menu_reg.contains_point(rcx, rcy));
        assert!(menu_reg.contains_point(mcx, mcy));

        // Verify precise hit-testing on hover pill & Obsidian menu controls
        assert_eq!(
            layout.hit_test(layout.dock_hub.x + 15.0, layout.dock_hub.y + 15.0, 1.0, false),
            RobotHit::DockCommandHub
        );
        assert_eq!(
            layout.hit_test(layout.dock_voice.x + 15.0, layout.dock_voice.y + 15.0, 1.0, false),
            RobotHit::DockVoice
        );
        assert_eq!(
            layout.hit_test(layout.menu.mode_drive.x + 15.0, layout.menu.mode_drive.y + 10.0, 0.0, true),
            RobotHit::MenuModeDrive
        );
        assert_eq!(
            layout.hit_test(layout.menu.row_wake.x + 20.0, layout.menu.row_wake.y + 10.0, 0.0, true),
            RobotHit::MenuToggleWake
        );
        assert_eq!(
            layout.hit_test(layout.menu.btn_stop.x + 10.0, layout.menu.btn_stop.y + 10.0, 0.0, true),
            RobotHit::MenuEmergencyStop
        );
    }

    #[test]
    fn renders_idle_hover_dock_and_click_states_cleanly() {
        let sample_metrics = SystemMetrics {
            mem_percent: 58,
            mem_used_gb: 18.4,
            mem_total_gb: 32.0,
            cpu_percent: 14,
            rx_bytes_per_sec: 1_887_436.8,
            tx_bytes_per_sec: 102_092.8,
        };

        let cases: [(&str, RobotRenderState, Option<&str>); 4] = [
            (
                "1. 平时静置态（统一陶瓷白黑曜石体积光机器人）",
                RobotRenderState {
                    mood: RobotMood::Background,
                    mode: ControlMode::Background,
                    phase: 1.1,
                    gaze_x: 0.8,
                    gaze_y: -0.3,
                    metrics: sample_metrics,
                    ..Default::default()
                },
                None,
            ),
            (
                "2. 悬停极简黑曜石快控条",
                RobotRenderState {
                    mood: RobotMood::Background,
                    mode: ControlMode::Background,
                    phase: 1.6,
                    gaze_x: -1.6,
                    gaze_y: -0.2,
                    hover_t: 1.0,
                    dock_open: 1.0,
                    hovered_hit: RobotHit::DockCommandHub,
                    metrics: sample_metrics,
                    ..Default::default()
                },
                None,
            ),
            (
                "3. 右键自绘黑曜石液态玻璃中枢面板",
                RobotRenderState {
                    mood: RobotMood::Background,
                    mode: ControlMode::Background,
                    phase: 2.0,
                    hover_t: 0.6,
                    menu_open: true,
                    hovered_hit: RobotHit::MenuCommandHub,
                    pip_open: true,
                    device_label: "home-server".to_owned(),
                    device_count: 3,
                    metrics: sample_metrics,
                    ..Default::default()
                },
                None,
            ),
            (
                "4. 语音聆听态 + 无乱码黑曜石通知气泡",
                RobotRenderState {
                    mood: RobotMood::Listening,
                    mode: ControlMode::Drive,
                    phase: 2.8,
                    voice_level: 0.72,
                    hover_t: 1.0,
                    dock_open: 1.0,
                    voice_active: true,
                    hovered_hit: RobotHit::DockVoice,
                    metrics: sample_metrics,
                    ..Default::default()
                },
                Some("正在聆听你的指令…"),
            ),
        ];

        let surface = ImageSurface::create(cairo::Format::ARgb32, ROBOT_CANVAS_W, ROBOT_CANVAS_H).unwrap();
        let cr = Context::new(&surface).unwrap();
        for (_, state, _) in &cases {
            draw_astmora_robot(&cr, ROBOT_CANVAS_W as f64, ROBOT_CANVAS_H as f64, state);
            cr.status().expect("cairo draw status ok");
        }

        if let Ok(out_path) = std::env::var("ASTMORA_PET_STATES_PREVIEW_PNG") {
            let cols = 2;
            let rows = 2;
            let cell_w = ROBOT_CANVAS_W + 44;
            let cell_h = ROBOT_CANVAS_H + 56;
            let sheet =
                ImageSurface::create(cairo::Format::ARgb32, cols * cell_w, rows * cell_h).unwrap();
            let scr = Context::new(&sheet).unwrap();
            scr.set_source_rgb(0.055, 0.075, 0.115);
            let _ = scr.paint();

            for (i, (title, state, bubble)) in cases.iter().enumerate() {
                let col = (i as i32) % cols;
                let row = (i as i32) / cols;
                let tile =
                    ImageSurface::create(cairo::Format::ARgb32, ROBOT_CANVAS_W, ROBOT_CANVAS_H).unwrap();
                let tcr = Context::new(&tile).unwrap();
                draw_astmora_robot(&tcr, ROBOT_CANVAS_W as f64, ROBOT_CANVAS_H as f64, state);

                if let Some(msg) = bubble {
                    let bx = 246.0;
                    let bw = 148.0;
                    rounded_rect(&tcr, bx, 178.0, bw, 32.0, 16.0);
                    tcr.set_source_rgba(0.047, 0.075, 0.133, 0.95);
                    let _ = tcr.fill_preserve();
                    tcr.set_source_rgba(0.220, 0.741, 0.973, 0.55);
                    tcr.set_line_width(1.1);
                    let _ = tcr.stroke();
                    tcr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Bold);
                    tcr.set_font_size(10.8);
                    tcr.set_source_rgba(0.92, 0.97, 1.0, 0.96);
                    draw_centered_text(&tcr, bx + bw * 0.5, 198.0, msg);
                }

                let ox = (col * cell_w + 22) as f64;
                let oy = (row * cell_h + 14) as f64;
                rounded_rect(
                    &scr,
                    ox - 8.0,
                    oy - 6.0,
                    ROBOT_CANVAS_W as f64 + 16.0,
                    ROBOT_CANVAS_H as f64 + 12.0,
                    18.0,
                );
                scr.set_source_rgba(1.0, 1.0, 1.0, 0.035);
                let _ = scr.fill_preserve();
                scr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
                scr.set_line_width(1.0);
                let _ = scr.stroke();

                let _ = scr.set_source_surface(&tile, ox, oy);
                let _ = scr.paint();

                scr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Bold);
                scr.set_font_size(13.0);
                scr.set_source_rgba(0.88, 0.93, 0.98, 0.94);
                draw_centered_text(
                    &scr,
                    ox + ROBOT_CANVAS_W as f64 * 0.5,
                    oy + ROBOT_CANVAS_H as f64 + 30.0,
                    title,
                );
            }

            if let Some(parent) = std::path::Path::new(&out_path).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let mut file = std::fs::File::create(&out_path).unwrap();
            sheet.write_to_png(&mut file).unwrap();
        }
    }
}
