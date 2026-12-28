//! Live Text-Screenshot Stream (`live_text_screen`).
//!
//! Converts live screen frames (physical or `@virtual` displays, desktop or Android)
//! into structured Chinese semantic "text screenshots" (`文字扫描件`):
//! - `【画面】` — one-line core scene summary
//! - `【布局与视觉】` — regions, colors, icons, media, popups, focus state
//! - `【关键文字与数据】` — readable titles, numbers, status, URLs
//! - `【可交互锚点】` — buttons/inputs/links with normalized `[x%, y%]` positions
//! - `【变化】` — semantic delta compared with the previous frame
//!
//! Uses a local OpenAI-compatible VLM (`ASTMORA_SCREEN_VLM_ENDPOINT`, e.g. `llama-server`
//! running Qwen3-VL-4B-Instruct on port 11439) first, with automatic fallback to the
//! server's configured `Arc<dyn LlmClient>`.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use base64::Engine as _;
use chrono::Utc;
use image::{imageops::FilterType, DynamicImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, watch, Mutex as AsyncMutex};
use tracing::warn;

use crate::{
    devices::{
        control_tool::DeviceControlToolProvider,
        live_vision::{apply_private_window_mask, LiveFrameRing},
        super_control::{
            compute_diff_percent, compute_frame_thumb, encode_rgb_jpeg, extract_image_from_capture,
        },
    },
    llm::{CompletionRequest, ImageAttachment, LlmClient, LlmMessage},
};

pub const DEFAULT_SCREEN_VLM_MODEL: &str = "Qwen3VL-4B-Instruct";
const HISTORY_CAP: usize = 60;
const BROADCAST_CAP: usize = 32;
const LOCAL_VLM_TIMEOUT_SECS: u64 = 25;
const MAX_SUMMARY_CHARS: usize = 240;
const MAX_DELTA_CHARS: usize = 240;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TextScreenConfig {
    #[serde(default = "default_interval_ms")]
    pub interval_ms: u64,
    #[serde(default = "default_min_diff")]
    pub min_diff_percent: f32,
    #[serde(default = "default_max_edge")]
    pub max_edge: u32,
    #[serde(default = "default_quality")]
    pub quality: u8,
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub display_id: i32,
    #[serde(default = "default_stale_refresh_secs")]
    pub stale_refresh_secs: u64,
    #[serde(default = "default_idle_auto_stop_secs")]
    pub idle_auto_stop_secs: u64,
}

fn default_interval_ms() -> u64 {
    2500
}
fn default_min_diff() -> f32 {
    2.0
}
fn default_max_edge() -> u32 {
    960
}
fn default_quality() -> u8 {
    78
}
fn default_stale_refresh_secs() -> u64 {
    20
}
fn default_idle_auto_stop_secs() -> u64 {
    1800
}

impl Default for TextScreenConfig {
    fn default() -> Self {
        Self {
            interval_ms: default_interval_ms(),
            min_diff_percent: default_min_diff(),
            max_edge: default_max_edge(),
            quality: default_quality(),
            display: None,
            display_id: 0,
            stale_refresh_secs: default_stale_refresh_secs(),
            idle_auto_stop_secs: default_idle_auto_stop_secs(),
        }
    }
}

impl TextScreenConfig {
    pub fn normalized(mut self) -> Self {
        self.interval_ms = self.interval_ms.clamp(800, 30_000);
        self.min_diff_percent = self.min_diff_percent.clamp(0.1, 50.0);
        self.max_edge = self.max_edge.clamp(480, 1920);
        self.quality = self.quality.clamp(45, 95);
        self.display_id = self.display_id.max(0);
        self.stale_refresh_secs = self.stale_refresh_secs.clamp(5, 300);
        self.idle_auto_stop_secs = self.idle_auto_stop_secs.clamp(60, 86_400);
        self.display = self
            .display
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TextScreenSnapshot {
    pub seq: u64,
    pub device_id: String,
    pub display_label: String,
    pub captured_at_ms: i64,
    pub width: u32,
    pub height: u32,
    pub diff_percent: f32,
    pub infer_ms: u64,
    pub engine: String,
    pub summary: String,
    pub delta: String,
    pub markdown: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_app: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TextScreenStatus {
    pub device_id: String,
    pub running: bool,
    pub interval_ms: u64,
    pub min_diff_percent: f32,
    pub max_edge: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    pub display_id: i32,
    pub scans_total: u64,
    pub skipped_unchanged: u64,
    pub errors_total: u64,
    pub avg_infer_ms: u64,
    pub last_infer_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_scan_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub endpoint_configured: bool,
    pub model_configured: String,
    pub history_len: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<TextScreenSnapshot>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TextScreenEvent {
    Snapshot {
        device_id: String,
        snapshot: TextScreenSnapshot,
    },
    Status {
        device_id: String,
        status: TextScreenStatus,
    },
    Error {
        device_id: String,
        message: String,
        at_ms: i64,
    },
}

struct DeviceTextScreenState {
    config: TextScreenConfig,
    running: bool,
    cancel_tx: Option<watch::Sender<bool>>,
    seq_counter: u64,
    scans_total: u64,
    skipped_unchanged: u64,
    errors_total: u64,
    total_infer_ms: u64,
    last_infer_ms: u64,
    last_engine: Option<String>,
    last_scan_at_ms: Option<i64>,
    last_scan_instant: Option<Instant>,
    last_active_instant: Instant,
    last_error: Option<String>,
    last_thumb: Option<[u8; 1024]>,
    history: VecDeque<TextScreenSnapshot>,
}

impl Default for DeviceTextScreenState {
    fn default() -> Self {
        Self {
            config: TextScreenConfig::default(),
            running: false,
            cancel_tx: None,
            seq_counter: 0,
            scans_total: 0,
            skipped_unchanged: 0,
            errors_total: 0,
            total_infer_ms: 0,
            last_infer_ms: 0,
            last_engine: None,
            last_scan_at_ms: None,
            last_scan_instant: None,
            last_active_instant: Instant::now(),
            last_error: None,
            last_thumb: None,
            history: VecDeque::with_capacity(HISTORY_CAP),
        }
    }
}

pub fn configured_vlm_endpoint() -> Option<String> {
    let flag = std::env::var("ASTMORA_SCREEN_VLM_ENABLED")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    if flag
        .as_deref()
        .is_some_and(|v| matches!(v, "0" | "false" | "off" | "no" | "disabled"))
    {
        return None;
    }
    let explicit_enabled = flag
        .as_deref()
        .is_some_and(|v| matches!(v, "1" | "true" | "on" | "yes" | "enabled"));
    let cloud_only = std::env::var("ASTMORA_LOCAL_MODELS_MODE")
        .ok()
        .is_some_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "cloud_only" | "cloud" | "off" | "none" | "disabled"
            )
        });
    let ep = std::env::var("ASTMORA_SCREEN_VLM_ENDPOINT")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())?;
    if cloud_only
        && !explicit_enabled
        && crate::http::audio::is_local_or_private_endpoint(&ep)
    {
        return None;
    }
    Some(ep)
}

pub fn configured_vlm_model() -> String {
    std::env::var("ASTMORA_SCREEN_VLM_MODEL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_SCREEN_VLM_MODEL.to_owned())
}

fn configured_vlm_api_key() -> Option<String> {
    std::env::var("ASTMORA_SCREEN_VLM_API_KEY")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn resolve_chat_completions_url(endpoint: &str) -> String {
    let trimmed = endpoint.trim().trim_end_matches('/');
    if trimmed.ends_with("/chat/completions") {
        trimmed.to_owned()
    } else if trimmed.ends_with("/v1") {
        format!("{trimmed}/chat/completions")
    } else {
        format!("{trimmed}/v1/chat/completions")
    }
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in input.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Strip `<think>...</think>` reasoning blocks and outer markdown code fences.
fn strip_think_and_fences(raw: &str) -> String {
    let mut text = raw.to_owned();
    while let Some(start) = text.find("<think>") {
        if let Some(end_rel) = text[start + 7..].find("</think>") {
            let end = start + 7 + end_rel + 8;
            text.replace_range(start..end, "");
        } else {
            text.truncate(start);
            break;
        }
    }
    let trimmed = text.trim();
    if let Some(after_open) = trimmed.strip_prefix("```") {
        let content = after_open
            .find('\n')
            .map(|i| &after_open[i + 1..])
            .unwrap_or(after_open);
        let stripped = content.trim_end().strip_suffix("```").unwrap_or(content);
        stripped.trim().to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn extract_section(markdown: &str, header: &str) -> Option<String> {
    let mut capturing = false;
    let mut lines = Vec::new();
    for raw_line in markdown.lines() {
        let line = raw_line.trim();
        let normalized = line.trim_start_matches('#').trim_start_matches('*').trim();
        if let Some(rest) = normalized.strip_prefix(header) {
            capturing = true;
            let tail = rest
                .trim_start_matches([':', '：', '*', ' ', '-'])
                .trim();
            if !tail.is_empty() {
                lines.push(tail.to_owned());
            }
            continue;
        }
        if capturing {
            let starts_new_section = (normalized.starts_with('【') && normalized.contains('】'))
                || (line.starts_with("##") && !line.trim_start_matches('#').trim().is_empty());
            if starts_new_section {
                break;
            }
            if !line.is_empty() {
                lines.push(line.to_owned());
            }
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join(" ").trim().to_owned())
    }
}

/// Parse VLM output into `(summary, delta, clean_markdown)`.
pub fn parse_text_screenshot_response(raw: &str) -> (String, String, String) {
    let markdown = strip_think_and_fences(raw);
    if markdown.is_empty() {
        return (String::new(), String::new(), String::new());
    }

    let summary_raw = extract_section(&markdown, "【画面】")
        .or_else(|| {
            markdown
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let delta_raw = extract_section(&markdown, "【变化】").unwrap_or_default();

    (
        truncate_chars(&summary_raw, MAX_SUMMARY_CHARS),
        truncate_chars(&delta_raw, MAX_DELTA_CHARS),
        markdown,
    )
}

/// Build the structured Chinese prompt turning a live frame into a semantic text screenshot.
pub fn build_text_screenshot_prompts(
    prev_summary: Option<&str>,
    width: u32,
    height: u32,
    display: &str,
) -> (String, String) {
    let system = "你是 Astmora 实时画面文字化引擎，负责把实时屏幕画面转写成结构化的中文「文字扫描件」。\
不要只做干巴巴的 OCR 抄字；要像给盲人或纯文本大模型描述一张高信息密度截图那样，准确呈现界面语义、空间布局、图标与图片、配色与状态、关键文字/数据以及可点击锚点。\
严格按以下 5 个中文标题依次输出（每节精炼紧凑，总输出控制在 300 字以内，客观高密度，禁止寒暄、禁止输出思考过程或多余代码块，确保输出完【变化】再结束）：\n\
【画面】一句话概括当前是什么应用/网页/场景及核心状态\n\
【布局与视觉】1~2句描述窗口分布、配色、主要图标/图片、弹窗或焦点高亮\n\
【关键文字与数据】简洁列出可读的重要标题、正文要点、数字指标或提示信息\n\
【可交互锚点】用一行或短列表写出 3~5 个主要按钮/输入框/链接及近似坐标 [x%, y%]\n\
【变化】对比上一帧摘要说明本帧新增、消失或变化的内容（首帧写「首帧扫描」）"
        .to_owned();

    let prev_line = match prev_summary.map(str::trim).filter(|s| !s.is_empty()) {
        Some(prev) => format!("上一帧【画面】摘要：{prev}"),
        None => "上一帧【画面】摘要：无（首帧扫描）".to_owned(),
    };
    let user = format!(
        "目标屏幕：{display}（图像尺寸 {width}x{height}）。\n{prev_line}\n请将当前画面转写为结构化中文「文字扫描件」。"
    );
    (system, user)
}

async fn call_local_openai_vlm(
    client: &reqwest::Client,
    endpoint: &str,
    model: &str,
    api_key: Option<&str>,
    system_prompt: &str,
    user_prompt: &str,
    jpeg_b64: &str,
) -> Result<String, String> {
    let url = resolve_chat_completions_url(endpoint);
    let data_url = format!("data:image/jpeg;base64,{jpeg_b64}");
    let body = json!({
        "model": model,
        "temperature": 0.1,
        "max_tokens": 650,
        "stream": false,
        "messages": [
            { "role": "system", "content": system_prompt },
            {
                "role": "user",
                "content": [
                    { "type": "text", "text": user_prompt },
                    { "type": "image_url", "image_url": { "url": data_url } }
                ]
            }
        ]
    });

    let mut req = client
        .post(&url)
        .timeout(Duration::from_secs(LOCAL_VLM_TIMEOUT_SECS))
        .json(&body);
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("请求本地 VLM ({url}) 失败: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("读取本地 VLM 响应失败: {e}"))?;
    if !status.is_success() {
        return Err(format!(
            "本地 VLM 返回 HTTP {status}: {}",
            truncate_chars(text.trim(), 240)
        ));
    }

    let val: Value =
        serde_json::from_str(&text).map_err(|e| format!("解析本地 VLM JSON 失败: {e}"))?;
    let content = val
        .pointer("/choices/0/message/content")
        .and_then(|v| {
            if let Some(s) = v.as_str() {
                Some(s.to_owned())
            } else if let Some(arr) = v.as_array() {
                let joined = arr
                    .iter()
                    .filter_map(|item| item.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n");
                if joined.is_empty() {
                    None
                } else {
                    Some(joined)
                }
            } else {
                None
            }
        })
        .unwrap_or_default();
    if content.trim().is_empty() {
        return Err("本地 VLM 返回空内容".to_owned());
    }
    Ok(content)
}

async fn transcribe_frame_to_text(
    http_client: &reqwest::Client,
    llm: &Arc<dyn LlmClient>,
    jpeg_b64: &str,
    prev_summary: Option<&str>,
    width: u32,
    height: u32,
    display_label: &str,
) -> Result<(String, String), String> {
    let (system_prompt, user_prompt) =
        build_text_screenshot_prompts(prev_summary, width, height, display_label);

    let mut local_err: Option<String> = None;
    if let Some(endpoint) = configured_vlm_endpoint() {
        let model = configured_vlm_model();
        let api_key = configured_vlm_api_key();
        match call_local_openai_vlm(
            http_client,
            &endpoint,
            &model,
            api_key.as_deref(),
            &system_prompt,
            &user_prompt,
            jpeg_b64,
        )
        .await
        {
            Ok(raw) => return Ok((raw, format!("local-vlm:{model}"))),
            Err(err) => {
                warn!("live_text_screen local VLM failed, falling back to cloud LLM: {err}");
                local_err = Some(err);
            }
        }
    }

    let mut user_msg = LlmMessage::user(user_prompt);
    user_msg.images = vec![ImageAttachment {
        mime_type: "image/jpeg".to_owned(),
        data_base64: jpeg_b64.to_owned(),
    }];
    let req = CompletionRequest {
        model: String::new(),
        messages: vec![LlmMessage::system(system_prompt), user_msg],
        max_output_tokens: Some(650),
        temperature: Some(0.1),
        ..Default::default()
    };
    match llm.complete(req, None, None).await {
        Ok(resp) if !resp.content.trim().is_empty() => Ok((resp.content, "cloud-vlm".to_owned())),
        Ok(_) => Err(match local_err {
            Some(le) => format!("{le}; 云端 VLM 返回空内容"),
            None => "云端 VLM 返回空内容".to_owned(),
        }),
        Err(err) => Err(match local_err {
            Some(le) => format!("{le}; 云端 VLM 失败: {err}"),
            None => format!("云端 VLM 失败: {err}"),
        }),
    }
}

/// Global live text-screenshot engine with per-device rolling history, change gating, and SSE fanout.
pub struct LiveTextScreenEngine {
    states: Mutex<HashMap<String, DeviceTextScreenState>>,
    scan_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    events_tx: broadcast::Sender<TextScreenEvent>,
    http_client: reqwest::Client,
}

impl LiveTextScreenEngine {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<LiveTextScreenEngine> = OnceLock::new();
        INSTANCE.get_or_init(Self::new)
    }

    pub fn new() -> Self {
        let (events_tx, _) = broadcast::channel(BROADCAST_CAP);
        let http_client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(LOCAL_VLM_TIMEOUT_SECS + 5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            states: Mutex::new(HashMap::new()),
            scan_locks: Mutex::new(HashMap::new()),
            events_tx,
            http_client,
        }
    }

    fn scan_lock(&self, device_id: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self.scan_locks.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(device_id.trim().to_owned())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    fn build_status(device_id: &str, st: &DeviceTextScreenState) -> TextScreenStatus {
        let avg_infer_ms = if st.scans_total > 0 {
            st.total_infer_ms / st.scans_total
        } else {
            0
        };
        TextScreenStatus {
            device_id: device_id.to_owned(),
            running: st.running,
            interval_ms: st.config.interval_ms,
            min_diff_percent: st.config.min_diff_percent,
            max_edge: st.config.max_edge,
            display: st.config.display.clone(),
            display_id: st.config.display_id,
            scans_total: st.scans_total,
            skipped_unchanged: st.skipped_unchanged,
            errors_total: st.errors_total,
            avg_infer_ms,
            last_infer_ms: st.last_infer_ms,
            last_engine: st.last_engine.clone(),
            last_scan_at_ms: st.last_scan_at_ms,
            last_error: st.last_error.clone(),
            endpoint_configured: configured_vlm_endpoint().is_some(),
            model_configured: configured_vlm_model(),
            history_len: st.history.len(),
            latest: st.history.back().cloned(),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<TextScreenEvent> {
        self.events_tx.subscribe()
    }

    pub fn has_subscribers(&self) -> bool {
        self.events_tx.receiver_count() > 0
    }

    pub fn status(&self, device_id: &str) -> TextScreenStatus {
        let key = device_id.trim();
        let mut guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) = guard.get_mut(key) {
            st.last_active_instant = Instant::now();
            Self::build_status(key, st)
        } else {
            Self::build_status(key, &DeviceTextScreenState::default())
        }
    }

    pub fn latest(&self, device_id: &str) -> Option<TextScreenSnapshot> {
        let key = device_id.trim();
        let mut guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard.get_mut(key)?;
        st.last_active_instant = Instant::now();
        st.history.back().cloned()
    }

    pub fn history(
        &self,
        device_id: &str,
        limit: usize,
        query: Option<&str>,
    ) -> Vec<TextScreenSnapshot> {
        let key = device_id.trim();
        let q = query
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let max_items = limit.clamp(1, HISTORY_CAP);

        let mut guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = guard.get_mut(key) else {
            return Vec::new();
        };
        st.last_active_instant = Instant::now();

        st.history
            .iter()
            .rev()
            .filter(|snap| match q.as_deref() {
                None => true,
                Some(needle) => {
                    snap.markdown.to_lowercase().contains(needle)
                        || snap.summary.to_lowercase().contains(needle)
                        || snap.delta.to_lowercase().contains(needle)
                        || snap.display_label.to_lowercase().contains(needle)
                }
            })
            .take(max_items)
            .cloned()
            .collect()
    }

    /// Format the latest fresh text screenshot for injection into LLM router prompts.
    pub fn format_prompt_context(&self, device_id: &str, max_age_secs: u64) -> Option<String> {
        let key = device_id.trim();
        let guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard.get(key)?;
        let last_inst = st.last_scan_instant?;
        if last_inst.elapsed() > Duration::from_secs(max_age_secs) {
            return None;
        }
        let snap = st.history.back()?;
        let age_s = last_inst.elapsed().as_secs();
        let mut out = format!(
            "最近扫描（{age_s}秒前，{}，{}x{}，引擎 {}）：\n{}",
            snap.display_label, snap.width, snap.height, snap.engine, snap.markdown
        );
        if !snap.delta.is_empty() && !out.contains("【变化】") {
            out.push_str(&format!("\n【变化】{}", snap.delta));
        }
        Some(out)
    }

    /// Captures a single live frame from the target display (physical or `@virtual` / `ISO-X11`)
    /// and answers a natural-language user question directly via local VLM (`Qwen3VL-4B-Instruct`)
    /// with cloud LLM fallback, respecting `PrivateMode`.
    #[allow(clippy::too_many_arguments)]
    pub async fn ask_screen_question(
        &self,
        provider: Arc<DeviceControlToolProvider>,
        llm: Arc<dyn LlmClient>,
        device_id: &str,
        is_phone: bool,
        display: Option<String>,
        display_id: i32,
        question: &str,
        recent_context: &str,
    ) -> Result<(String, String), String> {
        let dev_id = device_id.trim().to_owned();
        let private_cfg = LiveFrameRing::global().get_private_mode(&dev_id);
        if private_cfg.enabled && private_cfg.mask_rect.is_none() {
            return Ok((
                "当前开启了隐私保护模式，我暂时不查看屏幕画面。".to_owned(),
                "private_mode".to_owned(),
            ));
        }

        let eff_edge: u32 = 960;
        let eff_quality: u8 = 75;
        let mut cap_params = json!({
            "max_edge": eff_edge,
            "maxEdge": eff_edge,
            "quality": eff_quality,
        });
        let display_label = if is_phone {
            cap_params["displayId"] = json!(display_id);
            cap_params["display_id"] = json!(display_id);
            if display_id > 0 {
                format!("虚拟屏 #{display_id}")
            } else {
                "手机主屏".to_owned()
            }
        } else if let Some(ref d) = display {
            cap_params["display"] = json!(d);
            d.clone()
        } else {
            "主屏".to_owned()
        };

        let cap_val = provider
            .invoke_rpc_for_device_id(&dev_id, "screen.capture", cap_params, Some(10_000))
            .await?;
        let (raw_bytes, _sw, _sh) = extract_image_from_capture(&cap_val)?;
        let decoded = image::load_from_memory(&raw_bytes)
            .map_err(|e| format!("解码截屏图像失败: {e}"))?;
        let mut rgb = decoded.to_rgb8();
        if private_cfg.enabled {
            if let Some(rect) = private_cfg.mask_rect {
                apply_private_window_mask(&mut rgb, rect);
            }
        }
        let dyn_img = DynamicImage::ImageRgb8(rgb);
        let resized = if dyn_img.width().max(dyn_img.height()) > eff_edge {
            dyn_img.resize(eff_edge, eff_edge, FilterType::Triangle)
        } else {
            dyn_img
        };
        let jpeg_bytes = encode_rgb_jpeg(&resized.to_rgb8(), eff_quality)?;
        let jpeg_b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg_bytes);

        let system_prompt = "你是桌面视觉助手「小牛」。请严格根据这张实时屏幕截图，用 1~2 句自然、直接、口语化的中文回答用户的问题（尽量不超过65字）。\n\
要求：\n\
1. 如实说出屏幕上实际看到的软件窗口、登录状态（例如是否停在登录/扫码界面、还是已经登录进入主界面）、弹窗或提示文字。\n\
2. 如果目标软件不在画面里，直接如实说没看到它，并简短说明当前画面显示的是什么。\n\
3. 严禁编造画面里不存在的内容，严禁 Markdown 和过度客套卖萌。";

        let ctx_block = if recent_context.trim().is_empty() {
            String::new()
        } else {
            format!("近期上下文：{}\n", recent_context.trim())
        };
        let user_prompt = format!(
            "当前截取画面：{display_label}\n{ctx_block}用户问题：{question}\n请直接看图回答："
        );

        if let Some(endpoint) = configured_vlm_endpoint() {
            let model = configured_vlm_model();
            let api_key = configured_vlm_api_key();
            if let Ok(raw) = call_local_openai_vlm(
                &self.http_client,
                &endpoint,
                &model,
                api_key.as_deref(),
                system_prompt,
                &user_prompt,
                &jpeg_b64,
            )
            .await
            {
                let clean = raw.trim().to_owned();
                if !clean.is_empty() {
                    return Ok((clean, format!("local-vlm:{model}")));
                }
            }
        }

        let mut user_msg = LlmMessage::user(user_prompt);
        user_msg.images = vec![ImageAttachment {
            mime_type: "image/jpeg".to_owned(),
            data_base64: jpeg_b64,
        }];
        let req = CompletionRequest {
            model: String::new(),
            messages: vec![LlmMessage::system(system_prompt), user_msg],
            max_output_tokens: Some(180),
            temperature: Some(0.2),
            ..Default::default()
        };
        let resp = llm
            .complete(req, None, None)
            .await
            .map_err(|e| format!("视觉识图失败: {e}"))?;
        let clean = resp.content.trim().to_owned();
        if clean.is_empty() {
            return Err("视觉识图返回空内容".to_owned());
        }
        Ok((clean, "cloud-vlm".to_owned()))
    }

    /// Capture one frame, apply change gating & privacy mask, transcribe to structured text,
    /// record snapshot, and broadcast to SSE subscribers.
    ///
    /// Returns `Ok(None)` when skipped due to unchanged screen (when `force == false`).
    #[allow(clippy::too_many_arguments)]
    pub async fn scan_once(
        &self,
        device_id: &str,
        provider: &DeviceControlToolProvider,
        llm: &Arc<dyn LlmClient>,
        display: Option<&str>,
        display_id: i32,
        max_edge: u32,
        quality: u8,
        force: bool,
    ) -> Result<Option<TextScreenSnapshot>, String> {
        let dev_id = device_id.trim().to_owned();
        let lock = self.scan_lock(&dev_id);
        let _scan_guard = lock.lock().await;

        let is_phone = provider.is_phone_device_id(&dev_id).await;
        let eff_display = display
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let eff_display_id = display_id.max(0);
        let eff_edge = max_edge.clamp(480, 1920);
        let eff_quality = quality.clamp(45, 95);

        let mut cap_params = json!({
            "max_edge": eff_edge,
            "maxEdge": eff_edge,
            "quality": eff_quality,
        });
        let display_label = if is_phone {
            cap_params["displayId"] = json!(eff_display_id);
            cap_params["display_id"] = json!(eff_display_id);
            if eff_display_id > 0 {
                format!("虚拟屏 #{eff_display_id}")
            } else {
                "主屏".to_owned()
            }
        } else if let Some(ref d) = eff_display {
            cap_params["display"] = json!(d);
            d.clone()
        } else {
            "主屏".to_owned()
        };

        let cap_val = match provider
            .invoke_rpc_for_device_id(&dev_id, "screen.capture", cap_params, Some(15_000))
            .await
        {
            Ok(v) => v,
            Err(err) => {
                self.record_error(&dev_id, &err);
                return Err(err);
            }
        };

        let (raw_bytes, _sw, _sh) = match extract_image_from_capture(&cap_val) {
            Ok(t) => t,
            Err(err) => {
                self.record_error(&dev_id, &err);
                return Err(err);
            }
        };

        // Share every captured screen frame with LiveFrameRing so Realtime / Pointer / Motor
        // lanes reuse live observations with zero redundant screen.capture RPCs.
        let _ = LiveFrameRing::global().ingest_frame_bytes(
            &dev_id,
            eff_display_id,
            &raw_bytes,
            0.8,
            None,
            None,
            eff_edge.max(1280),
            eff_quality,
        );

        let decoded = match image::load_from_memory(&raw_bytes) {
            Ok(img) => img,
            Err(e) => {
                let err = format!("解码截屏图像失败: {e}");
                self.record_error(&dev_id, &err);
                return Err(err);
            }
        };

        let mut rgb = decoded.to_rgb8();
        let private_cfg = LiveFrameRing::global().get_private_mode(&dev_id);
        let private_app = if private_cfg.enabled {
            if let Some(rect) = private_cfg.mask_rect {
                apply_private_window_mask(&mut rgb, rect);
            }
            private_cfg.app_name.clone()
        } else {
            None
        };

        let dyn_img = DynamicImage::ImageRgb8(rgb);
        let thumb = compute_frame_thumb(&dyn_img);

        let (diff_percent, prev_summary) = {
            let mut guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
            let st = guard.entry(dev_id.clone()).or_default();
            let diff = match st.last_thumb {
                Some(ref prev) => compute_diff_percent(prev, &thumb),
                None => 100.0,
            };
            let stale_elapsed = st
                .last_scan_instant
                .map(|i| i.elapsed() >= Duration::from_secs(st.config.stale_refresh_secs))
                .unwrap_or(true);
            if !force && st.last_thumb.is_some() && !stale_elapsed && diff < st.config.min_diff_percent
            {
                st.skipped_unchanged = st.skipped_unchanged.saturating_add(1);
                let status = Self::build_status(&dev_id, st);
                drop(guard);
                let _ = self.events_tx.send(TextScreenEvent::Status {
                    device_id: dev_id,
                    status,
                });
                return Ok(None);
            }
            let prev_sum = st.history.back().map(|s| s.summary.clone());
            (diff, prev_sum)
        };

        let resized = if dyn_img.width().max(dyn_img.height()) > eff_edge {
            dyn_img.resize(eff_edge, eff_edge, FilterType::Triangle)
        } else {
            dyn_img
        };
        let out_rgb = resized.to_rgb8();
        let width = out_rgb.width();
        let height = out_rgb.height();
        let jpeg_bytes = match encode_rgb_jpeg(&out_rgb, eff_quality) {
            Ok(b) => b,
            Err(err) => {
                self.record_error(&dev_id, &err);
                return Err(err);
            }
        };
        let jpeg_b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg_bytes);

        let started = Instant::now();
        let (raw_text, engine) = match transcribe_frame_to_text(
            &self.http_client,
            llm,
            &jpeg_b64,
            prev_summary.as_deref(),
            width,
            height,
            &display_label,
        )
        .await
        {
            Ok(pair) => pair,
            Err(err) => {
                self.record_error(&dev_id, &err);
                return Err(err);
            }
        };
        let infer_ms = started.elapsed().as_millis() as u64;
        let (summary, delta, markdown) = parse_text_screenshot_response(&raw_text);
        let now_ms = Utc::now().timestamp_millis();

        let (snapshot, status) = {
            let mut guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
            let st = guard.entry(dev_id.clone()).or_default();
            st.seq_counter = st.seq_counter.saturating_add(1);
            st.scans_total = st.scans_total.saturating_add(1);
            st.total_infer_ms = st.total_infer_ms.saturating_add(infer_ms);
            st.last_infer_ms = infer_ms;
            st.last_engine = Some(engine.clone());
            st.last_scan_at_ms = Some(now_ms);
            st.last_scan_instant = Some(Instant::now());
            st.last_error = None;
            st.last_thumb = Some(thumb);

            let snap = TextScreenSnapshot {
                seq: st.seq_counter,
                device_id: dev_id.clone(),
                display_label,
                captured_at_ms: now_ms,
                width,
                height,
                diff_percent,
                infer_ms,
                engine,
                summary,
                delta,
                markdown,
                private_app,
            };
            if st.history.len() >= HISTORY_CAP {
                st.history.pop_front();
            }
            st.history.push_back(snap.clone());
            let status = Self::build_status(&dev_id, st);
            (snap, status)
        };

        let _ = self.events_tx.send(TextScreenEvent::Snapshot {
            device_id: dev_id.clone(),
            snapshot: snapshot.clone(),
        });
        let _ = self.events_tx.send(TextScreenEvent::Status {
            device_id: dev_id,
            status,
        });
        Ok(Some(snapshot))
    }

    fn record_error(&self, device_id: &str, err: &str) {
        let now_ms = Utc::now().timestamp_millis();
        let status = {
            let mut guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
            let st = guard.entry(device_id.to_owned()).or_default();
            st.errors_total = st.errors_total.saturating_add(1);
            st.last_error = Some(err.to_owned());
            Self::build_status(device_id, st)
        };
        let _ = self.events_tx.send(TextScreenEvent::Error {
            device_id: device_id.to_owned(),
            message: err.to_owned(),
            at_ms: now_ms,
        });
        let _ = self.events_tx.send(TextScreenEvent::Status {
            device_id: device_id.to_owned(),
            status,
        });
    }

    /// Start (or reconfigure & restart) the background change-gated text-screen scanner.
    pub fn start_scanner(
        &'static self,
        device_id: &str,
        provider: DeviceControlToolProvider,
        llm: Arc<dyn LlmClient>,
        config: TextScreenConfig,
    ) -> TextScreenStatus {
        let dev_id = device_id.trim().to_owned();
        let cfg = config.normalized();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);

        let status = {
            let mut guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
            let st = guard.entry(dev_id.clone()).or_default();
            if let Some(prev_tx) = st.cancel_tx.take() {
                let _ = prev_tx.send(true);
            }
            st.config = cfg.clone();
            st.running = true;
            st.cancel_tx = Some(cancel_tx);
            st.last_active_instant = Instant::now();
            st.last_error = None;
            Self::build_status(&dev_id, st)
        };

        let _ = self.events_tx.send(TextScreenEvent::Status {
            device_id: dev_id.clone(),
            status: status.clone(),
        });

        let task_dev = dev_id.clone();
        let interval = Duration::from_millis(cfg.interval_ms);
        let idle_limit = Duration::from_secs(cfg.idle_auto_stop_secs);
        tokio::spawn(async move {
            let mut first = true;
            loop {
                if *cancel_rx.borrow() {
                    break;
                }
                if self.has_subscribers() {
                    let mut guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(st) = guard.get_mut(&task_dev) {
                        st.last_active_instant = Instant::now();
                    }
                } else {
                    let idle = {
                        let guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
                        guard
                            .get(&task_dev)
                            .map(|st| st.last_active_instant.elapsed() >= idle_limit)
                            .unwrap_or(true)
                    };
                    if idle {
                        self.stop_scanner(&task_dev);
                        break;
                    }
                }

                let _ = self
                    .scan_once(
                        &task_dev,
                        &provider,
                        &llm,
                        cfg.display.as_deref(),
                        cfg.display_id,
                        cfg.max_edge,
                        cfg.quality,
                        first,
                    )
                    .await;
                first = false;

                tokio::select! {
                    _ = tokio::time::sleep(interval) => {}
                    changed = cancel_rx.changed() => {
                        if changed.is_err() || *cancel_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        });

        status
    }

    pub fn stop_scanner(&self, device_id: &str) -> TextScreenStatus {
        let dev_id = device_id.trim();
        let status = {
            let mut guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
            let st = guard.entry(dev_id.to_owned()).or_default();
            if let Some(tx) = st.cancel_tx.take() {
                let _ = tx.send(true);
            }
            st.running = false;
            Self::build_status(dev_id, st)
        };
        let _ = self.events_tx.send(TextScreenEvent::Status {
            device_id: dev_id.to_owned(),
            status: status.clone(),
        });
        status
    }
}

impl Default for LiveTextScreenEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_structured_chinese_text_screenshot_and_strips_think() {
        let raw = "<think>analyze image carefully</think>\n```markdown\n\
【画面】Chrome 正在显示百度搜索「AMD Ryzen AI Max 395」结果页。\n\
【布局与视觉】白底蓝色高亮，顶部搜索栏与标签页，左侧为主要搜索结果卡片，右侧为相关热搜。\n\
【关键文字与数据】AMD Ryzen AI Max+ 395 搭载 Radeon 8060S，128GB 统一内存。\n\
【可交互锚点】搜索框 [32%, 8%]；百度一下按钮 [58%, 8%]；第一条结果标题 [28%, 27%]\n\
【变化】从桌面空白切换到百度搜索结果页\n\
```";
        let (summary, delta, md) = parse_text_screenshot_response(raw);
        assert!(!md.contains("<think>"));
        assert!(!md.contains("```"));
        assert_eq!(
            summary,
            "Chrome 正在显示百度搜索「AMD Ryzen AI Max 395」结果页。"
        );
        assert_eq!(delta, "从桌面空白切换到百度搜索结果页");
        assert!(md.contains("【可交互锚点】"));
    }

    #[test]
    fn builds_prompts_with_and_without_previous_summary() {
        let (sys1, user1) = build_text_screenshot_prompts(None, 960, 540, "@virtual");
        assert!(sys1.contains("【画面】"));
        assert!(sys1.contains("【可交互锚点】"));
        assert!(user1.contains("首帧扫描"));
        assert!(user1.contains("960x540"));

        let (_sys2, user2) =
            build_text_screenshot_prompts(Some("百度首页"), 1440, 810, "DP-8");
        assert!(user2.contains("百度首页"));
        assert!(user2.contains("DP-8"));
    }

    #[test]
    fn history_search_and_prompt_context_respect_limit_and_query() {
        let engine = LiveTextScreenEngine::new();
        {
            let mut guard = engine.states.lock().unwrap();
            let st = guard.entry("dev-1".to_owned()).or_default();
            st.last_scan_instant = Some(Instant::now());
            st.history.push_back(TextScreenSnapshot {
                seq: 1,
                device_id: "dev-1".into(),
                display_label: "@virtual".into(),
                captured_at_ms: 1000,
                width: 960,
                height: 540,
                diff_percent: 100.0,
                infer_ms: 800,
                engine: "local-vlm:Qwen3VL-4B-Instruct".into(),
                summary: "百度搜索深圳天气".into(),
                delta: "首帧扫描".into(),
                markdown: "【画面】百度搜索深圳天气\n【关键文字与数据】今日多云 22℃".into(),
                private_app: None,
            });
            st.history.push_back(TextScreenSnapshot {
                seq: 2,
                device_id: "dev-1".into(),
                display_label: "@virtual".into(),
                captured_at_ms: 2000,
                width: 960,
                height: 540,
                diff_percent: 35.0,
                infer_ms: 720,
                engine: "local-vlm:Qwen3VL-4B-Instruct".into(),
                summary: "GitHub 仓库首页".into(),
                delta: "跳转到 GitHub".into(),
                markdown: "【画面】GitHub 仓库首页\n【变化】跳转到 GitHub".into(),
                private_app: None,
            });
        }

        let hits = engine.history("dev-1", 10, Some("天气"));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].seq, 1);

        let all = engine.history("dev-1", 1, None);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].seq, 2);

        let ctx = engine.format_prompt_context("dev-1", 45).unwrap();
        assert!(ctx.contains("GitHub 仓库首页"));
        assert!(ctx.contains("@virtual"));
    }

    #[test]
    fn resolves_openai_chat_completions_urls() {
        assert_eq!(
            resolve_chat_completions_url("http://127.0.0.1:11439/v1"),
            "http://127.0.0.1:11439/v1/chat/completions"
        );
        assert_eq!(
            resolve_chat_completions_url("http://127.0.0.1:11439/"),
            "http://127.0.0.1:11439/v1/chat/completions"
        );
        assert_eq!(
            resolve_chat_completions_url("http://127.0.0.1:11439/v1/chat/completions"),
            "http://127.0.0.1:11439/v1/chat/completions"
        );
    }

    #[test]
    fn status_and_stop_do_not_panic_for_unknown_device() {
        let engine = LiveTextScreenEngine::new();
        let st = engine.status("unknown-dev");
        assert!(!st.running);
        assert_eq!(st.history_len, 0);
        let stopped = engine.stop_scanner("unknown-dev");
        assert!(!stopped.running);
    }
}
