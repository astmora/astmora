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

pub const ROBOT_CANVAS_W: i32 = 436;
pub const ROBOT_CANVAS_H: i32 = 496;
pub const ROBOT_COL_W: i32 = 68;
pub const WING_SHIFT_X: i32 = ROBOT_CANVAS_W - ROBOT_COL_W;
pub const WING_W: i32 = 380;
pub const WING_EDGE_PAD: i32 = 24;
pub const INPUT_BAR_W: i32 = 282;
pub const INPUT_BAR_EDGE_PAD: i32 = 38;
pub const CAPSULE_BOTTOM_CLEARANCE: i32 = 76;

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
    #[allow(dead_code)]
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
    #[allow(dead_code)]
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
        // Raycast / Apple Minimal Companion Capsule (436x456 with generous 24px shadow-safe perimeter):
        // - Idle: ONLY a 44x44 circular frosted medallion containing the framed 36px robot avatar
        // - Hover: Glides horizontally to 181x44 with 4 uniform monochrome ghost icons (⋯ ✂ 💬 🎤)
        // - Keyboard: Morphs (NEVER stacks!) into a clean 380x44 Command Pill (× Input ↑ | 🎤 Avatar)
        // - Cards (Menu / Chat / Subtitle): Float cleanly above the capsule
        let edge_pad = WING_EDGE_PAD as f64;
        let bar_h = 44.0;
        let bar_y = (height - bar_h - edge_pad).max(80.0);
        let bar_cy = bar_y + bar_h * 0.5;

        let robot_w = 36.0;
        let robot_h = 36.0;
        let robot_y = bar_y + (bar_h - robot_h) * 0.5;

        let icon_d = 28.0;
        let icon_step = 32.0;
        let input_h = 36.0;
        let input_y = bar_y + (bar_h - input_h) * 0.5;
        let dock_mode = RectF {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        };

        let (
            robot_x,
            dock_voice,
            dock_hub,
            dock_screenshot,
            dock_more,
            dock_rect,
            expanded_bar_rect,
            wing_input_pill,
        ) = if dock_on_left {
            // Anchored RIGHT -> companion capsule expands LEFT
            let bar_right = width - edge_pad;
            let rx = bar_right - 4.0 - robot_w;
            let voice = RectF {
                x: rx - 9.0 - icon_d,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let hub = RectF {
                x: voice.x - icon_step,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let shot = RectF {
                x: hub.x - icon_step,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let more = RectF {
                x: shot.x - icon_step,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let hover_x = (more.x - 8.0).max(edge_pad);
            let dock_r = RectF {
                x: hover_x,
                y: bar_y,
                w: (bar_right - hover_x).max(168.0),
                h: bar_h,
            };
            let exp_x = (bar_right - 380.0).max(edge_pad);
            let exp_r = RectF {
                x: exp_x,
                y: bar_y,
                w: (bar_right - exp_x).max(dock_r.w),
                h: bar_h,
            };
            let inp_x = exp_r.x + 6.0;
            let inp_right = voice.x - 13.0;
            let inp_r = RectF {
                x: inp_x,
                y: input_y,
                w: (inp_right - inp_x).min(INPUT_BAR_W as f64).max(140.0),
                h: input_h,
            };
            (rx, voice, hub, shot, more, dock_r, exp_r, inp_r)
        } else {
            // Anchored LEFT -> companion capsule expands RIGHT (exact mirror)
            let bar_left = edge_pad;
            let rx = bar_left + 4.0;
            let voice = RectF {
                x: rx + robot_w + 9.0,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let hub = RectF {
                x: voice.x + icon_step,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let shot = RectF {
                x: hub.x + icon_step,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let more = RectF {
                x: shot.x + icon_step,
                y: bar_cy - icon_d * 0.5,
                w: icon_d,
                h: icon_d,
            };
            let hover_right = (more.x + more.w + 8.0).min(width - edge_pad);
            let dock_r = RectF {
                x: bar_left,
                y: bar_y,
                w: (hover_right - bar_left).max(168.0),
                h: bar_h,
            };
            let exp_right = (bar_left + 380.0).min(width - edge_pad);
            let exp_r = RectF {
                x: bar_left,
                y: bar_y,
                w: (exp_right - bar_left).max(dock_r.w),
                h: bar_h,
            };
            let inp_left = voice.x + voice.w + 13.0;
            let inp_right = exp_r.x + exp_r.w - 6.0;
            let actual_w = (inp_right - inp_left).min(INPUT_BAR_W as f64).max(140.0);
            let inp_r = RectF {
                x: inp_right - actual_w,
                y: input_y,
                w: actual_w,
                h: input_h,
            };
            (rx, voice, hub, shot, more, dock_r, exp_r, inp_r)
        };

        // Above-capsule floating cards (aligned flush with anchor edge, 12px above the 44px bar)
        let card_bottom = bar_y - 12.0;
        let wing_w = (WING_W as f64).min(width - edge_pad * 2.0);
        let wing_x = if dock_on_left {
            width - edge_pad - wing_w
        } else {
            edge_pad
        };
        let wing_h = (card_bottom - 14.0).min(308.0).max(180.0);
        let wing_rect = RectF {
            x: wing_x,
            y: (card_bottom - wing_h).max(12.0),
            w: wing_w,
            h: wing_h,
        };

        // Above-capsule Capabilities Sheet (includes 连续对话 toggle!)
        let menu_w = 304.0_f64.min(width - edge_pad * 2.0);
        let menu_h = if has_confirm { 364.0 } else { 326.0 };
        let menu_x = if dock_on_left {
            width - edge_pad - menu_w
        } else {
            edge_pad
        };
        let menu_y = (card_bottom - menu_h).max(12.0);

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
        self.hit_test_ex(px, py, dock_open, menu_open, false)
    }

    pub fn hit_test_ex(
        &self,
        px: f64,
        py: f64,
        dock_open: f64,
        menu_open: bool,
        input_mode: bool,
    ) -> RobotHit {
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

        // Framed 36x36 avatar medallion ALWAYS takes priority on the anchor end
        let rcx = self.robot_rect.x + self.robot_rect.w * 0.5;
        let rcy = self.robot_rect.y + self.robot_rect.h * 0.5;
        let dx = (px - rcx) / (self.robot_rect.w * 0.56);
        let dy = (py - rcy) / (self.robot_rect.h * 0.56);
        if dx * dx + dy * dy <= 1.0 {
            return RobotHit::Robot;
        }

        if input_mode {
            if self.dock_voice.contains(px, py) {
                return RobotHit::DockVoice;
            }
            if self.expanded_bar_rect.contains(px, py) {
                return RobotHit::DockBody;
            }
            return RobotHit::None;
        }

        if dock_open > 0.15 || menu_open {
            if self.dock_voice.contains(px, py) {
                return RobotHit::DockVoice;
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
    pub dark_theme: bool,
    pub mood: RobotMood,
    pub mode: ControlMode,
    pub ws_connected: bool,
    pub human_takeover: bool,
    pub phase: f64,
    pub gaze_x: f64,
    pub gaze_y: f64,
    pub blink: bool,
    pub voice_level: f64,
    #[allow(dead_code)]
    pub hover_t: f64,
    pub dock_open: f64,
    pub input_t: f64,
    pub menu_t: f64,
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
            dark_theme: true,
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
            input_t: 0.0,
            menu_t: 0.0,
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
    build_robot_input_region_tight(
        width,
        height,
        dock_on_left,
        dock_active,
        menu_open,
        if bubble_visible { 168 } else { 0 },
        keyboard_mode,
        chat_expanded,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_robot_input_region_tight(
    width: i32,
    height: i32,
    dock_on_left: bool,
    dock_active: bool,
    menu_open: bool,
    bubble_height: i32,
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

    // 3. Above-Capsule Floating Cards (tightly hugs actual card height so space above stays click-through!)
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
    } else if bubble_height > 0 {
        let w = layout.wing_rect;
        let bx = (w.x as i32 - 4).clamp(0, width);
        let bw = (w.w as i32 + 8).max(80).min(width - bx);
        let bottom_y = (layout.dock_rect.y as i32 - 8).max(80);
        let eff_h = bubble_height.clamp(48, 220);
        let by = (bottom_y - eff_h).clamp(8, height);
        let bh = (bottom_y - by + 6).clamp(48, 228).min(height - by);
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

    // 4. Above-Capsule Capability & Settings Card (with smooth spring bloom!)
    let menu_eff = if state.menu_open && state.menu_t < 0.001 {
        1.0
    } else {
        state.menu_t.clamp(0.0, 1.0)
    };
    if state.menu_open || menu_eff > 0.02 {
        draw_obsidian_command_menu(cr, &layout.menu, state, menu_eff);
    }
}

fn draw_hover_micro_tooltip(cr: &Context, layout: &RobotLayout, state: &RobotRenderState) {
    let (anchor, text) = match state.hovered_hit {
        RobotHit::DockCommandHub => (layout.dock_hub, "文字对话"),
        RobotHit::DockScreenshot => (layout.dock_screenshot, "区域截图"),
        RobotHit::DockMore => (layout.dock_more, "更多与模式切换"),
        RobotHit::DockVoice => (
            layout.dock_voice,
            if state.mood == RobotMood::Speaking {
                "打断播报"
            } else if state.voice_active {
                "结束对话"
            } else if state.continuous_mode {
                "连续语音对话"
            } else {
                "语音对话"
            },
        ),
        RobotHit::Robot => {
            let name = if state.persona_girl { "小柠" } else { "小墨" };
            let mode_short = if state.mode == ControlMode::Drive { "主屏" } else { "隔离" };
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
            let label = format!("{name} · {mode_short} · {status}");
            draw_tooltip_pill(
                cr,
                layout.robot_rect.x + layout.robot_rect.w * 0.5,
                layout.dock_rect.y - 8.0,
                &label,
                state.dark_theme,
                ROBOT_CANVAS_W as f64,
            );
            return;
        }
        _ => return,
    };
    draw_tooltip_pill(
        cr,
        anchor.x + anchor.w * 0.5,
        layout.dock_rect.y - 8.0,
        text,
        state.dark_theme,
        ROBOT_CANVAS_W as f64,
    );
}

fn draw_tooltip_pill(
    cr: &Context,
    anchor_cx: f64,
    bottom_y: f64,
    text: &str,
    dark_theme: bool,
    canvas_w: f64,
) {
    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(10.0);
    let tw = cr.text_extents(text).map(|e| e.width()).unwrap_or(48.0);
    let pw = (tw + 16.0).max(44.0);
    let ph = 20.0;
    let px = (anchor_cx - pw * 0.5).clamp(16.0, (canvas_w - pw - 16.0).max(16.0));
    let py = bottom_y - ph;

    // Crisp subtle shadow
    rounded_rect(cr, px, py + 2.0, pw, ph, ph * 0.5);
    cr.set_source_rgba(0.0, 0.0, 0.0, if dark_theme { 0.34 } else { 0.14 });
    let _ = cr.fill();

    // Neutral Apple charcoal micro-pill (clean on both light & dark wallpapers, zero neon border!)
    rounded_rect(cr, px, py, pw, ph, ph * 0.5);
    if dark_theme {
        cr.set_source_rgba(0.153, 0.153, 0.165, 0.96); // #27272A
    } else {
        cr.set_source_rgba(0.094, 0.094, 0.106, 0.92); // #18181B
    }
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, if dark_theme { 0.12 } else { 0.08 });
    cr.set_line_width(0.75);
    let _ = cr.stroke();

    cr.set_source_rgba(0.965, 0.965, 0.975, 0.98);
    draw_centered_text(cr, px + pw * 0.5, py + ph * 0.5 + 3.4, text);
}

fn draw_soft_pill_shadow(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64, dark: bool, alpha: f64) {
    // Layered soft Apple-style ambient + contact elevation (stays tightly within the 24px safe margin!)
    let (base_a, layers): (f64, [(f64, f64, f64); 3]) = if dark {
        (0.32, [(0.0, 2.0, 0.45), (2.5, 5.5, 0.32), (5.5, 9.0, 0.18)])
    } else {
        (0.11, [(0.0, 1.5, 0.48), (2.5, 4.5, 0.34), (5.5, 8.0, 0.18)])
    };
    for (spread, dy, weight) in layers {
        rounded_rect(
            cr,
            x - spread,
            y + dy - spread * 0.25,
            w + spread * 2.0,
            h + spread * 1.15,
            r + spread,
        );
        cr.set_source_rgba(0.03, 0.05, 0.09, base_a * weight * alpha);
        let _ = cr.fill();
    }
}

fn draw_obsidian_hover_pill(
    cr: &Context,
    layout: &RobotLayout,
    state: &RobotRenderState,
    dock_t: f64,
) {
    let eased = 1.0 - (1.0 - dock_t).powi(3);
    let alpha = eased;
    let dark = state.dark_theme;
    let expanded = state.keyboard_mode || state.chat_expanded;
    let raw_input_t = if expanded && state.input_t < 0.001 {
        1.0
    } else {
        state.input_t.clamp(0.0, 1.0)
    };
    let input_eased = 1.0 - (1.0 - raw_input_t).powi(3);

    // Smooth continuous spring morph across Idle (44px) -> Hover (181px) -> Command Pill (380px)!
    let anchor_right = layout.dock_rect.x + layout.dock_rect.w;
    let anchor_left = layout.dock_rect.x;
    let target_w =
        layout.dock_rect.w + (layout.expanded_bar_rect.w - layout.dock_rect.w) * input_eased;
    let min_w = layout.dock_rect.h; // 44px perfect circle when collapsed
    let cur_w = min_w + (target_w - min_w) * eased;
    let cur_x = if layout.dock_on_left {
        anchor_right - cur_w
    } else {
        anchor_left
    };
    let bar_y = layout.dock_rect.y;
    let bar_h = layout.dock_rect.h;
    let bar_r = bar_h * 0.5;

    // 1. Tight, layered Apple elevation shadow (never touches window boundary!)
    draw_soft_pill_shadow(cr, cur_x, bar_y, cur_w, bar_h, bar_r, dark, alpha);

    // 2. Solid-Frosted Ceramic (Light) / Charcoal (Dark) Surface — crisp readability over dense IDEs!
    let bg = cairo::LinearGradient::new(cur_x, bar_y, cur_x, bar_y + bar_h);
    if dark {
        bg.add_color_stop_rgba(0.0, 0.105, 0.105, 0.122, 0.96 * alpha); // #1B1B1F
        bg.add_color_stop_rgba(1.0, 0.078, 0.078, 0.092, 0.97 * alpha); // #141417
    } else {
        bg.add_color_stop_rgba(0.0, 1.000, 1.000, 1.000, 0.96 * alpha); // #FFFFFF
        bg.add_color_stop_rgba(1.0, 0.980, 0.980, 0.985, 0.98 * alpha); // #FAFAFB
    }
    rounded_rect(cr, cur_x, bar_y, cur_w, bar_h, bar_r);
    let _ = cr.set_source(&bg);
    let _ = cr.fill_preserve();

    // Subtle neutral hairline border
    if dark {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.13 * alpha);
    } else {
        cr.set_source_rgba(0.059, 0.090, 0.165, 0.095 * alpha);
    }
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // Delicate inner top specular highlight
    if cur_w > 64.0 {
        cr.move_to(cur_x + bar_r, bar_y + 1.0);
        cr.line_to(cur_x + cur_w - bar_r, bar_y + 1.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, (if dark { 0.09 } else { 0.88 }) * alpha);
        cr.set_line_width(0.8);
        let _ = cr.stroke();
    }

    // Clip inner controls smoothly to the morphing capsule width
    let _ = cr.save();
    rounded_rect(cr, cur_x, bar_y, cur_w, bar_h, bar_r);
    cr.clip();

    let bar_cy = bar_y + bar_h * 0.5;
    let slide_dx = (1.0 - eased) * if layout.dock_on_left { 10.0 } else { -10.0 };
    cr.translate(slide_dx, 0.0);

    let div_rgba = if dark {
        (1.0, 1.0, 1.0, 0.11 * alpha)
    } else {
        (0.094, 0.094, 0.106, 0.09 * alpha)
    };

    // Cross-fade Hover Controls <-> Input Divider smoothly during morph!
    let hover_icons_alpha = ((1.0 - input_eased * 1.8).clamp(0.0, 1.0)) * alpha;
    let input_div_alpha = ((input_eased - 0.25) / 0.75).clamp(0.0, 1.0) * alpha;

    if input_div_alpha > 0.01 {
        let div_x = if layout.dock_on_left {
            layout.dock_voice.x - 6.5
        } else {
            layout.dock_voice.x + layout.dock_voice.w + 6.5
        };
        cr.move_to(div_x, bar_cy - 8.0);
        cr.line_to(div_x, bar_cy + 8.0);
        cr.set_source_rgba(div_rgba.0, div_rgba.1, div_rgba.2, div_rgba.3 * (input_div_alpha / alpha.max(0.001)));
        cr.set_line_width(0.9);
        let _ = cr.stroke();
    }

    if hover_icons_alpha > 0.01 {
        let div_x = if layout.dock_on_left {
            layout.robot_rect.x - 4.5
        } else {
            layout.robot_rect.x + layout.robot_rect.w + 4.5
        };
        cr.move_to(div_x, bar_cy - 8.0);
        cr.line_to(div_x, bar_cy + 8.0);
        cr.set_source_rgba(div_rgba.0, div_rgba.1, div_rgba.2, div_rgba.3 * (hover_icons_alpha / alpha.max(0.001)));
        cr.set_line_width(0.9);
        let _ = cr.stroke();

        draw_capsule_ghost_icon(
            cr,
            layout.dock_more,
            state.hovered_hit == RobotHit::DockMore,
            state.menu_open,
            dark,
            hover_icons_alpha,
            draw_icon_more_dots,
        );
        draw_capsule_ghost_icon(
            cr,
            layout.dock_screenshot,
            state.hovered_hit == RobotHit::DockScreenshot,
            false,
            dark,
            hover_icons_alpha,
            draw_icon_crop,
        );
        draw_capsule_ghost_icon(
            cr,
            layout.dock_hub,
            state.hovered_hit == RobotHit::DockCommandHub,
            false,
            dark,
            hover_icons_alpha,
            draw_icon_chat_bubble,
        );
    }

    // Minimal Monochrome Voice Button (28x28 — soft accent ONLY when actively listening/speaking/thinking!)
    let vo = layout.dock_voice;
    let vcx = vo.x + vo.w * 0.5;
    let vcy = vo.y + vo.h * 0.5;
    let vr = vo.w * 0.5;
    let voice_hov = state.hovered_hit == RobotHit::DockVoice;

    let (bg_rgba, icon_rgb) = if state.mood == RobotMood::Speaking {
        if dark {
            ((0.078, 0.722, 0.651, if voice_hov { 0.30 } else { 0.20 }), (0.369, 0.918, 0.831))
        } else {
            ((0.051, 0.580, 0.533, if voice_hov { 0.20 } else { 0.12 }), (0.051, 0.580, 0.533))
        }
    } else if state.mood == RobotMood::Thinking {
        if dark {
            ((0.388, 0.400, 0.945, if voice_hov { 0.30 } else { 0.20 }), (0.647, 0.706, 0.988))
        } else {
            ((0.310, 0.275, 0.898, if voice_hov { 0.20 } else { 0.12 }), (0.310, 0.275, 0.898))
        }
    } else if state.voice_active {
        if dark {
            ((0.957, 0.247, 0.369, if voice_hov { 0.32 } else { 0.22 }), (0.992, 0.643, 0.686))
        } else {
            ((0.882, 0.114, 0.282, if voice_hov { 0.20 } else { 0.12 }), (0.882, 0.114, 0.282))
        }
    } else if voice_hov {
        if dark {
            ((1.0, 1.0, 1.0, 0.10), (0.98, 0.98, 0.99))
        } else {
            ((0.094, 0.094, 0.106, 0.065), (0.094, 0.094, 0.106))
        }
    } else if dark {
        ((0.0, 0.0, 0.0, 0.0), (0.631, 0.631, 0.667)) // #A1A1AA
    } else {
        ((0.0, 0.0, 0.0, 0.0), (0.322, 0.322, 0.357)) // #52525B
    };

    if bg_rgba.3 > 0.001 {
        cr.new_sub_path();
        cr.arc(vcx, vcy, vr, 0.0, 2.0 * PI);
        cr.set_source_rgba(bg_rgba.0, bg_rgba.1, bg_rgba.2, bg_rgba.3 * alpha);
        let _ = cr.fill();
    }

    if state.voice_active && state.mood != RobotMood::Speaking {
        rounded_rect(cr, vcx - 4.0, vcy - 4.0, 8.0, 8.0, 2.0);
        cr.set_source_rgba(icon_rgb.0, icon_rgb.1, icon_rgb.2, 0.96 * alpha);
        let _ = cr.fill();
    } else if state.mood == RobotMood::Speaking {
        let _ = cr.save();
        cr.translate(vcx, vcy);
        cr.scale(0.88, 0.88);
        draw_icon_speaker(cr, 0.0, 0.0, true, icon_rgb, alpha);
        let _ = cr.restore();
    } else {
        let _ = cr.save();
        cr.translate(vcx, vcy);
        cr.scale(0.80, 0.80);
        draw_icon_mic_tinted(cr, 0.0, 0.0, icon_rgb, alpha);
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
    dark: bool,
    alpha: f64,
    draw_icon: F,
) where
    F: FnOnce(&Context, f64, f64, (f64, f64, f64), f64),
{
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let r = rect.w * 0.5;

    if hovered || active {
        cr.new_sub_path();
        cr.arc(cx, cy, r, 0.0, 2.0 * PI);
        if dark {
            cr.set_source_rgba(1.0, 1.0, 1.0, (if active { 0.13 } else { 0.09 }) * alpha);
        } else {
            cr.set_source_rgba(0.094, 0.094, 0.106, (if active { 0.09 } else { 0.06 }) * alpha);
        }
        let _ = cr.fill();
    }

    let tint = if dark {
        if hovered || active {
            (0.980, 0.980, 0.988) // #FAFAFC
        } else {
            (0.631, 0.631, 0.667) // #A1A1AA
        }
    } else if hovered || active {
        (0.094, 0.094, 0.106) // #18181B
    } else {
        (0.322, 0.322, 0.357) // #52525B
    };

    let _ = cr.save();
    cr.translate(cx, cy);
    cr.scale(0.76, 0.76);
    draw_icon(cr, 0.0, 0.0, tint, alpha);
    let _ = cr.restore();
}

/// Custom-drawn Neutral Frosted Glass Right-Click Capability Card (with spring bloom animation).
fn draw_obsidian_command_menu(cr: &Context, m: &MenuLayout, state: &RobotRenderState, menu_t: f64) {
    let c = m.card;
    let r = 20.0;
    let dark = state.dark_theme;
    let eased = 1.0 - (1.0 - menu_t.clamp(0.0, 1.0)).powi(3);
    let _ = cr.save();
    if eased < 0.999 {
        let anchor_x = if state.dock_on_left { c.x + c.w } else { c.x };
        let anchor_y = c.y + c.h;
        let sc = 0.95 + 0.05 * eased;
        cr.translate(anchor_x, anchor_y + (1.0 - eased) * 10.0);
        cr.scale(sc, sc);
        cr.translate(-anchor_x, -anchor_y);
        cr.push_group();
    }

    // Soft Apple-style sheet shadow
    draw_soft_pill_shadow(cr, c.x, c.y, c.w, c.h, r, dark, 1.0);

    // Neutral frosted glass background
    let bg = cairo::LinearGradient::new(c.x, c.y, c.x, c.y + c.h);
    if dark {
        bg.add_color_stop_rgba(0.0, 0.114, 0.114, 0.129, 0.95);
        bg.add_color_stop_rgba(1.0, 0.082, 0.082, 0.094, 0.97);
    } else {
        bg.add_color_stop_rgba(0.0, 1.000, 1.000, 1.000, 0.96);
        bg.add_color_stop_rgba(1.0, 0.980, 0.980, 0.984, 0.97);
    }
    rounded_rect(cr, c.x, c.y, c.w, c.h, r);
    let _ = cr.set_source(&bg);
    let _ = cr.fill_preserve();

    // Neutral hairline border
    if dark {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.13);
    } else {
        cr.set_source_rgba(0.059, 0.090, 0.165, 0.095);
    }
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    let text_pri = if dark { (0.965, 0.965, 0.975) } else { (0.094, 0.094, 0.106) };
    let text_sec = if dark { (0.631, 0.631, 0.667) } else { (0.443, 0.443, 0.478) };

    // 1. Header: Status Dot + 小墨/小柠 + Live Telemetry + Close ✕
    let hdr_y = c.y + 19.0;
    let (dr, dg, db) = if state.human_takeover {
        (0.957, 0.247, 0.369)
    } else if !state.ws_connected {
        (0.580, 0.639, 0.722)
    } else if state.mode == ControlMode::Drive {
        (0.063, 0.725, 0.506)
    } else {
        (0.055, 0.647, 0.914)
    };
    cr.new_sub_path();
    cr.arc(c.x + 17.0, hdr_y - 3.5, 3.5, 0.0, 2.0 * PI);
    cr.set_source_rgba(dr, dg, db, 0.95);
    let _ = cr.fill();

    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Bold);
    cr.set_font_size(12.2);
    cr.set_source_rgba(text_pri.0, text_pri.1, text_pri.2, 0.98);
    let title = if state.persona_girl { "小柠 · Astmora" } else { "小墨 · Astmora" };
    draw_left_text(cr, c.x + 26.0, hdr_y, title);

    cr.select_font_face("Monospace", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(9.4);
    cr.set_source_rgba(text_sec.0, text_sec.1, text_sec.2, 0.95);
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
            10.5,
        );
        if dark {
            cr.set_source_rgba(1.0, 1.0, 1.0, if mon_hov { 0.15 } else { 0.08 });
        } else {
            cr.set_source_rgba(0.094, 0.094, 0.106, if mon_hov { 0.10 } else { 0.05 });
        }
        let _ = cr.fill();
        cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Bold);
        cr.set_font_size(9.5);
        cr.set_source_rgba(text_pri.0, text_pri.1, text_pri.2, 0.92);
        draw_centered_text(
            cr,
            m.switch_mon_btn.x + m.switch_mon_btn.w * 0.5,
            m.switch_mon_btn.y + 14.0,
            "换屏",
        );
    }

    // Close button
    let close_hov = state.hovered_hit == RobotHit::MenuClose;
    if close_hov {
        rounded_rect(cr, m.close_btn.x, m.close_btn.y, m.close_btn.w, m.close_btn.h, 10.5);
        if dark {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.12);
        } else {
            cr.set_source_rgba(0.094, 0.094, 0.106, 0.07);
        }
        let _ = cr.fill();
    }
    let ccx = m.close_btn.x + m.close_btn.w * 0.5;
    let ccy = m.close_btn.y + m.close_btn.h * 0.5;
    cr.set_source_rgba(
        text_sec.0,
        text_sec.1,
        text_sec.2,
        if close_hov { 1.0 } else { 0.82 },
    );
    cr.set_line_width(1.35);
    cr.move_to(ccx - 3.5, ccy - 3.5);
    cr.line_to(ccx + 3.5, ccy + 3.5);
    cr.move_to(ccx + 3.5, ccy - 3.5);
    cr.line_to(ccx - 3.5, ccy + 3.5);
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

    // 3. Mode Segmented Control: 隔离屏 | 物理主屏 (Clean iOS Segmented Pill)
    let seg_x = m.mode_bg.x - 2.0;
    let seg_y = m.mode_bg.y - 2.0;
    let seg_w = (m.mode_drive.x + m.mode_drive.w) - seg_x + 2.0;
    let seg_h = m.mode_bg.h + 4.0;
    rounded_rect(cr, seg_x, seg_y, seg_w, seg_h, 10.0);
    if dark {
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.34);
    } else {
        cr.set_source_rgba(0.094, 0.094, 0.106, 0.055);
    }
    let _ = cr.fill();

    draw_mode_segment(
        cr,
        m.mode_bg,
        state.mode == ControlMode::Background,
        state.hovered_hit == RobotHit::MenuModeBackground,
        dark,
        (0.055, 0.647, 0.914),
        "隔离屏模式",
    );
    draw_mode_segment(
        cr,
        m.mode_drive,
        state.mode == ControlMode::Drive,
        state.hovered_hit == RobotHit::MenuModeDrive,
        dark,
        (0.063, 0.725, 0.506),
        "物理主屏",
    );

    // 4. 2×2 Core Action Tiles
    draw_menu_tile(
        cr,
        m.tile_workbench,
        state.hovered_hit == RobotHit::MenuOpenWorkbench,
        false,
        dark,
        "工作台",
        draw_icon_grid,
    );
    draw_menu_tile(
        cr,
        m.tile_hub,
        state.hovered_hit == RobotHit::MenuCommandHub,
        false,
        dark,
        "展开对话",
        draw_icon_chat_bubble,
    );
    draw_menu_tile(
        cr,
        m.tile_screenshot,
        state.hovered_hit == RobotHit::MenuScreenshot,
        false,
        dark,
        "区域截图",
        draw_icon_crop,
    );
    draw_menu_tile(
        cr,
        m.tile_pip,
        state.hovered_hit == RobotHit::MenuTogglePip,
        state.pip_open,
        dark,
        if state.pip_open { "收起屏窗" } else { "屏幕小窗" },
        draw_icon_monitor,
    );

    // 5. Inline Voice & Duty Toggles (with clean iOS-style switch pills)
    draw_menu_toggle_row(
        cr,
        m.row_tts,
        state.hovered_hit == RobotHit::MenuToggleTts,
        dark,
        "语音播报",
        state.tts_enabled,
    );
    draw_menu_toggle_row(
        cr,
        m.row_continuous,
        state.hovered_hit == RobotHit::MenuToggleContinuous,
        dark,
        "连续语音对话",
        state.continuous_mode,
    );
    draw_menu_toggle_row(
        cr,
        m.row_wake,
        state.hovered_hit == RobotHit::MenuToggleWake,
        dark,
        "语音唤醒 · Astmora",
        state.wake_enabled,
    );
    draw_menu_toggle_row(
        cr,
        m.row_proactive,
        state.hovered_hit == RobotHit::MenuToggleProactive,
        dark,
        "主动值守对话",
        state.proactive_enabled,
    );

    // Boy / Girl Persona Switch Row
    let per_hov = state.hovered_hit == RobotHit::MenuTogglePersona;
    if per_hov {
        rounded_rect(cr, m.row_persona.x, m.row_persona.y, m.row_persona.w, m.row_persona.h, 8.0);
        if dark {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
        } else {
            cr.set_source_rgba(0.094, 0.094, 0.106, 0.05);
        }
        let _ = cr.fill();
    }
    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(10.5);
    cr.set_source_rgba(text_pri.0, text_pri.1, text_pri.2, 0.90);
    draw_left_text(cr, m.row_persona.x + 6.0, m.row_persona.y + m.row_persona.h * 0.5 + 3.6, "伴侣形象");
    let per_badge = if state.persona_girl { "小柠 · 女款" } else { "小墨 · 男款" };
    let pill_w = 68.0;
    let pill_h = 17.0;
    let pill_x = m.row_persona.x + m.row_persona.w - pill_w - 4.0;
    let pill_y = m.row_persona.y + (m.row_persona.h - pill_h) * 0.5;
    rounded_rect(cr, pill_x, pill_y, pill_w, pill_h, pill_h * 0.5);
    if dark {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
    } else {
        cr.set_source_rgba(0.094, 0.094, 0.106, 0.065);
    }
    let _ = cr.fill();
    cr.set_font_size(9.6);
    cr.set_source_rgba(text_pri.0, text_pri.1, text_pri.2, 0.92);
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
        dark,
        "可爱机器人拟声",
        state.sfx_enabled,
    );

    // Target Device Cycle Row
    let dev_hov = state.hovered_hit == RobotHit::MenuCycleDevice;
    if dev_hov {
        rounded_rect(cr, m.row_device.x, m.row_device.y, m.row_device.w, m.row_device.h, 8.0);
        if dark {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
        } else {
            cr.set_source_rgba(0.094, 0.094, 0.106, 0.05);
        }
        let _ = cr.fill();
    }
    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(10.5);
    cr.set_source_rgba(text_pri.0, text_pri.1, text_pri.2, 0.90);
    draw_left_text(cr, m.row_device.x + 6.0, m.row_device.y + m.row_device.h * 0.5 + 3.6, "目标设备");

    let dev_badge = truncate_chars(&state.device_label, 11);
    cr.set_font_size(10.0);
    cr.set_source_rgba(text_sec.0, text_sec.1, text_sec.2, 0.95);
    let chevron_space = if state.device_count > 1 { 12.0 } else { 0.0 };
    if let Ok(ext) = cr.text_extents(&dev_badge) {
        let tx = m.row_device.x + m.row_device.w - ext.width() - 6.0 - chevron_space;
        draw_left_text(cr, tx, m.row_device.y + m.row_device.h * 0.5 + 3.5, &dev_badge);
    }
    if state.device_count > 1 {
        let cx = m.row_device.x + m.row_device.w - 9.0;
        let cy = m.row_device.y + m.row_device.h * 0.5;
        cr.set_source_rgba(text_sec.0, text_sec.1, text_sec.2, 0.85);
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
    if dark {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.09);
    } else {
        cr.set_source_rgba(0.094, 0.094, 0.106, 0.08);
    }
    cr.set_line_width(0.8);
    let _ = cr.stroke();

    // 6. Compact Footer Action Strip: 急停 | 休眠 | 收起 | 退出
    draw_footer_pill(
        cr,
        m.btn_stop,
        state.hovered_hit == RobotHit::MenuEmergencyStop,
        dark,
        true,
        "急停",
    );
    draw_footer_pill(
        cr,
        m.btn_sleep,
        state.hovered_hit == RobotHit::MenuToggleSleep,
        dark,
        false,
        if state.sleeping { "唤醒" } else { "休眠" },
    );
    draw_footer_pill(
        cr,
        m.btn_hide,
        state.hovered_hit == RobotHit::MenuHide,
        dark,
        false,
        "收起",
    );
    draw_footer_pill(
        cr,
        m.btn_quit,
        state.hovered_hit == RobotHit::MenuQuit,
        dark,
        false,
        "退出",
    );

    if eased < 0.999 {
        let pat = cr.pop_group();
        if let Ok(pat) = pat {
            let _ = cr.set_source(&pat);
            let _ = cr.paint_with_alpha(eased);
        }
    }
    let _ = cr.restore();
}

#[allow(clippy::too_many_arguments)]
fn draw_mode_segment(
    cr: &Context,
    rect: RectF,
    selected: bool,
    hovered: bool,
    dark: bool,
    dot_accent: (f64, f64, f64),
    label: &str,
) {
    if selected {
        rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, 8.0);
        if dark {
            cr.set_source_rgba(0.20, 0.20, 0.22, 0.96);
        } else {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.98);
        }
        let _ = cr.fill_preserve();
        if dark {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
        } else {
            cr.set_source_rgba(0.059, 0.090, 0.165, 0.08);
        }
        cr.set_line_width(0.75);
        let _ = cr.stroke();
    } else if hovered {
        rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, 8.0);
        if dark {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.06);
        } else {
            cr.set_source_rgba(0.094, 0.094, 0.106, 0.04);
        }
        let _ = cr.fill();
    }

    cr.select_font_face(
        "Noto Sans CJK SC",
        FontSlant::Normal,
        if selected { FontWeight::Bold } else { FontWeight::Normal },
    );
    cr.set_font_size(10.4);
    let tw = cr.text_extents(label).map(|e| e.width()).unwrap_or(44.0);
    let dot_r = 2.6;
    let total_w = dot_r * 2.0 + 5.0 + tw;
    let start_x = rect.x + (rect.w - total_w) * 0.5;
    let cy = rect.y + rect.h * 0.5;

    cr.new_sub_path();
    cr.arc(start_x + dot_r, cy, dot_r, 0.0, 2.0 * PI);
    if selected {
        cr.set_source_rgba(dot_accent.0, dot_accent.1, dot_accent.2, 0.95);
    } else if dark {
        cr.set_source_rgba(0.44, 0.44, 0.48, 0.8);
    } else {
        cr.set_source_rgba(0.75, 0.75, 0.78, 0.9);
    }
    let _ = cr.fill();

    if dark {
        cr.set_source_rgba(0.96, 0.96, 0.98, if selected { 0.98 } else { 0.62 });
    } else {
        cr.set_source_rgba(0.094, 0.094, 0.106, if selected { 0.95 } else { 0.55 });
    }
    draw_left_text(cr, start_x + dot_r * 2.0 + 5.0, cy + 3.6, label);
}

fn draw_menu_tile<F>(
    cr: &Context,
    rect: RectF,
    hovered: bool,
    active: bool,
    dark: bool,
    label: &str,
    draw_icon: F,
) where
    F: FnOnce(&Context, f64, f64, (f64, f64, f64), f64),
{
    rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, 10.5);
    if dark {
        cr.set_source_rgba(1.0, 1.0, 1.0, if active || hovered { 0.11 } else { 0.05 });
        let _ = cr.fill_preserve();
        cr.set_source_rgba(1.0, 1.0, 1.0, if active || hovered { 0.18 } else { 0.08 });
    } else {
        cr.set_source_rgba(0.094, 0.094, 0.106, if active || hovered { 0.075 } else { 0.035 });
        let _ = cr.fill_preserve();
        cr.set_source_rgba(0.094, 0.094, 0.106, if active || hovered { 0.12 } else { 0.065 });
    }
    cr.set_line_width(0.8);
    let _ = cr.stroke();

    let icon_rgb = if dark {
        if hovered || active { (0.97, 0.97, 0.98) } else { (0.68, 0.68, 0.72) }
    } else if hovered || active {
        (0.094, 0.094, 0.106)
    } else {
        (0.38, 0.38, 0.42)
    };
    let icon_cx = rect.x + 17.5;
    let cy = rect.y + rect.h * 0.5;
    let _ = cr.save();
    cr.translate(icon_cx, cy);
    cr.scale(0.80, 0.80);
    draw_icon(cr, 0.0, 0.0, icon_rgb, 1.0);
    let _ = cr.restore();

    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(11.0);
    if dark {
        cr.set_source_rgba(0.95, 0.95, 0.97, if hovered || active { 0.98 } else { 0.86 });
    } else {
        cr.set_source_rgba(0.094, 0.094, 0.106, if hovered || active { 0.98 } else { 0.84 });
    }
    draw_left_text(cr, rect.x + 31.0, cy + 4.0, label);
}

fn draw_menu_toggle_row(
    cr: &Context,
    rect: RectF,
    hovered: bool,
    dark: bool,
    label: &str,
    checked: bool,
) {
    if hovered {
        rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, 8.0);
        if dark {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.075);
        } else {
            cr.set_source_rgba(0.094, 0.094, 0.106, 0.05);
        }
        let _ = cr.fill();
    }
    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(10.5);
    if dark {
        cr.set_source_rgba(0.92, 0.92, 0.95, if hovered { 0.98 } else { 0.88 });
    } else {
        cr.set_source_rgba(0.094, 0.094, 0.106, if hovered { 0.98 } else { 0.84 });
    }
    draw_left_text(cr, rect.x + 6.0, rect.y + rect.h * 0.5 + 3.6, label);

    // Clean iOS-style switch pill (Apple emerald green when ON, neutral grey when OFF)
    let sw_w = 27.0;
    let sw_h = 14.0;
    let sw_x = rect.x + rect.w - sw_w - 5.0;
    let sw_y = rect.y + (rect.h - sw_h) * 0.5;
    rounded_rect(cr, sw_x, sw_y, sw_w, sw_h, sw_h * 0.5);
    if checked {
        cr.set_source_rgba(0.063, 0.725, 0.506, 0.92);
    } else if dark {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.16);
    } else {
        cr.set_source_rgba(0.094, 0.094, 0.106, 0.16);
    }
    let _ = cr.fill();

    let knob_r = 5.4;
    let knob_cx = if checked {
        sw_x + sw_w - knob_r - 2.0
    } else {
        sw_x + knob_r + 2.0
    };
    cr.new_sub_path();
    cr.arc(knob_cx, sw_y + sw_h * 0.5, knob_r, 0.0, 2.0 * PI);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.98);
    let _ = cr.fill();
}

fn draw_footer_pill(
    cr: &Context,
    rect: RectF,
    hovered: bool,
    dark: bool,
    danger: bool,
    label: &str,
) {
    rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, 8.0);
    if danger {
        if dark {
            cr.set_source_rgba(0.957, 0.247, 0.369, if hovered { 0.30 } else { 0.18 });
        } else {
            cr.set_source_rgba(0.882, 0.114, 0.282, if hovered { 0.18 } else { 0.10 });
        }
        let _ = cr.fill();
    } else if hovered {
        if dark {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
        } else {
            cr.set_source_rgba(0.094, 0.094, 0.106, 0.065);
        }
        let _ = cr.fill();
    }

    cr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(10.5);
    if danger {
        if dark {
            cr.set_source_rgba(0.992, 0.643, 0.686, 0.98);
        } else {
            cr.set_source_rgba(0.882, 0.114, 0.282, 0.96);
        }
    } else if dark {
        cr.set_source_rgba(0.76, 0.76, 0.80, if hovered { 0.98 } else { 0.84 });
    } else {
        cr.set_source_rgba(0.32, 0.32, 0.36, if hovered { 0.98 } else { 0.84 });
    }
    draw_centered_text(cr, rect.x + rect.w * 0.5, rect.y + rect.h * 0.5 + 3.6, label);
}

// --- Crisp Monochrome Vector Icons (Auto Light/Dark Tint) ---

#[allow(dead_code)]
fn draw_icon_sparkle(cr: &Context, cx: f64, cy: f64, tint: (f64, f64, f64), alpha: f64) {
    cr.move_to(cx, cy - 7.5);
    cr.line_to(cx + 2.0, cy - 2.0);
    cr.line_to(cx + 7.5, cy);
    cr.line_to(cx + 2.0, cy + 2.0);
    cr.line_to(cx, cy + 7.5);
    cr.line_to(cx - 2.0, cy + 2.0);
    cr.line_to(cx - 7.5, cy);
    cr.line_to(cx - 2.0, cy - 2.0);
    cr.close_path();
    cr.set_source_rgba(tint.0, tint.1, tint.2, alpha);
    let _ = cr.fill();
}

fn draw_icon_grid(cr: &Context, cx: f64, cy: f64, tint: (f64, f64, f64), alpha: f64) {
    cr.set_source_rgba(tint.0, tint.1, tint.2, alpha);
    cr.set_line_width(1.5);
    for (dx, dy) in [(-6.2, -6.2), (1.0, -6.2), (-6.2, 1.0), (1.0, 1.0)] {
        rounded_rect(cr, cx + dx, cy + dy, 5.2, 5.2, 1.4);
        let _ = cr.stroke();
    }
}

fn draw_icon_chat_bubble(cr: &Context, cx: f64, cy: f64, tint: (f64, f64, f64), alpha: f64) {
    cr.set_source_rgba(tint.0, tint.1, tint.2, alpha);
    cr.set_line_width(1.6);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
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

fn draw_icon_crop(cr: &Context, cx: f64, cy: f64, tint: (f64, f64, f64), alpha: f64) {
    cr.set_source_rgba(tint.0, tint.1, tint.2, alpha);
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
fn draw_icon_infinity(cr: &Context, cx: f64, cy: f64, tint: (f64, f64, f64), alpha: f64) {
    cr.set_source_rgba(tint.0, tint.1, tint.2, alpha);
    cr.set_line_width(1.75);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    cr.new_sub_path();
    cr.move_to(cx, cy);
    cr.curve_to(cx + 2.4, cy - 4.8, cx + 8.0, cy - 4.8, cx + 8.0, cy);
    cr.curve_to(cx + 8.0, cy + 4.8, cx + 2.4, cy + 4.8, cx, cy);
    cr.curve_to(cx - 2.4, cy - 4.8, cx - 8.0, cy - 4.8, cx - 8.0, cy);
    cr.curve_to(cx - 8.0, cy + 4.8, cx - 2.4, cy + 4.8, cx, cy);
    let _ = cr.stroke();
}

fn draw_icon_monitor(cr: &Context, cx: f64, cy: f64, tint: (f64, f64, f64), alpha: f64) {
    cr.set_source_rgba(tint.0, tint.1, tint.2, alpha);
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

fn draw_icon_mic_tinted(cr: &Context, cx: f64, cy: f64, tint: (f64, f64, f64), alpha: f64) {
    cr.set_source_rgba(tint.0, tint.1, tint.2, alpha);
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

#[allow(dead_code)]
fn draw_icon_zap(cr: &Context, cx: f64, cy: f64, tint: (f64, f64, f64), alpha: f64) {
    cr.set_source_rgba(tint.0, tint.1, tint.2, alpha);
    cr.set_line_width(1.65);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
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

fn draw_icon_more_dots(cr: &Context, cx: f64, cy: f64, tint: (f64, f64, f64), alpha: f64) {
    cr.set_source_rgba(tint.0, tint.1, tint.2, alpha);
    for dx in [-5.4, 0.0, 5.4] {
        cr.new_sub_path();
        cr.arc(cx + dx, cy, 1.55, 0.0, 2.0 * PI);
        let _ = cr.fill();
    }
}

/// Renders the Framed 36x36 Circular Studio Medallion + Centered 30x30 Living Ceramic Robot Head!
/// - Idle (`capsule_t ≈ 0`): sits inside a sleek 44x44 circular Ceramic/Charcoal frosted shell.
/// - Capsule Open (`capsule_t → 1`): outer 44px ring melts seamlessly into the 44px capsule;
///   the inner 36x36 circular medallion keeps antenna & neck neatly enclosed — NEVER pokes out!
fn draw_unified_ceramic_robot(cr: &Context, rect: &RectF, state: &RobotRenderState, capsule_t: f64) {
    let dark = state.dark_theme;
    let (ar, ag, ab) = if state.persona_girl
        && matches!(
            state.mood,
            RobotMood::Background | RobotMood::Guide | RobotMood::Drive | RobotMood::Listening
        )
    {
        (0.984, 0.443, 0.522) // #FB7185 sakura-pink
    } else {
        mood_color(state.mood)
    };
    let click = state.click_t.clamp(0.0, 1.0);
    let lvl = state.voice_level.clamp(0.0, 1.0);
    let is_stopped = state.mood == RobotMood::Stopped;
    let is_confirm = state.mood == RobotMood::Confirm;
    let is_listening = state.mood == RobotMood::Listening;
    let is_thinking = state.mood == RobotMood::Thinking;
    let is_speaking = state.mood == RobotMood::Speaking;
    let is_voice_active = is_listening || is_speaking;
    let is_alert_or_active = is_voice_active || is_thinking || is_confirm || is_stopped;

    let rcx = rect.x + rect.w * 0.5;
    let rcy = rect.y + rect.h * 0.5;
    let outer_r = rect.w * 0.5 + 4.0; // 22.0px radius = 44x44 idle circle!
    let med_r = rect.w * 0.5;         // 18.0px radius = 36x36 studio medallion!

    // 1. Standalone 44x44 Circular Frosted Shell in Idle (melts seamlessly into the 44px capsule!)
    let solo_alpha = (1.0 - capsule_t * 1.4).clamp(0.0, 1.0);
    if solo_alpha > 0.01 {
        draw_soft_pill_shadow(
            cr,
            rcx - outer_r,
            rcy - outer_r,
            outer_r * 2.0,
            outer_r * 2.0,
            outer_r,
            dark,
            solo_alpha,
        );
        let pbg = cairo::LinearGradient::new(rcx, rcy - outer_r, rcx, rcy + outer_r);
        if dark {
            pbg.add_color_stop_rgba(0.0, 0.114, 0.114, 0.129, 0.92 * solo_alpha);
            pbg.add_color_stop_rgba(1.0, 0.082, 0.082, 0.094, 0.95 * solo_alpha);
        } else {
            pbg.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.94 * solo_alpha);
            pbg.add_color_stop_rgba(1.0, 0.980, 0.980, 0.984, 0.97 * solo_alpha);
        }
        cr.new_sub_path();
        cr.arc(rcx, rcy, outer_r, 0.0, 2.0 * PI);
        let _ = cr.set_source(&pbg);
        let _ = cr.fill_preserve();

        if dark {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.13 * solo_alpha);
        } else {
            cr.set_source_rgba(0.059, 0.090, 0.165, 0.095 * solo_alpha);
        }
        cr.set_line_width(1.0);
        let _ = cr.stroke();
    }

    // 2. Subtle Acoustic / Alert Pulse Ring (ONLY when actively speaking/listening/thinking/confirming)
    if is_alert_or_active || click > 0.02 {
        let pulse_r = med_r + 1.8 + lvl * 2.0 + (state.phase * 2.4).sin().abs() * 0.9;
        cr.new_sub_path();
        cr.arc(rcx, rcy, pulse_r, 0.0, 2.0 * PI);
        cr.set_source_rgba(ar, ag, ab, 0.55 + lvl * 0.25);
        cr.set_line_width(1.3);
        let _ = cr.stroke();
    }

    // 3. Circular Studio Medallion Disc (36x36) with Circular Clip
    let click_scale = if click > 0.01 { 1.0 - 0.045 * click } else { 1.0 };
    let _ = cr.save();
    cr.translate(rcx, rcy);
    cr.scale(click_scale, click_scale);

    let disc = cairo::LinearGradient::new(0.0, -med_r, 0.0, med_r);
    if dark {
        disc.add_color_stop_rgba(0.0, 0.188, 0.188, 0.208, 0.95); // #303035
        disc.add_color_stop_rgba(1.0, 0.129, 0.129, 0.145, 0.98); // #212125
    } else {
        disc.add_color_stop_rgba(0.0, 0.957, 0.957, 0.961, 0.98); // #F4F4F5
        disc.add_color_stop_rgba(1.0, 0.894, 0.894, 0.906, 0.98); // #E4E4E7
    }
    cr.new_sub_path();
    cr.arc(0.0, 0.0, med_r, 0.0, 2.0 * PI);
    let _ = cr.set_source(&disc);
    let _ = cr.fill();

    // Clip robot head cleanly inside the circular studio medallion!
    let _ = cr.save();
    cr.new_sub_path();
    cr.arc(0.0, 0.0, med_r - 0.4, 0.0, 2.0 * PI);
    cr.clip();

    let head_s = 30.0;
    let bob_y = if is_stopped {
        0.0
    } else {
        (state.phase * 1.15).sin() * 0.55
    };
    cr.translate(-head_s * 0.5, -head_s * 0.5 + bob_y);

    let painted = with_scaled_robot_surface(state.persona_girl, head_s, head_s, |surf| {
        let sw = surf.width() as f64;
        let sh = surf.height() as f64;
        if sw > 1.0 && sh > 1.0 {
            let _ = cr.save();
            cr.scale(head_s / sw, head_s / sh);
            let _ = cr.set_source_surface(surf, 0.0, 0.0);
            cr.source().set_filter(cairo::Filter::Bilinear);
            let _ = cr.paint();
            let _ = cr.restore();
        }
    });
    if !painted {
        rounded_rect(cr, head_s * 0.12, head_s * 0.14, head_s * 0.76, head_s * 0.72, head_s * 0.34);
        cr.set_source_rgb(0.92, 0.94, 0.97);
        let _ = cr.fill();
    }

    // Pixel-Locked 60fps Volumetric OLED Visor HUD
    let (v_cx_f, v_cy_f, v_w_f, v_h_f) = if state.persona_girl {
        (GIRL_VISOR_CX_FRAC, GIRL_VISOR_CY_FRAC, GIRL_VISOR_W_FRAC, GIRL_VISOR_H_FRAC)
    } else {
        (BOY_VISOR_CX_FRAC, BOY_VISOR_CY_FRAC, BOY_VISOR_W_FRAC, BOY_VISOR_H_FRAC)
    };
    draw_atlas_optical_visor(
        cr,
        head_s * v_cx_f,
        head_s * v_cy_f,
        head_s * v_w_f,
        head_s * v_h_f,
        state,
        (ar, ag, ab),
        lvl,
        1.0,
    );
    let _ = cr.restore();

    // Subtle hairline ring framing the circular studio medallion
    cr.new_sub_path();
    cr.arc(0.0, 0.0, med_r, 0.0, 2.0 * PI);
    if dark {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.13);
    } else {
        cr.set_source_rgba(0.059, 0.090, 0.165, 0.09);
    }
    cr.set_line_width(0.85);
    let _ = cr.stroke();
    let _ = cr.restore();

    // 4. Minimal Mode / Live Status Micro-Dot — neatly tucked INSIDE the 44px capsule curve!
    let (dr, dg, db) = if state.human_takeover || is_stopped {
        (0.957, 0.247, 0.369)
    } else if is_confirm {
        (0.961, 0.620, 0.043)
    } else if !state.ws_connected {
        (0.631, 0.631, 0.667)
    } else if state.mode == ControlMode::Drive {
        (0.063, 0.725, 0.506) // emerald #10B981
    } else {
        (0.055, 0.647, 0.914) // sky #0EA5E9
    };
    let dx = rcx + med_r * 0.64;
    let dy = rcy + med_r * 0.64;
    cr.new_sub_path();
    cr.arc(dx, dy, 4.1, 0.0, 2.0 * PI);
    if dark {
        cr.set_source_rgba(0.094, 0.094, 0.106, 0.98);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.98);
    }
    let _ = cr.fill();
    cr.new_sub_path();
    cr.arc(dx, dy, 2.8, 0.0, 2.0 * PI);
    cr.set_source_rgba(dr, dg, db, 0.98);
    let _ = cr.fill();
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
        assert!(layout_r.wing_input_pill.x > layout_r.dock_voice.x + layout_r.dock_voice.w);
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

        // Verify precise hit-testing on hover capsule, morphed command pill, and above-capsule menu
        assert_eq!(
            layout_l.hit_test(layout_l.dock_hub.x + 14.0, layout_l.dock_hub.y + 14.0, 1.0, false),
            RobotHit::DockCommandHub
        );
        assert_eq!(
            layout_l.hit_test(layout_l.dock_voice.x + 14.0, layout_l.dock_voice.y + 14.0, 1.0, false),
            RobotHit::DockVoice
        );
        assert_eq!(
            layout_l.hit_test(layout_l.dock_more.x + 14.0, layout_l.dock_more.y + 14.0, 1.0, false),
            RobotHit::DockMore
        );
        // When morphed into input mode, hover icons disappear and do not steal composer clicks
        assert_eq!(
            layout_l.hit_test_ex(layout_l.dock_more.x + 14.0, layout_l.dock_more.y + 14.0, 1.0, false, true),
            RobotHit::DockBody
        );
        assert_eq!(
            layout_l.hit_test_ex(layout_l.dock_voice.x + 14.0, layout_l.dock_voice.y + 14.0, 1.0, false, true),
            RobotHit::DockVoice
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

        // (title, light_backdrop, state, extra)
        let cases: [(&str, bool, RobotRenderState, Option<&str>); 6] = [
            (
                "1. 浅色桌面 · 待机态（44px 陶瓷圆徽章，零阴影裁切）",
                true,
                RobotRenderState {
                    dark_theme: false,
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
                "2. 浅色桌面 · 悬停态（181px 极简四图标毛玻璃胶囊）",
                true,
                RobotRenderState {
                    dark_theme: false,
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
                "3. 浅色桌面 · 输入态（变形为 Raycast 纯净命令条）",
                true,
                RobotRenderState {
                    dark_theme: false,
                    mood: RobotMood::Drive,
                    mode: ControlMode::Drive,
                    phase: 1.8,
                    gaze_x: -0.8,
                    gaze_y: 0.0,
                    hover_t: 1.0,
                    dock_open: 1.0,
                    keyboard_mode: true,
                    metrics: sample_metrics,
                    ..Default::default()
                },
                Some("INPUT_MOCK"),
            ),
            (
                "4. 深色桌面 · 悬停态（纯中性炭黑毛玻璃，无霓虹蓝边）",
                false,
                RobotRenderState {
                    dark_theme: true,
                    mood: RobotMood::Drive,
                    mode: ControlMode::Drive,
                    phase: 1.6,
                    gaze_x: -0.5,
                    gaze_y: -0.1,
                    hover_t: 1.0,
                    dock_open: 1.0,
                    hovered_hit: RobotHit::DockVoice,
                    metrics: sample_metrics,
                    ..Default::default()
                },
                None,
            ),
            (
                "5. 深色桌面 · 输入态 + 语音聆听态（纯净命令条）",
                false,
                RobotRenderState {
                    dark_theme: true,
                    mood: RobotMood::Listening,
                    mode: ControlMode::Drive,
                    phase: 2.4,
                    voice_level: 0.65,
                    hover_t: 1.0,
                    dock_open: 1.0,
                    voice_active: true,
                    keyboard_mode: true,
                    metrics: sample_metrics,
                    ..Default::default()
                },
                Some("INPUT_MOCK"),
            ),
            (
                "6. 浅色桌面 · 女款猫耳小柠 + 浅色磨砂能力面板",
                true,
                RobotRenderState {
                    dark_theme: false,
                    mood: RobotMood::Background,
                    mode: ControlMode::Background,
                    persona_girl: true,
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
        ];

        let surface = ImageSurface::create(cairo::Format::ARgb32, ROBOT_CANVAS_W, ROBOT_CANVAS_H).unwrap();
        let cr = Context::new(&surface).unwrap();
        for (_, _, state, _) in &cases {
            draw_astmora_robot(&cr, ROBOT_CANVAS_W as f64, ROBOT_CANVAS_H as f64, state);
            cr.status().expect("cairo draw status ok");
        }

        if let Ok(out_path) = std::env::var("ASTMORA_PET_STATES_PREVIEW_PNG") {
            let cols = 2;
            let rows = 3;
            let cell_w = ROBOT_CANVAS_W + 40;
            let cell_h = ROBOT_CANVAS_H + 54;
            let sheet =
                ImageSurface::create(cairo::Format::ARgb32, cols * cell_w, rows * cell_h).unwrap();
            let scr = Context::new(&sheet).unwrap();
            scr.set_source_rgb(0.925, 0.933, 0.949);
            let _ = scr.paint();

            for (i, (title, light_bg, state, extra)) in cases.iter().enumerate() {
                let col = (i as i32) % cols;
                let row = (i as i32) / cols;
                let ox = (col * cell_w + 20) as f64;
                let oy = (row * cell_h + 14) as f64;

                // Realistic Light App Window (like user's screenshot!) or Dark Wallpaper/IDE
                rounded_rect(
                    &scr,
                    ox,
                    oy,
                    ROBOT_CANVAS_W as f64,
                    ROBOT_CANVAS_H as f64,
                    16.0,
                );
                if *light_bg {
                    // Clean white web app window + split dark-teal wallpaper on right edge (mirrors user's real screenshot!)
                    scr.set_source_rgb(0.976, 0.980, 0.988);
                    let _ = scr.fill();

                    let _ = scr.save();
                    rounded_rect(&scr, ox, oy, ROBOT_CANVAS_W as f64, ROBOT_CANVAS_H as f64, 16.0);
                    scr.clip();

                    // Right-side wallpaper slice to test light/dark edge crossover just like user's screenshot!
                    let split_x = ox + ROBOT_CANVAS_W as f64 * 0.64;
                    let wall = cairo::LinearGradient::new(split_x, oy, ox + ROBOT_CANVAS_W as f64, oy + ROBOT_CANVAS_H as f64);
                    wall.add_color_stop_rgb(0.0, 0.055, 0.165, 0.185);
                    wall.add_color_stop_rgb(1.0, 0.040, 0.115, 0.135);
                    scr.rectangle(split_x, oy, ROBOT_CANVAS_W as f64 * 0.36, ROBOT_CANVAS_H as f64);
                    let _ = scr.set_source(&wall);
                    let _ = scr.fill();

                    // Subtle white app card & input outline on left side
                    rounded_rect(&scr, ox + 16.0, oy + 24.0, split_x - ox - 30.0, ROBOT_CANVAS_H as f64 - 48.0, 12.0);
                    scr.set_source_rgb(1.0, 1.0, 1.0);
                    let _ = scr.fill_preserve();
                    scr.set_source_rgba(0.059, 0.090, 0.165, 0.08);
                    scr.set_line_width(1.0);
                    let _ = scr.stroke();

                    scr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
                    scr.set_font_size(12.0);
                    for (li, txt) in [
                        "项目工作台 · 文档编辑区",
                        "浅色窗口与深色桌面交界处实景预览",
                        "胶囊外圈保持 24px 阴影安全边距",
                        "零灰色矩形裁切 · 零霓虹杂色边框",
                    ]
                    .iter()
                    .enumerate()
                    {
                        scr.set_source_rgba(0.28, 0.32, 0.38, 0.72);
                        draw_left_text(&scr, ox + 32.0, oy + 72.0 + (li as f64) * 32.0, txt);
                    }
                    let _ = scr.restore();
                } else {
                    let wall = cairo::LinearGradient::new(ox, oy, ox + ROBOT_CANVAS_W as f64, oy + ROBOT_CANVAS_H as f64);
                    wall.add_color_stop_rgb(0.0, 0.082, 0.094, 0.114);
                    wall.add_color_stop_rgb(1.0, 0.055, 0.110, 0.125);
                    let _ = scr.set_source(&wall);
                    let _ = scr.fill();

                    scr.select_font_face("Monospace", FontSlant::Normal, FontWeight::Normal);
                    scr.set_font_size(11.5);
                    for (li, line) in [
                        "  K ChatBoardSheet.kt          +49  -38",
                        "  K GroupChatUi.kt            +255 -330",
                        "  K MobileAppHostServer.kt    +677   -0",
                        "  K WorkbenchApi.kt            +58   -0",
                        "  K WorkbenchApps.kt         +1.5k   -0",
                        "  K WorkbenchDesignSystem.kt  +420   -0",
                    ]
                    .iter()
                    .enumerate()
                    {
                        scr.set_source_rgba(0.76, 0.80, 0.86, 0.50);
                        draw_left_text(&scr, ox + 20.0, oy + 58.0 + (li as f64) * 34.0, line);
                    }
                }

                // Frame outline
                rounded_rect(&scr, ox, oy, ROBOT_CANVAS_W as f64, ROBOT_CANVAS_H as f64, 16.0);
                scr.set_source_rgba(0.059, 0.090, 0.165, 0.12);
                scr.set_line_width(1.0);
                let _ = scr.stroke();

                let tile =
                    ImageSurface::create(cairo::Format::ARgb32, ROBOT_CANVAS_W, ROBOT_CANVAS_H).unwrap();
                let tcr = Context::new(&tile).unwrap();
                draw_astmora_robot(&tcr, ROBOT_CANVAS_W as f64, ROBOT_CANVAS_H as f64, state);

                let layout = RobotLayout::for_canvas_with_confirm(
                    ROBOT_CANVAS_W as f64,
                    ROBOT_CANVAS_H as f64,
                    state.dock_on_left,
                    false,
                );
                if extra == &Some("INPUT_MOCK") {
                    let ip = layout.wing_input_pill;
                    let cy = ip.y + ip.h * 0.5;
                    let dark = state.dark_theme;
                    // Minimal borderless close X
                    tcr.set_source_rgba(
                        if dark { 0.65 } else { 0.38 },
                        if dark { 0.65 } else { 0.38 },
                        if dark { 0.70 } else { 0.42 },
                        0.90,
                    );
                    tcr.set_line_width(1.4);
                    tcr.move_to(ip.x + 10.5, cy - 3.5);
                    tcr.line_to(ip.x + 17.5, cy + 3.5);
                    tcr.move_to(ip.x + 17.5, cy - 3.5);
                    tcr.line_to(ip.x + 10.5, cy + 3.5);
                    let _ = tcr.stroke();

                    // Spacious untruncated placeholder
                    tcr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Normal);
                    tcr.set_font_size(12.5);
                    if dark {
                        tcr.set_source_rgba(0.55, 0.55, 0.60, 0.90);
                    } else {
                        tcr.set_source_rgba(0.55, 0.55, 0.60, 0.90);
                    }
                    draw_left_text(&tcr, ip.x + 32.0, cy + 4.4, "问小墨任何事…");

                    // Crisp monochrome Apple send circle
                    tcr.new_sub_path();
                    tcr.arc(ip.x + ip.w - 14.0, cy, 13.0, 0.0, 2.0 * PI);
                    if dark {
                        tcr.set_source_rgba(0.97, 0.97, 0.98, 0.95);
                    } else {
                        tcr.set_source_rgba(0.094, 0.094, 0.106, 0.92);
                    }
                    let _ = tcr.fill();
                    if dark {
                        tcr.set_source_rgba(0.094, 0.094, 0.106, 0.96);
                    } else {
                        tcr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
                    }
                    tcr.set_line_width(1.6);
                    let sx = ip.x + ip.w - 14.0;
                    tcr.move_to(sx, cy + 4.2);
                    tcr.line_to(sx, cy - 4.2);
                    tcr.move_to(sx - 3.6, cy - 0.8);
                    tcr.line_to(sx, cy - 4.4);
                    tcr.line_to(sx + 3.6, cy - 0.8);
                    let _ = tcr.stroke();
                }

                let _ = scr.set_source_surface(&tile, ox, oy);
                let _ = scr.paint();

                scr.select_font_face("Noto Sans CJK SC", FontSlant::Normal, FontWeight::Bold);
                scr.set_font_size(12.0);
                scr.set_source_rgba(0.14, 0.16, 0.20, 0.92);
                draw_centered_text(
                    &scr,
                    ox + ROBOT_CANVAS_W as f64 * 0.5,
                    oy + ROBOT_CANVAS_H as f64 + 28.0,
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
