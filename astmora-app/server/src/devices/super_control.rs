//! High-efficiency "多快好省" Super-Control engine for Astmora native remote control.
//!
//! Surpasses traditional pixel-only Computer Use loops by combining:
//! 1. **Set-of-Mark (SoM) Visual Grounding + Ruler Grid + Zoom-in Crop (`control.observe`)**:
//!    - Fetches screenshot and native UI tree (`desktop.ui` / `ui.screen`) in parallel (`tokio::join!`).
//!    - Renders crisp numbered bounding boxes (`#1..#N`) directly onto a token-efficient JPEG
//!      using a zero-dependency built-in 5×7 bitmap font, plus a 1-line-per-element legend.
//!    - Automatically falls back to a clean pixel-coordinate ruler grid when no UI tree exists
//!      (Canvas/games/shell-only Android), and supports `crop: {x,y,w,h}` 2× zoom-in inspection.
//! 2. **Post-Action Auto-Verification (`control.act`)**:
//!    - Resolves `mark: N` directly from the cached SoM table to exact center coordinates.
//!    - Waits for UI settle (`~220ms`) and computes a fast 32×32 luminance block diff (`<1ms`),
//!      retrying one short beat if the UI is still loading, and reports `{changed, diff_percent}`
//!      in the exact same round trip (zero blind clicks, zero wasted verification turns).
//! 3. **Atomic Multi-Step Batch Execution (`control.batch`)**:
//!    - Runs N steps in a single round trip with per-step `DeviceTakeoverArbiter` safety checks,
//!      live `AiGestureEvent` floating-window overlays, optional `expect_change` guards, and a
//!      single compact final screenshot (saving 70–90% latency & tokens).
//! 4. **Reusable Parameterized Macros (`control.macro`)**:
//!    - Saves & replays verified `control.batch` workflows with `{{var}}` substitution.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, Rgb, RgbImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::devices::live_vision::LocalVisualGrounder;
use crate::devices::takeover::DeviceTakeoverArbiter;

const THUMB_SIDE: usize = 32;
const THUMB_PIXELS: usize = THUMB_SIDE * THUMB_SIDE;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SomMark {
    pub id: u32,
    pub label: String,
    pub role: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub cx: i32,
    pub cy: i32,
    #[serde(default)]
    pub clickable: bool,
    #[serde(default)]
    pub editable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
}

#[derive(Clone, Debug)]
struct CachedDeviceObservation {
    #[allow(dead_code)]
    screen_width: u32,
    #[allow(dead_code)]
    screen_height: u32,
    marks: HashMap<u32, SomMark>,
    last_thumb: Option<[u8; THUMB_PIXELS]>,
    updated_at: Instant,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlMacroRecord {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub steps: Vec<Value>,
    pub updated_at: String,
}

static OBS_CACHE: LazyLock<Mutex<HashMap<String, CachedDeviceObservation>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn cache_key(device_id: &str, display_id: i32) -> String {
    format!("{device_id}:d{display_id}")
}

pub fn cached_screen_dimensions(device_id: &str, display_id: i32) -> Option<(u32, u32)> {
    let guard = OBS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    guard.get(&cache_key(device_id, display_id)).and_then(|c| {
        if c.screen_width > 0 && c.screen_height > 0 {
            Some((c.screen_width, c.screen_height))
        } else {
            None
        }
    })
}

pub fn lookup_cached_mark(device_id: &str, display_id: i32, mark_id: u32) -> Option<SomMark> {
    let guard = OBS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .get(&cache_key(device_id, display_id))
        .and_then(|c| c.marks.get(&mark_id).cloned())
}

pub fn cached_marks_for_device(device_id: &str, display_id: i32) -> Vec<SomMark> {
    let guard = OBS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let mut marks: Vec<SomMark> = guard
        .get(&cache_key(device_id, display_id))
        .map(|c| c.marks.values().cloned().collect())
        .unwrap_or_default();
    marks.sort_by_key(|m| m.id);
    marks
}

pub fn find_cached_mark_by_label(device_id: &str, display_id: i32, query: &str) -> Option<SomMark> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return None;
    }
    let marks = cached_marks_for_device(device_id, display_id);
    marks
        .iter()
        .find(|m| m.label.to_ascii_lowercase() == q)
        .or_else(|| {
            marks
                .iter()
                .find(|m| m.label.to_ascii_lowercase().contains(&q))
        })
        .cloned()
}

pub fn cached_legend_for_device(device_id: &str, display_id: i32) -> String {
    let marks = cached_marks_for_device(device_id, display_id);
    if marks.is_empty() {
        String::new()
    } else {
        format_som_legend(&marks)
    }
}

fn store_observation(
    device_id: &str,
    display_id: i32,
    screen_width: u32,
    screen_height: u32,
    marks: &[SomMark],
    thumb: Option<[u8; THUMB_PIXELS]>,
) {
    let mut guard = OBS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let key = cache_key(device_id, display_id);
    let mut map = HashMap::with_capacity(marks.len());
    for m in marks {
        map.insert(m.id, m.clone());
    }
    let entry = CachedDeviceObservation {
        screen_width,
        screen_height,
        marks: map,
        last_thumb: thumb,
        updated_at: Instant::now(),
    };
    guard.insert(key, entry);
}

fn update_cached_thumb(device_id: &str, display_id: i32, thumb: [u8; THUMB_PIXELS]) {
    let mut guard = OBS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let key = cache_key(device_id, display_id);
    if let Some(existing) = guard.get_mut(&key) {
        existing.last_thumb = Some(thumb);
        existing.updated_at = Instant::now();
    } else {
        guard.insert(
            key,
            CachedDeviceObservation {
                screen_width: 0,
                screen_height: 0,
                marks: HashMap::new(),
                last_thumb: Some(thumb),
                updated_at: Instant::now(),
            },
        );
    }
}

fn recent_cached_thumb(device_id: &str, display_id: i32, max_age: Duration) -> Option<[u8; THUMB_PIXELS]> {
    let guard = OBS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    guard.get(&cache_key(device_id, display_id)).and_then(|c| {
        if c.updated_at.elapsed() <= max_age {
            c.last_thumb
        } else {
            None
        }
    })
}

pub fn is_super_control_action(action: &str) -> bool {
    matches!(
        action.trim(),
        "control.observe" | "control.act" | "control.batch" | "control.macro"
    )
}

/// Computes a fast 32×32 grayscale luminance grid for perceptual frame change detection.
pub fn compute_frame_thumb(img: &DynamicImage) -> [u8; THUMB_PIXELS] {
    let small = img
        .resize_exact(THUMB_SIDE as u32, THUMB_SIDE as u32, FilterType::Triangle)
        .to_luma8();
    let mut out = [0u8; THUMB_PIXELS];
    let raw = small.as_raw();
    let n = raw.len().min(THUMB_PIXELS);
    out[..n].copy_from_slice(&raw[..n]);
    out
}

/// Computes percentage (0.0..=100.0) of 32×32 grid blocks whose luminance shifted by >= 12/255.
pub fn compute_diff_percent(before: &[u8; THUMB_PIXELS], after: &[u8; THUMB_PIXELS]) -> f32 {
    let mut changed = 0usize;
    for i in 0..THUMB_PIXELS {
        let delta = (i16::from(before[i]) - i16::from(after[i])).abs();
        if delta >= 12 {
            changed += 1;
        }
    }
    ((changed as f32) * 100.0 / (THUMB_PIXELS as f32) * 100.0).round() / 100.0
}

/// Raw per-block diff stats (fb_bc2b96985d22 ①a): hovering usually repaints only a small
/// surface with a small luminance shift (selection highlight border), while a real
/// activation (dialog opens, view changes, page navigates) shifts a larger area by a
/// larger magnitude. Returning both counters lets callers grade the change instead of
/// collapsing it into a single boolean that a hover highlight fails to trip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiffStats {
    /// Blocks (of 1024) whose luminance moved by >= 12/255 (the classic `changed` test).
    pub changed_blocks: usize,
    /// Blocks whose luminance moved by >= 3/255 — sensitive enough to catch hover
    /// highlight borders that the coarse threshold misses.
    pub soft_blocks: usize,
    /// Largest single-block luminance delta in the frame.
    pub max_delta: u8,
}

impl DiffStats {
    /// Grades the observed change into a coarse `change_kind` (fb_bc2b96985d22 ①a).
    ///
    /// * `activation` — big area AND/OR big magnitude: a view really changed.
    /// * `hover` — small area with only a gentle repaint: the control reacted (hover
    ///   highlight) but did not activate. The click likely needs `double_click` or the
    ///   wrong element was hit.
    /// * `none` — nothing perceptible changed.
    pub fn change_kind(&self) -> &'static str {
        let hard_pct = self.changed_blocks as f32 * 100.0 / THUMB_PIXELS as f32;
        let soft_pct = self.soft_blocks as f32 * 100.0 / THUMB_PIXELS as f32;
        if hard_pct >= 0.8 || self.max_delta >= 96 {
            return "activation";
        }
        // Hover signature: a few blocks repainted softly (selection border/underline).
        if soft_pct >= 0.15 || self.max_delta >= 12 {
            return "hover";
        }
        "none"
    }
}

/// Computes raw diff stats (fb_bc2b96985d22 ①a) — hover-sensitive frame change detector.
pub fn compute_diff_stats(before: &[u8; THUMB_PIXELS], after: &[u8; THUMB_PIXELS]) -> DiffStats {
    let mut changed_blocks = 0usize;
    let mut soft_blocks = 0usize;
    let mut max_delta: u8 = 0;
    for i in 0..THUMB_PIXELS {
        let delta = (i16::from(before[i]) - i16::from(after[i])).abs();
        let delta = if delta > u8::MAX as i16 { u8::MAX } else { delta as u8 };
        if delta > max_delta {
            max_delta = delta;
        }
        if delta >= 12 {
            changed_blocks += 1;
            soft_blocks += 1;
        } else if delta >= 3 {
            soft_blocks += 1;
        }
    }
    DiffStats { changed_blocks, soft_blocks, max_delta }
}

/// Extracts a compact `windows` list from a `desktop.observe` / `ui_snapshot`-style
/// response so `control.act` can diff window sets before/after the action
/// (fb_bc2b96985d22 ①b). Returns `(id, title)` pairs; empty when the response carries
/// no window list (phones / UIA trees without window enumeration).
pub fn extract_window_list(val: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some(wins) = val.get("windows").and_then(Value::as_array) else {
        return out;
    };
    for w in wins {
        let id = w
            .get("id")
            .or_else(|| w.get("window_id"))
            .or_else(|| w.get("wid"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let title = w
            .get("title")
            .or_else(|| w.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match (id, title) {
            (Some(i), Some(t)) => out.push((i.to_owned(), t.to_owned())),
            (None, Some(t)) => out.push((format!("title:{t}"), t.to_owned())),
            _ => continue,
        }
    }
    out
}

/// Computes the before/after window-set delta (fb_bc2b96985d22 ①b) so callers can
/// decide "did my click actually open/activate the target window" without a second
/// `observe` round trip. `None` when neither side exposed a window list.
pub fn compute_windows_delta(
    before: &Option<Vec<(String, String)>>,
    after: &Option<Vec<(String, String)>>,
) -> Option<Value> {
    match (before, after) {
        (Some(b), Some(a)) => {
            let b_keys: Vec<&String> = b.iter().map(|(i, _)| i).collect();
            let a_keys: Vec<&String> = a.iter().map(|(i, _)| i).collect();
            let opened: Vec<Value> = a
                .iter()
                .filter(|(i, _)| !b_keys.contains(&i))
                .map(|(i, t)| json!({ "id": i, "title": t }))
                .collect();
            let closed: Vec<Value> = b
                .iter()
                .filter(|(i, _)| !a_keys.contains(&i))
                .map(|(i, t)| json!({ "id": i, "title": t }))
                .collect();
            let opened_count = opened.len();
            let closed_count = closed.len();
            Some(json!({
                "opened": opened,
                "closed": closed,
                "opened_count": opened_count,
                "closed_count": closed_count,
                // "windows_changed" is the one-line signal for LLM planners: a new window
                // (dialog/app/view) appeared or an existing one went away.
                "windows_changed": opened_count > 0 || closed_count > 0,
            }))
        }
        _ => None,
    }
}

/// Fetches a `desktop.observe`-style window list via the provided raw invoke channel
/// (fb_bc2b96985d22 ①b). Best-effort: any failure returns `None` and `control.act`
/// simply omits `windows_delta` instead of failing the action.
pub async fn fetch_window_list<F, Fut>(invoke_raw: &F) -> Option<Vec<(String, String)>>
where
    F: Fn(String, Value) -> Fut + Copy,
    Fut: Future<Output = Result<Value, String>>,
{
    let res = invoke_raw(
        "desktop.observe".to_owned(),
        json!({
            "windows_only": true,
            "include_windows": true,
            "no_image": true,
        }),
    )
    .await;
    match res {
        Ok(val) => {
            let wins = extract_window_list(&val);
            if wins.is_empty() {
                None
            } else {
                Some(wins)
            }
        }
        Err(_) => None,
    }
}

pub fn encode_rgb_jpeg(rgb: &RgbImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut buf = Vec::with_capacity(32 * 1024);
    let mut enc = JpegEncoder::new_with_quality(&mut buf, quality.clamp(35, 95));
    enc.encode_image(&DynamicImage::ImageRgb8(rgb.clone()))
        .map_err(|e| format!("编码 JPEG 失败: {e}"))?;
    Ok(buf)
}

pub(crate) fn extract_image_from_capture(val: &Value) -> Result<(Vec<u8>, u32, u32), String> {
    let b64 = val
        .get("image_b64")
        .or_else(|| val.get("imageBase64"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "截屏结果中未包含图像数据".to_owned())?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("解码截屏 Base64 失败: {e}"))?;
    let sw = val
        .get("screen_width")
        .or_else(|| val.get("screenWidth"))
        .or_else(|| val.get("width"))
        .or_else(|| val.get("imageWidth"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let sh = val
        .get("screen_height")
        .or_else(|| val.get("screenHeight"))
        .or_else(|| val.get("height"))
        .or_else(|| val.get("imageHeight"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    Ok((bytes, sw, sh))
}

/// Extract interactive UI targets from either Windows UIA (`desktop.ui`) or Android (`ui.screen`).
pub fn extract_som_marks(
    ui_val: &Value,
    screen_w: u32,
    screen_h: u32,
    max_marks: usize,
) -> Vec<SomMark> {
    let mut raw: Vec<SomMark> = Vec::new();

    let arrays = [
        ui_val.get("targets").and_then(Value::as_array),
        ui_val.get("controls").and_then(Value::as_array),
        ui_val.get("elements").and_then(Value::as_array),
        ui_val.get("nodes").and_then(Value::as_array),
        ui_val
            .get("ui")
            .and_then(|u| u.get("targets").or_else(|| u.get("controls")).or_else(|| u.get("nodes")))
            .and_then(Value::as_array),
    ];

    for arr_opt in arrays {
        let Some(arr) = arr_opt else { continue };
        for item in arr {
            if let Some(m) = parse_node_to_mark(item, screen_w, screen_h) {
                raw.push(m);
            }
        }
    }

    // Recursive tree traversal fallback if a root `tree` or `children` structure was returned.
    if raw.is_empty() {
        if let Some(root) = ui_val.get("tree").or_else(|| ui_val.get("root")) {
            collect_tree_marks(root, screen_w, screen_h, &mut raw, 0);
        }
    }

    // Deduplicate near-identical centers & prioritize labeled/clickable elements.
    raw.sort_by(|a, b| {
        let score = |m: &SomMark| -> i32 {
            let mut s = 0;
            if m.clickable {
                s += 100;
            }
            if !m.label.is_empty() {
                s += 50;
            }
            // Prefer reasonably sized controls over full-screen containers.
            let area = (m.width as i64) * (m.height as i64);
            let full = (screen_w.max(1) as i64) * (screen_h.max(1) as i64);
            if area * 4 < full {
                s += 30;
            }
            s
        };
        score(b)
            .cmp(&score(a))
            .then_with(|| a.cy.cmp(&b.cy))
            .then_with(|| a.cx.cmp(&b.cx))
    });

    let mut deduped: Vec<SomMark> = Vec::new();
    for m in raw {
        if deduped.len() >= max_marks {
            break;
        }
        let near_dup = deduped.iter().any(|d| {
            (d.cx - m.cx).abs() <= 14 && (d.cy - m.cy).abs() <= 14
        });
        if near_dup {
            continue;
        }
        deduped.push(m);
    }

    // Re-sort top-to-bottom, left-to-right so #1, #2, #3 read naturally like a page!
    deduped.sort_by(|a, b| (a.cy / 40).cmp(&(b.cy / 40)).then_with(|| a.cx.cmp(&b.cx)));
    for (idx, m) in deduped.iter_mut().enumerate() {
        m.id = (idx + 1) as u32;
    }
    deduped
}

fn collect_tree_marks(
    node: &Value,
    screen_w: u32,
    screen_h: u32,
    out: &mut Vec<SomMark>,
    depth: usize,
) {
    if depth > 14 || out.len() >= 250 {
        return;
    }
    if let Some(m) = parse_node_to_mark(node, screen_w, screen_h) {
        out.push(m);
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for ch in children {
            collect_tree_marks(ch, screen_w, screen_h, out, depth + 1);
        }
    }
}

fn parse_node_to_mark(item: &Value, screen_w: u32, screen_h: u32) -> Option<SomMark> {
    let (x, y, w, h) = extract_bounds(item)?;
    if w < 8 || h < 8 {
        return None;
    }
    let sw = screen_w.max(1) as i32;
    let sh = screen_h.max(1) as i32;
    // Drop full-screen root wrappers (> 85% of screen area).
    if (w as i64) * (h as i64) * 100 > (sw as i64) * (sh as i64) * 85 {
        return None;
    }
    let cx = (x + w / 2).clamp(0, sw - 1);
    let cy = (y + h / 2).clamp(0, sh - 1);

    let label = item
        .get("label")
        .or_else(|| item.get("name"))
        .or_else(|| item.get("text"))
        .or_else(|| item.get("contentDesc"))
        .or_else(|| item.get("content_desc"))
        .or_else(|| item.get("title"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .chars()
        .take(36)
        .collect::<String>();

    let role = item
        .get("role")
        .or_else(|| item.get("control_type"))
        .or_else(|| item.get("controlType"))
        .or_else(|| item.get("class"))
        .or_else(|| item.get("className"))
        .and_then(Value::as_str)
        .map(|s| s.rsplit('.').next().unwrap_or(s).trim().to_owned())
        .unwrap_or_else(|| "Element".to_owned());

    let editable = item
        .get("editable")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || matches!(
            role.to_ascii_lowercase().as_str(),
            "edit" | "edittext" | "text" | "entry" | "combobox" | "combo box" | "spin button"
        );

    let clickable = item
        .get("clickable")
        .or_else(|| item.get("enabled"))
        .or_else(|| item.get("focusable"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || editable
        || matches!(
            role.to_ascii_lowercase().as_str(),
            "button" | "push button" | "toggle button" | "hyperlink" | "link" | "menuitem" | "menu item" | "tabitem" | "page tab" | "checkbox" | "check box" | "radiobutton" | "radio button"
        );

    let native_id = item
        .get("id")
        .or_else(|| item.get("node_id"))
        .or_else(|| item.get("nodeId"))
        .or_else(|| item.get("path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let value = item
        .get("value")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(48).collect::<String>());

    let resource_id = item
        .get("resourceId")
        .or_else(|| item.get("resource_id"))
        .or_else(|| item.get("automation_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    // Require at least a label, resource_id, editable, or explicit clickable flag to avoid noisy layout panes.
    if label.is_empty() && !clickable && !editable && resource_id.is_none() {
        return None;
    }

    Some(SomMark {
        id: 0,
        label,
        role,
        x: x.clamp(0, sw - 1),
        y: y.clamp(0, sh - 1),
        width: w.min(sw),
        height: h.min(sh),
        cx,
        cy,
        clickable,
        editable,
        native_id,
        value,
        resource_id,
    })
}

fn extract_bounds(item: &Value) -> Option<(i32, i32, i32, i32)> {
    // 1. Nested `bounds` or `rect` object: { left, top, right, bottom } or { x, y, width, height }
    if let Some(b) = item.get("bounds").or_else(|| item.get("rect")).or_else(|| item.get("box")) {
        if let Some(arr) = b.as_array() {
            if arr.len() >= 4 {
                let l = arr[0].as_i64()? as i32;
                let t = arr[1].as_i64()? as i32;
                let r = arr[2].as_i64()? as i32;
                let bt = arr[3].as_i64()? as i32;
                if r > l && bt > t {
                    return Some((l, t, r - l, bt - t));
                }
            }
        } else if let Some(obj) = b.as_object() {
            if let (Some(l), Some(t), Some(r), Some(bt)) = (
                obj.get("left").and_then(Value::as_i64),
                obj.get("top").and_then(Value::as_i64),
                obj.get("right").and_then(Value::as_i64),
                obj.get("bottom").and_then(Value::as_i64),
            ) {
                return Some((l as i32, t as i32, (r - l) as i32, (bt - t) as i32));
            }
            if let (Some(x), Some(y), Some(w), Some(h)) = (
                obj.get("x").or_else(|| obj.get("left")).and_then(Value::as_i64),
                obj.get("y").or_else(|| obj.get("top")).and_then(Value::as_i64),
                obj.get("width").or_else(|| obj.get("w")).and_then(Value::as_i64),
                obj.get("height").or_else(|| obj.get("h")).and_then(Value::as_i64),
            ) {
                return Some((x as i32, y as i32, w as i32, h as i32));
            }
        }
    }
    // 2. Flat fields on the node itself
    if let (Some(l), Some(t), Some(r), Some(bt)) = (
        item.get("left").and_then(Value::as_i64),
        item.get("top").and_then(Value::as_i64),
        item.get("right").and_then(Value::as_i64),
        item.get("bottom").and_then(Value::as_i64),
    ) {
        return Some((l as i32, t as i32, (r - l) as i32, (bt - t) as i32));
    }
    if let (Some(x), Some(y), Some(w), Some(h)) = (
        item.get("x").and_then(Value::as_i64),
        item.get("y").and_then(Value::as_i64),
        item.get("width").or_else(|| item.get("w")).and_then(Value::as_i64),
        item.get("height").or_else(|| item.get("h")).and_then(Value::as_i64),
    ) {
        return Some((x as i32, y as i32, w as i32, h as i32));
    }
    // 3. Center-only point fallback (`cx`/`cy` or `x`/`y`)
    if let (Some(cx), Some(cy)) = (
        item.get("cx").or_else(|| item.get("x")).and_then(Value::as_i64),
        item.get("cy").or_else(|| item.get("y")).and_then(Value::as_i64),
    ) {
        return Some(((cx as i32 - 24).max(0), (cy as i32 - 18).max(0), 48, 36));
    }
    None
}

/// Compact 5×7 bitmap glyphs for digits `0-9` (zero external font dependency).
fn digit_glyph(ch: char) -> Option<[u8; 7]> {
    match ch {
        '0' => Some([0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110]),
        '1' => Some([0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110]),
        '2' => Some([0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111]),
        '3' => Some([0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110]),
        '4' => Some([0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010]),
        '5' => Some([0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110]),
        '6' => Some([0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110]),
        '7' => Some([0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000]),
        '8' => Some([0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110]),
        '9' => Some([0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100]),
        '#' => Some([0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010]),
        _ => None,
    }
}

fn blend_pixel(img: &mut RgbImage, x: i32, y: i32, color: Rgb<u8>, alpha: f32) {
    if x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
        return;
    }
    let p = img.get_pixel_mut(x as u32, y as u32);
    let inv = 1.0 - alpha;
    p[0] = (f32::from(p[0]) * inv + f32::from(color[0]) * alpha) as u8;
    p[1] = (f32::from(p[1]) * inv + f32::from(color[1]) * alpha) as u8;
    p[2] = (f32::from(p[2]) * inv + f32::from(color[2]) * alpha) as u8;
}

fn fill_rect_alpha(img: &mut RgbImage, x: i32, y: i32, w: i32, h: i32, color: Rgb<u8>, alpha: f32) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(img.width() as i32);
    let y1 = (y + h).min(img.height() as i32);
    for py in y0..y1 {
        for px in x0..x1 {
            blend_pixel(img, px, py, color, alpha);
        }
    }
}

fn stroke_rect(img: &mut RgbImage, x: i32, y: i32, w: i32, h: i32, thickness: i32, color: Rgb<u8>) {
    let t = thickness.max(1);
    fill_rect_alpha(img, x, y, w, t, color, 0.92);
    fill_rect_alpha(img, x, y + h - t, w, t, color, 0.92);
    fill_rect_alpha(img, x, y, t, h, color, 0.92);
    fill_rect_alpha(img, x + w - t, y, t, h, color, 0.92);
}

fn draw_badge(img: &mut RgbImage, x: i32, y: i32, text: &str, bg: Rgb<u8>, fg: Rgb<u8>, scale: i32) {
    let s = scale.max(1);
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return;
    }
    let char_w = 6 * s;
    let pad_x = 3 * s;
    let pad_y = 2 * s;
    let box_w = chars.len() as i32 * char_w - s + pad_x * 2;
    let box_h = 7 * s + pad_y * 2;
    let bx = x.clamp(0, (img.width() as i32 - box_w).max(0));
    let by = y.clamp(0, (img.height() as i32 - box_h).max(0));
    fill_rect_alpha(img, bx, by, box_w, box_h, bg, 0.90);
    for (ci, ch) in chars.iter().enumerate() {
        let Some(rows) = digit_glyph(*ch) else {
            continue;
        };
        let gx = bx + pad_x + (ci as i32) * char_w;
        let gy = by + pad_y;
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits & (1 << (4 - rx))) != 0 {
                    fill_rect_alpha(img, gx + rx * s, gy + (ry as i32) * s, s, s, fg, 1.0);
                }
            }
        }
    }
}

/// Renders Set-of-Mark boxes & numbered badges (`#1..#N`) onto an RGB image.
pub fn draw_som_overlay(
    img: &mut RgbImage,
    marks: &[SomMark],
    screen_w: u32,
    screen_h: u32,
) {
    let iw = img.width() as f32;
    let ih = img.height() as f32;
    let sx = iw / screen_w.max(1) as f32;
    let sy = ih / screen_h.max(1) as f32;
    let badge_scale = if img.width().max(img.height()) >= 1400 { 2 } else { 1 };

    for m in marks {
        let x = (m.x as f32 * sx).round() as i32;
        let y = (m.y as f32 * sy).round() as i32;
        let w = ((m.width as f32 * sx).round() as i32).max(10);
        let h = ((m.height as f32 * sy).round() as i32).max(10);
        let role_l = m.role.to_ascii_lowercase();
        let accent = if role_l.contains("edit") || role_l.contains("input") {
            Rgb([245, 158, 11]) // amber for inputs
        } else if m.clickable {
            Rgb([14, 165, 233]) // sky cyan for clickable actions
        } else {
            Rgb([16, 185, 129]) // emerald for info/list controls
        };
        stroke_rect(img, x, y, w, h, 2, accent);
        let tag = m.id.to_string();
        draw_badge(img, x, (y - 12).max(0), &tag, Rgb([15, 23, 42]), Rgb([248, 250, 252]), badge_scale);
    }
}

/// Draws a subtle pixel-coordinate ruler grid (used when no UI tree is available or `grid=true`).
pub fn draw_coordinate_grid(img: &mut RgbImage, screen_w: u32, screen_h: u32) {
    let iw = img.width() as i32;
    let ih = img.height() as i32;
    let cols = 4;
    let rows = 5;
    let line_col = Rgb([56, 189, 248]);
    let bg = Rgb([15, 23, 42]);
    let fg = Rgb([224, 242, 254]);
    let scale = if iw.max(ih) >= 900 { 2 } else { 1 };

    for c in 1..cols {
        let px = iw * c / cols;
        fill_rect_alpha(img, px, 0, 1, ih, line_col, 0.35);
        let coord = ((screen_w as i64 * c as i64) / cols as i64).to_string();
        draw_badge(img, px + 3, 4, &coord, bg, fg, scale);
    }
    for r in 1..rows {
        let py = ih * r / rows;
        fill_rect_alpha(img, 0, py, iw, 1, line_col, 0.35);
        let coord = ((screen_h as i64 * r as i64) / rows as i64).to_string();
        draw_badge(img, 4, py + 3, &coord, bg, fg, scale);
    }
}

pub fn format_som_legend(marks: &[SomMark]) -> String {
    let mut lines = Vec::with_capacity(marks.len());
    for m in marks {
        let text_part = if m.label.is_empty() {
            m.resource_id
                .as_deref()
                .map(|r| format!("id:{r}"))
                .unwrap_or_else(|| if m.editable { "(input)" } else { "(unlabeled)" }.to_owned())
        } else {
            format!("\"{}\"", m.label)
        };
        let mut extras = String::new();
        if m.editable {
            extras.push_str(" [editable]");
        }
        if let Some(ref val) = m.value {
            if val != &m.label {
                extras.push_str(&format!(" val=\"{val}\""));
            }
        }
        lines.push(format!(
            "#{} [{}] {}{} ({},{})",
            m.id, m.role, text_part, extras, m.cx, m.cy
        ));
    }
    lines.join("\n")
}

/// Execute `control.observe`: parallel capture + UI tree + Set-of-Mark/Grid/Crop annotation.
pub async fn run_control_observe<F, Fut>(
    device_id: &str,
    is_phone: bool,
    params: &Value,
    invoke_raw: F,
) -> Result<Value, String>
where
    F: Fn(String, Value) -> Fut + Copy,
    Fut: Future<Output = Result<Value, String>>,
{
    let started = Instant::now();
    let display_id = params
        .get("display_id")
        .or_else(|| params.get("displayId"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0) as i32;
    let display = params
        .get("display")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let want_som = params.get("som").and_then(Value::as_bool).unwrap_or(true);
    let want_grid_opt = params.get("grid").and_then(Value::as_bool);
    let omit_image = params.get("omit_image").and_then(Value::as_bool).unwrap_or(false);
    let max_edge = params
        .get("max_edge")
        .or_else(|| params.get("maxEdge"))
        .and_then(Value::as_u64)
        .unwrap_or(1024)
        .clamp(480, 1920) as u32;
    let quality = params
        .get("quality")
        .and_then(Value::as_u64)
        .unwrap_or(68)
        .clamp(40, 92) as u8;
    let max_marks = params
        .get("max_marks")
        .and_then(Value::as_u64)
        .unwrap_or(40)
        .clamp(5, 80) as usize;

    let mut cap_params = json!({
        "max_edge": max_edge,
        "maxEdge": max_edge,
        "quality": quality.max(72),
    });
    if is_phone {
        cap_params["displayId"] = json!(display_id);
        cap_params["display_id"] = json!(display_id);
    } else if let Some(ref d) = display {
        cap_params["display"] = json!(d);
    }

    let ui_future = async {
        if !want_som {
            return None;
        }
        if is_phone {
            let mut p = json!({
                "displayId": display_id,
                "includeImage": false,
                "include_image": false,
            });
            if let Some(d) = &display {
                p["display"] = json!(d);
            }
            invoke_raw("ui.screen".to_owned(), p).await.ok()
        } else {
            let mut p = json!({ "max_elements": max_marks.saturating_mul(2) });
            if let Some(d) = &display {
                p["display"] = json!(d);
            }
            invoke_raw("desktop.ui".to_owned(), p).await.ok()
        }
    };

    let (cap_res, ui_opt) = tokio::join!(invoke_raw("screen.capture".to_owned(), cap_params), ui_future);
    let cap_val = cap_res?;
    let (img_bytes, raw_sw, raw_sh) = extract_image_from_capture(&cap_val)?;
    let decoded = image::load_from_memory(&img_bytes)
        .map_err(|e| format!("解析截屏图像失败: {e}"))?;
    let screen_w = if raw_sw > 0 { raw_sw } else { decoded.width() };
    let screen_h = if raw_sh > 0 { raw_sh } else { decoded.height() };
    let thumb = compute_frame_thumb(&decoded);

    let marks = ui_opt
        .as_ref()
        .map(|u| extract_som_marks(u, screen_w, screen_h, max_marks))
        .unwrap_or_default();

    store_observation(device_id, display_id, screen_w, screen_h, &marks, Some(thumb));

    // Optional Zoom-in Crop (`crop: {x, y, w, h}` in screen coordinates).
    let crop_spec = params.get("crop").and_then(Value::as_object);
    let mut work_img = if let Some(crop) = crop_spec {
        let cx = crop.get("x").and_then(Value::as_i64).unwrap_or(0).max(0) as u32;
        let cy = crop.get("y").and_then(Value::as_i64).unwrap_or(0).max(0) as u32;
        let cw = crop.get("w").or_else(|| crop.get("width")).and_then(Value::as_u64).unwrap_or(400).max(32) as u32;
        let ch = crop.get("h").or_else(|| crop.get("height")).and_then(Value::as_u64).unwrap_or(400).max(32) as u32;
        let ix = ((cx as f64 / screen_w.max(1) as f64) * decoded.width() as f64).round() as u32;
        let iy = ((cy as f64 / screen_h.max(1) as f64) * decoded.height() as f64).round() as u32;
        let iw = ((cw as f64 / screen_w.max(1) as f64) * decoded.width() as f64)
            .round()
            .max(16.0) as u32;
        let ih = ((ch as f64 / screen_h.max(1) as f64) * decoded.height() as f64)
            .round()
            .max(16.0) as u32;
        let safe_x = ix.min(decoded.width().saturating_sub(1));
        let safe_y = iy.min(decoded.height().saturating_sub(1));
        let safe_w = iw.min(decoded.width().saturating_sub(safe_x)).max(1);
        let safe_h = ih.min(decoded.height().saturating_sub(safe_y)).max(1);
        let cropped = decoded.crop_imm(safe_x, safe_y, safe_w, safe_h);
        // Upscale small crops cleanly so fine UI text is razor-sharp for VLMs.
        if cropped.width().max(cropped.height()) < 640 {
            cropped.resize(640, 640, FilterType::Lanczos3).to_rgb8()
        } else {
            cropped.to_rgb8()
        }
    } else {
        let resized = if decoded.width().max(decoded.height()) > max_edge {
            decoded.resize(max_edge, max_edge, FilterType::Triangle)
        } else {
            decoded
        };
        resized.to_rgb8()
    };

    let mut grid_applied = false;
    if crop_spec.is_none() {
        if !marks.is_empty() {
            draw_som_overlay(&mut work_img, &marks, screen_w, screen_h);
        }
        let should_draw_grid = want_grid_opt.unwrap_or_else(|| want_som && marks.is_empty());
        if should_draw_grid {
            draw_coordinate_grid(&mut work_img, screen_w, screen_h);
            grid_applied = true;
        }
    }

    let out_w = work_img.width();
    let out_h = work_img.height();
    let jpeg_bytes = encode_rgb_jpeg(&work_img, quality)?;
    let image_bytes_len = jpeg_bytes.len();
    let legend = format_som_legend(&marks);

    let mut result = json!({
        "ok": true,
        "display_id": display_id,
        "screen_width": screen_w,
        "screen_height": screen_h,
        "image_width": out_w,
        "image_height": out_h,
        "image_bytes": image_bytes_len,
        "mime": "image/jpeg",
        "som_enabled": want_som,
        "marks_count": marks.len(),
        "grid_applied": grid_applied,
        "legend": legend,
        "marks": marks,
        "elapsed_ms": started.elapsed().as_millis() as u64,
    });
    if let Some(ref ui) = ui_opt {
        for key in ["window", "app_id", "focused_window", "windows"] {
            if let Some(val) = ui.get(key) {
                if !val.is_null() {
                    result[key] = val.clone();
                }
            }
        }
    }
    if let Some(crop) = crop_spec {
        result["crop"] = Value::Object(crop.clone());
    }
    if !omit_image {
        result["image_b64"] =
            json!(base64::engine::general_purpose::STANDARD.encode(&jpeg_bytes));
    }
    Ok(result)
}

/// Resolves a single high-level step (supporting `mark: N`, desktop ops, and phone ops)
/// into `(rpc_action, rpc_params, resolved_mark)`.
pub fn resolve_step_to_rpc(
    device_id: &str,
    is_phone: bool,
    step: &Value,
    default_display: Option<&str>,
    default_display_id: i32,
) -> Result<(String, Value, Option<SomMark>), String> {
    let display_id = step
        .get("display_id")
        .or_else(|| step.get("displayId"))
        .and_then(Value::as_i64)
        .map(|v| v.max(0) as i32)
        .unwrap_or(default_display_id);
    let display = step
        .get("display")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(default_display);

    let mut resolved_mark: Option<SomMark> = None;
    let mut x_opt = step.get("x").and_then(Value::as_i64).map(|v| v as i32);
    let mut y_opt = step.get("y").and_then(Value::as_i64).map(|v| v as i32);

    if let Some(mark_id) = step
        .get("mark")
        .or_else(|| step.get("mark_id"))
        .and_then(Value::as_u64)
        .map(|v| v as u32)
    {
        let m = lookup_cached_mark(device_id, display_id, mark_id).ok_or_else(|| {
            format!("未找到缓存的控件编号 #{mark_id}，请先调用 control.observe 获取最新标注")
        })?;
        x_opt = Some(m.cx);
        y_opt = Some(m.cy);
        resolved_mark = Some(m);
    }

    let op = step
        .get("op")
        .or_else(|| step.get("operation"))
        .or_else(|| step.get("kind"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| {
            if step.get("text").and_then(Value::as_str).is_some() && x_opt.is_none() {
                "text".to_owned()
            } else if step.get("key").or_else(|| step.get("keys")).is_some() {
                "key".to_owned()
            } else if step.get("x2").is_some() || step.get("y2").is_some() {
                "swipe".to_owned()
            } else if step.get("dy").is_some() {
                "scroll".to_owned()
            } else {
                "click".to_owned()
            }
        });

    if is_phone {
        let mut p = serde_json::Map::new();
        p.insert("displayId".to_owned(), json!(display_id));
        match op.as_str() {
            "click" | "tap" | "long_press" | "longtap" => {
                let x = x_opt.ok_or_else(|| "手机点击缺少 x/y 或有效 mark".to_owned())?;
                let y = y_opt.ok_or_else(|| "手机点击缺少 x/y 或有效 mark".to_owned())?;
                p.insert(
                    "operation".to_owned(),
                    json!(if op == "long_press" || op == "longtap" {
                        "long_press"
                    } else {
                        "tap"
                    }),
                );
                p.insert("x".to_owned(), json!(x));
                p.insert("y".to_owned(), json!(y));
            }
            "swipe" => {
                let x1 = step
                    .get("x1")
                    .and_then(Value::as_i64)
                    .map(|v| v as i32)
                    .or(x_opt)
                    .ok_or_else(|| "swipe 缺少起点 x/y".to_owned())?;
                let y1 = step
                    .get("y1")
                    .and_then(Value::as_i64)
                    .map(|v| v as i32)
                    .or(y_opt)
                    .ok_or_else(|| "swipe 缺少起点 x/y".to_owned())?;
                let x2 = step
                    .get("x2")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "swipe 缺少终点 x2/y2".to_owned())? as i32;
                let y2 = step
                    .get("y2")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "swipe 缺少终点 x2/y2".to_owned())? as i32;
                let dur = step
                    .get("duration_ms")
                    .or_else(|| step.get("durationMs"))
                    .and_then(Value::as_u64)
                    .unwrap_or(360);
                p.insert("operation".to_owned(), json!("swipe"));
                p.insert("x1".to_owned(), json!(x1));
                p.insert("y1".to_owned(), json!(y1));
                p.insert("x2".to_owned(), json!(x2));
                p.insert("y2".to_owned(), json!(y2));
                p.insert("durationMs".to_owned(), json!(dur));
            }
            "text" | "type" => {
                let txt = step
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "type 缺少 text 参数".to_owned())?;
                p.insert("operation".to_owned(), json!("type"));
                p.insert("text".to_owned(), json!(txt));
                p.insert(
                    "submit".to_owned(),
                    json!(step.get("submit").and_then(Value::as_bool).unwrap_or(false)),
                );
            }
            "key" | "home" | "back" | "enter" | "recents" => {
                let key = if op == "key" {
                    step.get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("back")
                        .trim()
                        .to_owned()
                } else {
                    op.clone()
                };
                p.insert("operation".to_owned(), json!(key));
                p.insert("key".to_owned(), json!(key));
            }
            "scroll" => {
                // fb_fc4fd8bf0137: repo-wide authoritative convention is `dy > 0 = down`
                // (desktop input.action, isolated_x11, live_motor's OpenSkydive bridge all
                // agree). The previous `dy < 0 → "down"` here inverted phone scrolls;
                // default stays "down" (unwrap_or(3) > 0) so callers omitting dy are
                // unaffected.
                let dir = step
                    .get("direction")
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| {
                        if step.get("dy").and_then(Value::as_i64).unwrap_or(3) > 0 {
                            "down"
                        } else {
                            "up"
                        }
                    });
                p.insert("operation".to_owned(), json!("scroll"));
                p.insert("direction".to_owned(), json!(dir));
            }
            other => {
                p.insert("operation".to_owned(), json!(other));
                if let Some(x) = x_opt {
                    p.insert("x".to_owned(), json!(x));
                }
                if let Some(y) = y_opt {
                    p.insert("y".to_owned(), json!(y));
                }
            }
        }
        return Ok(("input.action".to_owned(), Value::Object(p), resolved_mark));
    }

    // Desktop target (`input.action` -> astmora-control expects `kind: "mouse"` with `action`)
    let mut p = serde_json::Map::new();
    if let Some(d) = display {
        p.insert("display".to_owned(), json!(d));
    }
    match op.as_str() {
        "click" | "tap" | "double_click" | "right_click" => {
            let x = x_opt.ok_or_else(|| "桌面点击缺少 x/y 或有效 mark".to_owned())?;
            let y = y_opt.ok_or_else(|| "桌面点击缺少 x/y 或有效 mark".to_owned())?;
            p.insert("kind".to_owned(), json!("mouse"));
            p.insert(
                "action".to_owned(),
                json!(if op == "double_click" {
                    "double_click"
                } else {
                    "click"
                }),
            );
            p.insert("x".to_owned(), json!(x));
            p.insert("y".to_owned(), json!(y));
            if op == "right_click" {
                p.insert("button".to_owned(), json!("right"));
            }
        }
        "move" => {
            let x = x_opt.ok_or_else(|| "move 缺少 x/y".to_owned())?;
            let y = y_opt.ok_or_else(|| "move 缺少 x/y".to_owned())?;
            p.insert("kind".to_owned(), json!("mouse"));
            p.insert("action".to_owned(), json!("move"));
            p.insert("x".to_owned(), json!(x));
            p.insert("y".to_owned(), json!(y));
        }
        "scroll" => {
            let x = x_opt.unwrap_or(640);
            let y = y_opt.unwrap_or(360);
            // Repo-wide authoritative scroll sign convention: dy > 0 = down, dy < 0 = up.
            let dy = step.get("dy").and_then(Value::as_i64).unwrap_or(4);
            p.insert("kind".to_owned(), json!("mouse"));
            p.insert("action".to_owned(), json!("scroll"));
            p.insert("x".to_owned(), json!(x));
            p.insert("y".to_owned(), json!(y));
            p.insert("dy".to_owned(), json!(dy));
        }
        "text" | "type" => {
            let txt = step
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| "text 缺少文本内容".to_owned())?;
            p.insert("kind".to_owned(), json!("text"));
            p.insert("text".to_owned(), json!(txt));
            if let (Some(x), Some(y)) = (x_opt, y_opt) {
                p.insert("x".to_owned(), json!(x));
                p.insert("y".to_owned(), json!(y));
            }
            p.insert(
                "submit".to_owned(),
                json!(step.get("submit").and_then(Value::as_bool).unwrap_or(false)),
            );
        }
        "key" | "hotkey" => {
            let key = step
                .get("key")
                .or_else(|| step.get("keys"))
                .and_then(Value::as_str)
                .ok_or_else(|| "key/hotkey 缺少 key 参数".to_owned())?;
            p.insert(
                "kind".to_owned(),
                json!(if op == "hotkey" || key.contains('+') {
                    "hotkey"
                } else {
                    "key"
                }),
            );
            p.insert("key".to_owned(), json!(key));
        }
        other => {
            p.insert("kind".to_owned(), json!(other));
            if let Some(x) = x_opt {
                p.insert("x".to_owned(), json!(x));
            }
            if let Some(y) = y_opt {
                p.insert("y".to_owned(), json!(y));
            }
        }
    }
    Ok(("input.action".to_owned(), Value::Object(p), resolved_mark))
}

async fn capture_compact_thumb_and_jpeg<F, Fut>(
    is_phone: bool,
    display: Option<&str>,
    display_id: i32,
    max_edge: u32,
    quality: u8,
    invoke_raw: F,
) -> Result<([u8; THUMB_PIXELS], Vec<u8>, u32, u32, u32, u32), String>
where
    F: Fn(String, Value) -> Fut + Copy,
    Fut: Future<Output = Result<Value, String>>,
{
    let mut cap_params = json!({
        "max_edge": max_edge,
        "maxEdge": max_edge,
        "quality": quality,
    });
    if is_phone {
        cap_params["displayId"] = json!(display_id);
        cap_params["display_id"] = json!(display_id);
    } else if let Some(d) = display {
        cap_params["display"] = json!(d);
    }
    let cap_val = invoke_raw("screen.capture".to_owned(), cap_params).await?;
    let (bytes, raw_sw, raw_sh) = extract_image_from_capture(&cap_val)?;
    let decoded = image::load_from_memory(&bytes).map_err(|e| format!("解析截屏失败: {e}"))?;
    let sw = if raw_sw > 0 { raw_sw } else { decoded.width() };
    let sh = if raw_sh > 0 { raw_sh } else { decoded.height() };
    let thumb = compute_frame_thumb(&decoded);
    let resized = if decoded.width().max(decoded.height()) > max_edge {
        decoded.resize(max_edge, max_edge, FilterType::Triangle)
    } else {
        decoded
    };
    let rgb = resized.to_rgb8();
    let iw = rgb.width();
    let ih = rgb.height();
    let jpeg = encode_rgb_jpeg(&rgb, quality)?;
    Ok((thumb, jpeg, sw, sh, iw, ih))
}

/// Execute `control.act`: resolve mark -> execute -> auto-settle -> diff verify -> compact return.
pub async fn run_control_act<F, Fut>(
    device_id: &str,
    is_phone: bool,
    params: &Value,
    invoke_raw: F,
) -> Result<Value, String>
where
    F: Fn(String, Value) -> Fut + Copy,
    Fut: Future<Output = Result<Value, String>>,
{
    let started = Instant::now();
    let display_id = params
        .get("display_id")
        .or_else(|| params.get("displayId"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0) as i32;
    let display = params
        .get("display")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let verify = params.get("verify").and_then(Value::as_bool).unwrap_or(true);
    let settle_ms = params
        .get("settle_ms")
        .and_then(Value::as_u64)
        .unwrap_or(220)
        .clamp(40, 3000);
    let max_edge = params
        .get("max_edge")
        .and_then(Value::as_u64)
        .unwrap_or(1024)
        .clamp(480, 1920) as u32;
    let return_image = params
        .get("return_image")
        .and_then(Value::as_str)
        .unwrap_or("on_change");

    // SOTA 2026 Hybrid Visual Grounding right inside `control.act`:
    // When `op == "ground_click"` or `target_visual` is supplied without x/y/mark,
    // first check cached SoM marks (<1ms), else run local Qwen3VL-4B coarse-to-fine grounding (~550ms)
    // on BOTH Desktop and Android!
    let mut effective_params = params.clone();
    let mut visual_grounding_meta: Option<Value> = None;
    let raw_op = params
        .get("op")
        .or_else(|| params.get("operation"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let visual_target = params
        .get("target_visual")
        .and_then(Value::as_str)
        .or_else(|| {
            if raw_op == "ground_click" || raw_op == "point_click" {
                params
                    .get("target")
                    .or_else(|| params.get("description"))
                    .and_then(Value::as_str)
            } else {
                None
            }
        })
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(vtarget) = visual_target {
        if params.get("mark").is_none() && params.get("x").is_none() {
            if let Some(som_hit) = find_cached_mark_by_label(device_id, display_id, vtarget) {
                if let Some(obj) = effective_params.as_object_mut() {
                    obj.insert("mark".to_owned(), json!(som_hit.id));
                    if raw_op == "ground_click" || raw_op == "point_click" {
                        obj.insert("op".to_owned(), json!("click"));
                    }
                }
                visual_grounding_meta = Some(json!({
                    "source": "som_cache",
                    "mark_id": som_hit.id,
                    "x": som_hit.cx,
                    "y": som_hit.cy,
                    "latency_ms": 0,
                }));
            } else {
                let mut cap_p = json!({ "max_edge": 1280, "maxEdge": 1280, "quality": 80 });
                if is_phone {
                    cap_p["displayId"] = json!(display_id);
                    cap_p["display_id"] = json!(display_id);
                } else if let Some(d) = display {
                    cap_p["display"] = json!(d);
                }
                let cap_val = invoke_raw("screen.capture".to_owned(), cap_p).await?;
                let (raw_bytes, sw, sh) = extract_image_from_capture(&cap_val)?;
                let grounder = LocalVisualGrounder::from_env();
                let hit = grounder
                    .locate_bytes(vtarget, &raw_bytes, sw, sh, true)
                    .await?;
                if let Some(obj) = effective_params.as_object_mut() {
                    obj.insert("x".to_owned(), json!(hit.x.round() as i64));
                    obj.insert("y".to_owned(), json!(hit.y.round() as i64));
                    if raw_op == "ground_click" || raw_op == "point_click" {
                        obj.insert("op".to_owned(), json!("click"));
                    }
                }
                visual_grounding_meta = Some(json!({
                    "source": "local_visual_grounder",
                    "model": hit.model,
                    "x": hit.x.round() as i64,
                    "y": hit.y.round() as i64,
                    "box_px": hit.box_px,
                    "refined": hit.refined,
                    "confidence": hit.confidence,
                    "latency_ms": hit.latency_ms,
                }));
            }
        }
    }

    let (rpc_action, rpc_params, resolved_mark) =
        resolve_step_to_rpc(device_id, is_phone, &effective_params, display, display_id)?;

    // Desktop transactional auto-focus: when typing with explicit coordinates or a SoM mark,
    // click the target first to guarantee focus (mirroring Android's tap-focus contract) unless
    // semantic ui_action already handled it.
    let desktop_type_focus_xy = if !is_phone
        && rpc_action == "input.action"
        && rpc_params.get("kind").and_then(Value::as_str) == Some("text")
    {
        match (
            rpc_params.get("x").and_then(Value::as_i64),
            rpc_params.get("y").and_then(Value::as_i64),
        ) {
            (Some(x), Some(y)) => Some((x, y)),
            _ => None,
        }
    } else {
        None
    };

    // Reuse cached frame thumb if recent (< 2.5s) to achieve ZERO pre-capture latency!
    let before_thumb = if verify {
        match recent_cached_thumb(device_id, display_id, Duration::from_millis(2500)) {
            Some(t) => Some(t),
            None => capture_compact_thumb_and_jpeg(is_phone, display, display_id, 640, 55, invoke_raw)
                .await
                .ok()
                .map(|(t, ..)| t),
        }
    } else {
        None
    };

    // fb_bc2b96985d22 ①b: snapshot the window list before the action so the response
    // can carry a `windows_delta` (opened/closed window diff) without a second observe.
    let windows_before = if verify && !is_phone {
        fetch_window_list(&invoke_raw).await
    } else {
        None
    };

    // Tier 1 Semantic-First execution for desktop SoM marks with automatic coordinate fallback!
    let mut executed_action = rpc_action.clone();
    let mut action_res_opt: Option<Value> = None;
    if !is_phone {
        if let Some(ref m) = resolved_mark {
            let semantic_op = if rpc_params.get("kind").and_then(Value::as_str) == Some("text") {
                if m.editable && !rpc_params.get("submit").and_then(Value::as_bool).unwrap_or(false) {
                    Some(("set_text", rpc_params.get("text").and_then(Value::as_str)))
                } else {
                    None
                }
            } else if rpc_params.get("action").and_then(Value::as_str) == Some("click")
                && rpc_params.get("button").is_none()
            {
                Some(("click", None))
            } else {
                None
            };
            if let Some((op_name, text_opt)) = semantic_op {
                if m.native_id.is_some() || !m.label.trim().is_empty() {
                    let mut sp = json!({ "operation": op_name });
                    if let Some(ref nid) = m.native_id {
                        sp["id"] = json!(nid);
                    }
                    if !m.label.trim().is_empty() {
                        sp["target"] = json!(m.label);
                    }
                    if let Some(txt) = text_opt {
                        sp["text"] = json!(txt);
                    }
                    if let Some(d) = display {
                        sp["display"] = json!(d);
                    }
                    if let Ok(sem_res) = invoke_raw("desktop.ui_action".to_owned(), sp).await {
                        let sem_ok = sem_res.get("ok").and_then(Value::as_bool) != Some(false)
                            && sem_res.get("verified").and_then(Value::as_bool) != Some(false);
                        if sem_ok {
                            executed_action = "desktop.ui_action".to_owned();
                            action_res_opt = Some(sem_res);
                        }
                    }
                }
            }
        }
    }

    let action_res = match action_res_opt {
        Some(v) => v,
        None => {
            if let Some((fx, fy)) = desktop_type_focus_xy {
                let mut click_p = json!({
                    "kind": "mouse",
                    "action": "click",
                    "x": fx,
                    "y": fy,
                });
                if let Some(d) = display {
                    click_p["display"] = json!(d);
                }
                let _ = invoke_raw("input.action".to_owned(), click_p).await;
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
            invoke_raw(rpc_action.clone(), rpc_params.clone()).await?
        }
    };

    let mut out = json!({
        "ok": true,
        "rpc_action": executed_action,
        "resolved_mark": resolved_mark,
        "action_result": action_res,
    });
    if let Some(gmeta) = visual_grounding_meta {
        out["grounding"] = gmeta;
    }

    if verify {
        tokio::time::sleep(Duration::from_millis(settle_ms)).await;
        let (mut after_thumb, mut jpeg, mut sw, mut sh, mut iw, mut ih) =
            capture_compact_thumb_and_jpeg(is_phone, display, display_id, max_edge, 66, invoke_raw)
                .await?;
        let mut diff_pct = before_thumb
            .as_ref()
            .map(|b| compute_diff_percent(b, &after_thumb))
            .unwrap_or(100.0);
        let mut waited_ms = settle_ms;

        // If UI hasn't finished animating/loading yet, give one brief bonus beat (320ms) and re-check.
        if diff_pct < 0.8 {
            tokio::time::sleep(Duration::from_millis(320)).await;
            waited_ms += 320;
            if let Ok((t2, j2, sw2, sh2, iw2, ih2)) =
                capture_compact_thumb_and_jpeg(is_phone, display, display_id, max_edge, 66, invoke_raw)
                    .await
            {
                after_thumb = t2;
                jpeg = j2;
                sw = sw2;
                sh = sh2;
                iw = iw2;
                ih = ih2;
                diff_pct = before_thumb
                    .as_ref()
                    .map(|b| compute_diff_percent(b, &after_thumb))
                    .unwrap_or(100.0);
            }
        }
        update_cached_thumb(device_id, display_id, after_thumb);
        let changed = diff_pct >= 0.8;
        // fb_bc2b96985d22 ①a: hover-sensitive grading — a click that only produced a
        // hover highlight (selection border) must be distinguishable from a click that
        // actually activated the control, so the planner can retry with double_click.
        let stats = before_thumb
            .as_ref()
            .map(|b| compute_diff_stats(b, &after_thumb))
            .unwrap_or(DiffStats {
                changed_blocks: THUMB_PIXELS,
                soft_blocks: THUMB_PIXELS,
                max_delta: 255,
            });
        let change_kind = stats.change_kind();
        let hint = match change_kind {
            "hover" => Some("hover_only_try_double_click_or_focus"),
            "none" => Some("no_visible_change_check_focus_or_reground"),
            _ => None,
        };
        out["verify"] = json!({
            "changed": changed,
            "diff_percent": diff_pct,
            "settled_ms": waited_ms,
            // `change_kind` grades the pixel change: activation | hover | none.
            // "hover" = the control reacted visually but likely did NOT activate.
            "change_kind": change_kind,
            "hint": hint,
            "soft_diff_percent": ((stats.soft_blocks as f32) * 100.0
                / (THUMB_PIXELS as f32) * 100.0)
                .round()
                / 100.0,
        });
        out["screen_width"] = json!(sw);
        out["screen_height"] = json!(sh);
        out["image_width"] = json!(iw);
        out["image_height"] = json!(ih);
        out["image_bytes"] = json!(jpeg.len());
        out["mime"] = json!("image/jpeg");

        let include_img = match return_image {
            "always" => true,
            "never" => false,
            _ => changed, // "on_change"
        };
        if include_img {
            out["image_b64"] = json!(base64::engine::general_purpose::STANDARD.encode(&jpeg));
        }
    }

    // fb_bc2b96985d22 ①b: post-action window diff (desktop only). Present whenever both
    // sides exposed a window list; `windows_changed=false` means no window opened/closed.
    if verify && !is_phone {
        let windows_after = fetch_window_list(&invoke_raw).await;
        if let Some(delta) = compute_windows_delta(&windows_before, &windows_after) {
            out["windows_delta"] = delta;
        }
    }

    out["elapsed_ms"] = json!(started.elapsed().as_millis() as u64);
    Ok(out)
}

/// Execute `control.batch`: atomic multi-step sequence in ONE round trip with per-step
/// human-takeover guard, optional `expect_change` checkpoints, and one compact final capture.
pub async fn run_control_batch<F, Fut>(
    device_id: &str,
    is_phone: bool,
    params: &Value,
    check_takeover: bool,
    invoke_raw: F,
) -> Result<Value, String>
where
    F: Fn(String, Value) -> Fut + Copy,
    Fut: Future<Output = Result<Value, String>>,
{
    let started = Instant::now();
    let steps = params
        .get("steps")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| "control.batch 需要非空的 steps 数组".to_owned())?;

    let display_id = params
        .get("display_id")
        .or_else(|| params.get("displayId"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0) as i32;
    let display = params
        .get("display")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let stop_on_error = params
        .get("stop_on_error")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let final_observe = params
        .get("final_observe")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let som_after = params
        .get("som_after")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let max_edge = params
        .get("max_edge")
        .and_then(Value::as_u64)
        .unwrap_or(1024)
        .clamp(480, 1920) as u32;

    let mut step_results = Vec::with_capacity(steps.len());
    let mut aborted_reason: Option<String> = None;

    for (idx, step) in steps.iter().enumerate() {
        if check_takeover {
            if let Err(msg) =
                DeviceTakeoverArbiter::global().check_ai_action_allowed(device_id, "input.action")
            {
                aborted_reason = Some(msg);
                break;
            }
        }

        // Pure wait step support: `{ "op": "wait", "ms": 500 }`
        if step
            .get("op")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("wait") || s.eq_ignore_ascii_case("sleep"))
        {
            let ms = step
                .get("ms")
                .or_else(|| step.get("wait_ms"))
                .and_then(Value::as_u64)
                .unwrap_or(400)
                .min(10_000);
            tokio::time::sleep(Duration::from_millis(ms)).await;
            step_results.push(json!({ "index": idx, "op": "wait", "ms": ms, "ok": true }));
            continue;
        }

        let step_t0 = Instant::now();
        let expect_change = step
            .get("expect_change")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let before_thumb = if expect_change {
            capture_compact_thumb_and_jpeg(is_phone, display, display_id, 640, 55, invoke_raw)
                .await
                .ok()
                .map(|(t, ..)| t)
        } else {
            None
        };

        let resolved = resolve_step_to_rpc(device_id, is_phone, step, display, display_id);
        let (rpc_action, rpc_params, resolved_mark) = match resolved {
            Ok(v) => v,
            Err(err) => {
                step_results.push(json!({ "index": idx, "ok": false, "error": err }));
                if stop_on_error {
                    aborted_reason = Some(err);
                    break;
                }
                continue;
            }
        };

        match invoke_raw(rpc_action.clone(), rpc_params).await {
            Ok(res) => {
                let wait_ms = step
                    .get("wait_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(if expect_change { 300 } else { 120 })
                    .min(10_000);
                if wait_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                }
                let mut diff_info = Value::Null;
                if expect_change {
                    if let Ok((after_thumb, ..)) =
                        capture_compact_thumb_and_jpeg(is_phone, display, display_id, 640, 55, invoke_raw)
                            .await
                    {
                        let diff_pct = before_thumb
                            .as_ref()
                            .map(|b| compute_diff_percent(b, &after_thumb))
                            .unwrap_or(100.0);
                        update_cached_thumb(device_id, display_id, after_thumb);
                        let changed = diff_pct >= 0.8;
                        diff_info = json!({ "changed": changed, "diff_percent": diff_pct });
                        if !changed && stop_on_error {
                            step_results.push(json!({
                                "index": idx,
                                "ok": false,
                                "rpc_action": rpc_action,
                                "resolved_mark": resolved_mark,
                                "verify": diff_info,
                                "elapsed_ms": step_t0.elapsed().as_millis() as u64,
                            }));
                            aborted_reason = Some(format!(
                                "步骤 #{idx} 未检测到界面变化 (diff={diff_pct}%)，已提前中止避免盲点"
                            ));
                            break;
                        }
                    }
                }
                step_results.push(json!({
                    "index": idx,
                    "ok": true,
                    "rpc_action": rpc_action,
                    "resolved_mark": resolved_mark,
                    "result": res,
                    "verify": diff_info,
                    "elapsed_ms": step_t0.elapsed().as_millis() as u64,
                }));
            }
            Err(err) => {
                step_results.push(json!({
                    "index": idx,
                    "ok": false,
                    "rpc_action": rpc_action,
                    "error": err,
                    "elapsed_ms": step_t0.elapsed().as_millis() as u64,
                }));
                if stop_on_error {
                    aborted_reason = Some(err);
                    break;
                }
            }
        }
    }

    let mut out = json!({
        "ok": aborted_reason.is_none(),
        "completed_steps": step_results.iter().filter(|r| r["ok"] == true).count(),
        "total_steps": steps.len(),
        "steps": step_results,
        "aborted_reason": aborted_reason,
    });

    if final_observe {
        let obs_params = json!({
            "display": display,
            "display_id": display_id,
            "som": som_after,
            "grid": false,
            "max_edge": max_edge,
            "quality": 66,
            "omit_image": params.get("omit_image").and_then(Value::as_bool).unwrap_or(false),
        });
        if let Ok(obs) = run_control_observe(device_id, is_phone, &obs_params, invoke_raw).await {
            if let Some(b64) = obs.get("image_b64").cloned() {
                out["image_b64"] = b64;
            }
            out["mime"] = json!("image/jpeg");
            out["screen_width"] = obs["screen_width"].clone();
            out["screen_height"] = obs["screen_height"].clone();
            out["image_width"] = obs["image_width"].clone();
            out["image_height"] = obs["image_height"].clone();
            out["image_bytes"] = obs["image_bytes"].clone();
            if som_after {
                out["legend"] = obs["legend"].clone();
                out["marks"] = obs["marks"].clone();
                out["marks_count"] = obs["marks_count"].clone();
            }
        }
    }

    out["elapsed_ms"] = json!(started.elapsed().as_millis() as u64);
    Ok(out)
}

fn macros_file_path() -> PathBuf {
    if let Ok(home) = std::env::var("ASTMORA_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("control_macros.json");
        }
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_owned());
    PathBuf::from(home).join(".astmora").join("control_macros.json")
}

fn load_macros() -> HashMap<String, ControlMacroRecord> {
    let path = macros_file_path();
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<HashMap<String, ControlMacroRecord>>(&s).ok())
        .unwrap_or_default()
}

fn save_macros(map: &HashMap<String, ControlMacroRecord>) -> Result<(), String> {
    let path = macros_file_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = serde_json::to_string_pretty(map).map_err(|e| format!("序列化宏失败: {e}"))?;
    std::fs::write(&path, body).map_err(|e| format!("写入宏文件失败: {e}"))
}

pub fn list_macro_records() -> Vec<ControlMacroRecord> {
    load_macros().into_values().collect()
}

pub fn get_macro_record(name: &str) -> Option<ControlMacroRecord> {
    load_macros().get(name.trim()).cloned()
}

pub fn upsert_macro_record(rec: ControlMacroRecord) -> Result<(), String> {
    let mut macros = load_macros();
    macros.insert(rec.name.clone(), rec);
    save_macros(&macros)
}

fn substitute_vars(val: &Value, vars: &serde_json::Map<String, Value>) -> Value {
    match val {
        Value::String(s) => {
            let mut out = s.clone();
            for (k, v) in vars {
                let placeholder = format!("{{{{{k}}}}}");
                let rep = v
                    .as_str()
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| v.to_string());
                out = out.replace(&placeholder, &rep);
            }
            Value::String(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(|i| substitute_vars(i, vars)).collect()),
        Value::Object(obj) => Value::Object(
            obj.iter()
                .map(|(k, v)| (k.clone(), substitute_vars(v, vars)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Execute `control.macro`: save/list/delete/run parameterized reusable workflows.
pub async fn run_control_macro<F, Fut>(
    device_id: &str,
    is_phone: bool,
    params: &Value,
    check_takeover: bool,
    invoke_raw: F,
) -> Result<Value, String>
where
    F: Fn(String, Value) -> Fut + Copy,
    Fut: Future<Output = Result<Value, String>>,
{
    let mode = params
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("list")
        .trim()
        .to_ascii_lowercase();
    match mode.as_str() {
        "list" => {
            let macros = load_macros();
            let list: Vec<&ControlMacroRecord> = macros.values().collect();
            Ok(json!({ "ok": true, "count": list.len(), "macros": list }))
        }
        "save" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "control.macro save 需要 name".to_owned())?
                .to_owned();
            let steps = params
                .get("steps")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
                .ok_or_else(|| "control.macro save 需要非空 steps".to_owned())?
                .clone();
            let description = params
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let rec = ControlMacroRecord {
                name: name.clone(),
                description,
                steps,
                updated_at: chrono::Utc::now().to_rfc3339(),
            };
            let mut macros = load_macros();
            macros.insert(name.clone(), rec.clone());
            save_macros(&macros)?;
            Ok(json!({ "ok": true, "saved": name, "macro": rec }))
        }
        "delete" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "control.macro delete 需要 name".to_owned())?;
            let mut macros = load_macros();
            let removed = macros.remove(name).is_some();
            save_macros(&macros)?;
            Ok(json!({ "ok": true, "deleted": name, "existed": removed }))
        }
        "run" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "control.macro run 需要 name".to_owned())?;
            let macros = load_macros();
            let rec = macros
                .get(name)
                .ok_or_else(|| format!("未找到已保存的宏 `{name}`"))?;
            let vars = params
                .get("vars")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let resolved_steps: Vec<Value> = rec
                .steps
                .iter()
                .map(|s| substitute_vars(s, &vars))
                .collect();
            let mut batch_params = params.clone();
            if let Some(obj) = batch_params.as_object_mut() {
                obj.insert("steps".to_owned(), Value::Array(resolved_steps));
            }
            let mut res = run_control_batch(
                device_id,
                is_phone,
                &batch_params,
                check_takeover,
                invoke_raw,
            )
            .await?;
            if let Some(obj) = res.as_object_mut() {
                obj.insert("macro_name".to_owned(), json!(name));
            }
            Ok(res)
        }
        other => Err(format!("不支持的 control.macro mode: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn som_extraction_rendering_and_diff_work_cleanly() {
        let ui = json!({
            "controls": [
                { "name": "Start", "control_type": "Button", "bounds": { "left": 10, "top": 1020, "right": 56, "bottom": 1070 }, "clickable": true },
                { "name": "Search", "control_type": "Edit", "bounds": { "left": 80, "top": 1020, "right": 320, "bottom": 1070 }, "clickable": true },
                { "name": "RootWindow", "control_type": "Window", "bounds": { "left": 0, "top": 0, "right": 1920, "bottom": 1080 }, "clickable": false }
            ]
        });
        let marks = extract_som_marks(&ui, 1920, 1080, 40);
        assert_eq!(marks.len(), 2, "full-screen root wrapper should be filtered");
        assert_eq!(marks[0].id, 1);
        assert_eq!(marks[0].label, "Start");
        assert_eq!(marks[1].id, 2);
        assert_eq!(marks[1].label, "Search");

        let mut canvas = RgbImage::from_pixel(640, 360, Rgb([20, 24, 34]));
        let before = compute_frame_thumb(&DynamicImage::ImageRgb8(canvas.clone()));
        draw_som_overlay(&mut canvas, &marks, 1920, 1080);
        draw_coordinate_grid(&mut canvas, 1920, 1080);
        let after = compute_frame_thumb(&DynamicImage::ImageRgb8(canvas.clone()));
        let diff = compute_diff_percent(&before, &after);
        assert!(diff > 0.5, "drawing SoM + grid should register measurable diff (got {diff})");

        let jpeg = encode_rgb_jpeg(&canvas, 68).expect("jpeg encode");
        assert!(jpeg.len() > 500 && jpeg[0] == 0xFF && jpeg[1] == 0xD8);
    }

    #[test]
    fn diff_stats_grade_hover_vs_activation() {
        // fb_bc2b96985d22 ①a: a hover highlight (small area, gentle shift) must grade
        // as "hover" while a real activation (large area, strong shift) grades as
        // "activation", and a still frame grades as "none".
        let before = [128u8; THUMB_PIXELS];
        let mut hover = before;
        // Hover signature: 6 blocks (~0.6%) shift by 20/255 — selection border repaint.
        for i in 0..6 {
            hover[i] = before[i].saturating_add(20);
        }
        let stats = compute_diff_stats(&before, &hover);
        assert_eq!(stats.change_kind(), "hover", "stats={stats:?}");
        assert_eq!(stats.changed_blocks, 6);
        assert_eq!(stats.soft_blocks, 6);
        assert_eq!(stats.max_delta, 20);

        // Activation: 200 blocks (~20%) shift hard.
        let mut activation = before;
        for i in 0..200 {
            activation[i] = before[i].saturating_add(90);
        }
        let stats2 = compute_diff_stats(&before, &activation);
        assert_eq!(stats2.change_kind(), "activation", "stats={stats2:?}");
        assert_eq!(stats2.changed_blocks, 200);

        // No change at all.
        let stats3 = compute_diff_stats(&before, &before);
        assert_eq!(stats3.change_kind(), "none");
        assert_eq!(stats3.max_delta, 0);

        // Single-block flash at extreme magnitude also counts as activation.
        let mut flash = before;
        flash[0] = 255;
        flash[1] = 0;
        let stats4 = compute_diff_stats(&before, &flash);
        assert_eq!(stats4.max_delta, 128);
        // Luma delta: 128->0 is 128 (128->255 is 127); activation-worthy by magnitude.
        assert!(stats4.max_delta >= 96);
        assert_eq!(stats4.change_kind(), "activation");
    }

    #[test]
    fn windows_delta_reports_opened_and_closed_windows() {
        // fb_bc2b96985d22 ①b: the act response must let callers judge "did my click
        // open/activate the target" without a second observe round trip.
        let before = Some(vec![
            ("1".to_owned(), "LibreOffice Start Center".to_owned()),
            ("2".to_owned(), "Terminal".to_owned()),
        ]);
        let after = Some(vec![
            ("1".to_owned(), "LibreOffice Start Center".to_owned()),
            ("2".to_owned(), "Terminal".to_owned()),
            ("3".to_owned(), "Untitled 1 — LibreOffice Writer".to_owned()),
        ]);
        let delta = compute_windows_delta(&before, &after).expect("delta");
        assert_eq!(delta["windows_changed"], true);
        assert_eq!(delta["opened_count"], 1);
        assert_eq!(delta["closed_count"], 0);
        assert_eq!(delta["opened"][0]["title"], "Untitled 1 — LibreOffice Writer");

        // Same window sets: no change.
        let same = compute_windows_delta(&before, &before).expect("delta");
        assert_eq!(same["windows_changed"], false);
        assert_eq!(same["opened_count"], 0);
        assert_eq!(same["closed_count"], 0);

        // Closed a window.
        let closed_case = compute_windows_delta(
            &after,
            &Some(vec![("1".to_owned(), "LibreOffice Start Center".to_owned())]),
        )
        .expect("delta");
        assert_eq!(closed_case["closed_count"], 2);
        assert_eq!(closed_case["opened_count"], 0);

        // Missing either side: omitted (None), not a false negative.
        assert!(compute_windows_delta(&None, &after).is_none());
        assert!(compute_windows_delta(&before, &None).is_none());

        // Parser: extract_window_list reads id/title from an observe-style response.
        let obs = json!({
            "ok": true,
            "windows": [
                { "id": "0x04a0001", "title": "Calculator" },
                { "wid": "0x04a0002", "name": "Files" },
                { "title": "NoIdWindow" },
            ]
        });
        let wins = extract_window_list(&obs);
        assert_eq!(wins.len(), 3);
        assert_eq!(wins[0], ("0x04a0001".to_owned(), "Calculator".to_owned()));
        assert_eq!(wins[1], ("0x04a0002".to_owned(), "Files".to_owned()));
        assert_eq!(wins[2].0, "title:NoIdWindow");
    }

    #[test]
    fn macro_var_substitution_replaces_nested_strings() {
        let step = json!({ "op": "text", "text": "hello {{target}}", "submit": true });
        let vars = json!({ "target": "Astmora" }).as_object().unwrap().clone();
        let out = substitute_vars(&step, &vars);
        assert_eq!(out["text"], "hello Astmora");
    }

    #[test]
    fn desktop_step_resolves_to_mouse_kind_with_action() {
        let (act, params, _) = resolve_step_to_rpc(
            "dev-win",
            false,
            &json!({ "op": "scroll", "x": 960, "y": 540, "dy": -5 }),
            None,
            0,
        )
        .unwrap();
        assert_eq!(act, "input.action");
        assert_eq!(params["kind"], "mouse");
        assert_eq!(params["action"], "scroll");
        assert_eq!(params["dy"], -5);

        let (_, click_p, _) = resolve_step_to_rpc(
            "dev-win",
            false,
            &json!({ "op": "click", "x": 100, "y": 200 }),
            None,
            0,
        )
        .unwrap();
        assert_eq!(click_p["kind"], "mouse");
        assert_eq!(click_p["action"], "click");
    }

    #[test]
    fn phone_scroll_arm_follows_repo_wide_dy_convention() {
        // fb_fc4fd8bf0137: repo-wide convention is `dy > 0 = down`, `dy < 0 = up`,
        // omitted `dy` defaults to `"down"`. Explicit `direction` always wins.
        let cases = [
            (json!({ "op": "scroll", "x": 720, "y": 1584, "dy": 5 }), "down"),
            (json!({ "op": "scroll", "x": 720, "y": 1584, "dy": -5 }), "up"),
            (json!({ "op": "scroll", "x": 720, "y": 1584 }), "down"),
        ];
        for (step, want) in cases {
            let (act, params, _) = resolve_step_to_rpc("dev-phone", true, &step, None, 0).unwrap();
            assert_eq!(act, "input.action");
            assert_eq!(params["operation"], "scroll");
            assert_eq!(params["direction"], want, "step={step}");
        }
        let (_, p, _) = resolve_step_to_rpc(
            "dev-phone",
            true,
            &json!({ "op": "scroll", "direction": "up", "dy": 5 }),
            None,
            0,
        )
        .unwrap();
        assert_eq!(p["direction"], "up", "explicit direction must win over dy");
    }
}
