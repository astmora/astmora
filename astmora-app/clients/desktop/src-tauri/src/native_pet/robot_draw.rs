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
use super::sys_metrics::SystemMetrics;

pub const ROBOT_CANVAS_W: i32 = 540;
pub const ROBOT_CANVAS_H: i32 = 440;
pub const ROBOT_COL_W: i32 = 76;
pub const WING_SHIFT_X: i32 = ROBOT_CANVAS_W - ROBOT_COL_W;
pub const WING_W: i32 = 344;
pub const WING_EDGE_PAD: i32 = 10;
pub const INPUT_BAR_W: i32 = 250;
pub const INPUT_BAR_EDGE_PAD: i32 = 16;
pub const CAPSULE_BOTTOM_CLEARANCE: i32 = 66;

const BOY_ROBOT_PNG_BYTES: &[u8] = include_bytes!("../../assets/astmora_head_robot.png");
const GIRL_ROBOT_PNG_BYTES: &[u8] = include_bytes!("../../assets/astmora_girl_head_robot.png");

// Calibrated exact front obsidian visor planes inside 256x256 (1:1) Boy & Girl Ceramic Head sprites
// (1:1 parity with Web/Windows `astmora-robot-avatar.tsx` `FORM_SPECS.*.head`).
const BOY_VISOR_CX_FRAC: f64 = 0.488;
const BOY_VISOR_CY_FRAC: f64 = 0.508;
const BOY_VISOR_W_FRAC: f64 = 0.570;
const BOY_VISOR_H_FRAC: f64 = 0.359;
const GIRL_VISOR_CX_FRAC: f64 = 0.496;
const GIRL_VISOR_CY_FRAC: f64 = 0.516;
const GIRL_VISOR_W_FRAC: f64 = 0.586;
const GIRL_VISOR_H_FRAC: f64 = 0.391;
const VISOR_TILT_RAD: f64 = 0.0;

thread_local! {
    static BOY_ROBOT_SURFACE: RefCell<Option<ImageSurface>> = const { RefCell::new(None) };
    static GIRL_ROBOT_SURFACE: RefCell<Option<ImageSurface>> = const { RefCell::new(None) };
    // Pre-scaled 2x HiDPI sprite caches keyed by (target_w_px, target_h_px) so idle redraws
    // avoid running CPU Pixman `Filter::Best` downsampling on the full 384x480 PNG every frame.
    static BOY_SCALED_CACHE: RefCell<Option<(i32, i32, ImageSurface)>> = const { RefCell::new(None) };
    static GIRL_SCALED_CACHE: RefCell<Option<(i32, i32, ImageSurface)>> = const { RefCell::new(None) };
}

fn with_scaled_robot_surface<F: FnOnce(&ImageSurface)>(
    is_girl: bool,
    logical_w: f64,
    logical_h: f64,
    f: F,
) -> bool {
    let tw = ((logical_w * 2.0).round() as i32).clamp(64, 768);
    let th = ((logical_h * 2.0).round() as i32).clamp(80, 960);
    let cache_slot = if is_girl {
        &GIRL_SCALED_CACHE
    } else {
        &BOY_SCALED_CACHE
    };
    cache_slot.with(|cell| {
        let needs_build = match *cell.borrow() {
            Some((cw, ch, _)) => cw != tw || ch != th,
            None => true,
        };
        if needs_build {
            let mut built = None;
            with_robot_surface(is_girl, |raw| {
                let sw = raw.width() as f64;
                let sh = raw.height() as f64;
                if sw > 1.0 && sh > 1.0 {
                    if let Ok(dst) = ImageSurface::create(cairo::Format::ARgb32, tw, th) {
                        if let Ok(ctx) = Context::new(&dst) {
                            ctx.scale(tw as f64 / sw, th as f64 / sh);
                            let _ = ctx.set_source_surface(raw, 0.0, 0.0);
                            ctx.source().set_filter(cairo::Filter::Best);
                            let _ = ctx.paint();
                            built = Some((tw, th, dst));
                        }
                    }
                }
            });
            if built.is_some() {
                *cell.borrow_mut() = built;
            }
        }
        if let Some((_, _, ref surf)) = *cell.borrow() {
            f(surf);
            true
        } else {
            false
        }
    })
}

fn with_robot_surface<F: FnOnce(&ImageSurface)>(is_girl: bool, f: F) -> bool {
    let slot = if is_girl {
        &GIRL_ROBOT_SURFACE
    } else {
        &BOY_ROBOT_SURFACE
    };
    let bytes = if is_girl {
        GIRL_ROBOT_PNG_BYTES
    } else {
        BOY_ROBOT_PNG_BYTES
    };
    slot.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if borrow.is_none() {
            let mut cursor = Cursor::new(bytes);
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
    // Single-Row Unified Obsidian Liquid-Glass Capsule (1:1 parity with Windows `pet-window.tsx`)
    DockMode,
    DockCommandHub,
    DockScreenshot,
    DockVoice,
    DockMore,
    DockBody,
    // Custom Obsidian Liquid Glass right-click / capability command card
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
    MenuToggleContinuous,
    MenuToggleWake,
    MenuToggleProactive,
    MenuTogglePersona,
    MenuToggleSfx,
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
    pub row_continuous: RectF,
    pub row_wake: RectF,
    pub row_proactive: RectF,
    pub row_persona: RectF,
    pub row_sfx: RectF,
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
    /// Compact single-row hover capsule (cradles the robot head + quick actions)
    pub dock_rect: RectF,
    /// Full single-row unified input capsule (seamlessly extends `dock_rect` for typing)
    pub expanded_bar_rect: RectF,
    /// Floating card region directly above the bottom capsule (chat drawer / subtitle card)
    pub wing_rect: RectF,
    /// Exact inline GTK input_bar slot nested inside `expanded_bar_rect`
    pub wing_input_pill: RectF,
    pub dock_mode: RectF,
    pub dock_hub: RectF,
    pub dock_screenshot: RectF,
    pub dock_voice: RectF,
    pub dock_more: RectF,
    pub menu: MenuLayout,
}

impl RobotLayout {
    pub fn for_canvas_with_confirm(
        width: f64,
        height: f64,
        dock_on_left: bool,
        has_confirm: bool,
    ) -> Self {
        // Ultra-Compact Dynamic Head + Single-Row Unified Liquid-Glass Capsule (540x440):
        // - Idle: ONLY a sleek 58x58 living ceramic robot head on the anchor edge (~83% smaller!)
        // - Hover: Single-row 262x46 obsidian glass capsule glides out horizontally beside the head
        // - Keyboard: The SAME 46px single-row capsule extends to 522x46 with inline composer
        // - Cards (Menu / Chat / Subtitle): Bloom cleanly directly ABOVE the capsule
        let edge_pad = 8.0;
        let bar_h = 46.0;
        let bar_y = (height - bar_h - edge_pad).max(80.0);
        let bar_cy = bar_y + bar_h * 0.5;

        let robot_w = 54.0;
        let robot_h = 54.0;
        // Chin rests neatly INSIDE the 46px glass capsule; antenna/cat-ears peek 5px above the top rim
        let robot_y = bar_cy - 28.5;

        let voice_d = 34.0;
        let mode_w = 46.0;
        let mode_h = 26.0;
        let icon_d = 28.0;
        let input_w = (INPUT_BAR_W as f64).min((width - 280.0).max(160.0));
        let input_h = 38.0;
        let input_y = bar_y + (bar_h - input_h) * 0.5;

        let (
            robot_x,
            dock_voice,
            dock_mode,
            dock_hub,
            dock_screenshot,
            dock_more,
            dock_rect,
            expanded_bar_rect,
            wing_input_pill,
        ) = if dock_on_left {
            // Anchored RIGHT -> single-row capsule extends LEFT
            let rx = width - edge_pad - robot_w - 2.0;
            let voice = RectF {
                x: rx - 38.0,
                y: bar_cy - voice_d * 0.5,
                w: voice_d,
                h: voice_d,
            };
            let mode = RectF {
                x: voice.x - 52.0,
                y: bar_cy - mode_h * 0.5,
                w: mode_w,
                h: mode_h,
            };
            let hub = RectF {
                x: mode.x - 41.0,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let shot = RectF {
                x: hub.x - 32.0,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let more = RectF {
                x: shot.x - 32.0,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let hover_x = (more.x - 9.0).max(WING_EDGE_PAD as f64);
            let bar_right = width - edge_pad + 1.0;
            let dock_r = RectF {
                x: hover_x,
                y: bar_y,
                w: (bar_right - hover_x).max(180.0),
                h: bar_h,
            };
            let exp_x = WING_EDGE_PAD as f64;
            let exp_r = RectF {
                x: exp_x,
                y: bar_y,
                w: (bar_right - exp_x).max(dock_r.w),
                h: bar_h,
            };
            let inp_x = INPUT_BAR_EDGE_PAD as f64;
            let inp_r = RectF {
                x: inp_x,
                y: input_y,
                w: input_w.min((more.x - 13.0 - inp_x).max(120.0)),
                h: input_h,
            };
            (rx, voice, mode, hub, shot, more, dock_r, exp_r, inp_r)
        } else {
            // Anchored LEFT -> single-row capsule extends RIGHT (exact mirror)
            let rx = edge_pad + 2.0;
            let voice = RectF {
                x: rx + robot_w + 4.0,
                y: bar_cy - voice_d * 0.5,
                w: voice_d,
                h: voice_d,
            };
            let mode = RectF {
                x: voice.x + voice.w + 6.0,
                y: bar_cy - mode_h * 0.5,
                w: mode_w,
                h: mode_h,
            };
            let hub = RectF {
                x: mode.x + mode.w + 13.0,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let shot = RectF {
                x: hub.x + 32.0,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let more = RectF {
                x: shot.x + 32.0,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let hover_right = (more.x + more.w + 9.0).min(width - WING_EDGE_PAD as f64);
            let bar_left = (edge_pad - 1.0).max(2.0);
            let dock_r = RectF {
                x: bar_left,
                y: bar_y,
                w: (hover_right - bar_left).max(180.0),
                h: bar_h,
            };
            let exp_right = width - WING_EDGE_PAD as f64;
            let exp_r = RectF {
                x: bar_left,
                y: bar_y,
                w: (exp_right - bar_left).max(dock_r.w),
                h: bar_h,
            };
            let inp_right = width - INPUT_BAR_EDGE_PAD as f64;
            let avail_w = (inp_right - (more.x + more.w + 13.0)).max(120.0);
            let actual_inp_w = input_w.min(avail_w);
            let inp_r = RectF {
                x: inp_right - actual_inp_w,
                y: input_y,
                w: actual_inp_w,
                h: input_h,
            };
            (rx, voice, mode, hub, shot, more, dock_r, exp_r, inp_r)
        };

        // Above-capsule floating cards (aligned flush with anchor edge, 14px above the 46px bar)
        let card_bottom = bar_y - 14.0;
        let wing_w = (WING_W as f64).min(width - edge_pad * 2.0);
        let wing_x = if dock_on_left {
            width - edge_pad - wing_w
        } else {
            edge_pad
        };
        let wing_h = (card_bottom - 10.0).min(308.0).max(180.0);
        let wing_rect = RectF {
            x: wing_x,
            y: (card_bottom - wing_h).max(8.0),
            w: wing_w,
            h: wing_h,
        };

        // Above-capsule Obsidian Capabilities Sheet (includes 连续对话 toggle!)
        let menu_w = 304.0_f64.min(width - edge_pad * 2.0);
        let menu_h = if has_confirm { 364.0 } else { 326.0 };
        let menu_x = if dock_on_left {
            width - edge_pad - menu_w
        } else {
            edge_pad
        };
        let menu_y = (card_bottom - menu_h).max(6.0);

        let pad = 11.0;
        let inner_w = menu_w - pad * 2.0;
        let mut cursor_y = menu_y + 10.0;

        let close_btn = RectF {
            x: menu_x + menu_w - 29.0,
            y: cursor_y - 1.0,
            w: 21.0,
            h: 21.0,
        };
        let switch_mon_btn = RectF {
            x: menu_x + menu_w - 72.0,
            y: cursor_y - 1.0,
            w: 38.0,
            h: 21.0,
        };
        cursor_y += 28.0;

        let (confirm_approve, confirm_deny) = if has_confirm {
            let bw = (inner_w - 8.0) * 0.5;
            let row_y = cursor_y + 14.0;
            let appr = RectF {
                x: menu_x + pad,
                y: row_y,
                w: bw,
                h: 20.0,
            };
            let deny = RectF {
                x: menu_x + pad + bw + 8.0,
                y: row_y,
                w: bw,
                h: 20.0,
            };
            cursor_y += 38.0;
            (Some(appr), Some(deny))
        } else {
            (None, None)
        };

        // Segmented control: 隔离屏 | 主屏幕
        let seg_h = 25.0;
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
        cursor_y += seg_h + 6.0;

        // 2x2 Core Action Tiles
        let tile_gap = 5.0;
        let tile_w = (inner_w - tile_gap) * 0.5;
        let tile_h = 28.0;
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
        cursor_y += tile_h + 6.0;

        // 7 Compact Inline Toggle / Device Rows (including 连续对话!)
        let row_h = 20.5;
        let row_gap = 1.0;
        let row_tts = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: inner_w,
            h: row_h,
        };
        cursor_y += row_h + row_gap;
        let row_continuous = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: inner_w,
            h: row_h,
        };
        cursor_y += row_h + row_gap;
        let row_wake = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: inner_w,
            h: row_h,
        };
        cursor_y += row_h + row_gap;
        let row_proactive = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: inner_w,
            h: row_h,
        };
        cursor_y += row_h + row_gap;
        let row_persona = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: inner_w,
            h: row_h,
        };
        cursor_y += row_h + row_gap;
        let row_sfx = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: inner_w,
            h: row_h,
        };
        cursor_y += row_h + row_gap;
        let row_device = RectF {
            x: menu_x + pad,
            y: cursor_y,
            w: inner_w,
            h: row_h,
        };
        cursor_y += row_h + 6.0;

        // Bottom 4-button compact footer strip
        let foot_gap = 5.0;
        let foot_w = (inner_w - foot_gap * 3.0) / 4.0;
        let foot_h = 24.0;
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
                w: robot_w,
                h: robot_h,
            },
            dock_rect,
            expanded_bar_rect,
            wing_rect,
            wing_input_pill,
            dock_mode,
            dock_hub,
            dock_screenshot,
            dock_voice,
            dock_more,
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
                row_continuous,
                row_wake,
                row_proactive,
                row_persona,
                row_sfx,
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
            if m.row_continuous.contains(px, py) {
                return RobotHit::MenuToggleContinuous;
            }
            if m.row_wake.contains(px, py) {
                return RobotHit::MenuToggleWake;
            }
            if m.row_proactive.contains(px, py) {
                return RobotHit::MenuToggleProactive;
            }
            if m.row_persona.contains(px, py) {
                return RobotHit::MenuTogglePersona;
            }
            if m.row_sfx.contains(px, py) {
                return RobotHit::MenuToggleSfx;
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
            // Fall through so user can still interact with the head & capsule below the menu!
        }

        // Robot head anchor ALWAYS takes priority on the outer end (drag / click / double-click / right-click)
        let rcx = self.robot_rect.x + self.robot_rect.w * 0.5;
        let rcy = self.robot_rect.y + self.robot_rect.h * 0.5;
        let dx = (px - rcx) / (self.robot_rect.w * 0.50);
        let dy = (py - rcy) / (self.robot_rect.h * 0.50);
        if dx * dx + dy * dy <= 1.0 {
            return RobotHit::Robot;
        }

        if dock_open > 0.15 || menu_open {
            if self.dock_voice.contains(px, py) {
                return RobotHit::DockVoice;
            }
            if self.dock_mode.contains(px, py) {
                return RobotHit::DockMode;
            }
            if self.dock_hub.contains(px, py) {
                return RobotHit::DockCommandHub;
            }
            if self.dock_screenshot.contains(px, py) {
                return RobotHit::DockScreenshot;
            }
            if self.dock_more.contains(px, py) {
                return RobotHit::DockMore;
            }
            if self.dock_rect.contains(px, py) {
                return RobotHit::DockBody;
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
    pub keyboard_mode: bool,
    pub chat_expanded: bool,
    pub bubble_visible: bool,
    #[allow(dead_code)]
    pub subtitle_shift: f64,
    pub metrics: SystemMetrics,
    #[allow(dead_code)]
    pub telemetry_mode: u8, // 0=RAM/CPU, 1=NET
    pub voice_active: bool,
    pub continuous_mode: bool,
    pub pip_open: bool,
    pub tts_enabled: bool,
    pub wake_enabled: bool,
    pub proactive_enabled: bool,
    pub persona_girl: bool,
    pub sfx_enabled: bool,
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
            keyboard_mode: false,
            chat_expanded: false,
            bubble_visible: false,
            subtitle_shift: 0.0,
            metrics: SystemMetrics::default(),
            telemetry_mode: 0,
            voice_active: false,
            continuous_mode: true,
            pip_open: false,
            tts_enabled: true,
            wake_enabled: true,
            proactive_enabled: true,
            persona_girl: false,
            sfx_enabled: true,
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

#[allow(dead_code)]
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
    build_robot_input_region_ex(width, height, true, false, false, false, false, false)
}

/// Dynamic shaped click-through region for the Ultra-Compact Head + Single-Row Capsule:
/// - Idle: ONLY the tiny 62x62 ceramic robot head pod captures input; 97% of canvas is click-through!
/// - Hover / Menu: adds ONLY the single-row 262x46 liquid-glass capsule.
/// - Keyboard / Chat: adds the unified 522x46 single-row input capsule.
/// - Above-Capsule Cards (subtitle / multi-turn drawer / capability menu):
///   adds ONLY the active card's exact rectangle right above the capsule.
#[allow(clippy::too_many_arguments)]
pub fn build_robot_input_region_ex(
    width: i32,
    height: i32,
    dock_on_left: bool,
    dock_active: bool,
    menu_open: bool,
    bubble_visible: bool,
    keyboard_mode: bool,
    chat_expanded: bool,
) -> Region {
    let layout = RobotLayout::for_canvas_with_confirm(width as f64, height as f64, dock_on_left, true);
    let mut rects = Vec::with_capacity(5);

    // 1. Compact Ceramic Robot Head Pod is ALWAYS interactive
    let rx = (layout.robot_rect.x as i32 - 3).clamp(0, width);
    let ry = (layout.robot_rect.y as i32 - 3).clamp(0, height);
    let rw = (layout.robot_rect.w as i32 + 6).max(40).min(width - rx);
    let rh = (layout.robot_rect.h as i32 + 6).max(40).min(height - ry);
    rects.push(RectangleInt::new(rx, ry, rw, rh));

    // 2. Single-Row Unified Obsidian Capsule (hover width vs expanded keyboard width)
    if keyboard_mode || chat_expanded {
        let e = layout.expanded_bar_rect;
        let ex = (e.x as i32 - 4).clamp(0, width);
        let ey = (e.y as i32 - 4).clamp(0, height);
        let ew = (e.w as i32 + 8).max(80).min(width - ex);
        let eh = (e.h as i32 + 8).max(44).min(height - ey);
        rects.push(RectangleInt::new(ex, ey, ew, eh));
    } else if dock_active || menu_open {
        let d = layout.dock_rect;
        let dx = (d.x as i32 - 4).clamp(0, width);
        let dy = (d.y as i32 - 4).clamp(0, height);
        let dw = (d.w as i32 + 8).max(80).min(width - dx);
        let dh = (d.h as i32 + 8).max(44).min(height - dy);
        rects.push(RectangleInt::new(dx, dy, dw, dh));
    }

    // 3. Above-Capsule Floating Cards
    if menu_open {
        let c = layout.menu.card;
        let mx = (c.x as i32 - 4).clamp(0, width);
        let my = (c.y as i32 - 4).clamp(0, height);
        let mw = (c.w as i32 + 8).max(40).min(width - mx);
        let mh = (c.h as i32 + 8).max(40).min(height - my);
        rects.push(RectangleInt::new(mx, my, mw, mh));
    } else if chat_expanded {
        let w = layout.wing_rect;
        let wx = (w.x as i32 - 4).clamp(0, width);
        let wy = (w.y as i32 - 4).clamp(0, height);
        let ww = (w.w as i32 + 8).max(80).min(width - wx);
        let wh = (w.h as i32 + 8).max(120).min(height - wy);
        rects.push(RectangleInt::new(wx, wy, ww, wh));
    } else if bubble_visible {
        let w = layout.wing_rect;
        let bx = (w.x as i32 - 4).clamp(0, width);
        let bw = (w.w as i32 + 8).max(80).min(width - bx);
        let bottom_y = (layout.dock_rect.y as i32 - 8).max(80);
        let by = (bottom_y - 168).clamp(8, height);
        let bh = (bottom_y - by + 8).clamp(52, 180).min(height - by);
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

    let capsule_t = if state.menu_open || state.keyboard_mode || state.chat_expanded || state.voice_active {
        1.0
    } else {
        state.dock_open.clamp(0.0, 1.0)
    };

    // 1. Unified Single-Row Obsidian Liquid-Glass Capsule (glides horizontally beside the head!)
    if capsule_t > 0.01 {
        draw_obsidian_hover_pill(cr, &layout, state, capsule_t);
    }

    // 2. Ultra-Compact Living Ceramic Robot Head anchored on the outer end (NEVER jumps!)
    draw_unified_ceramic_robot(cr, &layout.robot_rect, state, capsule_t);

    // 3. Razor-clean floating micro-tooltip when hovering a capsule button (hidden if any above-capsule card is open)
    if capsule_t > 0.7 && !state.menu_open && !state.chat_expanded && !state.bubble_visible {
        draw_hover_micro_tooltip(cr, &layout, state);
    }

    // 4. Above-Capsule Obsidian Capability & Settings Card
    if state.menu_open {
        draw_obsidian_command_menu(cr, &layout.menu, state);
    }
}

fn draw_hover_micro_tooltip(cr: &Context, layout: &RobotLayout, state: &RobotRenderState) {
    let (anchor, text) = match state.hovered_hit {
        RobotHit::DockMode => (layout.dock_mode, if state.mode == ControlMode::Drive { "物理主屏 · 点切隔离" } else { "隔离屏 · 点切主屏" }),
        RobotHit::DockCommandHub => (layout.dock_hub, if state.keyboard_mode || state.chat_expanded { "收起文字对话" } else { "文字对话" }),
        RobotHit::DockScreenshot => (layout.dock_screenshot, "区域截图"),
        RobotHit::DockMore => (layout.dock_more, "能力与设置"),
        RobotHit::DockVoice => (
            layout.dock_voice,
            if state.mood == RobotMood::Speaking {
                "打断播报"
            } else if state.voice_active {
                "结束对话"
            } else if state.continuous_mode {
                "连续语音对话"
            } else {
                "单轮语音"
            },
        ),
        RobotHit::Robot => {
            let name = if state.persona_girl { "小柠" } else { "小墨" };
            let status = if state.human_takeover {
                "已接管"
            } else if state.sleeping {
                "休眠中"
            } else if state.mood == RobotMood::Speaking {
                "播报中"
            } else if state.mood == RobotMood::Thinking {
                "思考中"
            } else if state.voice_active {
                if state.continuous_mode { "连续聆听" } else { "聆听中" }
            } else if state.ws_connected {
                "在线"
            } else {
                "重连中"
            };
            // Render name · status cleanly above the head
            let label = format!("{name} · {status}");
            draw_tooltip_pill(cr, layout.robot_rect.x + layout.robot_rect.w * 0.5, layout.dock_rect.y - 16.0, &label, state.persona_girl, ROBOT_CANVAS_W as f64);
            return;
        }
        _ => return,
    };
    draw_tooltip_pill(
        cr,
        anchor.x + anchor.w * 0.5,
        layout.dock_rect.y - 10.0,
        text,
        state.persona_girl,
        ROBOT_CANVAS_W as f64,
    );
}

fn draw_tooltip_pill(
    cr: &Context,
    anchor_cx: f64,
    bottom_y: f64,
    text: &str,
    is_girl: bool,
    canvas_w: f64,
) {
    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(9.8);
    let tw = cr.text_extents(text).map(|e| e.width()).unwrap_or(48.0);
    let pw = (tw + 16.0).max(44.0);
    let ph = 20.0;
    let px = (anchor_cx - pw * 0.5).clamp(8.0, (canvas_w - pw - 8.0).max(8.0));
    let py = bottom_y - ph;

    rounded_rect(cr, px, py + 2.0, pw, ph, ph * 0.5);
    cr.set_source_rgba(0.01, 0.02, 0.06, 0.45);
    let _ = cr.fill();

    rounded_rect(cr, px, py, pw, ph, ph * 0.5);
    cr.set_source_rgba(0.055, 0.086, 0.155, 0.94);
    let _ = cr.fill_preserve();
    let (ar, ag, ab) = if is_girl {
        (0.984, 0.443, 0.522)
    } else {
        (0.220, 0.741, 0.973)
    };
    cr.set_source_rgba(ar, ag, ab, 0.36);
    cr.set_line_width(0.8);
    let _ = cr.stroke();

    cr.set_source_rgba(0.92, 0.96, 1.0, 0.96);
    draw_centered_text(cr, px + pw * 0.5, py + ph * 0.5 + 3.4, text);
}

fn draw_obsidian_hover_pill(
    cr: &Context,
    layout: &RobotLayout,
    state: &RobotRenderState,
    dock_t: f64,
) {
    let eased = 1.0 - (1.0 - dock_t).powi(3);
    let alpha = eased;
    let expanded = state.keyboard_mode || state.chat_expanded;
    let target_bar = if expanded {
        layout.expanded_bar_rect
    } else {
        layout.dock_rect
    };

    // Smooth horizontal unfurl anchored on the robot head end
    let min_w = layout.robot_rect.w;
    let cur_w = min_w + (target_bar.w - min_w) * eased;
    let cur_x = if layout.dock_on_left {
        (target_bar.x + target_bar.w) - cur_w
    } else {
        target_bar.x
    };
    let bar_y = target_bar.y;
    let bar_h = target_bar.h;
    let bar_r = bar_h * 0.5;

    let (ar, ag, ab) = if state.persona_girl {
        (0.984, 0.443, 0.522)
    } else {
        (0.220, 0.741, 0.973)
    };
    let (dot_r, dot_g, dot_b) = if state.human_takeover || state.mood == RobotMood::Stopped {
        (0.957, 0.247, 0.369)
    } else if state.mood == RobotMood::Speaking {
        (0.176, 0.831, 0.749)
    } else if state.mood == RobotMood::Thinking {
        (0.506, 0.549, 0.973)
    } else if state.voice_active && state.continuous_mode {
        (0.204, 0.827, 0.600)
    } else if state.ws_connected {
        (ar, ag, ab)
    } else {
        (0.580, 0.639, 0.722)
    };

    // 1. Soft floating ambient drop shadow
    rounded_rect(cr, cur_x - 1.5, bar_y + 4.5, cur_w + 3.0, bar_h + 2.0, bar_r + 1.0);
    cr.set_source_rgba(0.01, 0.02, 0.06, 0.52 * alpha);
    let _ = cr.fill();

    // 2. Unified Obsidian Liquid-Glass Single-Row Surface
    let bg = cairo::LinearGradient::new(cur_x, bar_y, cur_x, bar_y + bar_h);
    bg.add_color_stop_rgba(0.0, 0.075, 0.110, 0.192, 0.93 * alpha);
    bg.add_color_stop_rgba(1.0, 0.043, 0.067, 0.125, 0.96 * alpha);
    rounded_rect(cr, cur_x, bar_y, cur_w, bar_h, bar_r);
    let _ = cr.set_source(&bg);
    let _ = cr.fill_preserve();

    // Specular directional rim glowing softly toward the robot head anchor
    let rim = if layout.dock_on_left {
        cairo::LinearGradient::new(cur_x, bar_y, cur_x + cur_w, bar_y)
    } else {
        cairo::LinearGradient::new(cur_x + cur_w, bar_y, cur_x, bar_y)
    };
    rim.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, (if expanded { 0.20 } else { 0.16 }) * alpha);
    rim.add_color_stop_rgba(0.65, 1.0, 1.0, 1.0, 0.24 * alpha);
    rim.add_color_stop_rgba(1.0, ar, ag, ab, (if expanded || state.voice_active { 0.68 } else { 0.45 }) * alpha);
    let _ = cr.set_source(&rim);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // Subtle inner top sheen highlight
    if cur_w > 90.0 {
        cr.move_to(cur_x + bar_r, bar_y + 1.0);
        cr.line_to(cur_x + cur_w - bar_r, bar_y + 1.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.14 * alpha);
        cr.set_line_width(0.8);
        let _ = cr.stroke();
    }

    // Clip contents neatly to the unfurling capsule width during transition
    let _ = cr.save();
    rounded_rect(cr, cur_x, bar_y, cur_w, bar_h, bar_r);
    cr.clip();

    let bar_cy = bar_y + bar_h * 0.5;
    let slide_dx = (1.0 - eased) * if layout.dock_on_left { 14.0 } else { -14.0 };
    cr.translate(slide_dx, 0.0);

    // 3. Compact Mode Toggle Chip: [• 主屏] / [• 隔离]
    let mr = layout.dock_mode;
    let mode_hov = state.hovered_hit == RobotHit::DockMode;
    let (md_r, md_g, md_b) = if state.mode == ControlMode::Drive {
        (0.204, 0.827, 0.600)
    } else {
        (0.220, 0.741, 0.973)
    };
    rounded_rect(cr, mr.x, mr.y, mr.w, mr.h, mr.h * 0.5);
    cr.set_source_rgba(
        md_r,
        md_g,
        md_b,
        (if mode_hov { 0.22 } else { 0.11 }) * alpha,
    );
    let _ = cr.fill_preserve();
    cr.set_source_rgba(
        md_r,
        md_g,
        md_b,
        (if mode_hov { 0.62 } else { 0.32 }) * alpha,
    );
    cr.set_line_width(0.85);
    let _ = cr.stroke();

    cr.new_sub_path();
    cr.arc(mr.x + 10.5, mr.y + mr.h * 0.5, 2.7, 0.0, 2.0 * PI);
    cr.set_source_rgba(md_r, md_g, md_b, 0.98 * alpha);
    let _ = cr.fill();

    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Bold);
    cr.set_font_size(10.0);
    cr.set_source_rgba(0.93, 0.97, 1.0, 0.95 * alpha);
    draw_left_text(
        cr,
        mr.x + 16.5,
        mr.y + mr.h * 0.5 + 3.5,
        if state.mode == ControlMode::Drive { "主屏" } else { "隔离" },
    );

    // Subtle vertical divider between Mode chip and Ghost icon actions
    let div_x = if layout.dock_on_left {
        mr.x - 7.0
    } else {
        mr.x + mr.w + 7.0
    };
    cr.move_to(div_x, bar_cy - 8.5);
    cr.line_to(div_x, bar_cy + 8.5);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.12 * alpha);
    cr.set_line_width(0.9);
    let _ = cr.stroke();

    // 4. Clean Borderless Ghost Icon Buttons inside the capsule (💬, ✂️, ⚡)
    draw_capsule_ghost_icon(
        cr,
        layout.dock_hub,
        state.hovered_hit == RobotHit::DockCommandHub,
        state.keyboard_mode || state.chat_expanded,
        (ar, ag, ab),
        alpha,
        draw_icon_chat_bubble,
    );
    draw_capsule_ghost_icon(
        cr,
        layout.dock_screenshot,
        state.hovered_hit == RobotHit::DockScreenshot,
        false,
        (ar, ag, ab),
        alpha,
        draw_icon_crop,
    );
    draw_capsule_ghost_icon(
        cr,
        layout.dock_more,
        state.hovered_hit == RobotHit::DockMore,
        state.menu_open,
        (ar, ag, ab),
        alpha,
        draw_icon_zap,
    );

    // Divider separating the inline text composer slot when expanded
    if expanded {
        let inp_div_x = if layout.dock_on_left {
            layout.dock_more.x - 6.5
        } else {
            layout.dock_more.x + layout.dock_more.w + 6.5
        };
        cr.move_to(inp_div_x, bar_cy - 9.5);
        cr.line_to(inp_div_x, bar_cy + 9.5);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.14 * alpha);
        cr.set_line_width(0.9);
        let _ = cr.stroke();
    }

    // 5. Compact Hero Luminous Voice Button (34px) right beside the robot head
    let vo = layout.dock_voice;
    let vcx = vo.x + vo.w * 0.5;
    let vcy = vo.y + vo.h * 0.5;
    let core_r = (vo.w * 0.46)
        * (1.0
            + if state.voice_active {
                state.voice_level.clamp(0.0, 1.0) * 0.08
            } else {
                0.0
            });

    if state.voice_active || state.hovered_hit == RobotHit::DockVoice {
        let glow_r = core_r * 1.45;
        let orb_glow = cairo::RadialGradient::new(vcx, vcy, core_r * 0.4, vcx, vcy, glow_r);
        orb_glow.add_color_stop_rgba(0.0, dot_r, dot_g, dot_b, (if state.voice_active { 0.45 } else { 0.25 }) * alpha);
        orb_glow.add_color_stop_rgba(1.0, dot_r, dot_g, dot_b, 0.0);
        cr.new_sub_path();
        cr.arc(vcx, vcy, glow_r, 0.0, 2.0 * PI);
        let _ = cr.set_source(&orb_glow);
        let _ = cr.fill();
    }

    let orb_grad = cairo::LinearGradient::new(vcx - core_r, vcy - core_r, vcx + core_r, vcy + core_r);
    if state.mood == RobotMood::Speaking {
        orb_grad.add_color_stop_rgba(0.0, 0.078, 0.722, 0.651, alpha);
        orb_grad.add_color_stop_rgba(1.0, 0.220, 0.741, 0.973, alpha);
    } else if state.mood == RobotMood::Thinking {
        orb_grad.add_color_stop_rgba(0.0, 0.388, 0.400, 0.945, alpha);
        orb_grad.add_color_stop_rgba(1.0, 0.545, 0.361, 0.965, alpha);
    } else if state.voice_active {
        if state.persona_girl {
            orb_grad.add_color_stop_rgba(0.0, 0.957, 0.247, 0.369, alpha);
            orb_grad.add_color_stop_rgba(1.0, 0.925, 0.282, 0.600, alpha);
        } else {
            orb_grad.add_color_stop_rgba(0.0, 0.937, 0.267, 0.267, alpha);
            orb_grad.add_color_stop_rgba(1.0, 0.976, 0.451, 0.086, alpha);
        }
    } else {
        orb_grad.add_color_stop_rgba(0.0, 0.973, 0.984, 0.996, alpha);
        orb_grad.add_color_stop_rgba(1.0, 0.878, 0.949, 0.996, alpha);
    }
    cr.new_sub_path();
    cr.arc(vcx, vcy, core_r, 0.0, 2.0 * PI);
    let _ = cr.set_source(&orb_grad);
    let _ = cr.fill();

    if state.voice_active && state.mood != RobotMood::Speaking {
        rounded_rect(cr, vcx - 4.4, vcy - 4.4, 8.8, 8.8, 2.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.96 * alpha);
        let _ = cr.fill();
    } else if state.mood == RobotMood::Speaking {
        let _ = cr.save();
        cr.translate(vcx, vcy);
        cr.scale(0.92, 0.92);
        draw_icon_speaker(cr, 0.0, 0.0, true, (1.0, 1.0, 1.0), alpha);
        let _ = cr.restore();
    } else {
        let _ = cr.save();
        cr.translate(vcx, vcy);
        cr.scale(0.86, 0.86);
        draw_icon_mic_dark(cr, 0.0, 0.0, alpha);
        let _ = cr.restore();
    }

    let _ = cr.restore();
}

#[allow(clippy::too_many_arguments)]
fn draw_capsule_ghost_icon<F>(
    cr: &Context,
    rect: RectF,
    hovered: bool,
    active: bool,
    accent: (f64, f64, f64),
    alpha: f64,
    draw_icon: F,
) where
    F: FnOnce(&Context, f64, f64, f64),
{
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let r = rect.w * 0.5;

    if hovered || active {
        cr.new_sub_path();
        cr.arc(cx, cy, r, 0.0, 2.0 * PI);
        if active {
            cr.set_source_rgba(accent.0, accent.1, accent.2, (if hovered { 0.28 } else { 0.18 }) * alpha);
        } else {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.12 * alpha);
        }
        let _ = cr.fill_preserve();
        if active {
            cr.set_source_rgba(accent.0, accent.1, accent.2, 0.55 * alpha);
            cr.set_line_width(0.85);
            let _ = cr.stroke();
        } else {
            cr.new_path();
        }
    }

    let _ = cr.save();
    cr.translate(cx, cy);
    cr.scale(0.78, 0.78);
    draw_icon(cr, 0.0, 0.0, (if hovered || active { 0.98 } else { 0.78 }) * alpha);
    let _ = cr.restore();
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
    let hdr_y = c.y + 19.0;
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
    draw_left_text(cr, c.x + 14.0, hdr_y + 13.0, &status_sub);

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
        let by = r_app.y - 15.0;
        let bw = (r_deny.x + r_deny.w) - r_app.x;
        rounded_rect(cr, bx, by, bw, 36.0, 10.0);
        cr.set_source_rgba(0.961, 0.620, 0.043, 0.16);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(0.961, 0.620, 0.043, 0.48);
        cr.set_line_width(0.9);
        let _ = cr.stroke();

        cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Bold);
        cr.set_font_size(9.8);
        cr.set_source_rgba(0.996, 0.930, 0.680, 0.98);
        draw_left_text(cr, bx + 8.0, by + 11.5, &format!("待确认：{}", truncate_chars(summary, 14)));

        // Approve pill
        rounded_rect(cr, r_app.x + 4.0, r_app.y, r_app.w - 4.0, r_app.h - 2.0, 6.5);
        cr.set_source_rgba(
            0.204,
            0.827,
            0.600,
            if state.hovered_hit == RobotHit::MenuConfirmApprove { 0.42 } else { 0.28 },
        );
        let _ = cr.fill();
        cr.set_source_rgba(0.82, 0.99, 0.92, 0.98);
        draw_centered_text(cr, r_app.x + r_app.w * 0.5 + 2.0, r_app.y + 12.2, "确认执行");

        // Deny pill
        rounded_rect(cr, r_deny.x, r_deny.y, r_deny.w - 4.0, r_deny.h - 2.0, 6.5);
        cr.set_source_rgba(
            0.957,
            0.247,
            0.369,
            if state.hovered_hit == RobotHit::MenuConfirmDeny { 0.36 } else { 0.22 },
        );
        let _ = cr.fill();
        cr.set_source_rgba(0.99, 0.82, 0.85, 0.96);
        draw_centered_text(cr, r_deny.x + r_deny.w * 0.5 - 2.0, r_deny.y + 12.2, "拒绝");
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
        "展开对话",
        draw_icon_chat_bubble,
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
        m.row_continuous,
        state.hovered_hit == RobotHit::MenuToggleContinuous,
        "连续语音对话",
        state.continuous_mode,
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

    // Boy / Girl Persona Switch Row
    let per_hov = state.hovered_hit == RobotHit::MenuTogglePersona;
    if per_hov {
        rounded_rect(cr, m.row_persona.x, m.row_persona.y, m.row_persona.w, m.row_persona.h, 8.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
        let _ = cr.fill();
    }
    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(10.5);
    cr.set_source_rgba(0.84, 0.89, 0.96, 0.92);
    draw_left_text(cr, m.row_persona.x + 6.0, m.row_persona.y + m.row_persona.h * 0.5 + 3.6, "伴侣形象");
    let per_badge = if state.persona_girl { "小柠 · 女款" } else { "小墨 · 男款" };
    let (pr, pg, pb) = if state.persona_girl {
        (0.984, 0.443, 0.522) // #FB7185 sakura-pink
    } else {
        (0.220, 0.741, 0.973) // #38BDF8 glacier-cyan
    };
    let pill_w = 68.0;
    let pill_h = 17.0;
    let pill_x = m.row_persona.x + m.row_persona.w - pill_w - 4.0;
    let pill_y = m.row_persona.y + (m.row_persona.h - pill_h) * 0.5;
    rounded_rect(cr, pill_x, pill_y, pill_w, pill_h, pill_h * 0.5);
    cr.set_source_rgba(pr, pg, pb, 0.22);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(pr, pg, pb, 0.72);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
    cr.set_font_size(9.6);
    cr.set_source_rgba(0.96, 0.98, 1.0, 0.96);
    if let Ok(ext) = cr.text_extents(per_badge) {
        draw_left_text(
            cr,
            pill_x + (pill_w - ext.width()) * 0.5,
            pill_y + 12.0,
            per_badge,
        );
    }

    draw_menu_toggle_row(
        cr,
        m.row_sfx,
        state.hovered_hit == RobotHit::MenuToggleSfx,
        "可爱机器人拟声",
        state.sfx_enabled,
    );

    // Target Device Cycle Row
    let dev_hov = state.hovered_hit == RobotHit::MenuCycleDevice;
    if dev_hov {
        rounded_rect(cr, m.row_device.x, m.row_device.y, m.row_device.w, m.row_device.h, 8.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
        let _ = cr.fill();
    }
    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(10.5);
    cr.set_source_rgba(0.84, 0.89, 0.96, 0.92);
    draw_left_text(cr, m.row_device.x + 6.0, m.row_device.y + m.row_device.h * 0.5 + 3.6, "目标设备");

    let dev_badge = truncate_chars(&state.device_label, 11);
    cr.set_font_size(10.0);
    cr.set_source_rgba(0.490, 0.827, 0.988, 0.94);
    let chevron_space = if state.device_count > 1 { 12.0 } else { 0.0 };
    if let Ok(ext) = cr.text_extents(&dev_badge) {
        let tx = m.row_device.x + m.row_device.w - ext.width() - 6.0 - chevron_space;
        draw_left_text(cr, tx, m.row_device.y + m.row_device.h * 0.5 + 3.5, &dev_badge);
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
    cr.set_font_size(10.5);
    cr.set_source_rgba(0.86, 0.91, 0.97, if hovered { 0.98 } else { 0.90 });
    draw_left_text(cr, rect.x + 6.0, rect.y + rect.h * 0.5 + 3.6, label);

    // Compact iOS-style switch pill
    let sw_w = 27.0;
    let sw_h = 14.0;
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

#[allow(dead_code)]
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

fn draw_icon_chat_bubble(cr: &Context, cx: f64, cy: f64, alpha: f64) {
    cr.set_source_rgba(0.93, 0.96, 1.0, alpha);
    cr.set_line_width(1.6);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    // Crisp Lucide MessageSquare speech bubble matching Windows/macOS `pet-window.tsx`
    let x = cx - 6.8;
    let y = cy - 6.2;
    let w = 13.6;
    let h = 10.6;
    let r = 2.6;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI * 0.5, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI * 0.5);
    cr.line_to(x + 4.4, y + h);
    cr.line_to(x + 0.6, y + h + 3.0);
    cr.line_to(x + 0.6, y + h - r);
    cr.arc(x + r, y + r, r, PI, PI * 1.5);
    cr.close_path();
    let _ = cr.stroke();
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

#[allow(dead_code)]
fn draw_icon_infinity(cr: &Context, cx: f64, cy: f64, alpha: f64) {
    cr.set_source_rgba(0.93, 0.96, 1.0, alpha);
    cr.set_line_width(1.75);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    // Crisp symmetrical lemniscate (∞) matching Lucide Infinity icon on Windows
    cr.new_sub_path();
    cr.move_to(cx, cy);
    cr.curve_to(cx + 2.4, cy - 4.8, cx + 8.0, cy - 4.8, cx + 8.0, cy);
    cr.curve_to(cx + 8.0, cy + 4.8, cx + 2.4, cy + 4.8, cx, cy);
    cr.curve_to(cx - 2.4, cy - 4.8, cx - 8.0, cy - 4.8, cx - 8.0, cy);
    cr.curve_to(cx - 8.0, cy + 4.8, cx - 2.4, cy + 4.8, cx, cy);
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

fn draw_icon_mic_dark(cr: &Context, cx: f64, cy: f64, alpha: f64) {
    cr.set_source_rgba(0.03, 0.06, 0.12, 0.95 * alpha);
    cr.set_line_width(1.75);
    rounded_rect(cr, cx - 2.9, cy - 7.4, 5.8, 9.4, 2.9);
    let _ = cr.stroke();
    cr.new_sub_path();
    cr.arc(cx, cy - 0.6, 5.5, 0.15, PI - 0.15);
    let _ = cr.stroke();
    cr.move_to(cx, cy + 4.9);
    cr.line_to(cx, cy + 7.6);
    cr.move_to(cx - 2.8, cy + 7.6);
    cr.line_to(cx + 2.8, cy + 7.6);
    let _ = cr.stroke();
}

fn draw_icon_speaker(
    cr: &Context,
    cx: f64,
    cy: f64,
    enabled: bool,
    accent: (f64, f64, f64),
    alpha: f64,
) {
    if enabled {
        cr.set_source_rgba(accent.0, accent.1, accent.2, 0.95 * alpha);
    } else {
        cr.set_source_rgba(0.55, 0.62, 0.72, 0.72 * alpha);
    }
    cr.set_line_width(1.35);
    cr.move_to(cx - 5.2, cy - 2.0);
    cr.line_to(cx - 2.6, cy - 2.0);
    cr.line_to(cx + 0.4, cy - 4.6);
    cr.line_to(cx + 0.4, cy + 4.6);
    cr.line_to(cx - 2.6, cy + 2.0);
    cr.line_to(cx - 5.2, cy + 2.0);
    cr.close_path();
    let _ = cr.stroke();
    if enabled {
        cr.new_sub_path();
        cr.arc(cx + 0.8, cy, 2.8, -0.75, 0.75);
        let _ = cr.stroke();
        cr.new_sub_path();
        cr.arc(cx + 0.8, cy, 5.0, -0.82, 0.82);
        let _ = cr.stroke();
    } else {
        cr.move_to(cx + 2.6, cy - 2.2);
        cr.line_to(cx + 6.2, cy + 2.2);
        cr.move_to(cx + 6.2, cy - 2.2);
        cr.line_to(cx + 2.6, cy + 2.2);
        let _ = cr.stroke();
    }
}

fn draw_icon_zap(cr: &Context, cx: f64, cy: f64, alpha: f64) {
    cr.set_source_rgba(0.95, 0.97, 1.0, alpha);
    cr.set_line_width(1.65);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    // Crisp Lucide Zap icon matching Android Minus-One Screen `ic_lucide_zap`
    cr.new_sub_path();
    cr.move_to(cx + 1.4, cy - 7.8);
    cr.line_to(cx - 5.6, cy + 0.8);
    cr.line_to(cx + 0.2, cy + 0.8);
    cr.line_to(cx - 1.4, cy + 7.8);
    cr.line_to(cx + 5.6, cy - 0.8);
    cr.line_to(cx - 0.2, cy - 0.8);
    cr.close_path();
    let _ = cr.stroke();
}

#[allow(dead_code)]
fn draw_icon_more_dots(cr: &Context, cx: f64, cy: f64, alpha: f64) {
    cr.set_source_rgba(0.92, 0.95, 1.0, alpha);
    for dx in [-5.2, 0.0, 5.2] {
        cr.new_sub_path();
        cr.arc(cx + dx, cy, 1.55, 0.0, 2.0 * PI);
        let _ = cr.fill();
    }
}

/// Renders the Ultra-Compact Living Ceramic Robot Head (58x58) + 60fps Volumetric OLED Visor!
/// - Idle (`capsule_t ≈ 0`): sits cleanly inside a sleek 50px Obsidian Liquid-Glass Pod with
///   a subtle status micro-dot so it reads crisply on BOTH dark IDEs and bright web pages.
/// - Capsule Open (`capsule_t → 1`): pod backing melts seamlessly into the single-row capsule.
fn draw_unified_ceramic_robot(cr: &Context, rect: &RectF, state: &RobotRenderState, capsule_t: f64) {
    let (ar, ag, ab) = if state.persona_girl
        && matches!(
            state.mood,
            RobotMood::Background | RobotMood::Guide | RobotMood::Drive | RobotMood::Listening
        )
    {
        (0.984, 0.443, 0.522) // #FB7185 warm sakura-pink for Girl persona
    } else {
        mood_color(state.mood)
    };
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
    let pod_cy = rcy + 2.5;
    let pod_r = rect.w * 0.43;

    // 1. Standalone Obsidian Liquid-Glass Anchor Pod (fades seamlessly when horizontal capsule opens!)
    let solo_alpha = (1.0 - capsule_t * 1.2).clamp(0.0, 1.0);
    if solo_alpha > 0.01 {
        // Soft circular drop shadow
        cr.new_sub_path();
        cr.arc(rcx, pod_cy + 3.2, pod_r + 0.8, 0.0, 2.0 * PI);
        cr.set_source_rgba(0.01, 0.02, 0.06, 0.48 * solo_alpha);
        let _ = cr.fill();

        // Frosted dark circular pod
        let pbg = cairo::LinearGradient::new(rcx, pod_cy - pod_r, rcx, pod_cy + pod_r);
        pbg.add_color_stop_rgba(0.0, 0.075, 0.112, 0.195, 0.90 * solo_alpha);
        pbg.add_color_stop_rgba(1.0, 0.039, 0.062, 0.118, 0.95 * solo_alpha);
        cr.new_sub_path();
        cr.arc(rcx, pod_cy, pod_r, 0.0, 2.0 * PI);
        let _ = cr.set_source(&pbg);
        let _ = cr.fill_preserve();

        // Specular mood-colored rim
        let prim = cairo::LinearGradient::new(rcx, pod_cy - pod_r, rcx, pod_cy + pod_r);
        prim.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.28 * solo_alpha);
        prim.add_color_stop_rgba(1.0, ar, ag, ab, 0.62 * solo_alpha);
        let _ = cr.set_source(&prim);
        cr.set_line_width(1.05);
        let _ = cr.stroke();
    }

    // 2. Subtle circular acoustic / thinking aura ring around the head when active
    if is_alert_or_active || click > 0.02 {
        let pulse_r = pod_r + 2.5 + lvl * 4.5 + (state.phase * 2.4).sin().abs() * 2.0;
        let aura = cairo::RadialGradient::new(rcx, pod_cy, pod_r * 0.72, rcx, pod_cy, pulse_r + 5.0);
        aura.add_color_stop_rgba(0.0, ar, ag, ab, 0.28 + lvl * 0.20);
        aura.add_color_stop_rgba(1.0, ar, ag, ab, 0.0);
        cr.new_sub_path();
        cr.arc(rcx, pod_cy, pulse_r + 5.0, 0.0, 2.0 * PI);
        let _ = cr.set_source(&aura);
        let _ = cr.fill();

        cr.new_sub_path();
        cr.arc(rcx, pod_cy, pulse_r, 0.0, 2.0 * PI);
        cr.set_source_rgba(ar, ag, ab, 0.55 + lvl * 0.30);
        cr.set_line_width(1.2);
        let _ = cr.stroke();
    }

    // 3. Organic micro-breathing float, subtle hover lift & click squish bounce
    let bob_y = if is_stopped {
        0.0
    } else if is_sleeping {
        (state.phase * 0.65).sin() * 0.7
    } else {
        (state.phase * 1.25).sin() * 1.1
    };
    let hover_lift = -1.2 * hover;
    let click_wave = if click > 0.01 {
        ((1.0 - click) * PI * 2.0).sin() * click
    } else {
        0.0
    };
    let s_base = 1.0 + 0.03 * hover;
    let sx = s_base * (1.0 + 0.045 * click_wave);
    let sy = s_base * (1.0 - 0.045 * click_wave);
    let sway = if is_stopped {
        0.0
    } else {
        (state.phase * 0.58).sin() * 0.014 + state.gaze_x.clamp(-3.0, 3.0) * 0.008
    };

    let _ = cr.save();
    cr.translate(rcx, rcy + bob_y + hover_lift);
    cr.rotate(sway);
    cr.scale(sx, sy);
    cr.translate(-rect.w * 0.5, -rect.h * 0.5);

    // Paint crisp 256x256 Ceramic Boy or Cat-Ear Girl Head sprite from pre-scaled 2x HiDPI cache
    let painted = with_scaled_robot_surface(state.persona_girl, rect.w, rect.h, |surf| {
        let sw = surf.width() as f64;
        let sh = surf.height() as f64;
        if sw > 1.0 && sh > 1.0 {
            let _ = cr.save();
            cr.scale(rect.w / sw, rect.h / sh);
            let _ = cr.set_source_surface(surf, 0.0, 0.0);
            cr.source().set_filter(cairo::Filter::Bilinear);
            let _ = cr.paint();
            let _ = cr.restore();
        }
    });
    if !painted {
        rounded_rect(cr, rect.w * 0.10, rect.h * 0.14, rect.w * 0.80, rect.h * 0.72, rect.w * 0.36);
        cr.set_source_rgb(0.92, 0.94, 0.97);
        let _ = cr.fill();
    }

    // 4. Pixel-Locked 60fps Volumetric OLED Visor HUD (generous & expressive at 58px!)
    let (v_cx_f, v_cy_f, v_w_f, v_h_f) = if state.persona_girl {
        (GIRL_VISOR_CX_FRAC, GIRL_VISOR_CY_FRAC, GIRL_VISOR_W_FRAC, GIRL_VISOR_H_FRAC)
    } else {
        (BOY_VISOR_CX_FRAC, BOY_VISOR_CY_FRAC, BOY_VISOR_W_FRAC, BOY_VISOR_H_FRAC)
    };
    let v_cx = rect.w * v_cx_f;
    let v_cy = rect.h * v_cy_f;
    let v_w = rect.w * v_w_f;
    let v_h = rect.h * v_h_f;
    draw_atlas_optical_visor(cr, v_cx, v_cy, v_w, v_h, state, (ar, ag, ab), lvl, 1.0);

    // 5. Boy Robot Antenna Tip Micro-LED Beacon (pixel-calibrated to 0.9459, 0.0859)
    if !state.persona_girl && (is_alert_or_active || state.ws_connected) {
        let ax = rect.w * 0.9459;
        let ay = rect.h * 0.0859;
        let pulse = 0.5 + 0.5 * (state.phase * if is_alert_or_active { 3.2 } else { 1.1 }).sin();
        let (glint_r, glint_a, core_r) = if is_alert_or_active {
            (4.8 + lvl * 1.8, 0.56 + pulse * 0.30, 1.35)
        } else {
            (3.2, 0.22 + pulse * 0.24, 0.95)
        };
        let aglow = cairo::RadialGradient::new(ax, ay, 0.3, ax, ay, glint_r);
        aglow.add_color_stop_rgba(0.0, 0.96, 0.99, 1.0, glint_a);
        aglow.add_color_stop_rgba(0.40, ar, ag, ab, glint_a * 0.65);
        aglow.add_color_stop_rgba(1.0, ar, ag, ab, 0.0);
        cr.new_sub_path();
        cr.arc(ax, ay, glint_r, 0.0, 2.0 * PI);
        let _ = cr.set_source(&aglow);
        let _ = cr.fill();

        cr.new_sub_path();
        cr.arc(ax, ay, core_r, 0.0, 2.0 * PI);
        cr.set_source_rgba(0.98, 0.995, 1.0, (glint_a + 0.25).min(0.98));
        let _ = cr.fill();
    }

    let _ = cr.restore();

    // 6. Idle Status Micro-Dot at bottom-right of the pod (emerald=主屏, sky=隔离, amber=待确认, rose=急停)
    if solo_alpha > 0.05 {
        let (dr, dg, db) = if state.human_takeover || is_stopped {
            (0.957, 0.247, 0.369)
        } else if is_confirm {
            (0.961, 0.620, 0.043)
        } else if !state.ws_connected {
            (0.580, 0.639, 0.722)
        } else if state.mode == ControlMode::Drive {
            (0.204, 0.827, 0.600)
        } else {
            (ar, ag, ab)
        };
        let dx = rcx + pod_r * 0.70;
        let dy = pod_cy + pod_r * 0.70;
        cr.new_sub_path();
        cr.arc(dx, dy, 4.9, 0.0, 2.0 * PI);
        cr.set_source_rgba(0.035, 0.055, 0.105, 0.96 * solo_alpha);
        let _ = cr.fill();
        cr.new_sub_path();
        cr.arc(dx, dy, 3.3, 0.0, 2.0 * PI);
        cr.set_source_rgba(dr, dg, db, 0.98 * solo_alpha);
        let _ = cr.fill();
    }
}

/// Draws either the back half (`PI..2*PI`, behind the sneakers) or front half (`0..PI`, in front of
/// the sneakers) of a razor-clean 3D perspective holographic floor ring. Stays strictly inside the
/// robot column so it NEVER clips against window edges or muddies desktop content behind the robot.
#[allow(dead_code, clippy::too_many_arguments)]
fn draw_floor_holo_ring_half(
    cr: &Context,
    cx: f64,
    cy: f64,
    robot_w: f64,
    state: &RobotRenderState,
    accent: (f64, f64, f64),
    lvl: f64,
    click: f64,
    front: bool,
) {
    let (ar, ag, ab) = accent;
    let (a0, a1) = if front { (0.0, PI) } else { (PI, 2.0 * PI) };
    let depth_mul = if front { 1.0 } else { 0.42 };

    let stroke_ellipse_arc = |cr: &Context, rx: f64, ry: f64, s0: f64, s1: f64| {
        let _ = cr.save();
        cr.translate(cx, cy);
        cr.scale(rx, ry);
        cr.new_sub_path();
        cr.arc(0.0, 0.0, 1.0, s0, s1);
        let _ = cr.restore();
    };

    let base_rx = robot_w * 0.40;
    let base_ry = 8.4;

    match state.mood {
        RobotMood::Listening => {
            // Crisp hairline anchor ring + 2 expanding sonar wave rings synced with voice level
            let breath = 1.0 + lvl * 0.07;
            stroke_ellipse_arc(cr, base_rx * breath, base_ry * breath, a0, a1);
            cr.set_source_rgba(ar, ag, ab, 0.62 * depth_mul);
            cr.set_line_width(if front { 1.35 } else { 1.0 });
            let _ = cr.stroke();

            if front {
                // Specular white-cyan center highlight along the nearest front lip
                stroke_ellipse_arc(cr, base_rx * breath, base_ry * breath, 0.24 * PI, 0.76 * PI);
                cr.set_source_rgba(0.92, 0.98, 1.0, 0.55 + lvl * 0.30);
                cr.set_line_width(1.1);
                let _ = cr.stroke();
            }

            for i in 0..2 {
                let t = ((state.phase * 0.46) + (i as f64) * 0.5).fract();
                let rx = base_rx * (1.0 + t * (0.48 + lvl * 0.14));
                let ry = base_ry * (1.0 + t * (0.50 + lvl * 0.14));
                let fade = (t * PI).sin() * (1.0 - t * 0.85);
                if fade > 0.02 {
                    stroke_ellipse_arc(cr, rx, ry, a0, a1);
                    cr.set_source_rgba(ar, ag, ab, fade * (0.52 + lvl * 0.24) * depth_mul);
                    cr.set_line_width(1.1 * (1.0 - t * 0.45));
                    let _ = cr.stroke();
                }
            }
        }
        RobotMood::Speaking => {
            // Double concentric glacier-teal/sakura audio-reactive holographic ring
            let inner_rx = base_rx * (0.98 + lvl * 0.06);
            let inner_ry = base_ry * (0.98 + lvl * 0.06);
            stroke_ellipse_arc(cr, inner_rx, inner_ry, a0, a1);
            cr.set_source_rgba(ar, ag, ab, (0.68 + lvl * 0.24) * depth_mul);
            cr.set_line_width(if front { 1.55 } else { 1.05 });
            let _ = cr.stroke();

            if front {
                stroke_ellipse_arc(cr, inner_rx, inner_ry, 0.18 * PI, 0.82 * PI);
                cr.set_source_rgba(0.94, 1.0, 0.99, 0.58 + lvl * 0.30);
                cr.set_line_width(1.05);
                let _ = cr.stroke();
            }

            let outer_rx = base_rx * (1.16 + lvl * 0.14 + 0.03 * (state.phase * 3.0).sin());
            let outer_ry = base_ry * (1.16 + lvl * 0.14 + 0.03 * (state.phase * 3.0).sin());
            stroke_ellipse_arc(cr, outer_rx, outer_ry, a0, a1);
            cr.set_source_rgba(ar, ag, ab, (0.30 + lvl * 0.24) * depth_mul);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
        }
        RobotMood::Thinking => {
            // Subtle perspective guide track + smooth orbiting luminous comet arc
            stroke_ellipse_arc(cr, base_rx, base_ry, a0, a1);
            cr.set_source_rgba(ar, ag, ab, 0.24 * depth_mul);
            cr.set_line_width(1.0);
            let _ = cr.stroke();

            let head_ang = (state.phase * 2.2) % (2.0 * PI);
            let segs = 14;
            let trail_span = 1.9;
            for i in 0..segs {
                let f0 = (i as f64) / (segs as f64);
                let f1 = ((i + 1) as f64) / (segs as f64);
                let ang_mid = (head_ang - (1.0 - (f0 + f1) * 0.5) * trail_span).rem_euclid(2.0 * PI);
                let is_front_seg = ang_mid <= PI;
                if is_front_seg != front {
                    continue;
                }
                let s0 = head_ang - (1.0 - f0) * trail_span;
                let s1 = head_ang - (1.0 - f1) * trail_span;
                let alpha = f1.powf(1.8) * if front { 0.92 } else { 0.45 };
                stroke_ellipse_arc(cr, base_rx, base_ry, s0, s1);
                if i + 2 >= segs && front {
                    cr.set_source_rgba(0.92, 0.95, 1.0, alpha);
                    cr.set_line_width(2.0);
                } else {
                    cr.set_source_rgba(ar, ag, ab, alpha);
                    cr.set_line_width(1.1 + f1 * 0.75);
                }
                let _ = cr.stroke();
            }
        }
        RobotMood::Confirm | RobotMood::Stopped => {
            let pulse = 0.5 + 0.5 * (state.phase * 2.8).sin();
            stroke_ellipse_arc(cr, base_rx * (1.0 + 0.04 * pulse), base_ry * (1.0 + 0.04 * pulse), a0, a1);
            cr.set_source_rgba(ar, ag, ab, (0.55 + 0.35 * pulse) * depth_mul);
            cr.set_line_width(if front { 1.5 } else { 1.0 });
            let _ = cr.stroke();
        }
        _ => {}
    }

    // Tactile click ripple expanding cleanly along the 3D floor plane
    if click > 0.02 {
        let p = 1.0 - click;
        let rx = base_rx * (0.85 + p * 0.55);
        let ry = base_ry * (0.85 + p * 0.55);
        stroke_ellipse_arc(cr, rx, ry, a0, a1);
        cr.set_source_rgba(ar, ag, ab, click * 0.65 * depth_mul);
        cr.set_line_width(1.3 * click + 0.4);
        let _ = cr.stroke();
    }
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

/// Volumetric twin glowing OLED capsule eyes for the unified front obsidian face screen.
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
    let base_w = (visor_w * 0.142).clamp(4.4, 8.8);
    let base_h = if blink {
        (base_w * 0.38).max(2.0)
    } else {
        (visor_h * 0.42 * height_scale).max(base_w * 1.45)
    };

    let _ = cr.save();
    cr.translate(cx, cy);
    cr.rotate(VISOR_TILT_RAD);

    let eye_gap = visor_w * 0.215;

    // Left eye (subtle 0.95x perspective match for gentle front-left poise)
    draw_optical_slit(
        cr,
        -eye_gap,
        -visor_h * 0.01,
        base_w * 0.95,
        if blink { base_h } else { base_h * 0.95 },
        bloom_rgb,
        core_rgb,
        intensity * 0.95,
    );

    // Right eye (primary hero capsule eye)
    draw_optical_slit(
        cr,
        eye_gap,
        visor_h * 0.01,
        base_w,
        base_h,
        bloom_rgb,
        core_rgb,
        intensity,
    );

    let _ = cr.restore();
}

/// Joyous curved `^ ^` smiling OLED eyes rendered right after clicking/interacting with the pet.
#[allow(clippy::too_many_arguments)]
fn draw_happy_arc_pair(
    cr: &Context,
    cx: f64,
    cy: f64,
    visor_w: f64,
    visor_h: f64,
    bloom_rgb: (f64, f64, f64),
    core_rgb: (f64, f64, f64),
) {
    let (br, bg, bb) = bloom_rgb;
    let (cr_r, cr_g, cr_b) = core_rgb;
    let eye_gap = visor_w * 0.215;
    let r = (visor_w * 0.115).clamp(4.2, 7.6);
    let stroke_w = (visor_w * 0.064).clamp(2.2, 3.8);

    let _ = cr.save();
    cr.translate(cx, cy + visor_h * 0.04);
    cr.rotate(VISOR_TILT_RAD);
    cr.set_line_cap(LineCap::Round);

    for side in [-1.0_f64, 1.0_f64] {
        let ex = side * eye_gap;
        // Soft bloom stroke
        cr.new_sub_path();
        cr.move_to(ex - r, r * 0.28);
        cr.curve_to(ex - r * 0.45, -r * 0.82, ex + r * 0.45, -r * 0.82, ex + r, r * 0.28);
        cr.set_source_rgba(br, bg, bb, 0.50);
        cr.set_line_width(stroke_w * 2.2);
        let _ = cr.stroke_preserve();
        // Crisp ice-white core stroke
        cr.set_source_rgba(cr_r, cr_g, cr_b, 0.98);
        cr.set_line_width(stroke_w);
        let _ = cr.stroke();
    }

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
    let gx = state.gaze_x.clamp(-3.2, 3.2) * flip_x * (visor_w * 0.032);
    let gy = state.gaze_y.clamp(-2.4, 2.4) * (visor_h * 0.030);
    let ocx = cx + gx;
    let ocy = cy + gy;

    // Joyous curved `^ ^` smile eyes immediately after click
    if state.click_t > 0.30
        && !matches!(
            state.mood,
            RobotMood::Stopped | RobotMood::Confirm | RobotMood::Sleeping | RobotMood::Listening | RobotMood::Thinking
        )
    {
        draw_happy_arc_pair(
            cr,
            ocx,
            ocy,
            visor_w,
            visor_h,
            if state.persona_girl { (0.984, 0.443, 0.522) } else { (0.22, 0.74, 0.97) },
            if state.persona_girl { (1.0, 0.96, 0.98) } else { (0.95, 0.99, 1.0) },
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
            let bw = (visor_w * 0.115).clamp(3.2, 6.0);
            let bh = visor_h * 0.36 * pulse;
            draw_optical_slit(
                cr,
                0.0,
                -visor_h * 0.08,
                bw,
                bh,
                (0.961, 0.620, 0.043),
                (1.0, 0.96, 0.82),
                1.10,
            );
            draw_optical_slit(
                cr,
                0.0,
                visor_h * 0.22,
                bw,
                bw,
                (0.961, 0.620, 0.043),
                (1.0, 0.97, 0.86),
                1.05,
            );
            let _ = cr.restore();
        }
        RobotMood::Thinking => {
            // Expressive pondering twin eyes glancing slightly upward + 3 pulsing thinking dots
            let ponder_dx = (state.phase * 1.6).sin() * (visor_w * 0.085);
            let ponder_dy = -visor_h * 0.095;
            draw_atlas_optical_pair(
                cr,
                cx + ponder_dx,
                cy + ponder_dy,
                visor_w,
                visor_h * 0.86,
                false,
                0.92,
                (0.506, 0.549, 0.973),
                (0.95, 0.98, 1.0),
                1.08,
            );
            let _ = cr.save();
            cr.translate(cx, cy + visor_h * 0.28);
            cr.rotate(VISOR_TILT_RAD);
            let dot_gap = visor_w * 0.12;
            let dot_r = (visor_w * 0.036).clamp(1.6, 2.8);
            for i in 0..3 {
                let dx = (i as f64 - 1.0) * dot_gap;
                let pulse = 0.35 + 0.65 * (0.5 + 0.5 * (state.phase * 3.6 - i as f64 * 0.95).sin());
                cr.new_sub_path();
                cr.arc(dx, 0.0, dot_r * 1.5, 0.0, 2.0 * PI);
                cr.set_source_rgba(0.506, 0.549, 0.973, 0.45 * pulse);
                let _ = cr.fill();
                cr.new_sub_path();
                cr.arc(dx, 0.0, dot_r, 0.0, 2.0 * PI);
                cr.set_source_rgba(0.92, 0.97, 1.0, 0.96 * pulse);
                let _ = cr.fill();
            }
            let _ = cr.restore();
        }
        RobotMood::Listening => {
            // 5-filament liquid voice waveform centered cleanly inside the obsidian screen
            let _ = cr.save();
            cr.translate(cx + gx * 0.4, cy + gy * 0.4);
            cr.rotate(VISOR_TILT_RAD);
            draw_visor_equalizer(
                cr,
                0.0,
                0.0,
                visor_w * 0.56,
                visor_h * 0.28,
                5,
                lvl.max(0.20),
                state.phase,
                (0.220, 0.741, 0.973),
            );
            let _ = cr.restore();
        }
        RobotMood::Speaking => {
            // 7-filament glacier-teal speech waveform
            let _ = cr.save();
            cr.translate(cx + gx * 0.3, cy + gy * 0.3);
            cr.rotate(VISOR_TILT_RAD);
            draw_visor_equalizer(
                cr,
                0.0,
                0.0,
                visor_w * 0.62,
                visor_h * 0.29,
                7,
                lvl.max(0.28),
                state.phase * 1.35,
                (0.176, 0.831, 0.749),
            );
            let _ = cr.restore();
        }
        RobotMood::Sleeping => {
            // Twin calm horizontal closed-eyelid breathing bars
            let breath = 0.55 + 0.25 * (state.phase * 0.9).sin();
            let _ = cr.save();
            cr.translate(cx, cy + visor_h * 0.05);
            cr.rotate(VISOR_TILT_RAD);
            let eye_gap = visor_w * 0.215;
            let sw = visor_w * 0.20;
            let sh = (visor_h * 0.085).clamp(2.0, 3.6);
            for side in [-1.0_f64, 1.0_f64] {
                draw_optical_slit(
                    cr,
                    side * eye_gap,
                    0.0,
                    sw,
                    sh,
                    (0.388, 0.400, 0.945),
                    (0.84, 0.88, 1.0),
                    breath,
                );
            }
            let _ = cr.restore();
        }
        RobotMood::Guide | RobotMood::DryRun | RobotMood::Background | RobotMood::Drive => {
            let breath_scale = 0.96 + 0.06 * (state.phase * 1.4).sin();
            let (bloom, core) = if state.persona_girl && state.mood != RobotMood::DryRun {
                ((0.984, 0.443, 0.522), (1.0, 0.96, 0.98))
            } else {
                match state.mood {
                    RobotMood::Drive | RobotMood::Guide => ((0.176, 0.831, 0.749), (0.93, 1.0, 0.98)),
                    RobotMood::DryRun => ((0.961, 0.620, 0.043), (1.0, 0.97, 0.88)),
                    _ => ((ar, ag, ab), (0.95, 0.99, 1.0)),
                }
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
        // Right-docked (single-row capsule expands LEFT, cards stack cleanly above)
        let layout_l = RobotLayout::for_canvas_with_confirm(
            ROBOT_CANVAS_W as f64,
            ROBOT_CANVAS_H as f64,
            true,
            true,
        );
        assert!(layout_l.dock_voice.x + layout_l.dock_voice.w <= layout_l.robot_rect.x);
        assert!(layout_l.menu.card.y + layout_l.menu.card.h < layout_l.dock_rect.y);
        let rcx = (layout_l.robot_rect.x + layout_l.robot_rect.w * 0.5) as i32;
        let rcy = (layout_l.robot_rect.y + layout_l.robot_rect.h * 0.5) as i32;
        let dcx = (layout_l.dock_more.x + layout_l.dock_more.w * 0.5) as i32;
        let dcy = (layout_l.dock_more.y + layout_l.dock_more.h * 0.5) as i32;
        let mcx = (layout_l.menu.card.x + layout_l.menu.card.w * 0.5) as i32;
        let mcy = (layout_l.menu.card.y + layout_l.menu.card.h * 0.5) as i32;
        let wcx = (layout_l.wing_rect.x + layout_l.wing_rect.w * 0.5) as i32;
        let icx = (layout_l.wing_input_pill.x + layout_l.wing_input_pill.w * 0.5) as i32;
        let icy = (layout_l.wing_input_pill.y + layout_l.wing_input_pill.h * 0.5) as i32;

        // Idle: ONLY compact 58x58 robot head captures input; rest of canvas is click-through!
        let idle = build_robot_input_region_ex(
            ROBOT_CANVAS_W,
            ROBOT_CANVAS_H,
            true,
            false,
            false,
            false,
            false,
            false,
        );
        assert!(idle.contains_point(rcx, rcy));
        assert!(!idle.contains_point(dcx, dcy));
        assert!(!idle.contains_point(icx, icy));
        assert!(!idle.contains_point(wcx, 180));

        // Hover pill active: robot + single-row capsule capture input; upper & input zones stay click-through
        let hover_reg = build_robot_input_region_ex(
            ROBOT_CANVAS_W,
            ROBOT_CANVAS_H,
            true,
            true,
            false,
            false,
            false,
            false,
        );
        assert!(hover_reg.contains_point(rcx, rcy));
        assert!(hover_reg.contains_point(dcx, dcy));
        assert!(!hover_reg.contains_point(icx, icy));
        assert!(!hover_reg.contains_point(wcx, 180));

        // Above-Capsule Obsidian Command Card open: BOTH menu and bottom capsule capture input cleanly
        let menu_reg = build_robot_input_region_ex(
            ROBOT_CANVAS_W,
            ROBOT_CANVAS_H,
            true,
            false,
            true,
            false,
            false,
            false,
        );
        assert!(menu_reg.contains_point(mcx, mcy));
        assert!(menu_reg.contains_point(rcx, rcy));
        assert!(menu_reg.contains_point(dcx, dcy));

        // Unified keyboard capsule & expanded chat drawer
        let kb_reg = build_robot_input_region_ex(
            ROBOT_CANVAS_W,
            ROBOT_CANVAS_H,
            true,
            true,
            false,
            false,
            true,
            false,
        );
        assert!(kb_reg.contains_point(icx, icy));
        assert!(kb_reg.contains_point(dcx, dcy));
        assert!(!kb_reg.contains_point(wcx, 180));

        let chat_reg = build_robot_input_region_ex(
            ROBOT_CANVAS_W,
            ROBOT_CANVAS_H,
            true,
            true,
            false,
            false,
            true,
            true,
        );
        assert!(chat_reg.contains_point(wcx, 180));
        assert!(chat_reg.contains_point(icx, icy));
        assert!(chat_reg.contains_point(dcx, dcy));

        // Left-docked mirror (single-row capsule expands RIGHT!)
        let layout_r = RobotLayout::for_canvas_with_confirm(
            ROBOT_CANVAS_W as f64,
            ROBOT_CANVAS_H as f64,
            false,
            true,
        );
        assert!(layout_r.dock_voice.x >= layout_r.robot_rect.x + layout_r.robot_rect.w);
        assert!(layout_r.wing_input_pill.x > layout_r.dock_more.x + layout_r.dock_more.w);
        let right_icx = (layout_r.wing_input_pill.x + layout_r.wing_input_pill.w * 0.5) as i32;
        let kb_right = build_robot_input_region_ex(
            ROBOT_CANVAS_W,
            ROBOT_CANVAS_H,
            false,
            true,
            false,
            false,
            true,
            false,
        );
        assert!(kb_right.contains_point(right_icx, icy));

        // Verify precise hit-testing on unified single-row capsule & above-capsule Obsidian menu controls
        assert_eq!(
            layout_l.hit_test(layout_l.dock_hub.x + 14.0, layout_l.dock_hub.y + 14.0, 1.0, false),
            RobotHit::DockCommandHub
        );
        assert_eq!(
            layout_l.hit_test(layout_l.dock_voice.x + 16.0, layout_l.dock_voice.y + 16.0, 1.0, false),
            RobotHit::DockVoice
        );
        assert_eq!(
            layout_l.hit_test(layout_l.dock_mode.x + 20.0, layout_l.dock_mode.y + 13.0, 1.0, false),
            RobotHit::DockMode
        );
        assert_eq!(
            layout_l.hit_test(layout_l.dock_more.x + 14.0, layout_l.dock_more.y + 14.0, 1.0, false),
            RobotHit::DockMore
        );
        assert_eq!(
            layout_l.hit_test(layout_l.menu.mode_drive.x + 15.0, layout_l.menu.mode_drive.y + 10.0, 0.0, true),
            RobotHit::MenuModeDrive
        );
        assert_eq!(
            layout_l.hit_test(layout_l.menu.row_continuous.x + 20.0, layout_l.menu.row_continuous.y + 10.0, 0.0, true),
            RobotHit::MenuToggleContinuous
        );
        assert_eq!(
            layout_l.hit_test(layout_l.menu.row_wake.x + 20.0, layout_l.menu.row_wake.y + 10.0, 0.0, true),
            RobotHit::MenuToggleWake
        );
        assert_eq!(
            layout_l.hit_test(layout_l.menu.btn_stop.x + 10.0, layout_l.menu.btn_stop.y + 10.0, 0.0, true),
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

        let cases: [(&str, RobotRenderState, Option<&str>); 6] = [
            (
                "1. 静默态（仅 58px 瓷白大头 + 状态微点，几乎零遮挡）",
                RobotRenderState {
                    mood: RobotMood::Drive,
                    mode: ControlMode::Drive,
                    phase: 1.1,
                    gaze_x: 0.4,
                    gaze_y: -0.2,
                    metrics: sample_metrics,
                    ..Default::default()
                },
                None,
            ),
            (
                "2. 悬停态（单行 46px 融合液态玻璃胶囊）",
                RobotRenderState {
                    mood: RobotMood::Drive,
                    mode: ControlMode::Drive,
                    phase: 1.6,
                    gaze_x: -0.6,
                    gaze_y: -0.1,
                    hover_t: 1.0,
                    dock_open: 1.0,
                    hovered_hit: RobotHit::DockScreenshot,
                    metrics: sample_metrics,
                    ..Default::default()
                },
                None,
            ),
            (
                "3. 文字指令态（同一行 46px 胶囊无缝伸展，不再双层堆叠）",
                RobotRenderState {
                    mood: RobotMood::Drive,
                    mode: ControlMode::Drive,
                    phase: 1.8,
                    gaze_x: -0.8,
                    gaze_y: 0.0,
                    hover_t: 1.0,
                    dock_open: 1.0,
                    keyboard_mode: true,
                    hovered_hit: RobotHit::DockCommandHub,
                    metrics: sample_metrics,
                    ..Default::default()
                },
                Some("INPUT_MOCK"),
            ),
            (
                "4. 能力与设置面板（收纳低频开关，含连续语音对话）",
                RobotRenderState {
                    mood: RobotMood::Background,
                    mode: ControlMode::Background,
                    phase: 2.0,
                    hover_t: 0.8,
                    dock_open: 1.0,
                    menu_open: true,
                    hovered_hit: RobotHit::MenuToggleContinuous,
                    pip_open: true,
                    device_label: "home-server".to_owned(),
                    device_count: 3,
                    metrics: sample_metrics,
                    ..Default::default()
                },
                None,
            ),
            (
                "5. 女款猫耳小柠 + 语音聆听态",
                RobotRenderState {
                    mood: RobotMood::Listening,
                    mode: ControlMode::Drive,
                    persona_girl: true,
                    phase: 2.8,
                    voice_level: 0.72,
                    hover_t: 1.0,
                    dock_open: 1.0,
                    voice_active: true,
                    bubble_visible: true,
                    hovered_hit: RobotHit::DockVoice,
                    metrics: sample_metrics,
                    ..Default::default()
                },
                Some("正在聆听你的指令…"),
            ),
            (
                "6. 左侧停靠镜像态（向右展开单行指令胶囊）",
                RobotRenderState {
                    mood: RobotMood::Background,
                    mode: ControlMode::Background,
                    dock_on_left: false,
                    phase: 1.5,
                    gaze_x: 0.9,
                    gaze_y: 0.0,
                    hover_t: 1.0,
                    dock_open: 1.0,
                    keyboard_mode: true,
                    metrics: sample_metrics,
                    ..Default::default()
                },
                Some("INPUT_MOCK"),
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
            let rows = 3;
            let cell_w = ROBOT_CANVAS_W + 44;
            let cell_h = ROBOT_CANVAS_H + 56;
            let sheet =
                ImageSurface::create(cairo::Format::ARgb32, cols * cell_w, rows * cell_h).unwrap();
            let scr = Context::new(&sheet).unwrap();
            scr.set_source_rgb(0.085, 0.095, 0.112);
            let _ = scr.paint();

            let ide_lines = [
                "  v app/src/main/kotlin/ai/astmora/w...   +5.6k -1.3k",
                "    v launcher                               +2   -0",
                "      K AstmoraRobotVoiceEngine.kt           +2   -0",
                "    K ChatBoardSheet.kt                     +49  -38",
                "    K GroupChatUi.kt                       +255 -330",
                "    K MobileAppHostServer.kt               +677   -0",
                "    K WorkbenchApi.kt                       +58   -0",
                "    K WorkbenchApps.kt                    +1.5k   -0",
                "    K WorkbenchCapabilitiesAndNot...        +32  -23",
                "    K WorkbenchContacts.kt                  +43 -110",
                "    K WorkbenchDesignSystem.kt             +420   -0",
                "    K WorkbenchRemoteAndVault.kt            +91  -14",
            ];

            for (i, (title, state, extra)) in cases.iter().enumerate() {
                let col = (i as i32) % cols;
                let row = (i as i32) / cols;
                let ox = (col * cell_w + 22) as f64;
                let oy = (row * cell_h + 14) as f64;

                // Simulated dark IDE file tree backdrop so screen-occlusion reduction is immediately visible!
                rounded_rect(
                    &scr,
                    ox - 6.0,
                    oy - 4.0,
                    ROBOT_CANVAS_W as f64 + 12.0,
                    ROBOT_CANVAS_H as f64 + 8.0,
                    16.0,
                );
                scr.set_source_rgb(0.115, 0.120, 0.132);
                let _ = scr.fill_preserve();
                scr.set_source_rgba(1.0, 1.0, 1.0, 0.09);
                scr.set_line_width(1.0);
                let _ = scr.stroke();

                scr.select_font_face("Monospace", FontSlant::Normal, FontWeight::Normal);
                scr.set_font_size(12.0);
                for (li, line) in ide_lines.iter().enumerate() {
                    let ly = oy + 46.0 + (li as f64) * 32.0;
                    scr.set_source_rgba(0.76, 0.80, 0.86, 0.62);
                    draw_left_text(&scr, ox + 18.0, ly, line);
                }

                let tile =
                    ImageSurface::create(cairo::Format::ARgb32, ROBOT_CANVAS_W, ROBOT_CANVAS_H).unwrap();
                let tcr = Context::new(&tile).unwrap();
                draw_astmora_robot(&tcr, ROBOT_CANVAS_W as f64, ROBOT_CANVAS_H as f64, state);

                // Preview mock of inline GTK input bar or floating whisper card
                let layout = RobotLayout::for_canvas_with_confirm(
                    ROBOT_CANVAS_W as f64,
                    ROBOT_CANVAS_H as f64,
                    state.dock_on_left,
                    false,
                );
                if extra == &Some("INPUT_MOCK") {
                    let ip = layout.wing_input_pill;
                    let cy = ip.y + ip.h * 0.5;
                    // Close button (crisp vector X)
                    tcr.new_sub_path();
                    tcr.arc(ip.x + 14.0, cy, 13.0, 0.0, 2.0 * PI);
                    tcr.set_source_rgba(1.0, 1.0, 1.0, 0.11);
                    let _ = tcr.fill();
                    tcr.set_source_rgba(0.95, 0.97, 1.0, 0.92);
                    tcr.set_line_width(1.4);
                    tcr.move_to(ip.x + 10.5, cy - 3.5);
                    tcr.line_to(ip.x + 17.5, cy + 3.5);
                    tcr.move_to(ip.x + 17.5, cy - 3.5);
                    tcr.line_to(ip.x + 10.5, cy + 3.5);
                    let _ = tcr.stroke();
                    // Placeholder text
                    tcr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
                    tcr.set_font_size(12.0);
                    tcr.set_source_rgba(0.80, 0.85, 0.92, 0.58);
                    draw_left_text(&tcr, ip.x + 36.0, cy + 4.2, "和 小墨 对话，或下达控屏指令…");
                    // Send button
                    tcr.new_sub_path();
                    tcr.arc(ip.x + ip.w - 14.0, cy, 13.0, 0.0, 2.0 * PI);
                    tcr.set_source_rgba(1.0, 1.0, 1.0, 0.14);
                    let _ = tcr.fill();
                    tcr.set_source_rgba(0.70, 0.76, 0.85, 0.9);
                    draw_centered_text(&tcr, ip.x + ip.w - 14.0, cy + 4.2, "↑");
                } else if let Some(msg) = extra {
                    let bw = 220.0;
                    let bx = ROBOT_CANVAS_W as f64 - bw - 8.0;
                    let by = layout.dock_rect.y - 54.0;
                    rounded_rect(&tcr, bx, by, bw, 38.0, 16.0);
                    tcr.set_source_rgba(0.047, 0.075, 0.133, 0.95);
                    let _ = tcr.fill_preserve();
                    tcr.set_source_rgba(0.984, 0.443, 0.522, 0.55);
                    tcr.set_line_width(1.1);
                    let _ = tcr.stroke();
                    tcr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Bold);
                    tcr.set_font_size(11.5);
                    tcr.set_source_rgba(0.94, 0.97, 1.0, 0.96);
                    draw_left_text(&tcr, bx + 14.0, by + 23.0, msg);
                }

                let _ = scr.set_source_surface(&tile, ox, oy);
                let _ = scr.paint();

                scr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Bold);
                scr.set_font_size(12.5);
                scr.set_source_rgba(0.90, 0.94, 0.99, 0.95);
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
