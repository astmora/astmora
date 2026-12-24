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
}
