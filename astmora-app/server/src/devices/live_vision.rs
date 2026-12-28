//! Astmora Live Vision & Context primitives:
//! 1. Change-gated frame ring buffer (`LiveFrameRing`) + Single-App Private Mode pixel masking
//! 2. Per-app behavior notes (`AppNotesStore`)
//! 3. Optional lightweight visual Pointer Lane client (`PointerLaneClient`, e.g. Dexter-1 0.8B)

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use base64::Engine as _;
use chrono::Utc;
use futures::{SinkExt, StreamExt};
use image::{imageops::FilterType, DynamicImage, Rgb, RgbImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue, Message};

use crate::devices::super_control::{
    compute_diff_percent, compute_frame_thumb, encode_rgb_jpeg,
};

const FRAME_RING_CAP: usize = 8;
const FRAME_STALE_FORCE_REFRESH: Duration = Duration::from_secs(15);
const MAX_APPS_NOTES: usize = 20;
const MAX_NOTES_PER_APP: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaskRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Blacks out every pixel outside `rect` so Private Mode never leaks other windows.
pub fn apply_private_window_mask(img: &mut RgbImage, rect: MaskRect) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    let x0 = rect.x.clamp(0, w);
    let y0 = rect.y.clamp(0, h);
    let x1 = rect.x.saturating_add(rect.width.max(0)).clamp(x0, w);
    let y1 = rect.y.saturating_add(rect.height.max(0)).clamp(y0, h);

    for (px, py, pixel) in img.enumerate_pixels_mut() {
        let ix = px as i32;
        let iy = py as i32;
        if ix < x0 || ix >= x1 || iy < y0 || iy >= y1 {
            *pixel = Rgb([0, 0, 0]);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateModeConfig {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_rect: Option<MaskRect>,
}

#[derive(Clone, Debug)]
pub struct TimestampedFrame {
    pub seq: u64,
    pub captured_at_ms: i64,
    pub captured_instant: Instant,
    pub width: u32,
    pub height: u32,
    pub jpeg_bytes: Vec<u8>,
    pub jpeg_b64: String,
    pub thumb: [u8; 1024],
    pub diff_percent: f32,
    pub private_app: Option<String>,
}

impl TimestampedFrame {
    pub fn to_meta_json(&self) -> Value {
        json!({
            "seq": self.seq,
            "captured_at_ms": self.captured_at_ms,
            "width": self.width,
            "height": self.height,
            "diff_percent": self.diff_percent,
            "private_app": self.private_app,
            "bytes": self.jpeg_bytes.len(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveFrameNotice {
    pub device_id: String,
    pub display_id: i32,
    pub seq: u64,
}

#[derive(Default)]
struct RingState {
    seq_counter: u64,
    rings: HashMap<String, VecDeque<TimestampedFrame>>,
    private_configs: HashMap<String, PrivateModeConfig>,
    burst_until: HashMap<String, Instant>,
}

/// Change-gated ring buffer of recent screen frames per `(device_id, display_id)`.
pub struct LiveFrameRing {
    state: Mutex<RingState>,
    frame_tx: broadcast::Sender<LiveFrameNotice>,
}

impl LiveFrameRing {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<LiveFrameRing> = OnceLock::new();
        INSTANCE.get_or_init(Self::new)
    }

    pub fn new() -> Self {
        let (frame_tx, _) = broadcast::channel(64);
        Self {
            state: Mutex::new(RingState::default()),
            frame_tx,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LiveFrameNotice> {
        self.frame_tx.subscribe()
    }

    pub fn notify_action_burst(&self, device_id: &str, display_id: i32, window: Duration) {
        let key = Self::key(device_id, display_id);
        let deadline = Instant::now() + window.clamp(Duration::from_millis(200), Duration::from_secs(10));
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.burst_until.entry(key).or_insert(deadline);
        if deadline > *entry {
            *entry = deadline;
        }
    }

    pub fn is_in_action_burst(&self, device_id: &str, display_id: i32) -> bool {
        let key = Self::key(device_id, display_id);
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .burst_until
            .get(&key)
            .is_some_and(|&deadline| Instant::now() < deadline)
    }

    fn key(device_id: &str, display_id: i32) -> String {
        format!("{}:{display_id}", device_id.trim())
    }

    pub fn set_private_mode(&self, device_id: &str, cfg: PrivateModeConfig) -> PrivateModeConfig {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .private_configs
            .insert(device_id.trim().to_owned(), cfg.clone());
        cfg
    }

    pub fn get_private_mode(&self, device_id: &str) -> PrivateModeConfig {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .private_configs
            .get(device_id.trim())
            .cloned()
            .unwrap_or_default()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ingest_frame_bytes(
        &self,
        device_id: &str,
        display_id: i32,
        raw_bytes: &[u8],
        min_diff_percent: f32,
        private_mask: Option<MaskRect>,
        private_app: Option<String>,
        max_edge: u32,
        quality: u8,
    ) -> Result<Option<TimestampedFrame>, String> {
        let decoded =
            image::load_from_memory(raw_bytes).map_err(|e| format!("解码截屏帧失败: {e}"))?;
        let mut rgb = decoded.to_rgb8();

        let stored_cfg = self.get_private_mode(device_id);
        let eff_mask = private_mask.or_else(|| {
            if stored_cfg.enabled {
                stored_cfg.mask_rect
            } else {
                None
            }
        });
        let eff_app = private_app.or_else(|| {
            if stored_cfg.enabled {
                stored_cfg.app_name.clone()
            } else {
                None
            }
        });

        if let Some(rect) = eff_mask {
            apply_private_window_mask(&mut rgb, rect);
        }

        let dyn_img = DynamicImage::ImageRgb8(rgb);
        let thumb = compute_frame_thumb(&dyn_img);
        let ring_key = Self::key(device_id, display_id);

        let diff_percent = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = guard.rings.get(&ring_key).and_then(|q| q.back()) {
                let diff = compute_diff_percent(&prev.thumb, &thumb);
                if prev.captured_instant.elapsed() < FRAME_STALE_FORCE_REFRESH
                    && diff < min_diff_percent
                {
                    return Ok(None);
                }
                diff
            } else {
                100.0
            }
        };

        let edge = max_edge.clamp(320, 1920);
        let resized = if dyn_img.width().max(dyn_img.height()) > edge {
            dyn_img.resize(edge, edge, FilterType::Triangle)
        } else {
            dyn_img
        };
        let out_rgb = resized.to_rgb8();
        let width = out_rgb.width();
        let height = out_rgb.height();
        let jpeg_bytes = encode_rgb_jpeg(&out_rgb, quality.clamp(35, 95))?;
        let jpeg_b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg_bytes);

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.seq_counter = guard.seq_counter.saturating_add(1);
        let frame = TimestampedFrame {
            seq: guard.seq_counter,
            captured_at_ms: Utc::now().timestamp_millis(),
            captured_instant: Instant::now(),
            width,
            height,
            jpeg_bytes,
            jpeg_b64,
            thumb,
            diff_percent,
            private_app: eff_app,
        };
        let ring = guard
            .rings
            .entry(ring_key)
            .or_insert_with(|| VecDeque::with_capacity(FRAME_RING_CAP));
        if ring.len() >= FRAME_RING_CAP {
            ring.pop_front();
        }
        ring.push_back(frame.clone());
        let seq = frame.seq;
        drop(guard);
        let _ = self.frame_tx.send(LiveFrameNotice {
            device_id: device_id.trim().to_owned(),
            display_id,
            seq,
        });
        Ok(Some(frame))
    }

    /// Zero-reencode fast path for frames already encoded as JPEG (avoids double decode/encode
    /// in `live_planner` when Private Mode masking is inactive).
    #[allow(clippy::too_many_arguments)]
    pub fn ingest_ready_jpeg(
        &self,
        device_id: &str,
        display_id: i32,
        jpeg_bytes: Vec<u8>,
        jpeg_b64: String,
        width: u32,
        height: u32,
        thumb: [u8; 1024],
        private_app: Option<String>,
    ) -> TimestampedFrame {
        let ring_key = Self::key(device_id, display_id);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let diff_percent = guard
            .rings
            .get(&ring_key)
            .and_then(|q| q.back())
            .map(|prev| compute_diff_percent(&prev.thumb, &thumb))
            .unwrap_or(100.0);
        guard.seq_counter = guard.seq_counter.saturating_add(1);
        let frame = TimestampedFrame {
            seq: guard.seq_counter,
            captured_at_ms: Utc::now().timestamp_millis(),
            captured_instant: Instant::now(),
            width,
            height,
            jpeg_bytes,
            jpeg_b64,
            thumb,
            diff_percent,
            private_app,
        };
        let ring = guard
            .rings
            .entry(ring_key)
            .or_insert_with(|| VecDeque::with_capacity(FRAME_RING_CAP));
        if ring.len() >= FRAME_RING_CAP {
            ring.pop_front();
        }
        ring.push_back(frame.clone());
        let seq = frame.seq;
        drop(guard);
        let _ = self.frame_tx.send(LiveFrameNotice {
            device_id: device_id.trim().to_owned(),
            display_id,
            seq,
        });
        frame
    }

    pub fn latest_frame(&self, device_id: &str, display_id: i32) -> Option<TimestampedFrame> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let ring_key = Self::key(device_id, display_id);
        guard.rings.get(&ring_key).and_then(|q| q.back()).cloned()
    }

    pub fn recent_frames(
        &self,
        device_id: &str,
        display_id: i32,
        limit: usize,
    ) -> Vec<TimestampedFrame> {
        if limit == 0 {
            return Vec::new();
        }
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let ring_key = Self::key(device_id, display_id);
        guard
            .rings
            .get(&ring_key)
            .map(|q| {
                let skip = q.len().saturating_sub(limit);
                q.iter().skip(skip).cloned().collect()
            })
            .unwrap_or_default()
    }

    pub fn latest_fresh_frame(
        &self,
        device_id: &str,
        display_id: i32,
        max_age: Duration,
    ) -> Option<TimestampedFrame> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let ring_key = Self::key(device_id, display_id);
        guard
            .rings
            .get(&ring_key)
            .and_then(|q| q.back())
            .filter(|f| f.captured_instant.elapsed() <= max_age)
            .cloned()
    }
}

impl Default for LiveFrameRing {
    fn default() -> Self {
        Self::new()
    }
}

/// Persistent per-app instructions (`~/.astmora/live_app_notes.json`).
/// Never overrides safety confirmations.
pub struct AppNotesStore {
    path: PathBuf,
    notes: Mutex<BTreeMap<String, Vec<String>>>,
}

impl AppNotesStore {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<AppNotesStore> = OnceLock::new();
        INSTANCE.get_or_init(|| Self::new_at(default_notes_path()))
    }

    pub fn new_at(path: PathBuf) -> Self {
        let loaded = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<BTreeMap<String, Vec<String>>>(&raw).ok())
            .unwrap_or_default();
        Self {
            path,
            notes: Mutex::new(loaded),
        }
    }

    fn save_locked(&self, map: &BTreeMap<String, Vec<String>>) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let body = serde_json::to_string_pretty(map)
            .map_err(|e| format!("序列化应用笔记失败: {e}"))?;
        std::fs::write(&self.path, body).map_err(|e| format!("写入应用笔记失败: {e}"))
    }

    pub fn list(&self) -> BTreeMap<String, Vec<String>> {
        self.notes.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn get_for_app(&self, app_name: &str) -> Vec<String> {
        let target = app_name.trim().to_ascii_lowercase();
        if target.is_empty() {
            return Vec::new();
        }
        let guard = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        for (k, v) in guard.iter() {
            if k.eq_ignore_ascii_case(&target) || target.contains(&k.to_ascii_lowercase()) {
                return v.clone();
            }
        }
        Vec::new()
    }

    pub fn add_note(&self, app_name: &str, note: &str) -> Result<Vec<String>, String> {
        let clean_app = app_name.trim();
        let clean_note: String = note.trim().chars().take(240).collect();
        if clean_app.is_empty() || clean_note.is_empty() {
            return Err("应用名称与笔记内容均不能为空".to_owned());
        }
        let mut guard = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        let existing_key = guard
            .keys()
            .find(|k| k.eq_ignore_ascii_case(clean_app))
            .cloned();
        let key = existing_key.unwrap_or_else(|| {
            if guard.len() >= MAX_APPS_NOTES {
                clean_app.to_owned()
            } else {
                clean_app.to_owned()
            }
        });
        if !guard.contains_key(&key) && guard.len() >= MAX_APPS_NOTES {
            return Err(format!("最多支持保存 {MAX_APPS_NOTES} 个应用的笔记"));
        }
        let list = guard.entry(key).or_default();
        if !list.iter().any(|n| n == &clean_note) {
            if list.len() >= MAX_NOTES_PER_APP {
                return Err(format!("每个应用最多支持 {MAX_NOTES_PER_APP} 条笔记"));
            }
            list.push(clean_note);
        }
        let cloned = list.clone();
        self.save_locked(&guard)?;
        Ok(cloned)
    }

    pub fn remove_app(&self, app_name: &str) -> Result<bool, String> {
        let clean = app_name.trim();
        let mut guard = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        let matched = guard
            .keys()
            .find(|k| k.eq_ignore_ascii_case(clean))
            .cloned();
        let removed = matched.and_then(|k| guard.remove(&k)).is_some();
        if removed {
            self.save_locked(&guard)?;
        }
        Ok(removed)
    }

    pub fn clear_all(&self) -> Result<(), String> {
        let mut guard = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
        self.save_locked(&guard)
    }

    pub fn format_notes_prompt(&self, app_name: &str) -> Option<String> {
        let items = self.get_for_app(app_name);
        if items.is_empty() {
            return None;
        }
        let lines = items
            .iter()
            .map(|n| format!("- {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        Some(format!(
            "当前目标应用「{app_name}」的用户偏好笔记（仅在操作该应用时参考，绝不绕过安全确认）：\n{lines}"
        ))
    }
}

fn default_notes_path() -> PathBuf {
    if let Ok(home) = std::env::var("ASTMORA_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("live_app_notes.json");
        }
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_owned());
    PathBuf::from(home).join(".astmora").join("live_app_notes.json")
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PointerHit {
    pub x: f64,
    pub y: f64,
    pub confidence: f32,
    pub latency_ms: u64,
}

/// Validates Pointer Lane endpoint URL: remote hosts require TLS (`wss://` or `https://`),
/// while `ws://` / `http://` are allowed only on loopback unless explicitly overridden.
pub fn validate_pointer_url(raw_url: &str, allow_cleartext: bool) -> Result<String, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err("Pointer Lane URL 不能为空".to_owned());
    }
    let parsed =
        reqwest::Url::parse(trimmed).map_err(|e| format!("无效的 Pointer Lane URL: {e}"))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "ws" | "wss" | "http" | "https") {
        return Err(format!("Pointer Lane 不支持协议 `{scheme}`"));
    }
    let is_tls = matches!(scheme.as_str(), "wss" | "https");
    let host = parsed
        .host_str()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let is_loopback = matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]");
    if !is_tls && !is_loopback && !allow_cleartext {
        return Err(
            "远程 Pointer Lane 服务必须使用 wss:// 或 https://（非本机明文需设置 ASTMORA_POINTER_ALLOW_CLEARTEXT=1）"
                .to_owned(),
        );
    }
    Ok(trimmed.to_owned())
}

pub const DEFAULT_VISUAL_GROUNDER_ENDPOINT: &str = "http://127.0.0.1:11439/v1";
pub const DEFAULT_VISUAL_GROUNDER_MODEL: &str = "Qwen3VL-4B-Instruct";

const VISUAL_GROUNDER_SYSTEM_PROMPT: &str = r#"You are a precise GUI visual grounding model.
Given a screenshot and a target UI element description, locate the exact center of the clickable/interactive target.
Output ONLY one compact JSON object with integer coordinates normalized to 0..1000 (where 0 is left/top edge and 1000 is right/bottom edge):
{"found":true,"x":500,"y":500,"box":[460,480,540,520]}
If the target element is not visible in the image, output ONLY:
{"found":false}
No prose, no markdown fences, no extra keys."#;

#[derive(Clone, Debug, PartialEq)]
pub struct VisualGroundHit {
    pub x: f64,
    pub y: f64,
    pub box_px: Option<[i32; 4]>,
    pub confidence: f32,
    pub latency_ms: u64,
    pub refined: bool,
    pub model: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RawGroundParse {
    pub found: bool,
    pub norm_x: f64,
    pub norm_y: f64,
    pub norm_box: Option<[f64; 4]>,
}

/// Extracts up to `max_nums` floating-point numbers from a substring (tolerating VLM micro-typos
/// such as `{"found":true,"x":465,292,"box":[400,270,535,315]}` where `"y":` was omitted).
fn extract_numbers(s: &str, max_nums: usize) -> Vec<f64> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && out.len() < max_nums {
        let b = bytes[i];
        let is_start = b.is_ascii_digit()
            || (b == b'-' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit());
        if !is_start {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
            i += 1;
        }
        if let Ok(n) = s[start..i].parse::<f64>() {
            if n.is_finite() {
                out.push(n);
            }
        }
    }
    out
}

/// Parses normalized `0..1000` grounding JSON returned by Qwen3-VL / OpenAI-compatible VLMs,
/// with resilient fallback for occasional VLM syntax typos (e.g. missing `"y":` key).
pub fn parse_visual_grounding_reply(raw: &str) -> Option<RawGroundParse> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    let slice = &trimmed[start..=end];

    let (norm_x_raw, norm_y_raw, norm_box) = if let Ok(val) = serde_json::from_str::<Value>(slice) {
        let found = val.get("found").and_then(Value::as_bool).unwrap_or(true);
        if !found {
            return Some(RawGroundParse {
                found: false,
                norm_x: 0.0,
                norm_y: 0.0,
                norm_box: None,
            });
        }
        let nb = val
            .get("box")
            .or_else(|| val.get("bbox_2d"))
            .or_else(|| val.get("bbox"))
            .and_then(Value::as_array)
            .filter(|a| a.len() >= 4)
            .and_then(|a| {
                let x1 = a[0].as_f64()?;
                let y1 = a[1].as_f64()?;
                let x2 = a[2].as_f64()?;
                let y2 = a[3].as_f64()?;
                if [x1, y1, x2, y2].iter().all(|v| v.is_finite()) {
                    Some([
                        x1.clamp(0.0, 1000.0),
                        y1.clamp(0.0, 1000.0),
                        x2.clamp(0.0, 1000.0),
                        y2.clamp(0.0, 1000.0),
                    ])
                } else {
                    None
                }
            });
        let point_arr = val
            .get("point_2d")
            .or_else(|| val.get("point"))
            .and_then(Value::as_array)
            .filter(|a| a.len() >= 2)
            .and_then(|a| Some((a[0].as_f64()?, a[1].as_f64()?)));
        let (nx, ny) = if let (Some(x), Some(y)) = (
            val.get("x").and_then(Value::as_f64),
            val.get("y").and_then(Value::as_f64),
        ) {
            (x, y)
        } else if let Some((px, py)) = point_arr {
            (px, py)
        } else if let Some([x1, y1, x2, y2]) = nb {
            ((x1 + x2) * 0.5, (y1 + y2) * 0.5)
        } else {
            return None;
        };
        (nx, ny, nb)
    } else {
        // Resilient recovery when VLM omits a key (e.g. `"x":465,292,"box":[400,270,535,315]`).
        let low = slice.to_ascii_lowercase();
        if low.contains("\"found\":false") || low.contains("\"found\": false") {
            return Some(RawGroundParse {
                found: false,
                norm_x: 0.0,
                norm_y: 0.0,
                norm_box: None,
            });
        }
        let nb = ["\"box\"", "\"bbox_2d\"", "\"bbox\""]
            .iter()
            .find_map(|k| low.find(k).map(|idx| &slice[idx + k.len()..]))
            .and_then(|tail| {
                let b0 = tail.find('[')?;
                let b1 = tail[b0..].find(']')?;
                let nums = extract_numbers(&tail[b0 + 1..b0 + b1], 4);
                if nums.len() == 4 {
                    Some([
                        nums[0].clamp(0.0, 1000.0),
                        nums[1].clamp(0.0, 1000.0),
                        nums[2].clamp(0.0, 1000.0),
                        nums[3].clamp(0.0, 1000.0),
                    ])
                } else {
                    None
                }
            });
        let xy = low.find("\"x\"").and_then(|idx| {
            let nums = extract_numbers(&slice[idx + 3..], 2);
            if nums.len() == 2 {
                Some((nums[0], nums[1]))
            } else {
                None
            }
        });
        let (nx, ny) = match (xy, nb) {
            (Some((x, y)), _) => (x, y),
            (None, Some([x1, y1, x2, y2])) => ((x1 + x2) * 0.5, (y1 + y2) * 0.5),
            (None, None) => return None,
        };
        (nx, ny, nb)
    };

    if !norm_x_raw.is_finite() || !norm_y_raw.is_finite() {
        return None;
    }
    // Support models emitting either 0..1 floats or 0..1000 integers cleanly.
    let (norm_x, norm_y) = if norm_x_raw <= 1.0
        && norm_y_raw <= 1.0
        && (norm_x_raw > 0.0 || norm_y_raw > 0.0)
        && (norm_x_raw.fract() != 0.0 || norm_y_raw.fract() != 0.0)
    {
        (norm_x_raw * 1000.0, norm_y_raw * 1000.0)
    } else {
        (norm_x_raw, norm_y_raw)
    };
    Some(RawGroundParse {
        found: true,
        norm_x: norm_x.clamp(0.0, 1000.0),
        norm_y: norm_y.clamp(0.0, 1000.0),
        norm_box,
    })
}

/// Computes a clamped fovea zoom ROI (~34% of each edge) centered on `(norm_x, norm_y)` in `0..1000`.
pub fn compute_fovea_crop_rect(norm_x: f64, norm_y: f64, img_w: u32, img_h: u32) -> (u32, u32, u32, u32) {
    let w = img_w.max(1);
    let h = img_h.max(1);
    let cw = ((f64::from(w) * 0.34).round() as u32).clamp(160.min(w), w);
    let ch = ((f64::from(h) * 0.34).round() as u32).clamp(160.min(h), h);
    let cx = ((norm_x.clamp(0.0, 1000.0) / 1000.0) * f64::from(w)).round() as i64;
    let cy = ((norm_y.clamp(0.0, 1000.0) / 1000.0) * f64::from(h)).round() as i64;
    let x0 = (cx - i64::from(cw) / 2).clamp(0, i64::from(w.saturating_sub(cw))) as u32;
    let y0 = (cy - i64::from(ch) / 2).clamp(0, i64::from(h.saturating_sub(ch))) as u32;
    (x0, y0, cw, ch)
}

/// Projects normalized `0..1000` coordinates inside a fovea crop back into full screen pixels.
#[allow(clippy::too_many_arguments)]
pub fn project_crop_norm_to_screen(
    crop_x: u32,
    crop_y: u32,
    crop_w: u32,
    crop_h: u32,
    img_w: u32,
    img_h: u32,
    norm_x: f64,
    norm_y: f64,
    screen_w: u32,
    screen_h: u32,
) -> (f64, f64) {
    let img_px_x = f64::from(crop_x) + (norm_x.clamp(0.0, 1000.0) / 1000.0) * f64::from(crop_w);
    let img_px_y = f64::from(crop_y) + (norm_y.clamp(0.0, 1000.0) / 1000.0) * f64::from(crop_h);
    let sx = (img_px_x / f64::from(img_w.max(1))) * f64::from(screen_w.max(1));
    let sy = (img_px_y / f64::from(img_h.max(1))) * f64::from(screen_h.max(1));
    (
        sx.clamp(0.0, f64::from(screen_w.saturating_sub(1))),
        sy.clamp(0.0, f64::from(screen_h.saturating_sub(1))),
    )
}

/// SOTA 2026 Coarse-to-Fine Direct Visual Grounding client backed by local `Qwen3VL-4B-Instruct`
/// (`ASTMORA_SCREEN_VLM_ENDPOINT`, default `http://127.0.0.1:11439/v1`).
/// Works identically across Desktop (Linux/Win/Mac) and Android high-res screens in ~450-950ms.
#[derive(Clone, Debug)]
pub struct LocalVisualGrounder {
    pub endpoint: String,
    pub model: String,
    api_key: Option<String>,
    timeout_ms: u64,
}

fn grounder_health_cache() -> &'static Mutex<HashMap<String, (Instant, bool)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, bool)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn invalidate_grounder_health_cache() {
    if let Ok(mut cache) = grounder_health_cache().lock() {
        cache.clear();
    }
}

impl LocalVisualGrounder {
    pub fn from_env() -> Self {
        // Never implicitly probe `127.0.0.1:11439` when unconfigured or disabled via
        // `ASTMORA_SCREEN_VLM_ENABLED=false` / `ASTMORA_LOCAL_MODELS_MODE=cloud_only`.
        let endpoint = crate::devices::live_text_screen::configured_vlm_endpoint()
            .unwrap_or_default();
        let model = std::env::var("ASTMORA_SCREEN_VLM_MODEL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_VISUAL_GROUNDER_MODEL.to_owned());
        let api_key = std::env::var("ASTMORA_SCREEN_VLM_API_KEY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let timeout_ms = std::env::var("ASTMORA_GROUNDER_TIMEOUT_MS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|v| v.clamp(2_000, 30_000))
            .unwrap_or(10_000);
        Self {
            endpoint,
            model,
            api_key,
            timeout_ms,
        }
    }

    pub fn is_enabled(&self) -> bool {
        !self.endpoint.trim().is_empty()
    }

    pub async fn is_available(&self) -> bool {
        if !self.is_enabled() {
            return false;
        }
        if let Ok(cache) = grounder_health_cache().lock() {
            if let Some(&(checked_at, ok)) = cache.get(&self.endpoint) {
                if checked_at.elapsed() < Duration::from_secs(15) {
                    return ok;
                }
            }
        }
        let is_local = crate::http::audio::is_local_or_private_endpoint(&self.endpoint);
        let mut builder = reqwest::Client::builder().timeout(Duration::from_millis(800));
        if is_local {
            builder = builder.no_proxy();
        }
        let client = match builder.build() {
            Ok(c) => c,
            Err(_) => return false,
        };
        let url = format!("{}/models", self.endpoint);
        let mut rb = client.get(&url);
        if let Some(ref key) = self.api_key {
            rb = rb.bearer_auth(key);
        }
        let ok = rb.send().await.is_ok_and(|resp| {
            resp.status().is_success()
                || (!is_local && matches!(resp.status().as_u16(), 400 | 401 | 403 | 404 | 405))
        });
        if let Ok(mut cache) = grounder_health_cache().lock() {
            cache.insert(self.endpoint.clone(), (Instant::now(), ok));
        }
        ok
    }

    async fn infer_single_pass(&self, target: &str, jpeg_b64: &str) -> Result<RawGroundParse, String> {
        if !self.is_enabled() {
            return Err("视觉定位服务未启用".to_owned());
        }
        let mut builder = reqwest::Client::builder().timeout(Duration::from_millis(self.timeout_ms));
        if crate::http::audio::is_local_or_private_endpoint(&self.endpoint) {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|e| format!("构建视觉定位客户端失败: {e}"))?;
        let url = format!("{}/chat/completions", self.endpoint);
        let body = json!({
            "model": self.model,
            "temperature": 0.0,
            "max_tokens": 96,
            "messages": [
                { "role": "system", "content": VISUAL_GROUNDER_SYSTEM_PROMPT },
                {
                    "role": "user",
                    "content": [
                        {
                            "type": "image_url",
                            "image_url": { "url": format!("data:image/jpeg;base64,{jpeg_b64}") }
                        },
                        {
                            "type": "text",
                            "text": format!("Locate target UI element: {target}")
                        }
                    ]
                }
            ]
        });
        let mut rb = client.post(&url).json(&body);
        if let Some(ref key) = self.api_key {
            rb = rb.bearer_auth(key);
        }
        let resp = rb
            .send()
            .await
            .map_err(|e| format!("本地视觉定位请求失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("本地视觉定位返回 HTTP {}", resp.status()));
        }
        let payload: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析本地视觉定位 JSON 失败: {e}"))?;
        let content = payload
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or("");
        parse_visual_grounding_reply(content)
            .ok_or_else(|| format!("本地视觉定位未能解析坐标响应: {content}"))
    }

    /// Coarse-to-fine single/two-stage visual grounding returning exact screen pixel coordinates.
    pub async fn locate_bytes(
        &self,
        target: &str,
        raw_jpeg_bytes: &[u8],
        screen_w: u32,
        screen_h: u32,
        allow_fovea_refine: bool,
    ) -> Result<VisualGroundHit, String> {
        let started = Instant::now();
        let decoded = image::load_from_memory(raw_jpeg_bytes)
            .map_err(|e| format!("视觉定位解码画面失败: {e}"))?;
        let img_w = decoded.width().max(1);
        let img_h = decoded.height().max(1);
        let eff_sw = if screen_w > 0 { screen_w } else { img_w };
        let eff_sh = if screen_h > 0 { screen_h } else { img_h };

        // Stage 1: coarse pass on capped <= 1024px frame for ~450-650ms speed.
        let stage1_b64 = if img_w.max(img_h) > 1024 {
            let resized = decoded.resize(1024, 1024, FilterType::Triangle).to_rgb8();
            let bytes = encode_rgb_jpeg(&resized, 78)?;
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        } else {
            base64::engine::general_purpose::STANDARD.encode(raw_jpeg_bytes)
        };

        let coarse = self.infer_single_pass(target, &stage1_b64).await?;
        if !coarse.found {
            return Err(format!("画面中未找到目标控件「{target}」"));
        }

        let box_is_small = coarse.norm_box.is_some_and(|[x1, y1, x2, y2]| {
            (x2 - x1).abs() < 85.0 || (y2 - y1).abs() < 65.0
        });
        let should_refine = allow_fovea_refine
            && img_w >= 480
            && img_h >= 360
            && (eff_sw.max(eff_sh) >= 1400 || box_is_small);

        if should_refine {
            let (cx0, cy0, cw, ch) =
                compute_fovea_crop_rect(coarse.norm_x, coarse.norm_y, img_w, img_h);
            let cropped = decoded.crop_imm(cx0, cy0, cw, ch);
            let sharp_rgb = if cw.max(ch) < 640 {
                cropped.resize(640, 640, FilterType::Lanczos3).to_rgb8()
            } else {
                cropped.to_rgb8()
            };
            if let Ok(crop_bytes) = encode_rgb_jpeg(&sharp_rgb, 84) {
                let crop_b64 = base64::engine::general_purpose::STANDARD.encode(&crop_bytes);
                if let Ok(fine) = self.infer_single_pass(target, &crop_b64).await {
                    if fine.found {
                        let (sx, sy) = project_crop_norm_to_screen(
                            cx0,
                            cy0,
                            cw,
                            ch,
                            img_w,
                            img_h,
                            fine.norm_x,
                            fine.norm_y,
                            eff_sw,
                            eff_sh,
                        );
                        let box_px = fine.norm_box.map(|[bx1, by1, bx2, by2]| {
                            let (px1, py1) = project_crop_norm_to_screen(
                                cx0, cy0, cw, ch, img_w, img_h, bx1, by1, eff_sw, eff_sh,
                            );
                            let (px2, py2) = project_crop_norm_to_screen(
                                cx0, cy0, cw, ch, img_w, img_h, bx2, by2, eff_sw, eff_sh,
                            );
                            [
                                px1.round() as i32,
                                py1.round() as i32,
                                px2.round() as i32,
                                py2.round() as i32,
                            ]
                        });
                        return Ok(VisualGroundHit {
                            x: sx.round(),
                            y: sy.round(),
                            box_px,
                            confidence: 0.94,
                            latency_ms: started.elapsed().as_millis() as u64,
                            refined: true,
                            model: self.model.clone(),
                        });
                    }
                }
            }
        }

        let sx = ((coarse.norm_x / 1000.0) * f64::from(eff_sw))
            .clamp(0.0, f64::from(eff_sw.saturating_sub(1)))
            .round();
        let sy = ((coarse.norm_y / 1000.0) * f64::from(eff_sh))
            .clamp(0.0, f64::from(eff_sh.saturating_sub(1)))
            .round();
        let box_px = coarse.norm_box.map(|[bx1, by1, bx2, by2]| {
            [
                ((bx1 / 1000.0) * f64::from(eff_sw)).round() as i32,
                ((by1 / 1000.0) * f64::from(eff_sh)).round() as i32,
                ((bx2 / 1000.0) * f64::from(eff_sw)).round() as i32,
                ((by2 / 1000.0) * f64::from(eff_sh)).round() as i32,
            ]
        });
        Ok(VisualGroundHit {
            x: sx,
            y: sy,
            box_px,
            confidence: 0.86,
            latency_ms: started.elapsed().as_millis() as u64,
            refined: false,
            model: self.model.clone(),
        })
    }
}

/// Optional lightweight visual grounding client (e.g. Dexter-1 0.8B).
#[derive(Clone, Debug)]
pub struct PointerLaneClient {
    url: String,
    api_key: Option<String>,
}

impl PointerLaneClient {
    pub fn from_env() -> Option<Self> {
        let raw = std::env::var("ASTMORA_POINTER_URL").ok()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let allow_clear = std::env::var("ASTMORA_POINTER_ALLOW_CLEARTEXT")
            .ok()
            .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE"));
        let validated = validate_pointer_url(trimmed, allow_clear).ok()?;
        let api_key = std::env::var("ASTMORA_POINTER_KEY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        Some(Self {
            url: validated,
            api_key,
        })
    }

    pub fn with_url(raw_url: &str, api_key: Option<String>, allow_cleartext: bool) -> Result<Self, String> {
        let url = validate_pointer_url(raw_url, allow_cleartext)?;
        Ok(Self { url, api_key })
    }

    pub async fn locate(
        &self,
        instruction: &str,
        jpeg_b64: &str,
        width: u32,
        height: u32,
    ) -> Result<PointerHit, String> {
        let started = Instant::now();
        let payload = json!({
            "instruction": instruction,
            "image_b64": jpeg_b64,
            "width": width,
            "height": height,
        });

        let val: Value = if self.url.starts_with("ws://") || self.url.starts_with("wss://") {
            let mut req = self
                .url
                .clone()
                .into_client_request()
                .map_err(|e| format!("构造 Pointer WS 请求失败: {e}"))?;
            if let Some(ref key) = self.api_key {
                let hv = HeaderValue::from_str(&format!("Bearer {key}"))
                    .map_err(|e| format!("无效 Pointer Key: {e}"))?;
                req.headers_mut().insert("Authorization", hv);
            }
            let (mut ws, _) = tokio::time::timeout(
                Duration::from_secs(5),
                tokio_tungstenite::connect_async(req),
            )
            .await
            .map_err(|_| "Pointer Lane WS 连接超时".to_owned())?
            .map_err(|e| format!("Pointer Lane WS 连接失败: {e}"))?;

            ws.send(Message::Text(payload.to_string().into()))
                .await
                .map_err(|e| format!("Pointer Lane 发送失败: {e}"))?;

            let reply_text = tokio::time::timeout(Duration::from_secs(8), async {
                while let Some(msg) = ws.next().await {
                    match msg {
                        Ok(Message::Text(t)) => return Ok(t.to_string()),
                        Ok(Message::Close(_)) => return Err("Pointer Lane 连接已关闭".to_owned()),
                        Ok(_) => continue,
                        Err(e) => return Err(format!("Pointer Lane 读取失败: {e}")),
                    }
                }
                Err("Pointer Lane 未返回坐标".to_owned())
            })
            .await
            .map_err(|_| "Pointer Lane 推理超时".to_owned())??;

            serde_json::from_str(&reply_text)
                .map_err(|e| format!("Pointer Lane JSON 解析失败: {e}"))?
        } else {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(8))
                .build()
                .map_err(|e| format!("构建 HTTP 客户端失败: {e}"))?;
            let mut rb = client.post(&self.url).json(&payload);
            if let Some(ref key) = self.api_key {
                rb = rb.bearer_auth(key);
            }
            let resp = rb
                .send()
                .await
                .map_err(|e| format!("Pointer Lane HTTP 请求失败: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("Pointer Lane 返回状态 {}", resp.status()));
            }
            resp.json::<Value>()
                .await
                .map_err(|e| format!("Pointer Lane JSON 解析失败: {e}"))?
        };

        let x = val
            .get("x")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .ok_or_else(|| "Pointer Lane 返回缺少有效 x 坐标".to_owned())?;
        let y = val
            .get("y")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .ok_or_else(|| "Pointer Lane 返回缺少有效 y 坐标".to_owned())?;
        let confidence = val
            .get("confidence")
            .and_then(Value::as_f64)
            .unwrap_or(1.0) as f32;

        Ok(PointerHit {
            x,
            y,
            confidence,
            latency_ms: started.elapsed().as_millis() as u64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_png_bytes(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        let img = RgbImage::from_pixel(w, h, Rgb(rgb));
        let mut out = Vec::new();
        DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn change_gated_ring_skips_identical_frames_and_accepts_changed_frames() {
        let ring = LiveFrameRing::new();
        let f1 = solid_png_bytes(160, 90, [20, 30, 40]);
        let r1 = ring
            .ingest_frame_bytes("dev-ring", 0, &f1, 1.5, None, None, 640, 70)
            .unwrap();
        assert!(r1.is_some());

        // Identical frame -> gated out!
        let r2 = ring
            .ingest_frame_bytes("dev-ring", 0, &f1, 1.5, None, None, 640, 70)
            .unwrap();
        assert!(r2.is_none());

        // Changed frame -> accepted!
        let f2 = solid_png_bytes(160, 90, [200, 210, 220]);
        let r3 = ring
            .ingest_frame_bytes("dev-ring", 0, &f2, 1.5, None, None, 640, 70)
            .unwrap();
        let frame = r3.expect("changed frame accepted");
        assert!(frame.diff_percent > 90.0);
        assert!(ring
            .latest_fresh_frame("dev-ring", 0, Duration::from_secs(5))
            .is_some());
    }

    #[test]
    fn private_window_mask_blacks_out_exterior_pixels_only() {
        let mut img = RgbImage::from_pixel(100, 100, Rgb([200, 150, 100]));
        apply_private_window_mask(
            &mut img,
            MaskRect {
                x: 20,
                y: 30,
                width: 40,
                height: 30,
            },
        );
        assert_eq!(*img.get_pixel(5, 5), Rgb([0, 0, 0]));
        assert_eq!(*img.get_pixel(90, 90), Rgb([0, 0, 0]));
        assert_eq!(*img.get_pixel(35, 45), Rgb([200, 150, 100]));
    }

    #[test]
    fn app_notes_store_crud_and_caps_work() {
        let dir = tempfile::tempdir().unwrap();
        let store = AppNotesStore::new_at(dir.path().join("notes.json"));

        store.add_note("Mail", "Sign emails with 'Best'").unwrap();
        store.add_note("mail", "Keep replies concise").unwrap();
        assert_eq!(store.get_for_app("Mail").len(), 2);

        let prompt = store.format_notes_prompt("Mail").unwrap();
        assert!(prompt.contains("Sign emails"));
        assert!(prompt.contains("绝不绕过安全确认"));

        for i in 0..6 {
            store.add_note("Mail", &format!("Rule {i}")).unwrap();
        }
        assert!(store.add_note("Mail", "Overflow 9th").is_err());

        assert!(store.remove_app("Mail").unwrap());
        assert!(store.get_for_app("Mail").is_empty());
    }

    #[test]
    fn pointer_lane_url_security_enforces_loopback_or_tls() {
        assert!(validate_pointer_url("ws://127.0.0.1:8088/ws", false).is_ok());
        assert!(validate_pointer_url("http://localhost:8088/point", false).is_ok());
        assert!(validate_pointer_url("wss://dexter.example.com/ws", false).is_ok());
        assert!(validate_pointer_url("https://dexter.example.com/point", false).is_ok());
        assert!(validate_pointer_url("ws://10.0.0.5:8088/ws", false).is_err());
        assert!(validate_pointer_url("http://10.0.0.5:8088/point", false).is_err());
        assert!(validate_pointer_url("ws://10.0.0.5:8088/ws", true).is_ok());
    }

    #[test]
    fn visual_grounder_parses_json_and_projects_fovea_crop_accurately() {
        let p1 = parse_visual_grounding_reply(
            "```json\n{\"found\": true, \"x\": 810, \"y\": 683, \"box\": [640, 660, 980, 708]}\n```",
        )
        .unwrap();
        assert!(p1.found);
        assert_eq!(p1.norm_x, 810.0);
        assert_eq!(p1.norm_y, 683.0);
        assert_eq!(p1.norm_box, Some([640.0, 660.0, 980.0, 708.0]));

        let p2 = parse_visual_grounding_reply(r#"{"found": false}"#).unwrap();
        assert!(!p2.found);

        let p3 = parse_visual_grounding_reply(r#"{"bbox_2d": [200, 400, 400, 600]}"#).unwrap();
        assert!(p3.found);
        assert_eq!(p3.norm_x, 300.0);
        assert_eq!(p3.norm_y, 500.0);

        // Resilient parsing of Qwen3-VL micro-typo where `"y":` key is omitted.
        let p4 = parse_visual_grounding_reply(
            r#"{"found":true,"x":465,292,"box":[400,270,535,315]}"#,
        )
        .unwrap();
        assert!(p4.found);
        assert_eq!(p4.norm_x, 465.0);
        assert_eq!(p4.norm_y, 292.0);
        assert_eq!(p4.norm_box, Some([400.0, 270.0, 535.0, 315.0]));

        // Verify fovea crop + projection preserves exact center coordinate on 1440x3168 phone screen.
        let (cx0, cy0, cw, ch) = compute_fovea_crop_rect(500.0, 500.0, 720, 1584);
        let (sx, sy) =
            project_crop_norm_to_screen(cx0, cy0, cw, ch, 720, 1584, 500.0, 500.0, 1440, 3168);
        assert!((sx - 720.0).abs() <= 4.0, "expected ~720 got {sx}");
        assert!((sy - 1584.0).abs() <= 4.0, "expected ~1584 got {sy}");
    }
}
