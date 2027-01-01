#![allow(unused_imports)]
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, RwLock,
    },
    time::Duration,
};

use async_trait::async_trait;
use axum::body::Bytes;
use base64::Engine as _;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex as AsyncMutex};

use crate::{
    domain::{host_matches_allowlist, AgentConfig, CredentialStore, SessionKind, HUB_AGENT_ID},
    llm::{ImageAttachment, ToolDefinition},
    runtime::{
        BroadcastEvent, Runtime, RuntimeEvent, ToolContext, ToolExecutionOutput, ToolProvider,
        ToolSafetyClass,
    },
};

use super::cdp::{
    inspect_element_js, map_key_combo, page_snapshot_js, resolve_cdp_ws_url,
    split_text_pseudo_selector_js, CdpClient, CdpEvent, ManagedChrome,
};

pub(super) const MAX_LOG_ENTRIES: usize = 200;
pub(super) const STREAM_CHANNEL_CAPACITY: usize = 64;
pub const DEFAULT_BROWSER_AGENT_ID: &str = HUB_AGENT_ID;
pub(super) const DEFAULT_BROWSER_IDLE_TIMEOUT_SECS: u64 = 15 * 60;
pub(super) const DEFAULT_MAX_BROWSER_INSTANCES: usize = 4;
pub(super) const BROWSER_REAPER_INTERVAL_SECS: u64 = 60;

/// Normalizes an optional agent ID into a safe, path-traversal-proof browser slot key.
/// Empty values, `"default"`, and `"hub"` all resolve to `DEFAULT_BROWSER_AGENT_ID` (`"hub"`)
/// so existing `data_dir/browser-profile` cookies/logins remain intact for the primary assistant
/// while every other agent receives its own physically isolated profile directory.
pub fn normalize_browser_agent_id(raw: Option<&str>) -> String {
    let trimmed = raw.map(str::trim).unwrap_or("");
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("default")
        || trimmed.eq_ignore_ascii_case(DEFAULT_BROWSER_AGENT_ID)
    {
        return DEFAULT_BROWSER_AGENT_ID.to_owned();
    }
    let mut sanitized = String::with_capacity(trimmed.len().min(64));
    let mut prev_underscore = false;
    for ch in trimmed.chars() {
        let mapped = if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            ch
        } else {
            '_'
        };
        if mapped == '_' {
            if prev_underscore {
                continue;
            }
            prev_underscore = true;
        } else {
            prev_underscore = false;
        }
        sanitized.push(mapped);
        if sanitized.len() >= 64 {
            break;
        }
    }
    let cleaned = sanitized.trim_matches('_').to_owned();
    if cleaned.is_empty()
        || cleaned.eq_ignore_ascii_case("default")
        || cleaned.eq_ignore_ascii_case(DEFAULT_BROWSER_AGENT_ID)
    {
        DEFAULT_BROWSER_AGENT_ID.to_owned()
    } else {
        cleaned
    }
}

/// Resolves the persistent browser user-data directory for a normalized agent ID.
pub fn profile_dir_for_agent(data_dir: &Path, normalized_agent_id: &str) -> PathBuf {
    if normalized_agent_id == DEFAULT_BROWSER_AGENT_ID {
        data_dir.join("browser-profile")
    } else {
        data_dir.join("browser-profiles").join(normalized_agent_id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlMode {
    Agent,
    Human,
    HumanRequested,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlState {
    pub mode: ControlMode,
    pub owner: String,
    pub reason: String,
    pub active_action: Option<String>,
    pub updated_at_ms: i64,
}

impl Default for ControlState {
    fn default() -> Self {
        Self {
            mode: ControlMode::Agent,
            owner: String::new(),
            reason: String::new(),
            active_action: None,
            updated_at_ms: Utc::now().timestamp_millis(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendMode {
    Managed,
    External,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendState {
    pub mode: BackendMode,
    pub cdp_url: String,
    pub connected: bool,
}

impl Default for BackendState {
    fn default() -> Self {
        Self {
            mode: BackendMode::Managed,
            cdp_url: String::new(),
            connected: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyMode {
    Auto,
    LocalOnly,
    ReadOnly,
}

impl Default for PolicyMode {
    fn default() -> Self {
        Self::Auto
    }
}

impl PolicyMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "local_only" => Some(Self::LocalOnly),
            "read_only" => Some(Self::ReadOnly),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ViewportState {
    pub width: u32,
    pub height: u32,
    pub dpr: f64,
    pub mobile: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

impl Default for ViewportState {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 800,
            dpr: 1.0,
            mobile: false,
            target: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScreencastFormat {
    Png,
    Jpeg { quality: u8 },
}

pub(super) fn parse_screencast_format(raw: Option<&str>) -> ScreencastFormat {
    match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
        "jpeg" | "jpg" => ScreencastFormat::Jpeg { quality: 92 },
        _ => ScreencastFormat::Png,
    }
}

pub(super) fn parse_client_screencast_format(raw: Option<&str>, quality: Option<u64>) -> Option<ScreencastFormat> {
    match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
        "jpeg" | "jpg" => {
            let q = quality.unwrap_or(82).clamp(55, 95) as u8;
            Some(ScreencastFormat::Jpeg { quality: q })
        }
        "png" => Some(ScreencastFormat::Png),
        _ => None,
    }
}

pub const MANAGED_CHROMIUM_MAX_DPR: f64 = 4.0;
pub(super) const EXTERNAL_CHROMIUM_MAX_DPR: f64 = 2.0;
pub(super) const SCREENCAST_MAX_EDGE_PX: f64 = 3840.0;

pub(super) fn expected_screencast_pixel_size(vp: &ViewportState) -> (u32, u32) {
    let raw_w = ((vp.width as f64) * vp.dpr).max(1.0);
    let raw_h = ((vp.height as f64) * vp.dpr).max(1.0);
    let downscale = (SCREENCAST_MAX_EDGE_PX / raw_w)
        .min(SCREENCAST_MAX_EDGE_PX / raw_h)
        .min(1.0);
    let w = (raw_w * downscale)
        .round()
        .clamp(320.0, SCREENCAST_MAX_EDGE_PX) as u32;
    let h = (raw_h * downscale)
        .round()
        .clamp(240.0, SCREENCAST_MAX_EDGE_PX) as u32;
    (w, h)
}

pub(super) fn extract_encoded_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG IHDR signature + 4-byte width + 4-byte height
    if bytes.len() >= 24 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if w > 0 && h > 0 {
            return Some((w, h));
        }
        return None;
    }

    // JPEG SOI (0xFF 0xD8) + SOF0..SOF15 frame header
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut pos = 2;
        while pos < bytes.len() {
            if bytes[pos] != 0xFF {
                pos += 1;
                continue;
            }
            while pos < bytes.len() && bytes[pos] == 0xFF {
                pos += 1;
            }
            if pos >= bytes.len() {
                break;
            }
            let marker = bytes[pos];
            pos += 1;
            if marker == 0x00 || marker == 0x01 || (0xD0..=0xD9).contains(&marker) {
                if marker == 0xD9 {
                    break;
                }
                continue;
            }
            if marker == 0xDA {
                break;
            }
            if pos + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
            if seg_len < 2 || pos + seg_len > bytes.len() {
                break;
            }
            let is_sof = matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            );
            if is_sof {
                if seg_len >= 7 && pos + 7 <= bytes.len() {
                    let h = u16::from_be_bytes([bytes[pos + 3], bytes[pos + 4]]) as u32;
                    let w = u16::from_be_bytes([bytes[pos + 5], bytes[pos + 6]]) as u32;
                    if w > 0 && h > 0 {
                        return Some((w, h));
                    }
                }
                return None;
            }
            pos += seg_len;
        }
    }

    None
}

pub(super) fn is_screencast_frame_aligned(
    metadata: Option<&Value>,
    img_dims: Option<(u32, u32)>,
    vp: &ViewportState,
) -> bool {
    if let Some(meta) = metadata {
        let dw = meta.get("deviceWidth").and_then(Value::as_f64);
        let dh = meta.get("deviceHeight").and_then(Value::as_f64);
        if let (Some(dw), Some(dh)) = (dw, dh) {
            if dw.is_finite()
                && dh.is_finite()
                && dw > 0.0
                && dh > 0.0
                && ((dw - vp.width as f64).abs() > 2.5 || (dh - vp.height as f64).abs() > 2.5)
            {
                return false;
            }
        }
    }
    if let Some((iw, ih)) = img_dims {
        let (ew, eh) = expected_screencast_pixel_size(vp);
        if iw.abs_diff(ew) > 2 || ih.abs_diff(eh) > 2 {
            return false;
        }
    }
    true
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySummary {
    pub console_errors: usize,
    pub console_warnings: usize,
    pub console_total: usize,
    pub network_failed: usize,
    pub network_total: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConsoleLogEntry {
    pub ts_ms: i64,
    pub level: String,
    pub text: String,
    pub source: String,
    pub url: String,
    pub line: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NetworkLogEntry {
    pub request_id: String,
    pub ts_ms: i64,
    pub method: String,
    pub url: String,
    pub resource_type: String,
    pub status: Option<u16>,
    pub status_text: String,
    pub duration_ms: Option<i64>,
    pub failed: bool,
    pub error_text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTabSummary {
    pub id: String,
    pub url: String,
    pub title: String,
    pub active: bool,
    pub console_errors: usize,
    pub network_failed: usize,
}

#[derive(Clone, Debug)]
pub(super) struct TabState {
    pub(super) target_id: String,
    pub(super) session_id: Option<String>,
    pub(super) url: String,
    pub(super) title: String,
    pub(super) console_logs: VecDeque<ConsoleLogEntry>,
    pub(super) network_logs: VecDeque<NetworkLogEntry>,
    pub(super) pending_requests: HashMap<String, PendingReq>,
}

#[derive(Clone, Debug)]
pub(super) struct PendingReq {
    pub(super) ts_ms: i64,
    pub(super) method: String,
    pub(super) url: String,
    pub(super) resource_type: String,
}

impl TabState {
    pub(super) fn new(target_id: String, url: String, title: String) -> Self {
        Self {
            target_id,
            session_id: None,
            url,
            title,
            console_logs: VecDeque::new(),
            network_logs: VecDeque::new(),
            pending_requests: HashMap::new(),
        }
    }

    pub(super) fn console_error_count(&self) -> usize {
        self.console_logs
            .iter()
            .filter(|e| matches!(e.level.as_str(), "error" | "exception"))
            .count()
    }

    pub(super) fn console_warning_count(&self) -> usize {
        self.console_logs
            .iter()
            .filter(|e| e.level == "warning" || e.level == "warn")
            .count()
    }

    pub(super) fn network_failed_count(&self) -> usize {
        self.network_logs.iter().filter(|n| n.failed).count()
    }

    pub(super) fn telemetry(&self) -> TelemetrySummary {
        TelemetrySummary {
            console_errors: self.console_error_count(),
            console_warnings: self.console_warning_count(),
            console_total: self.console_logs.len(),
            network_failed: self.network_failed_count(),
            network_total: self.network_logs.len(),
        }
    }

    pub(super) fn push_console(&mut self, entry: ConsoleLogEntry) {
        self.console_logs.push_back(entry);
        while self.console_logs.len() > MAX_LOG_ENTRIES {
            self.console_logs.pop_front();
        }
    }

    pub(super) fn push_network(&mut self, entry: NetworkLogEntry) {
        self.network_logs.push_back(entry);
        while self.network_logs.len() > MAX_LOG_ENTRIES {
            self.network_logs.pop_front();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserLeaseMode {
    ReadOnly,
    Interactive,
}

impl BrowserLeaseMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read_only" | "readonly" => Some(Self::ReadOnly),
            "interactive" | "read_write" | "write" => Some(Self::Interactive),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserTabLease {
    pub lease_id: String,
    pub grantee_agent_id: String,
    pub source_profile: String,
    pub target_tab_id: Option<String>,
    pub mode: BrowserLeaseMode,
    pub require_high_risk_approval: bool,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
    pub tab_title: String,
    pub tab_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ActionRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentActionEvent {
    pub seq: u64,
    pub agent_id: String,
    pub action: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rect: Option<ActionRect>,
    pub risk_level: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_text: Option<String>,
    pub ts_ms: i64,
}

pub(super) struct PendingApprovalEntry {
    pub(super) event: AgentActionEvent,
    pub(super) profile_agent_id: String,
    pub(super) tx: oneshot::Sender<bool>,
}

pub(super) struct ResolvedTarget {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) rect: Option<ActionRect>,
    pub(super) label: String,
    pub(super) risk_probe: String,
}

/// Live events broadcast to connected `/api/browser/stream` WebSocket clients (and `/ws` workbench bridge).
#[derive(Clone, Debug)]
pub enum StreamEvent {
    Frame(Bytes),
    Viewport(ViewportState),
    Control(ControlState),
    Telemetry(TelemetrySummary),
    AgentAction(AgentActionEvent),
    Resync,
    AgentOpened {
        agent_id: String,
        url: String,
        title: String,
    },
    Error(String),
}

pub(super) struct MutableState {
    pub(super) tabs: Vec<TabState>,
    pub(super) active_target_id: Option<String>,
    pub(super) viewport: ViewportState,
    pub(super) control: ControlState,
    pub(super) backend: BackendState,
    pub(super) gpu_mode: Option<&'static str>,
    pub(super) stream_format_override: Option<ScreencastFormat>,
    pub(super) policy: PolicyMode,
    pub(super) screencast_session_id: Option<String>,
    pub(super) last_frame: Option<Bytes>,
    pub(super) last_telemetry_push_ms: i64,
    pub(super) cdp: Option<CdpClient>,
}

pub(super) struct NativeBridgeState {
    pub(super) id: u64,
    pub(super) tx: mpsc::UnboundedSender<String>,
    pub(super) pending: Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>,
    pub(super) state_json: Value,
    pub(super) logs_json: Value,
}

pub(super) struct BrowserPool {
    pub(super) data_dir: PathBuf,
    pub(super) server_origin: RwLock<String>,
    pub(super) credentials: RwLock<Option<CredentialStore>>,
    pub(super) slots: Mutex<HashMap<String, Arc<BrowserManagerInner>>>,
    pub(super) leases: Mutex<HashMap<String, BrowserTabLease>>,
    pub(super) pending_approvals: Mutex<HashMap<String, PendingApprovalEntry>>,
    pub(super) action_seq: AtomicU64,
    pub(super) global_events_tx: broadcast::Sender<StreamEvent>,
    pub(super) reaper_started: AtomicBool,
    pub(super) idle_timeout_secs: AtomicU64,
    pub(super) max_active_instances: AtomicUsize,
}

pub(super) struct BrowserManagerInner {
    pub(super) agent_id: String,
    pub(super) profile_dir: PathBuf,
    pub(super) server_origin: RwLock<String>,
    pub(super) credentials: RwLock<Option<CredentialStore>>,
    pub(super) state: Mutex<MutableState>,
    pub(super) native_bridge: Mutex<Option<NativeBridgeState>>,
    pub(super) next_bridge_id: AtomicU64,
    pub(super) next_bridge_req: AtomicU64,
    pub(super) frame_seq: AtomicU64,
    pub(super) crisp_seq: AtomicU64,
    pub(super) last_crisp_ms: AtomicU64,
    pub(super) last_input_ms: AtomicU64,
    pub(super) last_frame_send_ms: AtomicU64,
    pub(super) last_frame_send_at_ms: AtomicU64,
    pub(super) last_used_ms: AtomicI64,
    pub(super) managed_chrome: AsyncMutex<Option<ManagedChrome>>,
    pub(super) connect_lock: AsyncMutex<()>,
    pub(super) stream_tx: broadcast::Sender<StreamEvent>,
    pub(super) stream_subscribers: AtomicUsize,
}

impl BrowserManagerInner {
    pub(super) fn new(
        agent_id: String,
        profile_dir: PathBuf,
        server_origin: String,
        credentials: Option<CredentialStore>,
    ) -> Self {
        let (stream_tx, _) = broadcast::channel(STREAM_CHANNEL_CAPACITY);
        Self {
            agent_id,
            profile_dir,
            server_origin: RwLock::new(server_origin),
            credentials: RwLock::new(credentials),
            state: Mutex::new(MutableState {
                tabs: Vec::new(),
                active_target_id: None,
                viewport: ViewportState::default(),
                control: ControlState::default(),
                backend: BackendState::default(),
                gpu_mode: None,
                stream_format_override: None,
                policy: PolicyMode::Auto,
                screencast_session_id: None,
                last_frame: None,
                last_telemetry_push_ms: 0,
                cdp: None,
            }),
            native_bridge: Mutex::new(None),
            next_bridge_id: AtomicU64::new(1),
            next_bridge_req: AtomicU64::new(1),
            frame_seq: AtomicU64::new(0),
            crisp_seq: AtomicU64::new(0),
            last_crisp_ms: AtomicU64::new(0),
            last_input_ms: AtomicU64::new(0),
            last_frame_send_ms: AtomicU64::new(0),
            last_frame_send_at_ms: AtomicU64::new(0),
            last_used_ms: AtomicI64::new(Utc::now().timestamp_millis()),
            managed_chrome: AsyncMutex::new(None),
            connect_lock: AsyncMutex::new(()),
            stream_tx,
            stream_subscribers: AtomicUsize::new(0),
        }
    }

    pub(super) fn touch(&self) {
        self.last_used_ms
            .store(Utc::now().timestamp_millis(), Ordering::Relaxed);
    }

    pub(super) fn has_native_bridge(&self) -> bool {
        self.native_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }
}

pub(super) async fn stop_slot_chrome(inner: &Arc<BrowserManagerInner>) -> bool {
    let cdp = {
        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.backend.connected = false;
        st.screencast_session_id = None;
        st.tabs.clear();
        st.active_target_id = None;
        st.last_frame = None;
        st.cdp.take()
    };
    let had_cdp = cdp.is_some();
    if let Some(client) = cdp {
        let _ = client
            .send_cmd_timeout(None, "Browser.close", json!({}), Duration::from_secs(2))
            .await;
        client.close();
    }
    let chrome = inner.managed_chrome.lock().await.take();
    let had_chrome = chrome.is_some();
    if let Some(proc) = chrome {
        proc.stop().await;
    }
    if had_cdp || had_chrome {
        let _ = inner.stream_tx.send(StreamEvent::Resync);
    }
    had_chrome
}

pub(super) async fn reap_idle_pool_slots(pool: &Arc<BrowserPool>) -> usize {
    let idle_timeout_ms =
        (pool.idle_timeout_secs.load(Ordering::Relaxed) as i64).saturating_mul(1000);
    let now_ms = Utc::now().timestamp_millis();
    let slots: Vec<Arc<BrowserManagerInner>> = {
        pool.slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    };
    let mut reaped = 0usize;
    for slot in slots {
        if slot.stream_subscribers.load(Ordering::SeqCst) > 0 || slot.has_native_bridge() {
            continue;
        }
        let last_used = slot.last_used_ms.load(Ordering::Relaxed);
        let idle_ms = now_ms.saturating_sub(last_used);
        if idle_ms < idle_timeout_ms {
            continue;
        }
        let has_chrome = match slot.managed_chrome.try_lock() {
            Ok(guard) => guard.is_some(),
            Err(_) => false,
        };
        if !has_chrome {
            continue;
        }
        tracing::info!(
            agent_id = %slot.agent_id,
            idle_secs = idle_ms / 1000,
            "reaping idle managed browser instance (profile persisted on disk)"
        );
        if stop_slot_chrome(&slot).await {
            reaped += 1;
        }
    }
    reaped
}

pub(super) fn read_browser_limits_from_env() -> (u64, usize) {
    let idle_secs = std::env::var("ASTMORA_BROWSER_IDLE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|v| v.max(60))
        .unwrap_or(DEFAULT_BROWSER_IDLE_TIMEOUT_SECS);
    let max_instances = std::env::var("ASTMORA_MAX_BROWSER_INSTANCES")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map(|v| v.clamp(1, 16))
        .unwrap_or(DEFAULT_MAX_BROWSER_INSTANCES);
    (idle_secs, max_instances)
}

