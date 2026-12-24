//! Pure Cairo 2D renderer for Astmora Live click-through fullscreen Wayland overlays.
//!
//! Renders `circle`, `point`, `arrow`, and `highlight` shapes sent over `/api/live-control/ws`
//! (`overlay_draw` / `init.activeOverlays`) directly onto a full-screen `zwlr_layer_shell_v1`
//! surface whose GTK input shape is an empty region (100% click-through).

use std::{f64::consts::PI, time::{Duration, Instant}};

use gtk::cairo::{Context, LineCap, LineJoin, Operator};

use super::live_client::OverlayShape;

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

fn draw_label_pill(cr: &Context, cx: f64, top_y: f64, text: &str, r: f64, g: f64, b: f64, alpha: f64) {
    let t = text.trim();
    if t.is_empty() {
        return;
    }
    let _ = cr.save();
    cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
    cr.set_font_size(14.0);
    let ext = match cr.text_extents(t) {
        Ok(e) => e,
        Err(_) => {
            let _ = cr.restore();
            return;
        }
    };
    let pad_x = 12.0;
    let pad_y = 6.0;
    let box_w = ext.width() + pad_x * 2.0;
    let box_h = ext.height() + pad_y * 2.0;
    let bx = (cx - box_w * 0.5).max(8.0);
    let by = (top_y - box_h).max(8.0);

    rounded_rect(cr, bx, by, box_w, box_h, box_h * 0.5);
    cr.set_source_rgba(0.04, 0.09, 0.07, 0.88 * alpha);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(r, g, b, 0.90 * alpha);
    cr.set_line_width(1.6);
    let _ = cr.stroke();

    cr.set_source_rgba(0.95, 0.99, 0.97, 0.98 * alpha);
    cr.move_to(bx + pad_x - ext.x_bearing(), by + pad_y - ext.y_bearing());
    let _ = cr.show_text(t);
    let _ = cr.restore();
}

pub fn draw_live_overlays(
    cr: &Context,
    screen_w: f64,
    screen_h: f64,
    phase: f64,
    overlays: &[ActiveOverlay],
) {
    let _ = cr.save();
    cr.set_operator(Operator::Clear);
    let _ = cr.paint();
    let _ = cr.restore();

    if overlays.is_empty() {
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
                // Outer halo
                cr.set_line_width(6.0);
                cr.set_source_rgba(r, g, b, 0.22 * fade);
                cr.new_sub_path();
                cr.arc(x, y, rad * pulse + 4.0, 0.0, 2.0 * PI);
                let _ = cr.stroke();
                // Crisp ring
                cr.set_line_width(3.2);
                cr.set_source_rgba(r, g, b, 0.95 * fade);
                cr.new_sub_path();
                cr.arc(x, y, rad * pulse, 0.0, 2.0 * PI);
                let _ = cr.stroke();
                draw_label_pill(cr, x, y - rad - 10.0, &s.label, r, g, b, fade);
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
                draw_label_pill(cr, x, y - 22.0, &s.label, r, g, b, fade);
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
                draw_label_pill(cr, (x + x2) * 0.5, (y + y2) * 0.5 - 12.0, &s.label, r, g, b, fade);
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
                draw_label_pill(cr, x + w * 0.5, y - 8.0, &s.label, r, g, b, fade);
            }
            _ => {}
        }
        let _ = cr.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_normalized_and_pixel_overlay_coordinates() {
        assert_eq!(resolve_coord(Some(0.5), 1920.0, true, 0.2), 960.0);
        assert_eq!(resolve_coord(Some(640.0), 1920.0, false, 0.2), 640.0);
        assert_eq!(resolve_coord(None, 1080.0, true, 0.5), 540.0);
        assert_eq!(parse_hex_rgb(Some("#10B981"), true), (0.06274509803921569, 0.7254901960784313, 0.5058823529411764));
        assert_eq!(parse_hex_rgb(None, true), (0.961, 0.620, 0.043));
    }
}
