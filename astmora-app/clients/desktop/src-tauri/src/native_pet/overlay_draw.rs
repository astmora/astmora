//! Pure Cairo 2D renderer for Astmora Live click-through fullscreen Wayland overlays:
//! - Guide & dry-run primitives (`circle`, `point`, `arrow`, `highlight`)
//! - 60fps Living **Astmora Mini-Robot Operator** driven by real-time `ai_gesture` events:
//!   flies smoothly across the screen with spring physics, extends its little robotic fingertip
//!   to click & drag buttons, or switches to typing on a floating cyan-backlit mini-keyboard
//!   during text/key input — 100% mouse-click-through and auto-flipped to never obscure targets.

use std::{
    cell::RefCell,
    f64::consts::PI,
    io::Cursor,
    time::{Duration, Instant},
};

use gtk::cairo::{self, Context, ImageSurface, LineCap, LineJoin, Operator};

use super::live_client::{AiGesture, OverlayShape};

const BOY_OPERATOR_CLICK_PNG: &[u8] = include_bytes!("../../assets/astmora_operator_click.png");
const BOY_OPERATOR_TYPE_PNG: &[u8] = include_bytes!("../../assets/astmora_operator_type.png");
const GIRL_OPERATOR_CLICK_PNG: &[u8] = include_bytes!("../../assets/astmora_girl_operator_click.png");
const GIRL_OPERATOR_TYPE_PNG: &[u8] = include_bytes!("../../assets/astmora_girl_operator_type.png");

// Pixel-calibrated anchors from Boy & Girl operator cutouts (shared fingertip 0.1328, 0.5117!)
const CLICK_TIP_X_FRAC: f64 = 0.1328;
const CLICK_TIP_Y_FRAC: f64 = 0.5117;
const CLICK_VISOR_CX: f64 = 0.5117;
const CLICK_VISOR_CY: f64 = 0.3320;
const CLICK_VISOR_W: f64 = 0.3516;
const CLICK_VISOR_H: f64 = 0.2578;

const GIRL_CLICK_VISOR_CX: f64 = 0.5078;
const GIRL_CLICK_VISOR_CY: f64 = 0.3477;
const GIRL_CLICK_VISOR_W: f64 = 0.3594;
const GIRL_CLICK_VISOR_H: f64 = 0.2734;

const TYPE_VISOR_CX: f64 = 0.5117;
const TYPE_VISOR_CY: f64 = 0.3352;
const TYPE_VISOR_W: f64 = 0.3516;
const TYPE_VISOR_H: f64 = 0.2514;

const GIRL_TYPE_VISOR_CX: f64 = 0.5117;
const GIRL_TYPE_VISOR_CY: f64 = 0.3516;
const GIRL_TYPE_VISOR_W: f64 = 0.3516;
const GIRL_TYPE_VISOR_H: f64 = 0.2812;

const OPERATOR_HOLD_MS: f64 = 1850.0;
const OPERATOR_FADE_END_MS: f64 = 2550.0;

thread_local! {
    static BOY_CLICK_SURFACE: RefCell<Option<ImageSurface>> = const { RefCell::new(None) };
    static BOY_TYPE_SURFACE: RefCell<Option<ImageSurface>> = const { RefCell::new(None) };
    static GIRL_CLICK_SURFACE: RefCell<Option<ImageSurface>> = const { RefCell::new(None) };
    static GIRL_TYPE_SURFACE: RefCell<Option<ImageSurface>> = const { RefCell::new(None) };
}

fn with_operator_surface<F: FnOnce(&ImageSurface)>(is_typing: bool, is_girl: bool, f: F) -> bool {
    let (slot, bytes) = match (is_girl, is_typing) {
        (false, false) => (&BOY_CLICK_SURFACE, BOY_OPERATOR_CLICK_PNG),
        (false, true) => (&BOY_TYPE_SURFACE, BOY_OPERATOR_TYPE_PNG),
        (true, false) => (&GIRL_CLICK_SURFACE, GIRL_OPERATOR_CLICK_PNG),
        (true, true) => (&GIRL_TYPE_SURFACE, GIRL_OPERATOR_TYPE_PNG),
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

#[derive(Clone, Debug)]
pub struct ActiveOverlay {
    pub shape: OverlayShape,
    pub expires_at: Instant,
}

impl ActiveOverlay {
    pub fn from_shape(shape: OverlayShape) -> Self {
        let ttl = shape.ttl_ms.unwrap_or(4500).clamp(400, 30_000);
        let now = Instant::now();
        Self {
            shape,
            expires_at: now + Duration::from_millis(ttl),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperatorMode {
    Click,
    LongPress,
    Drag,
    Type,
    Move,
}

#[derive(Clone, Debug)]
struct GestureEffect {
    kind: OperatorMode,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    label: String,
    rgb: (f64, f64, f64),
    started_at: Instant,
    gesture_ms: f64,
    total_ms: f64,
}

#[derive(Clone, Debug)]
struct OperatorActor {
    curr_x: f64,
    curr_y: f64,
    target_x: f64,
    target_y: f64,
    vx: f64,
    vy: f64,
    mode: OperatorMode,
    rgb: (f64, f64, f64),
    action_start: Instant,
    action_dur_ms: f64,
    updated_at: Instant,
    last_tick: Instant,
    drag_start: (f64, f64),
    drag_end: (f64, f64),
}

/// Stateful 60fps AI Mini-Robot Operator & live gesture effect engine for the fullscreen
/// transparent Wayland/GTK overlay.
#[derive(Clone, Debug, Default)]
pub struct AiOperatorState {
    pub persona_girl: bool,
    actor: Option<OperatorActor>,
    effects: Vec<GestureEffect>,
}

impl AiOperatorState {
    pub fn is_active(&self) -> bool {
        self.actor.is_some() || !self.effects.is_empty()
    }

    pub fn clear(&mut self) {
        self.actor = None;
        self.effects.clear();
    }

    /// Returns the actor's current normalized focus position in `[0..1, 0..1]` if visible,
    /// so the edge-docked corner pet can naturally glance toward where its operator is working.
    pub fn active_focus_norm(&self, screen_w: f64, screen_h: f64) -> Option<(f64, f64)> {
        let a = self.actor.as_ref()?;
        if screen_w <= 1.0 || screen_h <= 1.0 {
            return None;
        }
        Some((
            (a.curr_x / screen_w).clamp(0.0, 1.0),
            (a.curr_y / screen_h).clamp(0.0, 1.0),
        ))
    }

    pub fn push_gesture(
        &mut self,
        gesture: AiGesture,
        screen_w: f64,
        screen_h: f64,
        scale_factor: f64,
    ) {
        let now = Instant::now();
        let sw = screen_w.max(320.0);
        let sh = screen_h.max(240.0);
        let sf = scale_factor.max(1.0);

        let resolve_x = |raw: Option<f64>, fallback: f64| -> f64 {
            match raw {
                Some(v) if v.is_finite() => {
                    if gesture.normalized || (0.0..=1.0).contains(&v) {
                        (v * sw).clamp(0.0, sw)
                    } else {
                        (v / sf).clamp(0.0, sw)
                    }
                }
                _ => fallback,
            }
        };
        let resolve_y = |raw: Option<f64>, fallback: f64| -> f64 {
            match raw {
                Some(v) if v.is_finite() => {
                    if gesture.normalized || (0.0..=1.0).contains(&v) {
                        (v * sh).clamp(0.0, sh)
                    } else {
                        (v / sf).clamp(0.0, sh)
                    }
                }
                _ => fallback,
            }
        };

        let prev_x = self.actor.as_ref().map(|a| a.target_x).unwrap_or(sw * 0.5);
        let prev_y = self.actor.as_ref().map(|a| a.target_y).unwrap_or(sh * 0.5);

        let kind_lc = gesture.kind.trim().to_ascii_lowercase();
        let mode = match kind_lc.as_str() {
            "long_press" => OperatorMode::LongPress,
            "swipe" | "drag" => OperatorMode::Drag,
            "type" | "key" => OperatorMode::Type,
            "move" => OperatorMode::Move,
            _ => OperatorMode::Click,
        };

        let default_y = if kind_lc == "key" { sh * 0.82 } else { prev_y };
        let x1 = resolve_x(gesture.x, prev_x);
        let y1 = resolve_y(gesture.y, default_y);
        let x2 = resolve_x(gesture.x2, x1);
        let y2 = resolve_y(gesture.y2, y1);

        let rgb = if self.persona_girl {
            match mode {
                OperatorMode::LongPress => (0.753, 0.518, 0.988), // soft lavender-rose
                OperatorMode::Type => (0.992, 0.643, 0.686),      // #FDA4AF peach-pink
                _ => (0.984, 0.443, 0.522),                       // #FB7185 sakura-pink
            }
        } else {
            match mode {
                OperatorMode::LongPress => (0.659, 0.333, 0.969), // #a855f7
                OperatorMode::Type => (0.176, 0.831, 0.749),      // #2dd4bf
                _ => (0.220, 0.741, 0.973),                       // #38bdf8
            }
        };

        let dur_ms = gesture
            .duration_ms
            .unwrap_or(match mode {
                OperatorMode::LongPress => 580,
                OperatorMode::Drag => 360,
                OperatorMode::Type => 1100,
                OperatorMode::Click => 420,
                OperatorMode::Move => 300,
            })
            .clamp(180, 1600) as f64;

        let (start_x, start_y, prev_vx, prev_vy) = match self.actor.as_ref() {
            Some(prev) => (prev.curr_x, prev.curr_y, prev.vx, prev.vy),
            None => {
                // Swoop gracefully in from slightly to the side of the first target
                let sx = (x1 + if x1 > sw * 0.72 { -96.0 } else { 96.0 }).clamp(24.0, sw - 24.0);
                let sy = (y1 + 48.0).clamp(24.0, sh - 24.0);
                (sx, sy, 0.0, 0.0)
            }
        };

        self.actor = Some(OperatorActor {
            curr_x: start_x,
            curr_y: start_y,
            target_x: x1,
            target_y: y1,
            vx: prev_vx,
            vy: prev_vy,
            mode,
            rgb,
            action_start: now,
            action_dur_ms: dur_ms,
            updated_at: now,
            last_tick: now,
            drag_start: (x1, y1),
            drag_end: (x2, y2),
        });

        if mode != OperatorMode::Move {
            let total_ms = match mode {
                OperatorMode::Drag => dur_ms + 900.0,
                OperatorMode::LongPress => 1450.0,
                OperatorMode::Type => 1450.0,
                _ => 1250.0,
            };
            self.effects.push(GestureEffect {
                kind: mode,
                x1,
                y1,
                x2,
                y2,
                label: gesture.label.trim().to_owned(),
                rgb,
                started_at: now,
                gesture_ms: dur_ms,
                total_ms,
            });
            if self.effects.len() > 16 {
                let excess = self.effects.len() - 16;
                self.effects.drain(0..excess);
            }
        }
    }

    /// Advances 60fps spring physics & prunes expired animations. Returns `true` if still active.
    pub fn tick(&mut self, now: Instant) -> bool {
        self.effects
            .retain(|ef| (now.saturating_duration_since(ef.started_at).as_secs_f64() * 1000.0) < ef.total_ms);

        if let Some(ref mut actor) = self.actor {
            let idle_ms = now.saturating_duration_since(actor.updated_at).as_secs_f64() * 1000.0;
            if idle_ms >= OPERATOR_FADE_END_MS {
                self.actor = None;
            } else {
                let dt = now
                    .saturating_duration_since(actor.last_tick)
                    .as_secs_f64()
                    .clamp(0.001, 0.05);
                actor.last_tick = now;

                let action_ms =
                    now.saturating_duration_since(actor.action_start).as_secs_f64() * 1000.0;
                if actor.mode == OperatorMode::Drag && action_ms <= actor.action_dur_ms {
                    let p = (action_ms / actor.action_dur_ms.max(1.0)).clamp(0.0, 1.0);
                    let eased = 1.0 - (1.0 - p).powf(2.2);
                    actor.target_x = actor.drag_start.0 + (actor.drag_end.0 - actor.drag_start.0) * eased;
                    actor.target_y = actor.drag_start.1 + (actor.drag_end.1 - actor.drag_start.1) * eased;
                }

                let prev_x = actor.curr_x;
                let prev_y = actor.curr_y;
                let rate = if actor.mode == OperatorMode::Drag { 24.0 } else { 15.0 };
                let k = 1.0 - (-dt * rate).exp();
                actor.curr_x += (actor.target_x - actor.curr_x) * k;
                actor.curr_y += (actor.target_y - actor.curr_y) * k;
                actor.vx = (actor.curr_x - prev_x) / dt;
                actor.vy = (actor.curr_y - prev_y) / dt;
            }
        }

        self.is_active()
    }
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-5)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn rounded_rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rad = r.min(w * 0.5).min(h * 0.5);
    cr.new_sub_path();
    cr.arc(x + w - rad, y + rad, rad, -PI * 0.5, 0.0);
    cr.arc(x + w - rad, y + h - rad, rad, 0.0, PI * 0.5);
    cr.arc(x + rad, y + h - rad, rad, PI * 0.5, PI);
    cr.arc(x + rad, y + rad, rad, PI, PI * 1.5);
    cr.close_path();
}

fn resolve_coord(raw: Option<f64>, total: f64, normalized: bool, fallback_frac: f64) -> f64 {
    match raw {
        Some(v) if normalized => v * total,
        Some(v) => v,
        None => total * fallback_frac,
    }
}

fn parse_hex_rgb(raw: Option<&str>, dry_run: bool) -> (f64, f64, f64) {
    if let Some(hex) = raw.map(str::trim).and_then(|s| s.strip_prefix('#')) {
        if hex.len() == 6 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
            ) {
                return (f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0);
            }
        }
    }
    if dry_run {
        (0.961, 0.620, 0.043) // #F59E0B amber
    } else {
        (0.063, 0.725, 0.506) // #10B981 Astmora emerald
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_label_pill(
    cr: &Context,
    cx: f64,
    top_y: f64,
    screen_w: f64,
    screen_h: f64,
    text: &str,
    r: f64,
    g: f64,
    b: f64,
    alpha: f64,
) {
    let t = text.trim();
    if t.is_empty() || alpha <= 0.02 {
        return;
    }
    let _ = cr.save();
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(12.5);
    let ext = match cr.text_extents(t) {
        Ok(e) => e,
        Err(_) => {
            let _ = cr.restore();
            return;
        }
    };
    let pad_x = 11.0;
    let pad_y = 5.5;
    let box_w = ext.width() + pad_x * 2.0;
    let box_h = ext.height() + pad_y * 2.0;
    let bx = (cx - box_w * 0.5).clamp(8.0, (screen_w - box_w - 8.0).max(8.0));
    let by = (top_y - box_h).clamp(8.0, (screen_h - box_h - 8.0).max(8.0));

    rounded_rect(cr, bx, by, box_w, box_h, box_h * 0.5);
    cr.set_source_rgba(0.04, 0.07, 0.12, 0.88 * alpha);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(r, g, b, 0.90 * alpha);
    cr.set_line_width(1.4);
    let _ = cr.stroke();

    cr.set_source_rgba(0.95, 0.99, 1.0, 0.98 * alpha);
    cr.move_to(bx + pad_x - ext.x_bearing(), by + pad_y - ext.y_bearing());
    let _ = cr.show_text(t);
    let _ = cr.restore();
}

fn draw_gesture_effects(
    cr: &Context,
    now: Instant,
    effects: &[GestureEffect],
) {
    for ef in effects {
        let elapsed_ms = now.saturating_duration_since(ef.started_at).as_secs_f64() * 1000.0;
        if elapsed_ms >= ef.total_ms {
            continue;
        }
        let t = (elapsed_ms / ef.total_ms.max(1.0)).clamp(0.0, 1.0);
        let fade = 1.0 - smoothstep(0.40, 1.0, t);
        let (r, g, b) = ef.rgb;

        let _ = cr.save();
        match ef.kind {
            OperatorMode::Click => {
                // Soft luminous contact halo
                cr.new_sub_path();
                cr.arc(ef.x1, ef.y1, 16.0 * (0.85 + 0.35 * t), 0.0, 2.0 * PI);
                cr.set_source_rgba(r, g, b, 0.30 * fade);
                let _ = cr.fill();

                // Primary expanding cyan ripple
                let r1p = (t * 1.25).min(1.0);
                let r1e = 1.0 - (1.0 - r1p) * (1.0 - r1p);
                cr.new_sub_path();
                cr.arc(ef.x1, ef.y1, 8.0 + 30.0 * r1e, 0.0, 2.0 * PI);
                cr.set_source_rgba(r, g, b, (1.0 - r1p) * 0.95);
                cr.set_line_width(2.6 * (1.0 - 0.35 * r1p));
                let _ = cr.stroke();

                // Secondary staggered ripple
                if t > 0.16 {
                    let r2p = ((t - 0.16) / 0.84).min(1.0);
                    let r2e = 1.0 - (1.0 - r2p) * (1.0 - r2p);
                    cr.new_sub_path();
                    cr.arc(ef.x1, ef.y1, 7.0 + 38.0 * r2e, 0.0, 2.0 * PI);
                    cr.set_source_rgba(0.49, 0.83, 0.99, (1.0 - r2p) * 0.78);
                    cr.set_line_width(1.8);
                    let _ = cr.stroke();
                }

                // Luminous fingertip contact dot
                let core_fade = 1.0 - smoothstep(0.55, 1.0, t);
                cr.new_sub_path();
                cr.arc(ef.x1, ef.y1, 5.5, 0.0, 2.0 * PI);
                cr.set_source_rgba(r, g, b, core_fade);
                let _ = cr.fill();
                cr.new_sub_path();
                cr.arc(ef.x1, ef.y1, 2.5, 0.0, 2.0 * PI);
                cr.set_source_rgba(1.0, 1.0, 1.0, core_fade);
                let _ = cr.fill();
            }
            OperatorMode::LongPress => {
                let charge = (elapsed_ms / ef.gesture_ms.max(1.0)).clamp(0.0, 1.0);
                cr.new_sub_path();
                cr.arc(ef.x1, ef.y1, 20.0, -PI * 0.5, -PI * 0.5 + 2.0 * PI * charge);
                cr.set_source_rgba(r, g, b, 0.95 * fade);
                cr.set_line_width(3.2);
                let _ = cr.stroke();

                let rp = (t * 1.1).min(1.0);
                cr.new_sub_path();
                cr.arc(ef.x1, ef.y1, 12.0 + 32.0 * rp, 0.0, 2.0 * PI);
                cr.set_source_rgba(0.75, 0.52, 0.99, (1.0 - rp) * 0.8);
                cr.set_line_width(2.0);
                let _ = cr.stroke();
            }
            OperatorMode::Drag => {
                let mp = (elapsed_ms / ef.gesture_ms.max(1.0)).clamp(0.0, 1.0);
                let eased = 1.0 - (1.0 - mp).powf(2.2);
                let hx = ef.x1 + (ef.x2 - ef.x1) * eased;
                let hy = ef.y1 + (ef.y2 - ef.y1) * eased;
                let trail_fade = 1.0 - smoothstep(0.45, 1.0, t);

                let grad = cairo::LinearGradient::new(ef.x1, ef.y1, hx, hy);
                grad.add_color_stop_rgba(0.0, r, g, b, 0.08 * trail_fade);
                grad.add_color_stop_rgba(0.55, r, g, b, 0.55 * trail_fade);
                grad.add_color_stop_rgba(1.0, 0.49, 0.83, 0.99, 0.96 * trail_fade);
                let _ = cr.set_source(&grad);
                cr.set_line_width(5.2);
                cr.move_to(ef.x1, ef.y1);
                cr.line_to(hx, hy);
                let _ = cr.stroke();

                cr.new_sub_path();
                cr.arc(hx, hy, 5.5, 0.0, 2.0 * PI);
                cr.set_source_rgba(r, g, b, trail_fade);
                let _ = cr.fill();
                cr.new_sub_path();
                cr.arc(hx, hy, 2.5, 0.0, 2.0 * PI);
                cr.set_source_rgba(1.0, 1.0, 1.0, trail_fade);
                let _ = cr.fill();
            }
            OperatorMode::Type | OperatorMode::Move => {}
        }
        let _ = cr.restore();
    }
}

/// Draws action label micro-pills cleanly ABOVE the Mini-Robot Operator so labels are never occluded.
fn draw_gesture_labels(
    cr: &Context,
    screen_w: f64,
    screen_h: f64,
    now: Instant,
    effects: &[GestureEffect],
) {
    let robot_size = (screen_w.min(screen_h) * 0.095).clamp(84.0, 112.0);
    let clear_above = robot_size * 0.62;
    for ef in effects {
        if ef.label.is_empty() {
            continue;
        }
        let elapsed_ms = now.saturating_duration_since(ef.started_at).as_secs_f64() * 1000.0;
        if elapsed_ms >= ef.total_ms {
            continue;
        }
        let t = (elapsed_ms / ef.total_ms.max(1.0)).clamp(0.0, 1.0);
        let fade = 1.0 - smoothstep(0.42, 1.0, t);
        let (r, g, b) = ef.rgb;
        let (lx, ly) = match ef.kind {
            OperatorMode::Drag => ((ef.x1 + ef.x2) * 0.5, ef.y1.min(ef.y2) - clear_above),
            OperatorMode::Type => (ef.x1 + 26.0, ef.y1 - clear_above - 8.0),
            OperatorMode::Click | OperatorMode::LongPress => {
                // Center cleanly above the robot body beside the click point
                let body_right = ef.x1 + robot_size * (1.0 - CLICK_TIP_X_FRAC) < screen_w - 12.0;
                let shift_x = if body_right { robot_size * 0.36 } else { -robot_size * 0.36 };
                (ef.x1 + shift_x, ef.y1 - clear_above)
            }
            OperatorMode::Move => continue,
        };
        draw_label_pill(cr, lx, ly, screen_w, screen_h, &ef.label, r, g, b, fade);
    }
}

fn draw_operator_actor(
    cr: &Context,
    screen_w: f64,
    screen_h: f64,
    phase: f64,
    now: Instant,
    actor: &OperatorActor,
    persona_girl: bool,
) {
    let idle_ms = now.saturating_duration_since(actor.updated_at).as_secs_f64() * 1000.0;
    if idle_ms >= OPERATOR_FADE_END_MS {
        return;
    }
    let action_ms = now.saturating_duration_since(actor.action_start).as_secs_f64() * 1000.0;
    let fade_out = 1.0 - smoothstep(OPERATOR_HOLD_MS, OPERATOR_FADE_END_MS, idle_ms);
    let fade_in = smoothstep(0.0, 110.0, action_ms + 85.0);
    let alpha = (fade_out * fade_in).clamp(0.0, 1.0);
    if alpha <= 0.01 {
        return;
    }

    let robot_size = (screen_w.min(screen_h) * 0.095).clamp(84.0, 112.0);
    let is_typing = actor.mode == OperatorMode::Type;
    let prefer_body_right = actor.curr_x + robot_size * (1.0 - CLICK_TIP_X_FRAC) < screen_w - 12.0;
    let flip_x = if is_typing || prefer_body_right { 1.0 } else { -1.0 };

    let hover_bob = (phase * 2.2).sin() * 2.8;
    let mut poke_x = 0.0;
    let mut poke_y = 0.0;
    let mut sx = 1.0;
    let mut sy = 1.0;
    let mut extra_tilt = 0.0;

    if actor.mode == OperatorMode::Click && action_ms < 420.0 {
        let p = (action_ms / 420.0).clamp(0.0, 1.0);
        let poke = ((p * 1.35).min(1.0) * PI).sin();
        poke_x = -flip_x * poke * 7.5;
        poke_y = poke * 2.0;
        sx = 1.0 + poke * 0.045;
        sy = 1.0 - poke * 0.04;
        extra_tilt = -flip_x * poke * 0.11;
    } else if actor.mode == OperatorMode::LongPress && action_ms < actor.action_dur_ms {
        let pulse = 0.5 + 0.5 * (phase * 10.0).sin();
        poke_x = -flip_x * (4.5 + pulse * 2.0);
        extra_tilt = -flip_x * 0.09;
    } else if is_typing && action_ms < 1100.0 {
        poke_y = -(phase * 12.0).sin().abs() * 3.4;
        extra_tilt = (phase * 8.5).sin() * 0.055;
    }

    let bank_tilt = (actor.vx * 0.00035).clamp(-0.22, 0.22);
    let total_tilt = bank_tilt + extra_tilt;

    let (anchor_x, anchor_y, draw_ox, draw_oy) = if is_typing {
        let ax = (actor.curr_x + 26.0).clamp(robot_size * 0.56, (screen_w - robot_size * 0.56).max(robot_size * 0.56));
        let ay = (actor.curr_y - robot_size * 0.12).clamp(robot_size * 0.58, (screen_h - robot_size * 0.58).max(robot_size * 0.58));
        (ax, ay + poke_y + hover_bob, -robot_size * 0.5, -robot_size * 0.5)
    } else {
        (
            actor.curr_x + poke_x,
            actor.curr_y + poke_y + hover_bob,
            -CLICK_TIP_X_FRAC * robot_size,
            -CLICK_TIP_Y_FRAC * robot_size,
        )
    };

    let (ar, ag, ab) = actor.rgb;
    let _ = cr.save();
    cr.translate(anchor_x, anchor_y);
    cr.rotate(total_tilt);
    cr.scale(flip_x * sx, sy);

    // Subtle atmospheric hover-thruster halo behind body
    let bcx = draw_ox + robot_size * 0.52;
    let bcy = draw_oy + robot_size * 0.54;
    let aura = cairo::RadialGradient::new(bcx, bcy, robot_size * 0.06, bcx, bcy, robot_size * 0.52);
    aura.add_color_stop_rgba(0.0, ar, ag, ab, 0.32 * alpha);
    aura.add_color_stop_rgba(0.58, ar, ag, ab, 0.10 * alpha);
    aura.add_color_stop_rgba(1.0, ar, ag, ab, 0.0);
    cr.new_sub_path();
    cr.arc(bcx, bcy, robot_size * 0.52, 0.0, 2.0 * PI);
    let _ = cr.set_source(&aura);
    let _ = cr.fill();

    // Paint embedded 256x256 RGBA Boy or Girl operator sprite
    let painted = with_operator_surface(is_typing, persona_girl, |surf| {
        let sw = surf.width() as f64;
        let sh = surf.height() as f64;
        if sw > 1.0 && sh > 1.0 {
            let _ = cr.save();
            cr.translate(draw_ox, draw_oy);
            cr.scale(robot_size / sw, robot_size / sh);
            let _ = cr.set_source_surface(surf, 0.0, 0.0);
            cr.source().set_filter(cairo::Filter::Best);
            let _ = cr.paint_with_alpha(alpha);
            let _ = cr.restore();
        }
    });

    if painted {
        // Live 60fps glowing volumetric OLED eyes inside the blank obsidian visor
        let (vcx_f, vcy_f, vw_f, vh_f) = match (persona_girl, is_typing) {
            (false, false) => (CLICK_VISOR_CX, CLICK_VISOR_CY, CLICK_VISOR_W, CLICK_VISOR_H),
            (false, true) => (TYPE_VISOR_CX, TYPE_VISOR_CY, TYPE_VISOR_W, TYPE_VISOR_H),
            (true, false) => (GIRL_CLICK_VISOR_CX, GIRL_CLICK_VISOR_CY, GIRL_CLICK_VISOR_W, GIRL_CLICK_VISOR_H),
            (true, true) => (GIRL_TYPE_VISOR_CX, GIRL_TYPE_VISOR_CY, GIRL_TYPE_VISOR_W, GIRL_TYPE_VISOR_H),
        };
        let vcx = draw_ox + vcx_f * robot_size;
        let vcy = draw_oy + vcy_f * robot_size;
        let vw = vw_f * robot_size;
        let vh = vh_f * robot_size;

        let gx = if is_typing { (phase * 5.2).sin() * vw * 0.08 } else { -vw * 0.075 };
        let gy = if is_typing { vh * 0.08 } else { vh * 0.03 };
        let eye_gap = vw * 0.21;
        let eye_w = (vw * 0.145).max(2.6);
        let blink = (phase % 4.2) > 4.02 && actor.mode == OperatorMode::Move;
        let is_joy = actor.mode == OperatorMode::Click && (280.0..700.0).contains(&action_ms);
        let eye_h = if blink {
            1.8
        } else {
            (vh * if actor.mode == OperatorMode::Click && action_ms < 280.0 { 0.46 } else { 0.40 }).max(4.8)
        };

        for side in [-1.0_f64, 1.0_f64] {
            let ex = vcx + gx + side * eye_gap;
            let ey = vcy + gy;
            if is_joy {
                let sr = (vw * 0.105).max(2.6);
                let lw = (eye_w * 0.44).max(1.8);
                cr.new_sub_path();
                cr.move_to(ex - sr, ey + sr * 0.22);
                cr.curve_to(ex - sr * 0.45, ey - sr * 0.8, ex + sr * 0.45, ey - sr * 0.8, ex + sr, ey + sr * 0.22);
                cr.set_source_rgba(ar, ag, ab, 0.55 * alpha);
                cr.set_line_width(lw * 2.1);
                let _ = cr.stroke_preserve();
                cr.set_source_rgba(0.95, 0.99, 1.0, 0.98 * alpha);
                cr.set_line_width(lw);
                let _ = cr.stroke();
            } else {
                // Soft outer phosphor bloom
                let gw = eye_w * 1.45;
                let gh = eye_h * 1.25;
                rounded_rect(cr, ex - gw * 0.5, ey - gh * 0.5, gw, gh, gw * 0.5);
                cr.set_source_rgba(ar, ag, ab, 0.52 * alpha);
                let _ = cr.fill();
                // Bright ice-white incandescent core
                rounded_rect(cr, ex - eye_w * 0.48, ey - eye_h * 0.48, eye_w * 0.96, eye_h * 0.96, eye_w * 0.48);
                cr.set_source_rgba(0.95, 0.99, 1.0, 0.98 * alpha);
                let _ = cr.fill();
            }
        }

        // Animated holographic keystroke LEDs across the floating mini-keyboard while typing
        if is_typing && action_ms < 1100.0 {
            let kb_y = draw_oy + robot_size * 0.78;
            let kb_x = draw_ox + robot_size * 0.34;
            let kb_w = robot_size * 0.34;
            let (kr, kg, kb_c) = if persona_girl {
                (0.984, 0.443, 0.522)
            } else {
                (0.22, 0.74, 0.97)
            };
            for i in 0..4 {
                let p = (0.25 + 0.75 * (phase * 9.5 + i as f64 * 1.7).sin().max(0.0)) * alpha;
                cr.new_sub_path();
                cr.arc(kb_x + (i as f64 / 3.0) * kb_w, kb_y, 2.4, 0.0, 2.0 * PI);
                cr.set_source_rgba(kr, kg, kb_c, 0.85 * p);
                let _ = cr.fill();
            }
        }
    }

    let _ = cr.restore();
}

pub fn draw_live_overlays(
    cr: &Context,
    screen_w: f64,
    screen_h: f64,
    phase: f64,
    overlays: &[ActiveOverlay],
    operator: &AiOperatorState,
) {
    let _ = cr.save();
    cr.set_operator(Operator::Clear);
    let _ = cr.paint();
    let _ = cr.restore();

    if overlays.is_empty() && !operator.is_active() {
        return;
    }

    cr.set_operator(Operator::Over);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);
    let now = Instant::now();

    for item in overlays {
        if now >= item.expires_at {
            continue;
        }
        let rem_ms = item.expires_at.saturating_duration_since(now).as_millis() as f64;
        let fade = (rem_ms / 600.0).clamp(0.0, 1.0);
        let s = &item.shape;
        let (r, g, b) = parse_hex_rgb(s.color.as_deref(), s.dry_run);
        let pulse = 1.0 + (phase * 2.4).sin() * 0.05;

        let x = resolve_coord(s.x, screen_w, s.normalized, 0.5);
        let y = resolve_coord(s.y, screen_h, s.normalized, 0.35);

        let _ = cr.save();
        if s.dry_run {
            cr.set_dash(&[10.0, 6.0], -(phase * 20.0));
        }

        match s.kind.as_str() {
            "circle" => {
                let rad = s.radius.unwrap_or(46.0).max(10.0);
                cr.set_line_width(6.0);
                cr.set_source_rgba(r, g, b, 0.22 * fade);
                cr.new_sub_path();
                cr.arc(x, y, rad * pulse + 4.0, 0.0, 2.0 * PI);
                let _ = cr.stroke();
                cr.set_line_width(3.2);
                cr.set_source_rgba(r, g, b, 0.95 * fade);
                cr.new_sub_path();
                cr.arc(x, y, rad * pulse, 0.0, 2.0 * PI);
                let _ = cr.stroke();
                draw_label_pill(cr, x, y - rad - 10.0, screen_w, screen_h, &s.label, r, g, b, fade);
            }
            "point" => {
                let rad = 16.0 * pulse;
                cr.set_line_width(2.6);
                cr.set_source_rgba(r, g, b, 0.85 * fade);
                cr.new_sub_path();
                cr.arc(x, y, rad, 0.0, 2.0 * PI);
                let _ = cr.stroke();

                cr.new_sub_path();
                cr.arc(x, y, 5.0, 0.0, 2.0 * PI);
                cr.set_source_rgba(r, g, b, 0.98 * fade);
                let _ = cr.fill();
                draw_label_pill(cr, x, y - 22.0, screen_w, screen_h, &s.label, r, g, b, fade);
            }
            "arrow" => {
                let x2 = resolve_coord(s.x2, screen_w, s.normalized, 0.6);
                let y2 = resolve_coord(s.y2, screen_h, s.normalized, 0.4);
                cr.set_line_width(3.6);
                cr.set_source_rgba(r, g, b, 0.92 * fade);
                cr.move_to(x, y);
                cr.line_to(x2, y2);
                let _ = cr.stroke();

                let angle = (y2 - y).atan2(x2 - x);
                let head_len = 16.0;
                cr.set_dash(&[], 0.0);
                cr.move_to(x2, y2);
                cr.line_to(
                    x2 - head_len * (angle - 0.42).cos(),
                    y2 - head_len * (angle - 0.42).sin(),
                );
                cr.line_to(
                    x2 - head_len * (angle + 0.42).cos(),
                    y2 - head_len * (angle + 0.42).sin(),
                );
                cr.close_path();
                let _ = cr.fill();
                draw_label_pill(
                    cr,
                    (x + x2) * 0.5,
                    (y + y2) * 0.5 - 12.0,
                    screen_w,
                    screen_h,
                    &s.label,
                    r,
                    g,
                    b,
                    fade,
                );
            }
            "highlight" => {
                let w = s.width.unwrap_or(140.0).max(16.0);
                let h = s.height.unwrap_or(64.0).max(16.0);
                rounded_rect(cr, x, y, w, h, 10.0);
                cr.set_source_rgba(r, g, b, 0.14 * fade);
                let _ = cr.fill_preserve();
                cr.set_line_width(3.0);
                cr.set_source_rgba(r, g, b, 0.94 * fade);
                let _ = cr.stroke();
                draw_label_pill(cr, x + w * 0.5, y - 8.0, screen_w, screen_h, &s.label, r, g, b, fade);
            }
            _ => {}
        }
        let _ = cr.restore();
    }

    // Layer 1: ripples & trails; Layer 2: flying Mini-Robot Operator; Layer 3: action label pills above robot
    draw_gesture_effects(cr, now, &operator.effects);
    if let Some(ref actor) = operator.actor {
        draw_operator_actor(cr, screen_w, screen_h, phase, now, actor, operator.persona_girl);
    }
    draw_gesture_labels(cr, screen_w, screen_h, now, &operator.effects);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_normalized_and_pixel_overlay_coordinates() {
        assert_eq!(resolve_coord(Some(0.5), 1920.0, true, 0.2), 960.0);
        assert_eq!(resolve_coord(Some(640.0), 1920.0, false, 0.2), 640.0);
        assert_eq!(resolve_coord(None, 1080.0, true, 0.5), 540.0);
        assert_eq!(
            parse_hex_rgb(Some("#10B981"), true),
            (0.06274509803921569, 0.7254901960784313, 0.5058823529411764)
        );
        assert_eq!(parse_hex_rgb(None, true), (0.961, 0.620, 0.043));
    }

    #[test]
    fn ai_operator_tracks_click_type_and_renders_cairo_cleanly() {
        let mut op = AiOperatorState::default();
        assert!(!op.is_active());

        op.push_gesture(
            AiGesture {
                device_id: "local".to_owned(),
                display_id: 0,
                kind: "tap".to_owned(),
                x: Some(960.0),
                y: Some(540.0),
                x2: None,
                y2: None,
                normalized: false,
                duration_ms: None,
                label: "点击 提交".to_owned(),
            },
            1920.0,
            1080.0,
            1.0,
        );
        assert!(op.is_active());
        assert!(op.active_focus_norm(1920.0, 1080.0).is_some());

        let surf = ImageSurface::create(cairo::Format::ARgb32, 640, 360).expect("surface");
        let cr = Context::new(&surf).expect("ctx");
        draw_live_overlays(&cr, 640.0, 360.0, 1.2, &[], &op);

        op.push_gesture(
            AiGesture {
                device_id: "local".to_owned(),
                display_id: 0,
                kind: "type".to_owned(),
                x: Some(0.5),
                y: Some(0.4),
                x2: None,
                y2: None,
                normalized: true,
                duration_ms: None,
                label: "AI 输入：hello".to_owned(),
            },
            640.0,
            360.0,
            1.0,
        );
        assert!(op.tick(Instant::now() + Duration::from_millis(40)));
        draw_live_overlays(&cr, 640.0, 360.0, 2.4, &[], &op);

        op.clear();
        assert!(!op.is_active());
    }
}
