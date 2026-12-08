pub mod cdp;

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

use self::cdp::{
    inspect_element_js, map_key_combo, page_snapshot_js, resolve_cdp_ws_url,
    split_text_pseudo_selector_js, CdpClient, CdpEvent, ManagedChrome,
};

const MAX_LOG_ENTRIES: usize = 200;
const STREAM_CHANNEL_CAPACITY: usize = 64;
pub const DEFAULT_BROWSER_AGENT_ID: &str = HUB_AGENT_ID;
const DEFAULT_BROWSER_IDLE_TIMEOUT_SECS: u64 = 15 * 60;
const DEFAULT_MAX_BROWSER_INSTANCES: usize = 4;
const BROWSER_REAPER_INTERVAL_SECS: u64 = 60;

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
enum ScreencastFormat {
    Png,
    Jpeg { quality: u8 },
}

fn parse_screencast_format(raw: Option<&str>) -> ScreencastFormat {
    match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
        "jpeg" | "jpg" => ScreencastFormat::Jpeg { quality: 92 },
        _ => ScreencastFormat::Png,
    }
}

fn screencast_format_from_env() -> ScreencastFormat {
    parse_screencast_format(
        std::env::var("ASTMORA_BROWSER_STREAM_FORMAT")
            .ok()
            .as_deref(),
    )
}

fn expected_screencast_pixel_size(vp: &ViewportState) -> (u32, u32) {
    let w = ((vp.width as f64) * vp.dpr).round().clamp(320.0, 3840.0) as u32;
    let h = ((vp.height as f64) * vp.dpr).round().clamp(240.0, 2880.0) as u32;
    (w, h)
}

fn extract_encoded_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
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

fn is_screencast_frame_aligned(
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
struct TabState {
    target_id: String,
    session_id: Option<String>,
    url: String,
    title: String,
    console_logs: VecDeque<ConsoleLogEntry>,
    network_logs: VecDeque<NetworkLogEntry>,
    pending_requests: HashMap<String, PendingReq>,
}

#[derive(Clone, Debug)]
struct PendingReq {
    ts_ms: i64,
    method: String,
    url: String,
    resource_type: String,
}

impl TabState {
    fn new(target_id: String, url: String, title: String) -> Self {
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

    fn console_error_count(&self) -> usize {
        self.console_logs
            .iter()
            .filter(|e| matches!(e.level.as_str(), "error" | "exception"))
            .count()
    }

    fn console_warning_count(&self) -> usize {
        self.console_logs
            .iter()
            .filter(|e| e.level == "warning" || e.level == "warn")
            .count()
    }

    fn network_failed_count(&self) -> usize {
        self.network_logs.iter().filter(|n| n.failed).count()
    }

    fn telemetry(&self) -> TelemetrySummary {
        TelemetrySummary {
            console_errors: self.console_error_count(),
            console_warnings: self.console_warning_count(),
            console_total: self.console_logs.len(),
            network_failed: self.network_failed_count(),
            network_total: self.network_logs.len(),
        }
    }

    fn push_console(&mut self, entry: ConsoleLogEntry) {
        self.console_logs.push_back(entry);
        while self.console_logs.len() > MAX_LOG_ENTRIES {
            self.console_logs.pop_front();
        }
    }

    fn push_network(&mut self, entry: NetworkLogEntry) {
        self.network_logs.push_back(entry);
        while self.network_logs.len() > MAX_LOG_ENTRIES {
            self.network_logs.pop_front();
        }
    }
}

/// Live events broadcast to connected `/api/browser/stream` WebSocket clients (and `/ws` workbench bridge).
#[derive(Clone, Debug)]
pub enum StreamEvent {
    Frame(Bytes),
    Viewport(ViewportState),
    Control(ControlState),
    Telemetry(TelemetrySummary),
    Resync,
    AgentOpened {
        agent_id: String,
        url: String,
        title: String,
    },
    Error(String),
}

struct MutableState {
    tabs: Vec<TabState>,
    active_target_id: Option<String>,
    viewport: ViewportState,
    control: ControlState,
    backend: BackendState,
    policy: PolicyMode,
    screencast_session_id: Option<String>,
    last_frame: Option<Bytes>,
    last_telemetry_push_ms: i64,
    cdp: Option<CdpClient>,
}

struct NativeBridgeState {
    id: u64,
    tx: mpsc::UnboundedSender<String>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>,
    state_json: Value,
    logs_json: Value,
}

struct BrowserPool {
    data_dir: PathBuf,
    server_origin: RwLock<String>,
    credentials: RwLock<Option<CredentialStore>>,
    slots: Mutex<HashMap<String, Arc<BrowserManagerInner>>>,
    global_events_tx: broadcast::Sender<StreamEvent>,
    reaper_started: AtomicBool,
    idle_timeout_secs: AtomicU64,
    max_active_instances: AtomicUsize,
}

struct BrowserManagerInner {
    agent_id: String,
    profile_dir: PathBuf,
    server_origin: RwLock<String>,
    credentials: RwLock<Option<CredentialStore>>,
    state: Mutex<MutableState>,
    native_bridge: Mutex<Option<NativeBridgeState>>,
    next_bridge_id: AtomicU64,
    next_bridge_req: AtomicU64,
    frame_seq: AtomicU64,
    crisp_seq: AtomicU64,
    last_crisp_ms: AtomicU64,
    last_input_ms: AtomicU64,
    last_used_ms: AtomicI64,
    managed_chrome: AsyncMutex<Option<ManagedChrome>>,
    connect_lock: AsyncMutex<()>,
    stream_tx: broadcast::Sender<StreamEvent>,
    stream_subscribers: AtomicUsize,
}

impl BrowserManagerInner {
    fn new(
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
            last_used_ms: AtomicI64::new(Utc::now().timestamp_millis()),
            managed_chrome: AsyncMutex::new(None),
            connect_lock: AsyncMutex::new(()),
            stream_tx,
            stream_subscribers: AtomicUsize::new(0),
        }
    }

    fn touch(&self) {
        self.last_used_ms
            .store(Utc::now().timestamp_millis(), Ordering::Relaxed);
    }

    fn has_native_bridge(&self) -> bool {
        self.native_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }
}

async fn stop_slot_chrome(inner: &Arc<BrowserManagerInner>) -> bool {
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

async fn reap_idle_pool_slots(pool: &Arc<BrowserPool>) -> usize {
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

fn read_browser_limits_from_env() -> (u64, usize) {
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

/// Agent-isolated Chromium CDP Browser Manager pool backing `/api/browser/*`, `/api/browser/stream`,
/// Agent `workbench_browser`, and Agent `browser_control`.
#[derive(Clone)]
pub struct BrowserManager {
    pool: Arc<BrowserPool>,
    inner: Arc<BrowserManagerInner>,
}

impl BrowserManager {
    pub fn new(data_dir: PathBuf) -> Self {
        let (idle_timeout_secs, max_active_instances) = read_browser_limits_from_env();
        Self::with_limits(data_dir, idle_timeout_secs, max_active_instances)
    }

    pub fn with_limits(
        data_dir: PathBuf,
        idle_timeout_secs: u64,
        max_active_instances: usize,
    ) -> Self {
        let default_agent = DEFAULT_BROWSER_AGENT_ID.to_owned();
        let default_origin = "http://127.0.0.1:8000".to_owned();
        let default_inner = Arc::new(BrowserManagerInner::new(
            default_agent.clone(),
            profile_dir_for_agent(&data_dir, &default_agent),
            default_origin.clone(),
            None,
        ));
        let mut slots = HashMap::new();
        slots.insert(default_agent, default_inner.clone());
        let (global_events_tx, _) = broadcast::channel(STREAM_CHANNEL_CAPACITY);
        let pool = Arc::new(BrowserPool {
            data_dir,
            server_origin: RwLock::new(default_origin),
            credentials: RwLock::new(None),
            slots: Mutex::new(slots),
            global_events_tx,
            reaper_started: AtomicBool::new(false),
            idle_timeout_secs: AtomicU64::new(idle_timeout_secs.max(1)),
            max_active_instances: AtomicUsize::new(max_active_instances.clamp(1, 16)),
        });
        Self {
            pool,
            inner: default_inner,
        }
    }

    /// Returns a `BrowserManager` handle scoped to a specific agent's isolated browser slot
    /// (dedicated profile directory, tabs, cookies, control/policy state, and native bridge).
    pub fn for_agent(&self, agent_id: Option<&str>) -> Self {
        let normalized = normalize_browser_agent_id(agent_id);
        if normalized == self.inner.agent_id {
            self.inner.touch();
            self.ensure_reaper_started();
            return self.clone();
        }
        let inner = {
            let mut slots = self.pool.slots.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = slots.get(&normalized) {
                existing.touch();
                existing.clone()
            } else {
                let origin = self
                    .pool
                    .server_origin
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| "http://127.0.0.1:8000".to_owned());
                let creds = self.pool.credentials.read().ok().and_then(|g| g.clone());
                let created = Arc::new(BrowserManagerInner::new(
                    normalized.clone(),
                    profile_dir_for_agent(&self.pool.data_dir, &normalized),
                    origin,
                    creds,
                ));
                slots.insert(normalized, created.clone());
                created
            }
        };
        self.ensure_reaper_started();
        Self {
            pool: self.pool.clone(),
            inner,
        }
    }

    pub fn agent_id(&self) -> &str {
        &self.inner.agent_id
    }

    pub fn profile_dir(&self) -> &Path {
        &self.inner.profile_dir
    }

    pub fn touch(&self) {
        self.inner.touch();
    }

    /// Subscribes to cross-agent `AgentOpened` events (used by the `/ws` workbench bridge).
    pub fn subscribe_global_events(&self) -> broadcast::Receiver<StreamEvent> {
        self.pool.global_events_tx.subscribe()
    }

    fn emit_agent_opened(&self, url: String, title: String) {
        let ev = StreamEvent::AgentOpened {
            agent_id: self.inner.agent_id.clone(),
            url,
            title,
        };
        let _ = self.inner.stream_tx.send(ev.clone());
        let _ = self.pool.global_events_tx.send(ev);
    }

    fn ensure_reaper_started(&self) {
        if self.pool.reaper_started.load(Ordering::Acquire) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self
            .pool
            .reaper_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let weak_pool = Arc::downgrade(&self.pool);
        handle.spawn(async move {
            let mut ticker =
                tokio::time::interval(Duration::from_secs(BROWSER_REAPER_INTERVAL_SECS));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate tick at t=0.
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let Some(pool) = weak_pool.upgrade() else {
                    break;
                };
                reap_idle_pool_slots(&pool).await;
            }
        });
    }

    /// Runs a single idle-reap pass across all slots in this pool (closes idle managed Chrome
    /// processes while keeping their persistent profile directories intact on disk).
    pub async fn reap_idle_slots_once(&self) -> usize {
        reap_idle_pool_slots(&self.pool).await
    }

    /// Enforces `max_active_instances` before launching a new managed Chromium by evicting
    /// the least-recently-used idle managed Chrome slot(s), preserving their profile directories.
    async fn evict_lru_chrome_if_needed(&self) {
        let max_instances = self
            .pool
            .max_active_instances
            .load(Ordering::Relaxed)
            .max(1);
        let candidates: Vec<Arc<BrowserManagerInner>> = {
            let slots = self.pool.slots.lock().unwrap_or_else(|e| e.into_inner());
            slots
                .values()
                .filter(|s| s.agent_id != self.inner.agent_id)
                .cloned()
                .collect()
        };
        let mut active: Vec<(bool, i64, Arc<BrowserManagerInner>)> = Vec::new();
        for slot in candidates {
            let is_running = match slot.managed_chrome.try_lock() {
                Ok(guard) => guard.is_some(),
                // Currently mid-launch/stop: count as active but skip evicting it mid-flight.
                Err(_) => false,
            };
            if is_running {
                let has_viewers = slot.stream_subscribers.load(Ordering::SeqCst) > 0;
                let last_used = slot.last_used_ms.load(Ordering::Relaxed);
                active.push((has_viewers, last_used, slot));
            }
        }
        if active.len() < max_instances {
            return;
        }
        // Evict slots without active stream viewers first, then oldest `last_used_ms`.
        active.sort_by_key(|(has_viewers, last_used, _)| (*has_viewers, *last_used));
        let to_evict = active.len() + 1 - max_instances;
        for (_, _, victim) in active.into_iter().take(to_evict) {
            tracing::info!(
                evicted_agent = %victim.agent_id,
                requester_agent = %self.inner.agent_id,
                max_active_instances = max_instances,
                "evicting LRU managed browser instance (profile persisted on disk)"
            );
            let _ = stop_slot_chrome(&victim).await;
        }
    }

    /// Returns observability metadata for all active slots and persisted on-disk agent profiles.
    pub fn list_profiles(&self) -> Value {
        let now_ms = Utc::now().timestamp_millis();
        let idle_timeout_secs = self.pool.idle_timeout_secs.load(Ordering::Relaxed);
        let max_active_instances = self.pool.max_active_instances.load(Ordering::Relaxed);

        let slot_snapshot: Vec<Arc<BrowserManagerInner>> = {
            let slots = self.pool.slots.lock().unwrap_or_else(|e| e.into_inner());
            slots.values().cloned().collect()
        };

        let mut by_agent: BTreeMap<String, Value> = BTreeMap::new();
        let mut running_count = 0usize;

        for slot in slot_snapshot {
            let chrome_running = slot
                .managed_chrome
                .try_lock()
                .map(|g| g.is_some())
                .unwrap_or(true);
            if chrome_running {
                running_count += 1;
            }
            let (cdp_connected, tab_count, control_mode, policy_mode, backend_mode) = {
                let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                let non_blank = st
                    .tabs
                    .iter()
                    .filter(|t| !t.url.is_empty() && t.url != "about:blank")
                    .count();
                (
                    st.backend.connected,
                    non_blank,
                    st.control.mode,
                    st.policy,
                    st.backend.mode,
                )
            };
            let native_bridge_connected = slot.has_native_bridge();
            let last_used = slot.last_used_ms.load(Ordering::Relaxed);
            let idle_secs = ((now_ms - last_used).max(0) / 1000) as u64;
            by_agent.insert(
                slot.agent_id.clone(),
                json!({
                    "agent_id": slot.agent_id,
                    "profile_dir": slot.profile_dir.to_string_lossy(),
                    "profile_exists_on_disk": slot.profile_dir.exists(),
                    "in_memory": true,
                    "chrome_running": chrome_running,
                    "cdp_connected": cdp_connected,
                    "native_bridge_connected": native_bridge_connected,
                    "stream_subscribers": slot.stream_subscribers.load(Ordering::SeqCst),
                    "tab_count": tab_count,
                    "backend_mode": backend_mode,
                    "control_mode": control_mode,
                    "policy_mode": policy_mode,
                    "last_used_ms": last_used,
                    "idle_secs": idle_secs,
                }),
            );
        }

        // Also surface persisted profile directories on disk that haven't been loaded into RAM yet.
        let profiles_root = self.pool.data_dir.join("browser-profiles");
        if let Ok(entries) = std::fs::read_dir(&profiles_root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let normalized = normalize_browser_agent_id(Some(name));
                by_agent.entry(normalized.clone()).or_insert_with(|| {
                    json!({
                        "agent_id": normalized,
                        "profile_dir": path.to_string_lossy(),
                        "profile_exists_on_disk": true,
                        "in_memory": false,
                        "chrome_running": false,
                        "cdp_connected": false,
                        "native_bridge_connected": false,
                        "stream_subscribers": 0,
                        "tab_count": 0,
                        "backend_mode": BackendMode::Managed,
                        "control_mode": ControlMode::Agent,
                        "policy_mode": PolicyMode::Auto,
                        "last_used_ms": Value::Null,
                        "idle_secs": Value::Null,
                    })
                });
            }
        }

        let profiles: Vec<Value> = by_agent.into_values().collect();
        json!({
            "ok": true,
            "default_agent_id": DEFAULT_BROWSER_AGENT_ID,
            "running_instances": running_count,
            "max_active_instances": max_active_instances,
            "idle_timeout_secs": idle_timeout_secs,
            "profiles": profiles,
        })
    }

    pub fn set_server_origin(&self, origin: String) {
        let clean = origin.trim_end_matches('/').to_owned();
        if !clean.is_empty() {
            if let Ok(mut guard) = self.pool.server_origin.write() {
                *guard = clean.clone();
            }
            let slots: Vec<Arc<BrowserManagerInner>> = {
                self.pool
                    .slots
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .cloned()
                    .collect()
            };
            for slot in slots {
                if let Ok(mut guard) = slot.server_origin.write() {
                    *guard = clean.clone();
                }
            }
        }
    }

    pub fn set_credentials(&self, store: CredentialStore) {
        if let Ok(mut guard) = self.pool.credentials.write() {
            *guard = Some(store.clone());
        }
        let slots: Vec<Arc<BrowserManagerInner>> = {
            self.pool
                .slots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .cloned()
                .collect()
        };
        for slot in slots {
            if let Ok(mut guard) = slot.credentials.write() {
                *guard = Some(store.clone());
            }
        }
    }

    pub fn credentials(&self) -> Option<CredentialStore> {
        self.inner.credentials.read().ok().and_then(|g| g.clone())
    }

    pub fn server_origin(&self) -> String {
        self.inner
            .server_origin
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "http://127.0.0.1:8000".to_owned())
    }

    pub fn subscribe_stream(&self) -> broadcast::Receiver<StreamEvent> {
        self.inner.stream_tx.subscribe()
    }

    pub fn register_stream_subscriber(&self) -> usize {
        self.inner.touch();
        self.inner.stream_subscribers.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn unregister_stream_subscriber(&self) -> usize {
        let prev = self
            .inner
            .stream_subscribers
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                Some(v.saturating_sub(1))
            })
            .unwrap_or(0);
        prev.saturating_sub(1)
    }

    pub fn subscriber_count(&self) -> usize {
        self.inner.stream_subscribers.load(Ordering::SeqCst)
    }

    pub fn last_frame(&self) -> Option<Bytes> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_frame
            .clone()
    }

    pub fn current_viewport(&self) -> ViewportState {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .viewport
            .clone()
    }

    pub fn current_control(&self) -> ControlState {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .control
            .clone()
    }

    pub fn current_telemetry(&self) -> TelemetrySummary {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        active_tab_ref(&st)
            .map(TabState::telemetry)
            .unwrap_or_default()
    }

    /// Graceful shutdown: close CDP WS and kill ALL managed headless Chromium children cleanly.
    pub async fn shutdown(&self) {
        let slots: Vec<Arc<BrowserManagerInner>> = {
            self.pool
                .slots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .cloned()
                .collect()
        };
        for slot in slots {
            let _ = stop_slot_chrome(&slot).await;
        }
    }

    /// Subscribes to `astmora-core` Runtime events so whenever any Agent calls `workbench_browser`,
    /// the target page is automatically opened inside that agent's isolated Chromium CDP instance.
    pub fn spawn_runtime_observer(&self, runtime: &Runtime) -> tokio::task::JoinHandle<()> {
        self.ensure_reaper_started();
        let mgr = self.clone();
        let mut rx = runtime.subscribe_events();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(BroadcastEvent {
                        agent_id,
                        event: RuntimeEvent::BrowserOpen { url, .. },
                    }) => {
                        let scoped = mgr.for_agent(Some(&agent_id));
                        // When a Desktop Native WebView bridge is attached for this agent,
                        // the main desktop UI handles `astmora:browser-open` natively without spawning headless Chrome.
                        if scoped.has_native_bridge() {
                            continue;
                        }
                        let resolved = scoped.resolve_for_chromium(&url);
                        if let Err(err) = scoped.open_url(&resolved, true).await {
                            tracing::warn!(%err, agent_id = %agent_id, url = %resolved, "failed to open agent browser URL in CDP");
                        }
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }

    /// Converts relative `/api/preview/...` paths into concrete HTTP URLs reachable by headless Chromium.
    pub fn resolve_for_chromium(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.starts_with("/api/preview/fs/") {
            return format!("{}{}", self.server_origin(), trimmed);
        }
        if let Some(rest) = trimmed.strip_prefix("/api/preview/proxy/") {
            if let Some((port_str, tail)) = rest.split_once('/') {
                if port_str.parse::<u16>().is_ok() {
                    return format!("http://127.0.0.1:{port_str}/{tail}");
                }
            } else if rest.parse::<u16>().is_ok() {
                return format!("http://127.0.0.1:{rest}/");
            }
        }
        trimmed.to_owned()
    }

    /// Returns a JSON snapshot matching `WorkbenchBrowserPane`'s `/api/browser/state` contract.
    pub fn state_snapshot(&self) -> Value {
        if let Some((native_state, _)) = self.native_bridge_snapshot() {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            return json!({
                "ok": true,
                "agent_id": self.inner.agent_id,
                "profile_dir": self.inner.profile_dir.to_string_lossy(),
                "tabs": native_state.get("tabs").cloned().unwrap_or_else(|| json!([])),
                "active": native_state.get("active").cloned().unwrap_or(Value::Null),
                "control": st.control,
                "backend": {
                    "mode": "native",
                    "cdp_url": Value::Null,
                    "connected": true,
                },
                "native_bridge_connected": true,
                "policy": { "mode": st.policy },
                "telemetry": native_state
                    .get("telemetry")
                    .cloned()
                    .unwrap_or_else(|| json!(TelemetrySummary::default())),
            });
        }
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let active_id = st.active_target_id.clone();
        let tabs: Vec<BrowserTabSummary> = st
            .tabs
            .iter()
            .filter(|t| !t.url.is_empty() && t.url != "about:blank")
            .map(|t| BrowserTabSummary {
                id: t.target_id.clone(),
                url: t.url.clone(),
                title: t.title.clone(),
                active: active_id.as_deref() == Some(t.target_id.as_str()),
                console_errors: t.console_error_count(),
                network_failed: t.network_failed_count(),
            })
            .collect();
        let active = tabs.iter().find(|t| t.active).cloned();
        let telemetry = active_tab_ref(&st)
            .map(TabState::telemetry)
            .unwrap_or_default();
        json!({
            "ok": true,
            "agent_id": self.inner.agent_id,
            "profile_dir": self.inner.profile_dir.to_string_lossy(),
            "tabs": tabs,
            "active": active,
            "control": st.control,
            "backend": st.backend,
            "native_bridge_connected": false,
            "policy": { "mode": st.policy },
            "telemetry": telemetry,
        })
    }

    /// Ensures Chromium is running (for Managed mode) and CDP WebSocket is connected.
    pub async fn ensure_connected(&self) -> Result<CdpClient, String> {
        self.inner.touch();
        self.ensure_reaper_started();
        {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(client) = st.cdp.as_ref() {
                if client.is_alive() {
                    return Ok(client.clone());
                }
            }
        }

        let _guard = self.inner.connect_lock.lock().await;

        // Re-check after acquiring lock.
        {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(client) = st.cdp.as_ref() {
                if client.is_alive() {
                    return Ok(client.clone());
                }
            }
        }

        let (mode, external_url) = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.backend.mode, st.backend.cdp_url.clone())
        };

        let (cdp_http_url, ws_url) = match mode {
            BackendMode::Managed => {
                // Enforce LRU instance cap before acquiring this slot's managed_chrome lock to avoid cross-slot lock ordering hazards.
                let needs_eviction_check = match self.inner.managed_chrome.lock().await.as_mut() {
                    Some(c) => c.child.try_wait().ok().flatten().is_some(),
                    None => true,
                };
                if needs_eviction_check {
                    self.evict_lru_chrome_if_needed().await;
                }
                let mut chrome_guard = self.inner.managed_chrome.lock().await;
                let needs_spawn = match chrome_guard.as_mut() {
                    Some(c) => c.child.try_wait().ok().flatten().is_some(),
                    None => true,
                };
                if needs_spawn {
                    if let Some(old) = chrome_guard.take() {
                        old.stop().await;
                    }
                    let launched = ManagedChrome::launch(&self.inner.profile_dir).await?;
                    *chrome_guard = Some(launched);
                }
                let c = chrome_guard.as_ref().unwrap();
                (c.cdp_http_url.clone(), c.ws_url.clone())
            }
            BackendMode::External => {
                let raw = if external_url.trim().is_empty() {
                    "http://127.0.0.1:9222"
                } else {
                    external_url.as_str()
                };
                resolve_cdp_ws_url(raw).await?
            }
        };

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let mgr_for_disconnect = self.clone();
        let on_disconnect: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let mut st = mgr_for_disconnect
                .inner
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.backend.connected = false;
            st.screencast_session_id = None;
            st.cdp = None;
            let _ = mgr_for_disconnect
                .inner
                .stream_tx
                .send(StreamEvent::Error("浏览器 CDP 连接已断开".to_owned()));
        });

        let client = CdpClient::connect(&ws_url, event_tx, on_disconnect).await?;

        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.cdp = Some(client.clone());
            st.backend.cdp_url = cdp_http_url;
            st.backend.connected = true;
            st.tabs.clear();
            st.active_target_id = None;
            st.screencast_session_id = None;
            st.last_frame = None;
        }

        // Spawn CDP event dispatcher loop (via sync helper to keep `ensure_connected`'s future non-cyclic).
        self.spawn_event_loop(event_rx);

        // Discover existing tabs and enable real-time target tracking (captures `target="_blank"` popups!).
        let _ = client
            .send_cmd(
                None,
                "Target.setDiscoverTargets",
                json!({ "discover": true }),
            )
            .await;

        if let Ok(targets_val) = client.send_cmd(None, "Target.getTargets", json!({})).await {
            if let Some(infos) = targets_val.get("targetInfos").and_then(Value::as_array) {
                let mut page_targets = Vec::new();
                for info in infos {
                    if !is_user_page_target(info) {
                        continue;
                    }
                    let tid = info
                        .get("targetId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let url = info
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let title = info
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    if !tid.is_empty() {
                        page_targets.push((tid, url, title));
                    }
                }
                {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    for (tid, url, title) in &page_targets {
                        if !st.tabs.iter().any(|t| t.target_id == *tid) {
                            st.tabs
                                .push(TabState::new(tid.clone(), url.clone(), title.clone()));
                        }
                    }
                    if st.active_target_id.is_none() {
                        st.active_target_id = st
                            .tabs
                            .iter()
                            .find(|t| !t.url.is_empty() && t.url != "about:blank")
                            .or_else(|| st.tabs.first())
                            .map(|t| t.target_id.clone());
                    }
                }
                for (tid, _, _) in page_targets {
                    let _ = self.attach_target(&client, &tid).await;
                }
            }
        }

        Ok(client)
    }

    async fn attach_target(&self, client: &CdpClient, target_id: &str) -> Result<String, String> {
        {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = st
                .tabs
                .iter()
                .find(|t| t.target_id == target_id)
                .and_then(|t| t.session_id.clone())
            {
                return Ok(existing);
            }
        }

        let res = client
            .send_cmd(
                None,
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
            )
            .await?;
        let sid = res
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| "Target.attachToTarget missing sessionId".to_owned())?
            .to_owned();

        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tab) = st.tabs.iter_mut().find(|t| t.target_id == target_id) {
                tab.session_id = Some(sid.clone());
            } else {
                let mut tab = TabState::new(target_id.to_owned(), String::new(), String::new());
                tab.session_id = Some(sid.clone());
                st.tabs.push(tab);
            }
        }

        // Enable essential CDP domains on this tab session.
        let _ = client.send_cmd(Some(&sid), "Page.enable", json!({})).await;
        let _ = client
            .send_cmd(Some(&sid), "Runtime.enable", json!({}))
            .await;
        let _ = client
            .send_cmd(Some(&sid), "Network.enable", json!({}))
            .await;

        Ok(sid)
    }

    fn spawn_event_loop(&self, mut rx: mpsc::UnboundedReceiver<CdpEvent>) {
        let mgr = self.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                mgr.handle_cdp_event(ev);
            }
        });
    }

    fn handle_cdp_event(&self, ev: CdpEvent) {
        match ev.method.as_str() {
            "Page.screencastFrame" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let frame_sid = ev.params.get("sessionId").and_then(Value::as_i64);
                let data_b64 = ev.params.get("data").and_then(Value::as_str);

                // Always ACK immediately so Chromium keeps sending frames!
                let (client_opt, is_active, vp) = {
                    let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let active_matches =
                        active_tab_ref(&st).and_then(|t| t.session_id.as_deref()) == Some(sid);
                    (st.cdp.clone(), active_matches, st.viewport.clone())
                };
                if let (Some(client), Some(ack_id)) = (client_opt, frame_sid) {
                    let _ = client.send_fire_and_forget(
                        Some(sid),
                        "Page.screencastFrameAck",
                        json!({ "sessionId": ack_id }),
                    );
                }
                if !is_active {
                    return;
                }
                if let Some(b64) = data_b64 {
                    if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64) {
                        let img_dims = extract_encoded_image_dimensions(&raw);
                        if !is_screencast_frame_aligned(
                            ev.params.get("metadata"),
                            img_dims,
                            &vp,
                        ) {
                            return;
                        }
                        let bytes = Bytes::from(raw);
                        {
                            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                            st.last_frame = Some(bytes.clone());
                        }
                        let seq_now = self.inner.frame_seq.fetch_add(1, Ordering::AcqRel) + 1;
                        let _ = self.inner.stream_tx.send(StreamEvent::Frame(bytes));

                        // In default lossless PNG stream mode every frame is already crisp, so never
                        // run concurrent Page.captureScreenshot (which causes compositor viewport wobble).
                        // Only in opt-in JPEG stream mode do we schedule a quiet-settle lossless PNG.
                        if matches!(screencast_format_from_env(), ScreencastFormat::Jpeg { .. }) {
                            let ticket = self.inner.crisp_seq.fetch_add(1, Ordering::Relaxed) + 1;
                            let mgr_crisp = self.clone();
                            tokio::spawn(async move {
                                tokio::time::sleep(Duration::from_millis(350)).await;
                                if mgr_crisp.inner.crisp_seq.load(Ordering::Relaxed) == ticket
                                    && mgr_crisp.subscriber_count() > 0
                                    && mgr_crisp.inner.frame_seq.load(Ordering::Acquire) == seq_now
                                {
                                    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
                                    let last_input =
                                        mgr_crisp.inner.last_input_ms.load(Ordering::Acquire);
                                    if now_ms.saturating_sub(last_input) >= 350 {
                                        let _ = mgr_crisp
                                            .capture_screenshot_internal(
                                                true,
                                                Some((seq_now, last_input)),
                                            )
                                            .await;
                                    }
                                }
                            });
                        }
                    }
                }
            }

            "Target.targetCreated" => {
                let Some(info) = ev.params.get("targetInfo") else {
                    return;
                };
                if !is_user_page_target(info) {
                    return;
                }
                let tid = info
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if tid.is_empty() {
                    return;
                }
                let url = info
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let title = info
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let has_opener = info
                    .get("openerId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());

                let (client_opt, should_auto_activate) = {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if !st.tabs.iter().any(|t| t.target_id == tid) {
                        st.tabs.push(TabState::new(tid.clone(), url, title));
                    }
                    // When user/page clicks a `target="_blank"` link (e.g. `hao123` on Baidu),
                    // `openerId` is populated — auto-focus the new tab so it opens seamlessly!
                    (st.cdp.clone(), has_opener)
                };

                if let Some(client) = client_opt {
                    let mgr = self.clone();
                    tokio::spawn(async move {
                        if mgr.attach_target(&client, &tid).await.is_ok() {
                            if should_auto_activate {
                                let _ = mgr.activate_tab(&tid).await;
                            } else {
                                let _ = mgr.inner.stream_tx.send(StreamEvent::Resync);
                            }
                        }
                    });
                }
            }

            "Target.targetInfoChanged" => {
                let Some(info) = ev.params.get("targetInfo") else {
                    return;
                };
                let tid = info.get("targetId").and_then(Value::as_str).unwrap_or("");
                if tid.is_empty() {
                    return;
                }
                let url = info.get("url").and_then(Value::as_str).unwrap_or("");
                let title = info.get("title").and_then(Value::as_str).unwrap_or("");
                let mut changed = false;
                {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(tab) = st.tabs.iter_mut().find(|t| t.target_id == tid) {
                        if !url.is_empty() && tab.url != url {
                            tab.url = url.to_owned();
                            changed = true;
                        }
                        if !title.is_empty() && tab.title != title {
                            tab.title = title.to_owned();
                            changed = true;
                        }
                    }
                }
                if changed {
                    let _ = self.inner.stream_tx.send(StreamEvent::Resync);
                }
            }

            "Target.targetDestroyed" => {
                let tid = ev
                    .params
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if tid.is_empty() {
                    return;
                }
                let next_active = {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.tabs.retain(|t| t.target_id != tid);
                    if st.active_target_id.as_deref() == Some(tid) {
                        let fallback = st
                            .tabs
                            .iter()
                            .rev()
                            .find(|t| !t.url.is_empty() && t.url != "about:blank")
                            .or_else(|| st.tabs.last())
                            .map(|t| t.target_id.clone());
                        st.active_target_id = fallback.clone();
                        fallback
                    } else {
                        None
                    }
                };
                if let Some(next_tid) = next_active {
                    let mgr = self.clone();
                    tokio::spawn(async move {
                        let _ = mgr.activate_tab(&next_tid).await;
                    });
                } else {
                    let _ = self.inner.stream_tx.send(StreamEvent::Resync);
                }
            }

            "Page.frameNavigated" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let Some(frame) = ev.params.get("frame") else {
                    return;
                };
                // Ignore child iframes for tab URL.
                if frame
                    .get("parentId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    return;
                }
                let url = frame.get("url").and_then(Value::as_str).unwrap_or("");
                if url.is_empty() {
                    return;
                }
                let mut changed = false;
                {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        if tab.url != url {
                            tab.url = url.to_owned();
                            changed = true;
                        }
                    }
                }
                if changed {
                    let _ = self.inner.stream_tx.send(StreamEvent::Resync);
                }
            }

            "Page.navigatedWithinDocument" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let url = ev.params.get("url").and_then(Value::as_str).unwrap_or("");
                if url.is_empty() {
                    return;
                }
                let mut changed = false;
                {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        if tab.url != url {
                            tab.url = url.to_owned();
                            changed = true;
                        }
                    }
                }
                if changed {
                    let _ = self.inner.stream_tx.send(StreamEvent::Resync);
                }
            }

            "Page.loadEventFired" => {
                let Some(sid) = ev.session_id.clone() else {
                    return;
                };
                let mgr = self.clone();
                let seq_before = self.inner.frame_seq.load(Ordering::Acquire);
                let input_before = self.inner.last_input_ms.load(Ordering::Acquire);
                tokio::spawn(async move {
                    mgr.refresh_tab_title(&sid).await;
                    let _ = mgr.inner.stream_tx.send(StreamEvent::Resync);
                    if mgr.subscriber_count() > 0
                        && (mgr.last_frame().is_none()
                            || mgr.inner.frame_seq.load(Ordering::Acquire) == seq_before)
                    {
                        let _ = mgr
                            .capture_screenshot_internal(true, Some((seq_before, input_before)))
                            .await;
                    }
                });
            }

            "Runtime.consoleAPICalled" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let raw_type = ev
                    .params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("log");
                let level = match raw_type {
                    "warning" => "warning",
                    "error" | "assert" => "error",
                    "info" => "info",
                    "debug" => "debug",
                    _ => "log",
                };
                let args = ev
                    .params
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .map(format_remote_object)
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                let (url, line) = ev
                    .params
                    .get("stackTrace")
                    .and_then(|st| st.get("callFrames"))
                    .and_then(Value::as_array)
                    .and_then(|frames| frames.first())
                    .map(|f| {
                        (
                            f.get("url")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                            f.get("lineNumber").and_then(Value::as_i64).map(|l| l + 1),
                        )
                    })
                    .unwrap_or_default();

                let entry = ConsoleLogEntry {
                    ts_ms: Utc::now().timestamp_millis(),
                    level: level.to_owned(),
                    text: args.chars().take(1000).collect(),
                    source: "console".to_owned(),
                    url,
                    line,
                };
                let maybe_summary = {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let is_active =
                        active_tab_ref(&st).and_then(|t| t.session_id.as_deref()) == Some(sid);
                    let mut summary = None;
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        tab.push_console(entry);
                        if is_active {
                            summary = Some(tab.telemetry());
                        }
                    }
                    summary
                };
                if let Some(summary) = maybe_summary {
                    let _ = self.inner.stream_tx.send(StreamEvent::Telemetry(summary));
                }
            }

            "Runtime.exceptionThrown" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let details = ev.params.get("exceptionDetails");
                let text = details
                    .and_then(|d| {
                        d.get("exception")
                            .and_then(|ex| ex.get("description").and_then(Value::as_str))
                            .or_else(|| d.get("text").and_then(Value::as_str))
                    })
                    .unwrap_or("Uncaught exception")
                    .to_owned();
                let url = details
                    .and_then(|d| d.get("url").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_owned();
                let line = details
                    .and_then(|d| d.get("lineNumber").and_then(Value::as_i64))
                    .map(|l| l + 1);

                let entry = ConsoleLogEntry {
                    ts_ms: Utc::now().timestamp_millis(),
                    level: "exception".to_owned(),
                    text: text.chars().take(1000).collect(),
                    source: "exception".to_owned(),
                    url,
                    line,
                };
                let maybe_summary = {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let is_active =
                        active_tab_ref(&st).and_then(|t| t.session_id.as_deref()) == Some(sid);
                    let mut summary = None;
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        tab.push_console(entry);
                        if is_active {
                            summary = Some(tab.telemetry());
                        }
                    }
                    summary
                };
                if let Some(summary) = maybe_summary {
                    let _ = self.inner.stream_tx.send(StreamEvent::Telemetry(summary));
                }
            }

            "Network.requestWillBeSent" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let req_id = ev
                    .params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let method = ev
                    .params
                    .get("request")
                    .and_then(|r| r.get("method"))
                    .and_then(Value::as_str)
                    .unwrap_or("GET")
                    .to_owned();
                let url = ev
                    .params
                    .get("request")
                    .and_then(|r| r.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let resource_type = ev
                    .params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("Other")
                    .to_owned();
                if req_id.is_empty() || url.starts_with("data:") {
                    return;
                }
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(tab) = st
                    .tabs
                    .iter_mut()
                    .find(|t| t.session_id.as_deref() == Some(sid))
                {
                    if tab.pending_requests.len() > 400 {
                        tab.pending_requests.clear();
                    }
                    tab.pending_requests.insert(
                        req_id,
                        PendingReq {
                            ts_ms: Utc::now().timestamp_millis(),
                            method,
                            url,
                            resource_type,
                        },
                    );
                }
            }

            "Network.responseReceived" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let req_id = ev
                    .params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let Some(resp) = ev.params.get("response") else {
                    return;
                };
                let status = resp.get("status").and_then(Value::as_u64).map(|s| s as u16);
                let status_text = resp
                    .get("statusText")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let resp_url = resp
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let resource_type = ev
                    .params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("Other")
                    .to_owned();
                if resp_url.starts_with("data:") {
                    return;
                }
                let now_ms = Utc::now().timestamp_millis();
                let failed = status.is_some_and(|s| s >= 400);

                let maybe_summary = {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let is_active =
                        active_tab_ref(&st).and_then(|t| t.session_id.as_deref()) == Some(sid);
                    let mut summary = None;
                    let last_push = st.last_telemetry_push_ms;
                    let mut should_update_push = false;
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        let pending = tab.pending_requests.remove(&req_id);
                        let (ts_ms, method, url, rtype) = match pending {
                            Some(p) => (p.ts_ms, p.method, p.url, p.resource_type),
                            None => (now_ms, "GET".to_owned(), resp_url, resource_type),
                        };
                        let duration_ms = Some((now_ms - ts_ms).max(0));
                        tab.push_network(NetworkLogEntry {
                            request_id: req_id,
                            ts_ms,
                            method,
                            url,
                            resource_type: rtype,
                            status,
                            status_text,
                            duration_ms,
                            failed,
                            error_text: String::new(),
                        });
                        if is_active && (failed || now_ms - last_push >= 350) {
                            should_update_push = true;
                            summary = Some(tab.telemetry());
                        }
                    }
                    if should_update_push {
                        st.last_telemetry_push_ms = now_ms;
                    }
                    summary
                };
                if let Some(summary) = maybe_summary {
                    let _ = self.inner.stream_tx.send(StreamEvent::Telemetry(summary));
                }
            }

            "Network.loadingFailed" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                if ev
                    .params
                    .get("canceled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    return;
                }
                let req_id = ev
                    .params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let error_text = ev
                    .params
                    .get("errorText")
                    .and_then(Value::as_str)
                    .unwrap_or("net::ERR_FAILED")
                    .to_owned();
                let now_ms = Utc::now().timestamp_millis();

                let maybe_summary = {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let is_active =
                        active_tab_ref(&st).and_then(|t| t.session_id.as_deref()) == Some(sid);
                    let mut summary = None;
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        if let Some(p) = tab.pending_requests.remove(&req_id) {
                            let duration_ms = Some((now_ms - p.ts_ms).max(0));
                            tab.push_network(NetworkLogEntry {
                                request_id: req_id,
                                ts_ms: p.ts_ms,
                                method: p.method,
                                url: p.url,
                                resource_type: p.resource_type,
                                status: None,
                                status_text: String::new(),
                                duration_ms,
                                failed: true,
                                error_text,
                            });
                            if is_active {
                                summary = Some(tab.telemetry());
                            }
                        }
                    }
                    summary
                };
                if let Some(summary) = maybe_summary {
                    let _ = self.inner.stream_tx.send(StreamEvent::Telemetry(summary));
                }
            }

            _ => {}
        }
    }

    async fn refresh_tab_title(&self, sid: &str) {
        let client = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.cdp.clone()
        };
        let Some(client) = client else {
            return;
        };
        if let Ok(val) = client
            .send_cmd_timeout(
                Some(sid),
                "Runtime.evaluate",
                json!({ "expression": "JSON.stringify({ title: document.title || '', url: location.href || '' })", "returnByValue": true }),
                Duration::from_secs(3),
            )
            .await
        {
            if let Some(raw) = val
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(Value::as_str)
            {
                if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                    let title = parsed.get("title").and_then(Value::as_str).unwrap_or("");
                    let url = parsed.get("url").and_then(Value::as_str).unwrap_or("");
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        if !title.is_empty() {
                            tab.title = title.to_owned();
                        }
                        if !url.is_empty() && url != "about:blank" {
                            tab.url = url.to_owned();
                        }
                    }
                }
            }
        }
    }

    /// Opens a URL in the active tab or a new tab inside Chromium CDP (or Desktop Native WebView when bridged).
    pub async fn open_url(&self, url: &str, new_tab: bool) -> Result<(String, String), String> {
        self.inner.touch();
        if let Some(res) = self
            .exec_on_native_bridge(
                "open",
                json!({
                    "url": url,
                    "new_tab": new_tab,
                }),
            )
            .await
        {
            let val = res?;
            let tab_id = val
                .get("tab_id")
                .and_then(Value::as_str)
                .unwrap_or("t1")
                .to_owned();
            let final_url = val
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or(url)
                .to_owned();
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
            return Ok((tab_id, final_url));
        }
        let client = self.ensure_connected().await?;

        // Decide whether to reuse an existing tab (active or lone about:blank) or create a new target.
        let reuse_target = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let non_blank_count = st
                .tabs
                .iter()
                .filter(|t| !t.url.is_empty() && t.url != "about:blank")
                .count();
            if let Some(same) = st.tabs.iter().find(|t| t.url == url) {
                Some((same.target_id.clone(), true))
            } else if !new_tab {
                st.active_target_id
                    .clone()
                    .or_else(|| st.tabs.last().map(|t| t.target_id.clone()))
                    .map(|id| (id, false))
            } else if non_blank_count == 0 {
                st.tabs.first().map(|t| (t.target_id.clone(), false))
            } else {
                None
            }
        };

        let target_id = if let Some((tid, already_same_url)) = reuse_target {
            let sid = self.attach_target(&client, &tid).await?;
            if !already_same_url {
                client
                    .send_cmd(Some(&sid), "Page.navigate", json!({ "url": url }))
                    .await?;
            }
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.target_id == tid) {
                    tab.url = url.to_owned();
                }
            }
            tid
        } else {
            // Create blank tab first, attach & enable Network/Runtime/Page domains, then navigate
            // so even sub-millisecond localhost assets are 100% captured in DevTools logs.
            let created = client
                .send_cmd(None, "Target.createTarget", json!({ "url": "about:blank" }))
                .await?;
            let tid = created
                .get("targetId")
                .and_then(Value::as_str)
                .ok_or_else(|| "Target.createTarget missing targetId".to_owned())?
                .to_owned();
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.tabs.iter().any(|t| t.target_id == tid) {
                    st.tabs
                        .push(TabState::new(tid.clone(), url.to_owned(), String::new()));
                }
            }
            let sid = self.attach_target(&client, &tid).await?;
            client
                .send_cmd(Some(&sid), "Page.navigate", json!({ "url": url }))
                .await?;
            tid
        };

        self.activate_tab(&target_id).await?;

        // Briefly let initial navigation settle so title & first frame are populated quickly.
        let mgr_bg = self.clone();
        let tid_bg = target_id.clone();
        let seq_before = self.inner.frame_seq.load(Ordering::Acquire);
        let input_before = self.inner.last_input_ms.load(Ordering::Acquire);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(550)).await;
            if let Ok(sid) = mgr_bg.session_id_for_target(&tid_bg) {
                mgr_bg.refresh_tab_title(&sid).await;
                let _ = mgr_bg.inner.stream_tx.send(StreamEvent::Resync);
                if mgr_bg.subscriber_count() > 0
                    && (mgr_bg.last_frame().is_none()
                        || mgr_bg.inner.frame_seq.load(Ordering::Acquire) == seq_before)
                {
                    let _ = mgr_bg
                        .capture_screenshot_internal(true, Some((seq_before, input_before)))
                        .await;
                }
            }
        });

        Ok((target_id, url.to_owned()))
    }

    pub async fn activate_tab(&self, target_id: &str) -> Result<(), String> {
        if let Some(res) = self
            .exec_on_native_bridge("switch_tab", json!({ "tab_id": target_id }))
            .await
        {
            res?;
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.last_frame = None;
            }
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
            return Ok(());
        }
        let client = self.ensure_connected().await?;
        let exists = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.tabs.iter().any(|t| t.target_id == target_id)
        };
        if !exists {
            return Err(format!("browser tab not found: {target_id}"));
        }

        let sid = self.attach_target(&client, target_id).await?;
        let _ = client
            .send_cmd(
                None,
                "Target.activateTarget",
                json!({ "targetId": target_id }),
            )
            .await;

        let (prev_screencast_sid, vp, telemetry) = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active_target_id = Some(target_id.to_owned());
            st.viewport.target = Some(target_id.to_owned());
            st.last_frame = None;
            let prev = st.screencast_session_id.take();
            let vp = st.viewport.clone();
            let telemetry = active_tab_ref(&st)
                .map(TabState::telemetry)
                .unwrap_or_default();
            (prev, vp, telemetry)
        };

        if let Some(old_sid) = prev_screencast_sid {
            if old_sid != sid {
                let _ = client
                    .send_cmd_timeout(
                        Some(&old_sid),
                        "Page.stopScreencast",
                        json!({}),
                        Duration::from_secs(2),
                    )
                    .await;
            }
        }

        let _ = self.apply_viewport_to_session(&client, &sid, &vp).await;
        let _ = self.inner.stream_tx.send(StreamEvent::Viewport(vp));
        let _ = self.inner.stream_tx.send(StreamEvent::Telemetry(telemetry));
        let _ = self.inner.stream_tx.send(StreamEvent::Resync);

        if self.subscriber_count() > 0 {
            let _ = self.start_screencast_on_active().await;
        }
        Ok(())
    }

    pub async fn close_tab(&self, target_id: &str) -> Result<(), String> {
        if let Some(res) = self
            .exec_on_native_bridge("close_tab", json!({ "tab_id": target_id }))
            .await
        {
            res?;
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.last_frame = None;
            }
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
            return Ok(());
        }
        let client = self.ensure_connected().await?;
        let _ = client
            .send_cmd(None, "Target.closeTarget", json!({ "targetId": target_id }))
            .await?;

        let next_active = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.tabs.retain(|t| t.target_id != target_id);
            if st.active_target_id.as_deref() == Some(target_id) {
                let fallback = st
                    .tabs
                    .iter()
                    .rev()
                    .find(|t| !t.url.is_empty() && t.url != "about:blank")
                    .or_else(|| st.tabs.last())
                    .map(|t| t.target_id.clone());
                st.active_target_id = fallback.clone();
                if fallback.is_none() {
                    st.last_frame = None;
                }
                fallback
            } else {
                None
            }
        };

        if let Some(next_tid) = next_active {
            let _ = self.activate_tab(&next_tid).await;
        } else {
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
        }
        Ok(())
    }

    pub async fn navigate(&self, action: &str, tab_id: Option<&str>) -> Result<(), String> {
        if let Some(res) = self
            .exec_on_native_bridge(
                "navigate",
                json!({ "nav_action": action, "tab_id": tab_id }),
            )
            .await
        {
            res?;
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
            return Ok(());
        }
        let (client, sid) = self.active_or_target_session(tab_id).await?;
        match action {
            "reload" => {
                client
                    .send_cmd(Some(&sid), "Page.reload", json!({ "ignoreCache": false }))
                    .await?;
            }
            "back" | "forward" => {
                let hist = client
                    .send_cmd(Some(&sid), "Page.getNavigationHistory", json!({}))
                    .await?;
                let current_idx = hist
                    .get("currentIndex")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let entries = hist
                    .get("entries")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let next_idx = if action == "back" {
                    current_idx - 1
                } else {
                    current_idx + 1
                };
                if next_idx < 0 || (next_idx as usize) >= entries.len() {
                    return Ok(());
                }
                let next_entry = &entries[next_idx as usize];
                // Never navigate back onto the synthetic initial `about:blank` history entry.
                if action == "back"
                    && next_idx == 0
                    && next_entry.get("url").and_then(Value::as_str) == Some("about:blank")
                {
                    return Ok(());
                }
                if let Some(entry_id) = next_entry.get("id").and_then(Value::as_i64) {
                    client
                        .send_cmd(
                            Some(&sid),
                            "Page.navigateToHistoryEntry",
                            json!({ "entryId": entry_id }),
                        )
                        .await?;
                }
            }
            other => return Err(format!("unsupported navigate action: {other}")),
        }
        let _ = self.inner.stream_tx.send(StreamEvent::Resync);
        Ok(())
    }

    pub async fn resize(
        &self,
        width: u32,
        height: u32,
        dpr: f64,
        mobile: bool,
        tab_id: Option<&str>,
    ) -> Result<ViewportState, String> {
        if self.has_native_bridge() {
            // Desktop Native WebView viewport is owned by the desktop panel layout;
            // keep its exact CSS dimensions so remote touch coordinates stay 1:1 aligned.
            return Ok(self.current_viewport());
        }
        let w = width.clamp(320, 2560);
        let h = height.clamp(240, 2400);
        let scale = if dpr.is_finite() {
            dpr.clamp(1.0, 3.0)
        } else {
            1.0
        };

        let vp = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.viewport = ViewportState {
                width: w,
                height: h,
                dpr: scale,
                mobile,
                target: tab_id
                    .map(ToOwned::to_owned)
                    .or_else(|| st.active_target_id.clone()),
            };
            st.viewport.clone()
        };

        if let Ok((client, sid)) = self.active_or_target_session(tab_id).await {
            self.apply_viewport_to_session(&client, &sid, &vp).await?;
            if self.subscriber_count() > 0 {
                let _ = self.restart_screencast(&client, &sid, &vp).await;
            }
        }
        let _ = self.inner.stream_tx.send(StreamEvent::Viewport(vp.clone()));
        Ok(vp)
    }

    async fn apply_viewport_to_session(
        &self,
        client: &CdpClient,
        sid: &str,
        vp: &ViewportState,
    ) -> Result<(), String> {
        // Under Chromium `--force-device-scale-factor=2`, passing `deviceScaleFactor: 1.0`
        // causes Blink's Input.dispatchMouseEvent to double pointer coordinates (2x offset).
        // Keeping emulation scale at 2.0 when requested DPR is 1.0 preserves exact 1:1 mouse
        // coordinates while `Page.startScreencast`'s `maxWidth`/`maxHeight` emits exact 1x pixels.
        let emulate_dpr = if (vp.dpr - 1.0).abs() < 0.01 {
            2.0
        } else {
            vp.dpr
        };
        client
            .send_cmd(
                Some(sid),
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": vp.width,
                    "height": vp.height,
                    "deviceScaleFactor": emulate_dpr,
                    "mobile": vp.mobile,
                }),
            )
            .await?;
        Ok(())
    }

    pub async fn start_screencast_on_active(&self) -> Result<(), String> {
        if self.has_native_bridge() {
            self.push_native_bridge_msg(json!({ "type": "stream_control", "active": true }));
            return Ok(());
        }
        let (client, sid) = self.active_or_target_session(None).await?;
        let vp = self.current_viewport();
        self.restart_screencast(&client, &sid, &vp).await
    }

    async fn restart_screencast(
        &self,
        client: &CdpClient,
        sid: &str,
        vp: &ViewportState,
    ) -> Result<(), String> {
        let prev_sid = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.screencast_session_id.replace(sid.to_owned())
        };
        if let Some(old_sid) = prev_sid {
            let _ = client
                .send_cmd_timeout(
                    Some(&old_sid),
                    "Page.stopScreencast",
                    json!({}),
                    Duration::from_secs(2),
                )
                .await;
        }
        let (max_w, max_h) = expected_screencast_pixel_size(vp);
        let stream_params = match screencast_format_from_env() {
            ScreencastFormat::Png => json!({
                "format": "png",
                "maxWidth": max_w,
                "maxHeight": max_h,
                "everyNthFrame": 1,
            }),
            ScreencastFormat::Jpeg { quality } => json!({
                "format": "jpeg",
                "quality": quality,
                "maxWidth": max_w,
                "maxHeight": max_h,
                "everyNthFrame": 1,
            }),
        };
        let seq_before = self.inner.frame_seq.load(Ordering::Acquire);
        let input_before = self.inner.last_input_ms.load(Ordering::Acquire);
        client
            .send_cmd(Some(sid), "Page.startScreencast", stream_params)
            .await?;

        // Fallback frame only if Page.startScreencast doesn't deliver one within 220ms
        // (avoids calling Page.captureScreenshot concurrently with active screencast ticks).
        let mgr = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(220)).await;
            if mgr.inner.frame_seq.load(Ordering::Acquire) == seq_before
                && mgr.subscriber_count() > 0
            {
                let _ = mgr
                    .capture_screenshot_internal(true, Some((seq_before, input_before)))
                    .await;
            }
        });
        Ok(())
    }

    pub async fn stop_screencast(&self) {
        if self.has_native_bridge() {
            self.push_native_bridge_msg(json!({ "type": "stream_control", "active": false }));
        }
        let (client_opt, sid_opt) = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.cdp.clone(), st.screencast_session_id.take())
        };
        if let (Some(client), Some(sid)) = (client_opt, sid_opt) {
            let _ = client
                .send_cmd_timeout(
                    Some(&sid),
                    "Page.stopScreencast",
                    json!({}),
                    Duration::from_secs(2),
                )
                .await;
        }
    }

    pub async fn capture_and_broadcast_frame(&self) -> Result<Bytes, String> {
        let seq_before = self.inner.frame_seq.load(Ordering::Acquire);
        let input_before = self.inner.last_input_ms.load(Ordering::Acquire);
        self.capture_screenshot_internal(true, Some((seq_before, input_before)))
            .await
    }

    pub async fn capture_screenshot_only(&self) -> Result<Bytes, String> {
        self.capture_screenshot_internal(false, None).await
    }

    async fn capture_screenshot_internal(
        &self,
        broadcast: bool,
        stale_guard: Option<(u64, u64)>,
    ) -> Result<Bytes, String> {
        let (client, sid) = self.active_or_target_session(None).await?;
        let vp = self.current_viewport();
        let emulate_dpr = if (vp.dpr - 1.0).abs() < 0.01 {
            2.0
        } else {
            vp.dpr
        };
        let clip_scale = (vp.dpr / emulate_dpr).clamp(0.5, 2.0);
        let capture_params = if (clip_scale - 1.0).abs() < 0.01 {
            json!({ "format": "png" })
        } else {
            // `Page.captureScreenshot` `clip.x`/`clip.y` are in CSS document coordinates;
            // align to the live scrolled viewport so crisp settle frames NEVER jump to top!
            let (page_x, page_y) = client
                .send_cmd_timeout(
                    Some(&sid),
                    "Page.getLayoutMetrics",
                    json!({}),
                    Duration::from_secs(2),
                )
                .await
                .ok()
                .and_then(|m| m.get("cssLayoutViewport").cloned())
                .map(|lv| {
                    (
                        lv.get("pageX").and_then(Value::as_f64).unwrap_or(0.0),
                        lv.get("pageY").and_then(Value::as_f64).unwrap_or(0.0),
                    )
                })
                .unwrap_or((0.0, 0.0));
            json!({
                "format": "png",
                "clip": {
                    "x": page_x,
                    "y": page_y,
                    "width": vp.width,
                    "height": vp.height,
                    "scale": clip_scale,
                }
            })
        };
        let res = client
            .send_cmd_timeout(
                Some(&sid),
                "Page.captureScreenshot",
                capture_params,
                Duration::from_secs(5),
            )
            .await?;
        let b64 = res
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| "Page.captureScreenshot missing data".to_owned())?;
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| format!("decode screenshot failed: {e}"))?;
        let bytes = Bytes::from(raw);
        if broadcast {
            if let Some((expected_seq, expected_input)) = stale_guard {
                if self.inner.frame_seq.load(Ordering::Acquire) != expected_seq
                    || self.inner.last_input_ms.load(Ordering::Acquire) != expected_input
                {
                    return Ok(bytes);
                }
            }
            self.inner.last_crisp_ms.store(
                Utc::now().timestamp_millis().max(0) as u64,
                Ordering::Relaxed,
            );
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.last_frame = Some(bytes.clone());
            }
            let _ = self.inner.stream_tx.send(StreamEvent::Frame(bytes.clone()));
        } else {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.last_frame.is_none() {
                st.last_frame = Some(bytes.clone());
            }
        }
        Ok(bytes)
    }

    /// Dispatches a real mouse/wheel/keyboard/text event from `/api/browser/stream` (or Agent) to active tab.
    pub async fn dispatch_input(&self, msg: &Value) -> Result<(), String> {
        let Some(kind) = msg.get("type").and_then(Value::as_str) else {
            return Ok(());
        };
        if kind == "resize" {
            let w = msg.get("width").and_then(Value::as_u64).unwrap_or(1280) as u32;
            let h = msg.get("height").and_then(Value::as_u64).unwrap_or(800) as u32;
            let dpr = msg.get("dpr").and_then(Value::as_f64).unwrap_or(1.5);
            let mobile = msg.get("mobile").and_then(Value::as_bool).unwrap_or(false);
            let _ = self.resize(w, h, dpr, mobile, None).await?;
            return Ok(());
        }
        self.inner.last_input_ms.store(
            Utc::now().timestamp_millis().max(0) as u64,
            Ordering::Relaxed,
        );

        if self.has_native_bridge() {
            match kind {
                "pointermove" | "pointerdown" => return Ok(()),
                "pointerup" => {
                    let x = msg.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                    let y = msg.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                    if let Some(res) = self
                        .exec_on_native_bridge("click", json!({ "x": x, "y": y, "remote": true }))
                        .await
                    {
                        res?;
                    }
                }
                "scroll" => {
                    let delta_x = msg.get("deltaX").and_then(Value::as_f64).unwrap_or(0.0);
                    let delta_y = msg.get("deltaY").and_then(Value::as_f64).unwrap_or(0.0);
                    if let Some(res) = self
                        .exec_on_native_bridge(
                            "scroll",
                            json!({ "delta_x": delta_x, "delta_y": delta_y, "remote": true }),
                        )
                        .await
                    {
                        res?;
                    }
                }
                "type" => {
                    let text = msg.get("text").and_then(Value::as_str).unwrap_or("");
                    if !text.is_empty() {
                        if let Some(res) = self
                            .exec_on_native_bridge("type", json!({ "text": text, "remote": true }))
                            .await
                        {
                            res?;
                        }
                    }
                }
                "key" => {
                    let raw_key = msg.get("key").and_then(Value::as_str).unwrap_or("");
                    if !raw_key.is_empty() {
                        if let Some(res) = self
                            .exec_on_native_bridge("key", json!({ "key": raw_key, "remote": true }))
                            .await
                        {
                            res?;
                        }
                    }
                }
                _ => {}
            }
            return Ok(());
        }

        let (client, sid) = self.active_or_target_session(None).await?;
        match kind {
            "pointermove" => {
                let x = msg.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                let y = msg.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                let buttons = msg.get("buttons").and_then(Value::as_u64).unwrap_or(0);
                client.send_fire_and_forget(
                    Some(&sid),
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseMoved",
                        "x": x,
                        "y": y,
                        "buttons": buttons,
                    }),
                )?;
            }
            "pointerdown" | "pointerup" => {
                let x = msg.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                let y = msg.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                let button = msg.get("button").and_then(Value::as_str).unwrap_or("left");
                let buttons = msg.get("buttons").and_then(Value::as_u64).unwrap_or(1);
                let click_count = msg.get("click_count").and_then(Value::as_u64).unwrap_or(1);
                let cdp_type = if kind == "pointerdown" {
                    "mousePressed"
                } else {
                    "mouseReleased"
                };
                client
                    .send_cmd(
                        Some(&sid),
                        "Input.dispatchMouseEvent",
                        json!({
                            "type": cdp_type,
                            "x": x,
                            "y": y,
                            "button": button,
                            "buttons": buttons,
                            "clickCount": click_count,
                        }),
                    )
                    .await?;
            }
            "scroll" => {
                let x = msg.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                let y = msg.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                let delta_x = msg.get("deltaX").and_then(Value::as_f64).unwrap_or(0.0);
                let delta_y = msg.get("deltaY").and_then(Value::as_f64).unwrap_or(0.0);
                client.send_fire_and_forget(
                    Some(&sid),
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseWheel",
                        "x": x,
                        "y": y,
                        "deltaX": delta_x,
                        "deltaY": delta_y,
                    }),
                )?;
            }
            "type" => {
                let text = msg.get("text").and_then(Value::as_str).unwrap_or("");
                if !text.is_empty() {
                    client
                        .send_cmd(Some(&sid), "Input.insertText", json!({ "text": text }))
                        .await?;
                }
            }
            "key" => {
                let raw_key = msg.get("key").and_then(Value::as_str).unwrap_or("");
                if !raw_key.is_empty() {
                    self.dispatch_mapped_key(&client, &sid, raw_key).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn dispatch_mapped_key(
        &self,
        client: &CdpClient,
        sid: &str,
        raw_key: &str,
    ) -> Result<(), String> {
        let mapped = map_key_combo(raw_key);
        let mut down = json!({
            "type": "rawKeyDown",
            "key": mapped.key,
            "code": mapped.code,
            "windowsVirtualKeyCode": mapped.windows_vk,
            "nativeVirtualKeyCode": mapped.windows_vk,
            "modifiers": mapped.modifiers,
        });
        if !mapped.commands.is_empty() {
            down["commands"] = json!(mapped.commands);
        }
        client
            .send_cmd(Some(sid), "Input.dispatchKeyEvent", down)
            .await?;

        if let Some(ch) = mapped.text {
            client
                .send_cmd(
                    Some(sid),
                    "Input.dispatchKeyEvent",
                    json!({
                        "type": "char",
                        "text": ch,
                        "unmodifiedText": ch,
                        "key": mapped.key,
                        "code": mapped.code,
                        "windowsVirtualKeyCode": mapped.windows_vk,
                        "modifiers": mapped.modifiers,
                    }),
                )
                .await?;
        }

        client
            .send_cmd(
                Some(sid),
                "Input.dispatchKeyEvent",
                json!({
                    "type": "keyUp",
                    "key": mapped.key,
                    "code": mapped.code,
                    "windowsVirtualKeyCode": mapped.windows_vk,
                    "nativeVirtualKeyCode": mapped.windows_vk,
                    "modifiers": mapped.modifiers,
                }),
            )
            .await?;
        Ok(())
    }

    /// Inspects the DOM element at `(x, y)` or matching CSS `selector` on the active/specified tab.
    pub async fn inspect_element(
        &self,
        x: Option<f64>,
        y: Option<f64>,
        selector: Option<&str>,
        tab_id: Option<&str>,
    ) -> Result<Value, String> {
        if let Some(res) = self
            .exec_on_native_bridge(
                "inspect",
                json!({
                    "x": x,
                    "y": y,
                    "selector": selector,
                    "tab_id": tab_id,
                }),
            )
            .await
        {
            let val = res?;
            return Ok(val.get("element").cloned().unwrap_or(val));
        }
        let (client, sid) = self.active_or_target_session(tab_id).await?;
        let js = inspect_element_js(x, y, selector);
        let res = client
            .send_cmd(
                Some(&sid),
                "Runtime.evaluate",
                json!({
                    "expression": js,
                    "returnByValue": true,
                    "awaitPromise": false,
                }),
            )
            .await?;
        if let Some(ex) = res.get("exceptionDetails") {
            return Err(format!("DOM 拾取脚本异常: {ex}"));
        }
        let mut element = res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null);
        if element.is_null() {
            return Err("未在该位置拾取到 DOM 元素".to_owned());
        }

        // Attach recent Console errors for the inspected tab.
        let recent_errors: Vec<Value> = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let tab = tab_id
                .and_then(|id| st.tabs.iter().find(|t| t.target_id == id))
                .or_else(|| active_tab_ref(&st));
            tab.map(|t| {
                t.console_logs
                    .iter()
                    .rev()
                    .filter(|c| matches!(c.level.as_str(), "error" | "exception"))
                    .take(5)
                    .map(|c| {
                        json!({
                            "level": c.level,
                            "text": c.text,
                            "url": c.url,
                            "line": c.line,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
        };
        if let Some(obj) = element.as_object_mut() {
            obj.insert("consoleErrors".to_owned(), json!(recent_errors));
        }
        Ok(element)
    }

    /// Returns console and network DevTools logs for the specified/active tab (optionally clearing them).
    pub fn get_logs(&self, tab_id: Option<&str>, clear: bool) -> Value {
        if self.has_native_bridge() {
            let mut guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(bridge) = guard.as_mut() {
                if clear {
                    let empty = json!({
                        "console": [],
                        "network": [],
                        "summary": TelemetrySummary::default(),
                    });
                    bridge.logs_json = empty.clone();
                    let _ = bridge.tx.send(
                        json!({
                            "type": "exec",
                            "req_id": "clear_logs_http",
                            "action": "clear_logs",
                            "params": {},
                        })
                        .to_string(),
                    );
                    drop(guard);
                    let _ = self
                        .inner
                        .stream_tx
                        .send(StreamEvent::Telemetry(TelemetrySummary::default()));
                    return empty;
                }
                return bridge.logs_json.clone();
            }
        }
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let active_id = st.active_target_id.clone();
        let target = tab_id.or(active_id.as_deref());
        let Some(tab) = target.and_then(|id| st.tabs.iter_mut().find(|t| t.target_id == id)) else {
            return json!({
                "console": [],
                "network": [],
                "summary": TelemetrySummary::default(),
            });
        };
        if clear {
            tab.console_logs.clear();
            tab.network_logs.clear();
            let summary = tab.telemetry();
            let _ = self
                .inner
                .stream_tx
                .send(StreamEvent::Telemetry(summary.clone()));
            return json!({
                "console": [],
                "network": [],
                "summary": summary,
            });
        }
        let console: Vec<ConsoleLogEntry> = tab.console_logs.iter().cloned().collect();
        let network: Vec<NetworkLogEntry> = tab.network_logs.iter().cloned().collect();
        let summary = tab.telemetry();
        json!({
            "console": console,
            "network": network,
            "summary": summary,
        })
    }

    pub fn set_control_mode(&self, mode: ControlMode, owner: &str, reason: &str) -> ControlState {
        let next = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.control = ControlState {
                mode,
                owner: owner.to_owned(),
                reason: reason.to_owned(),
                active_action: None,
                updated_at_ms: Utc::now().timestamp_millis(),
            };
            st.control.clone()
        };
        let _ = self
            .inner
            .stream_tx
            .send(StreamEvent::Control(next.clone()));
        self.push_native_bridge_msg(json!({ "type": "control", "control": next }));
        next
    }

    pub fn set_policy_mode(&self, mode: PolicyMode) -> PolicyMode {
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.policy = mode;
        }
        self.push_native_bridge_msg(json!({ "type": "policy", "policy": { "mode": mode } }));
        mode
    }

    pub fn current_policy(&self) -> PolicyMode {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .policy
    }

    pub fn register_native_bridge(&self, tx: mpsc::UnboundedSender<String>) -> u64 {
        self.inner.touch();
        let id = self.inner.next_bridge_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = guard.take() {
                let mut map = prev.pending.lock().unwrap_or_else(|e| e.into_inner());
                for (_, waiter) in map.drain() {
                    let _ = waiter.send(Err("桌面原生浏览器桥已重连".to_owned()));
                }
            }
            if self.subscriber_count() > 0 {
                let _ = tx.send(json!({ "type": "stream_control", "active": true }).to_string());
            }
            *guard = Some(NativeBridgeState {
                id,
                tx,
                pending: Arc::new(Mutex::new(HashMap::new())),
                state_json: json!({ "tabs": [], "active": null }),
                logs_json: json!({ "console": [], "network": [], "summary": TelemetrySummary::default() }),
            });
        }
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.last_frame = None;
        }
        let _ = self.inner.stream_tx.send(StreamEvent::Resync);
        id
    }

    pub fn unregister_native_bridge(&self, bridge_id: u64) {
        let removed_any = {
            let mut guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.as_ref().is_some_and(|b| b.id == bridge_id) {
                if let Some(removed) = guard.take() {
                    let mut map = removed.pending.lock().unwrap_or_else(|e| e.into_inner());
                    for (_, waiter) in map.drain() {
                        let _ = waiter.send(Err("桌面原生浏览器桥已断开".to_owned()));
                    }
                }
                true
            } else {
                false
            }
        };
        if removed_any {
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.last_frame = None;
            }
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
        }
    }

    pub fn has_native_bridge(&self) -> bool {
        self.inner
            .native_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    pub fn update_native_bridge_state(&self, bridge_id: u64, msg: Value) {
        let (changed_tabs, telemetry_opt) = {
            let mut guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(bridge) = guard.as_mut().filter(|b| b.id == bridge_id) else {
                return;
            };
            let mut changed = false;
            if let Some(tabs) = msg.get("tabs") {
                let next_state = json!({
                    "tabs": tabs,
                    "active": msg.get("active").cloned().unwrap_or(Value::Null),
                    "telemetry": msg.get("summary").cloned().unwrap_or_else(|| json!(TelemetrySummary::default())),
                });
                if bridge.state_json.get("tabs") != next_state.get("tabs")
                    || bridge.state_json.get("active") != next_state.get("active")
                {
                    changed = true;
                }
                bridge.state_json = next_state;
            }
            if msg.get("console").is_some() || msg.get("network").is_some() {
                bridge.logs_json = json!({
                    "console": msg.get("console").cloned().unwrap_or_else(|| json!([])),
                    "network": msg.get("network").cloned().unwrap_or_else(|| json!([])),
                    "summary": msg.get("summary").cloned().unwrap_or_else(|| json!(TelemetrySummary::default())),
                });
            }
            let tel = msg
                .get("summary")
                .and_then(|v| serde_json::from_value::<TelemetrySummary>(v.clone()).ok());
            (changed, tel)
        };
        if let Some(tel) = telemetry_opt {
            let _ = self.inner.stream_tx.send(StreamEvent::Telemetry(tel));
        }
        if changed_tabs {
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
        }
    }

    pub fn update_native_bridge_viewport(
        &self,
        bridge_id: u64,
        width: u32,
        height: u32,
        dpr: f64,
        target: Option<String>,
    ) {
        {
            let guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !guard.as_ref().is_some_and(|b| b.id == bridge_id) {
                return;
            }
        }
        let w = width.clamp(200, 3840);
        let h = height.clamp(160, 2400);
        let scale = if dpr.is_finite() {
            dpr.clamp(1.0, 3.0)
        } else {
            1.0
        };
        let changed = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev = &st.viewport;
            if prev.width == w
                && prev.height == h
                && (prev.dpr - scale).abs() < 0.01
                && prev.target == target
            {
                None
            } else {
                st.viewport = ViewportState {
                    width: w,
                    height: h,
                    dpr: scale,
                    mobile: false,
                    target,
                };
                Some(st.viewport.clone())
            }
        };
        if let Some(vp) = changed {
            let _ = self.inner.stream_tx.send(StreamEvent::Viewport(vp));
        }
    }

    pub fn publish_native_bridge_frame(&self, bridge_id: u64, bytes: Bytes) {
        if bytes.is_empty() {
            return;
        }
        {
            let guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !guard.as_ref().is_some_and(|b| b.id == bridge_id) {
                return;
            }
        }
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.last_frame = Some(bytes.clone());
        }
        let _ = self.inner.stream_tx.send(StreamEvent::Frame(bytes));
    }

    pub fn resolve_native_bridge_result(
        &self,
        bridge_id: u64,
        req_id: &str,
        ok: bool,
        result: Value,
        error: Option<String>,
    ) {
        let pending = {
            let guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard
                .as_ref()
                .filter(|b| b.id == bridge_id)
                .map(|b| b.pending.clone())
        };
        let Some(pending) = pending else {
            return;
        };
        let waiter = pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(req_id);
        if let Some(waiter) = waiter {
            if ok {
                let _ = waiter.send(Ok(result));
            } else {
                let _ = waiter.send(Err(
                    error.unwrap_or_else(|| "原生浏览器动作执行失败".to_owned())
                ));
            }
        }
    }

    fn push_native_bridge_msg(&self, msg: Value) {
        let tx = {
            let guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.as_ref().map(|b| b.tx.clone())
        };
        if let Some(tx) = tx {
            let _ = tx.send(msg.to_string());
        }
    }

    fn native_bridge_snapshot(&self) -> Option<(Value, Value)> {
        let guard = self
            .inner
            .native_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .map(|b| (b.state_json.clone(), b.logs_json.clone()))
    }

    async fn exec_on_native_bridge(
        &self,
        action: &str,
        params: Value,
    ) -> Option<Result<Value, String>> {
        let (tx, pending) = {
            let guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let b = guard.as_ref()?;
            (b.tx.clone(), b.pending.clone())
        };
        let req_id = format!(
            "nb_{}",
            self.inner.next_bridge_req.fetch_add(1, Ordering::Relaxed)
        );
        let (resp_tx, resp_rx) = oneshot::channel();
        pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(req_id.clone(), resp_tx);
        let msg = json!({
            "type": "exec",
            "req_id": req_id,
            "action": action,
            "params": params,
        });
        if tx.send(msg.to_string()).is_err() {
            pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id);
            return Some(Err("桌面原生浏览器连接已断开".to_owned()));
        }
        match tokio::time::timeout(Duration::from_secs(15), resp_rx).await {
            Ok(Ok(res)) => Some(res),
            Ok(Err(_)) => Some(Err("桌面原生浏览器动作未返回结果".to_owned())),
            Err(_) => {
                pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Some(Err(format!("桌面原生浏览器执行 `{action}` 超时")))
            }
        }
    }

    /// Shows a smoothly gliding AI pointer cursor, highlight box, action pill, and double click ripple
    /// inside CDP pages so Web users see real-time visual Agent manipulation feedback.
    async fn show_cdp_visual_overlay(
        &self,
        x: f64,
        y: f64,
        label: &str,
        ripple: bool,
        tab_id: Option<&str>,
    ) {
        let label_json = serde_json::to_string(label).unwrap_or_else(|_| "\"Agent\"".into());
        let js = format!(
            r#"(() => {{
  try {{
    const accent = '#7c3aed';
    let host = document.getElementById('__astmora_agent_vis');
    if (!host) {{
      host = document.createElement('div');
      host.id = '__astmora_agent_vis';
      Object.assign(host.style, {{ position: 'fixed', inset: '0', zIndex: '2147483645', pointerEvents: 'none', overflow: 'hidden' }});
      document.documentElement.appendChild(host);
    }}
    let layer = document.getElementById('__astmora_agent_layer');
    if (!layer) {{
      layer = document.createElement('div');
      layer.id = '__astmora_agent_layer';
      host.appendChild(layer);
    }}
    layer.innerHTML = '';
    let cursor = document.getElementById('__astmora_ai_cursor');
    if (!cursor) {{
      cursor = document.createElement('div');
      cursor.id = '__astmora_ai_cursor';
      cursor.innerHTML = '<svg width="22" height="22" viewBox="0 0 24 24" fill="none"><path d="M4 3L20 11L12.5 13.2L9.8 20.5L4 3Z" fill="rgb(124,58,237)" stroke="rgb(255,255,255)" stroke-width="1.8" stroke-linejoin="round"/></svg><span style="margin-left:4px;padding:1px 6px;border-radius:9999px;background:#7c3aed;color:#fff;font:600 10px/14px ui-sans-serif,system-ui,sans-serif;box-shadow:0 3px 10px rgba(124,58,237,0.45)">AI</span>';
      Object.assign(cursor.style, {{
        position: 'fixed', left: '0', top: '0', display: 'flex', alignItems: 'center',
        transform: `translate3d(${{Math.max(12, {x} - 40)}}px, ${{Math.max(12, {y} - 24)}}px, 0)`,
        transition: 'transform 260ms cubic-bezier(0.22,1,0.36,1), opacity 240ms ease',
        willChange: 'transform', opacity: '1', filter: 'drop-shadow(0 3px 8px rgba(0,0,0,0.35))',
      }});
      host.appendChild(cursor);
    }}
    cursor.style.opacity = '1';
    requestAnimationFrame(() => {{ cursor.style.transform = `translate3d(${{{x}}}px, ${{{y}}}px, 0)`; }});
    const el = document.elementFromPoint({x}, {y});
    if (el && !el.id?.startsWith('__astmora_')) {{
      const r = el.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) {{
        const box = document.createElement('div');
        Object.assign(box.style, {{
          position: 'fixed', left: r.left + 'px', top: r.top + 'px',
          width: r.width + 'px', height: r.height + 'px',
          border: '2px solid ' + accent, background: 'rgba(124,58,237,0.14)',
          borderRadius: '5px', boxSizing: 'border-box', boxShadow: '0 0 0 3px rgba(124,58,237,0.22)',
        }});
        layer.appendChild(box);
      }}
    }}
    if ({ripple}) {{
      for (const delay of [0, 120]) {{
        const ring = document.createElement('div');
        Object.assign(ring.style, {{
          position: 'fixed', left: ({x} - 16) + 'px', top: ({y} - 16) + 'px',
          width: '32px', height: '32px', borderRadius: '9999px',
          border: '2.5px solid ' + accent, background: 'rgba(124,58,237,0.2)',
          transform: 'scale(0.35)', opacity: '1',
          transition: 'transform 460ms cubic-bezier(0.2,0.8,0.2,1), opacity 460ms ease-out',
        }});
        layer.appendChild(ring);
        setTimeout(() => {{ ring.style.transform = 'scale(2.1)'; ring.style.opacity = '0'; }}, delay + 16);
      }}
    }}
    const pill = document.createElement('div');
    pill.textContent = {label_json};
    Object.assign(pill.style, {{
      position: 'fixed',
      left: Math.max(8, Math.min(window.innerWidth - 220, {x} + 14)) + 'px',
      top: Math.max(8, {y} > 34 ? {y} - 30 : {y} + 22) + 'px',
      background: '#0f172a', color: '#f8fafc', fontSize: '11.5px', fontWeight: '500',
      padding: '3px 10px', borderRadius: '9999px', border: '1px solid ' + accent,
      boxShadow: '0 6px 18px rgba(0,0,0,0.38)', whiteSpace: 'nowrap',
    }});
    layer.appendChild(pill);
    clearTimeout(window.__astmoraVisT);
    window.__astmoraVisT = setTimeout(() => {{
      if (layer) layer.innerHTML = '';
      if (cursor) cursor.style.opacity = '0';
    }}, 2400);
  }} catch (_) {{}}
}})()"#
        );
        let _ = self.evaluate_js(&js, tab_id).await;
    }

    pub async fn switch_backend(
        &self,
        mode: BackendMode,
        cdp_url: Option<&str>,
    ) -> Result<BackendState, String> {
        // Close existing CDP connection first.
        let prev_cdp = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.backend.mode = mode;
            if let Some(url) = cdp_url.map(str::trim).filter(|s| !s.is_empty()) {
                st.backend.cdp_url = url.to_owned();
            } else if mode == BackendMode::External && st.backend.cdp_url.trim().is_empty() {
                st.backend.cdp_url = "http://127.0.0.1:9222".to_owned();
            }
            st.backend.connected = false;
            st.screencast_session_id = None;
            st.tabs.clear();
            st.active_target_id = None;
            st.last_frame = None;
            st.cdp.take()
        };
        if let Some(c) = prev_cdp {
            c.close();
        }
        if mode == BackendMode::External {
            // Optionally stop managed Chromium when user moves to external Chrome so no idle RAM is wasted.
            let chrome = self.inner.managed_chrome.lock().await.take();
            if let Some(proc) = chrome {
                proc.stop().await;
            }
            // Verify connection immediately so UI gets an instant error if port 9222 isn't open.
            self.ensure_connected().await?;
        }

        let backend = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.backend.clone()
        };
        let _ = self.inner.stream_tx.send(StreamEvent::Resync);
        Ok(backend)
    }

    /// Evaluates JS in the active tab and returns the serialized JSON value.
    pub async fn evaluate_js(
        &self,
        expression: &str,
        tab_id: Option<&str>,
    ) -> Result<Value, String> {
        let (client, sid) = self.active_or_target_session(tab_id).await?;
        let res = client
            .send_cmd(
                Some(&sid),
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                }),
            )
            .await?;
        if let Some(ex) = res.get("exceptionDetails") {
            let desc = ex
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(Value::as_str)
                .or_else(|| ex.get("text").and_then(Value::as_str))
                .unwrap_or("JavaScript exception");
            return Err(desc.to_owned());
        }
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// Builds a structured accessible DOM snapshot for Agent page understanding.
    pub async fn page_snapshot(&self, tab_id: Option<&str>) -> Result<Value, String> {
        let mut snap = self.evaluate_js(page_snapshot_js(), tab_id).await?;
        let logs = self.get_logs(tab_id, false);
        if let Some(obj) = snap.as_object_mut() {
            obj.insert("telemetry".to_owned(), logs["summary"].clone());
        }
        Ok(snap)
    }

    fn session_id_for_target(&self, target_id: &str) -> Result<String, String> {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.tabs
            .iter()
            .find(|t| t.target_id == target_id)
            .and_then(|t| t.session_id.clone())
            .ok_or_else(|| format!("tab session not attached: {target_id}"))
    }

    async fn active_or_target_session(
        &self,
        tab_id: Option<&str>,
    ) -> Result<(CdpClient, String), String> {
        let client = self.ensure_connected().await?;
        let target_id = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            tab_id
                .map(ToOwned::to_owned)
                .or_else(|| st.active_target_id.clone())
                .or_else(|| {
                    st.tabs
                        .iter()
                        .rev()
                        .find(|t| !t.url.is_empty() && t.url != "about:blank")
                        .map(|t| t.target_id.clone())
                })
                .or_else(|| st.tabs.first().map(|t| t.target_id.clone()))
        }
        .ok_or_else(|| "当前没有打开的浏览器标签页".to_owned())?;

        let sid = self.attach_target(&client, &target_id).await?;
        Ok((client, sid))
    }

    /// Checks whether an Agent write action is allowed under current `ControlState` and `PolicyMode`.
    fn check_agent_write_allowed(&self, target_url_override: Option<&str>) -> Result<(), String> {
        let (control_mode, policy, cdp_url) = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let url = active_tab_ref(&st)
                .map(|t| t.url.clone())
                .unwrap_or_default();
            (st.control.mode, st.policy, url)
        };
        let active_url = if let Some((native_st, _)) = self.native_bridge_snapshot() {
            native_st
                .get("active")
                .and_then(|a| a.get("url"))
                .and_then(Value::as_str)
                .unwrap_or(&cdp_url)
                .to_owned()
        } else {
            cdp_url
        };
        if control_mode == ControlMode::Human {
            return Err(
                "用户当前已接管浏览器，Agent 操作已暂停；请等待用户点击「交还 Agent」。".to_owned(),
            );
        }
        match policy {
            PolicyMode::ReadOnly => {
                return Err(
                    "浏览器当前处于「全局只读」策略，仅允许查看状态/快照/日志/拾取元素。"
                        .to_owned(),
                );
            }
            PolicyMode::LocalOnly => {
                let url = target_url_override.unwrap_or(&active_url);
                if !url.is_empty() && !is_local_or_lan_url(url) {
                    return Err(format!(
                        "浏览器当前处于「仅本地可写」策略，不允许对公网页面（{url}）执行写入/点击操作。"
                    ));
                }
            }
            PolicyMode::Auto => {}
        }
        Ok(())
    }

    fn begin_agent_action(&self, agent_id: &str, action_name: &str) -> AgentActionGuard {
        let next = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.control.owner = agent_id.to_owned();
            st.control.active_action = Some(action_name.to_owned());
            st.control.updated_at_ms = Utc::now().timestamp_millis();
            st.control.clone()
        };
        let _ = self
            .inner
            .stream_tx
            .send(StreamEvent::Control(next.clone()));
        self.push_native_bridge_msg(json!({ "type": "control", "control": next }));
        AgentActionGuard { mgr: self.clone() }
    }

    /// Returns a first-party `ToolProvider` exposing `browser_control` to all Main & Fork Agents.
    pub fn tool_provider(&self) -> Arc<dyn ToolProvider> {
        Arc::new(BrowserToolProvider { mgr: self.clone() })
    }
}

struct AgentActionGuard {
    mgr: BrowserManager,
}

impl Drop for AgentActionGuard {
    fn drop(&mut self) {
        let next = {
            let mut st = self
                .mgr
                .inner
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.control.active_action = None;
            st.control.updated_at_ms = Utc::now().timestamp_millis();
            st.control.clone()
        };
        let _ = self
            .mgr
            .inner
            .stream_tx
            .send(StreamEvent::Control(next.clone()));
        self.mgr
            .push_native_bridge_msg(json!({ "type": "control", "control": next }));
    }
}

fn active_tab_ref(st: &MutableState) -> Option<&TabState> {
    st.active_target_id
        .as_deref()
        .and_then(|id| st.tabs.iter().find(|t| t.target_id == id))
        .or_else(|| {
            st.tabs
                .iter()
                .rev()
                .find(|t| !t.url.is_empty() && t.url != "about:blank")
        })
}

fn is_user_page_target(info: &Value) -> bool {
    let kind = info.get("type").and_then(Value::as_str).unwrap_or("");
    if kind != "page" {
        return false;
    }
    let url = info.get("url").and_then(Value::as_str).unwrap_or("");
    !url.starts_with("devtools://") && !url.starts_with("chrome-extension://")
}

fn format_remote_object(obj: &Value) -> String {
    if let Some(val) = obj.get("value") {
        if let Some(s) = val.as_str() {
            return s.to_owned();
        }
        return val.to_string();
    }
    if let Some(desc) = obj.get("description").and_then(Value::as_str) {
        return desc.to_owned();
    }
    obj.get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn is_local_or_lan_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.starts_with("/api/preview/") || trimmed == "about:blank" {
        return true;
    }
    let without_scheme = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or(trimmed);
    let host_port = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = if host_port.starts_with('[') {
        host_port
            .find(']')
            .map(|i| &host_port[..=i])
            .unwrap_or(host_port)
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    }
    .to_ascii_lowercase();
    host == "localhost"
        || host == "127.0.0.1"
        || host == "0.0.0.0"
        || host == "[::1]"
        || host.ends_with(".local")
        || host.starts_with("10.")
        || host.starts_with("192.168.")
        || is_rfc1918_172(&host)
}

fn is_rfc1918_172(host: &str) -> bool {
    let Some(rest) = host.strip_prefix("172.") else {
        return false;
    };
    let Some(second) = rest.split('.').next().and_then(|s| s.parse::<u8>().ok()) else {
        return false;
    };
    (16..=31).contains(&second)
}

/// First-party `ToolProvider` exposing live shared Chromium CDP control (`browser_control`) to Agents.
struct BrowserToolProvider {
    mgr: BrowserManager,
}

#[async_trait]
impl ToolProvider for BrowserToolProvider {
    fn id(&self) -> &str {
        "astmora-workbench-browser"
    }

    fn tools_for_session(&self, _agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition> {
        if !matches!(kind, SessionKind::Main | SessionKind::Fork) {
            return Vec::new();
        }
        vec![browser_control_tool_def()]
    }

    fn classify_safety(&self, _name: &str, arguments: &Value) -> ToolSafetyClass {
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("");
        if matches!(
            action,
            "state" | "snapshot" | "inspect" | "logs" | "screenshot" | "wait_for"
        ) {
            ToolSafetyClass::ReadOnlySpeculative
        } else {
            ToolSafetyClass::ExclusiveSerial
        }
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolExecutionOutput> {
        if name != "browser_control" {
            return None;
        }
        Some(self.exec_browser_control(ctx, arguments).await)
    }
}

impl BrowserToolProvider {
    async fn exec_browser_control(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let mgr = self.mgr.for_agent(Some(&ctx.agent.id));
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let tab_id = args
            .get("tab_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        // When Desktop Native WebView bridge is connected for this agent, execute directly against
        // this agent's live native WebView (with real-time visual AI cursor/highlight overlays!).
        if let Some((native_state, native_logs)) = mgr.native_bridge_snapshot() {
            match action {
                "state" => {
                    return ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "agent_id": mgr.agent_id(),
                        "tabs": native_state.get("tabs").cloned().unwrap_or_else(|| json!([])),
                        "active": native_state.get("active").cloned().unwrap_or(Value::Null),
                        "telemetry": native_state.get("telemetry").cloned().unwrap_or_else(|| json!(TelemetrySummary::default())),
                        "control": mgr.current_control(),
                        "policy": { "mode": mgr.current_policy() },
                        "backend": { "mode": "native", "connected": true },
                    }));
                }
                "logs" => {
                    if args.get("clear").and_then(Value::as_bool).unwrap_or(false) {
                        let _ = mgr.exec_on_native_bridge("clear_logs", json!({})).await;
                        return ToolExecutionOutput::ok_json(json!({
                            "console": [],
                            "network": [],
                            "summary": TelemetrySummary::default(),
                        }));
                    }
                    return ToolExecutionOutput::ok_json(native_logs);
                }
                "request_human" => {
                    let reason = args
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("需要人工完成登录、验证码或二次确认");
                    let ctrl =
                        mgr.set_control_mode(ControlMode::HumanRequested, &ctx.agent.id, reason);
                    return ToolExecutionOutput::ok_json(json!({ "ok": true, "control": ctrl }));
                }
                "open" => {
                    let raw = args
                        .get("url")
                        .or_else(|| args.get("path"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let Some(raw) = raw else {
                        return ToolExecutionOutput::err("open requires `url` or `path`");
                    };
                    let resolved = mgr.resolve_for_chromium(raw);
                    if let Err(e) = mgr.check_agent_write_allowed(Some(&resolved)) {
                        return ToolExecutionOutput::err(e);
                    }
                    let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_open");
                    mgr.emit_agent_opened(resolved.clone(), String::new());
                    if let Some(res) = mgr
                        .exec_on_native_bridge(
                            "open",
                            json!({
                                "url": resolved,
                                "new_tab": args.get("new_tab").and_then(Value::as_bool).unwrap_or(false),
                            }),
                        )
                        .await
                    {
                        return match res {
                            Ok(val) => ToolExecutionOutput::ok_json(val),
                            Err(e) => ToolExecutionOutput::err(e),
                        };
                    }
                }
                "screenshot" => {
                    if let Some(res) = mgr.exec_on_native_bridge("screenshot", json!({})).await {
                        return match res {
                            Ok(val) => {
                                let data_url =
                                    val.get("dataUrl").and_then(Value::as_str).unwrap_or("");
                                let b64 = data_url
                                    .strip_prefix("data:image/png;base64,")
                                    .unwrap_or(data_url)
                                    .to_owned();
                                let mut out = ToolExecutionOutput::ok_json(json!({
                                    "ok": true,
                                    "width": val.get("width").cloned().unwrap_or(json!(0)),
                                    "height": val.get("height").cloned().unwrap_or(json!(0)),
                                    "source": "native_webview",
                                }));
                                if !b64.is_empty() {
                                    out.images.push(ImageAttachment {
                                        mime_type: "image/png".to_owned(),
                                        data_base64: b64,
                                    });
                                }
                                out
                            }
                            Err(e) => ToolExecutionOutput::err(e),
                        };
                    }
                }
                "switch_tab" | "close_tab" => {
                    if let Err(e) = mgr.check_agent_write_allowed(None) {
                        return ToolExecutionOutput::err(e);
                    }
                    if let Some(res) = mgr.exec_on_native_bridge(action, args.clone()).await {
                        return match res {
                            Ok(val) => ToolExecutionOutput::ok_json(val),
                            Err(e) => ToolExecutionOutput::err(e),
                        };
                    }
                }
                "wait_for" => {
                    if let Some(res) = mgr.exec_on_native_bridge("wait_for", args.clone()).await {
                        return match res {
                            Ok(val) => ToolExecutionOutput::ok_json(val),
                            Err(e) => ToolExecutionOutput::err(e),
                        };
                    }
                }
                "snapshot" | "inspect" | "click" | "type" | "key" | "scroll" | "navigate"
                | "eval" => {
                    let is_write = !matches!(action, "snapshot" | "inspect");
                    if is_write {
                        if let Err(e) = mgr.check_agent_write_allowed(None) {
                            return ToolExecutionOutput::err(e);
                        }
                    }
                    let label = match action {
                        "click" => "browser_click",
                        "type" => "browser_type",
                        "key" => "browser_key",
                        "scroll" => "browser_scroll",
                        "navigate" => "browser_navigate",
                        "eval" => "browser_evaluate",
                        _ => "browser_inspect",
                    };
                    let _guard = if is_write {
                        Some(mgr.begin_agent_action(&ctx.agent.id, label))
                    } else {
                        None
                    };
                    if let Some(res) = mgr.exec_on_native_bridge(action, args.clone()).await {
                        return match res {
                            Ok(val) => ToolExecutionOutput::ok_json(val),
                            Err(e) => ToolExecutionOutput::err(e),
                        };
                    }
                }
                _ => {}
            }
        }

        match action {
            "state" => ToolExecutionOutput::ok_json(mgr.state_snapshot()),

            "snapshot" => match mgr.page_snapshot(tab_id).await {
                Ok(snap) => ToolExecutionOutput::ok_json(snap),
                Err(e) => ToolExecutionOutput::err(e),
            },

            "logs" => {
                let clear = args.get("clear").and_then(Value::as_bool).unwrap_or(false);
                ToolExecutionOutput::ok_json(mgr.get_logs(tab_id, clear))
            }

            "inspect" => {
                let x = args.get("x").and_then(Value::as_f64);
                let y = args.get("y").and_then(Value::as_f64);
                let selector = args
                    .get("selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if selector.is_none() && (x.is_none() || y.is_none()) {
                    return ToolExecutionOutput::err(
                        "inspect requires either `selector` or both `x` and `y`",
                    );
                }
                match mgr.inspect_element(x, y, selector, tab_id).await {
                    Ok(el) => ToolExecutionOutput::ok_json(json!({ "ok": true, "element": el })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "open" => {
                let raw = args
                    .get("url")
                    .or_else(|| args.get("path"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(raw) = raw else {
                    return ToolExecutionOutput::err("open requires `url` or `path`");
                };
                let resolved = mgr.resolve_for_chromium(raw);
                if let Err(e) = mgr.check_agent_write_allowed(Some(&resolved)) {
                    return ToolExecutionOutput::err(e);
                }
                let new_tab = args
                    .get("new_tab")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_open");
                match mgr.open_url(&resolved, new_tab).await {
                    Ok((tid, final_url)) => {
                        mgr.emit_agent_opened(final_url.clone(), String::new());
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "agent_id": mgr.agent_id(),
                            "tab_id": tid,
                            "url": final_url,
                        }))
                    }
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "click" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_click");
                let coords = if let Some(sel) = args
                    .get("selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    match self.resolve_selector_center(&mgr, sel, tab_id).await {
                        Ok(c) => c,
                        Err(e) => return ToolExecutionOutput::err(e),
                    }
                } else {
                    let Some(x) = args.get("x").and_then(Value::as_f64) else {
                        return ToolExecutionOutput::err("click requires `selector` or (`x`, `y`)");
                    };
                    let Some(y) = args.get("y").and_then(Value::as_f64) else {
                        return ToolExecutionOutput::err("click requires `selector` or (`x`, `y`)");
                    };
                    (x, y)
                };
                let (x, y) = coords;
                mgr.show_cdp_visual_overlay(x, y, "Agent 点击", true, tab_id)
                    .await;
                let _ = mgr
                    .dispatch_input(&json!({ "type": "pointermove", "x": x, "y": y, "buttons": 0 }))
                    .await;
                if let Err(e) = mgr
                    .dispatch_input(&json!({
                        "type": "pointerdown", "x": x, "y": y,
                        "button": "left", "buttons": 1, "click_count": 1,
                    }))
                    .await
                {
                    return ToolExecutionOutput::err(e);
                }
                if let Err(e) = mgr
                    .dispatch_input(&json!({
                        "type": "pointerup", "x": x, "y": y,
                        "button": "left", "buttons": 0, "click_count": 1,
                    }))
                    .await
                {
                    return ToolExecutionOutput::err(e);
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
                ToolExecutionOutput::ok_json(json!({ "ok": true, "x": x, "y": y }))
            }

            "type" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let cred_id = args
                    .get("credential_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let (text_owned, from_credential) = if let Some(cid) = cred_id {
                    let field = args
                        .get("credential_field")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    match self
                        .resolve_browser_credential_field(&mgr, ctx, cid, field, tab_id)
                        .await
                    {
                        Ok(val) => (val, Some(cid.to_owned())),
                        Err(e) => return ToolExecutionOutput::err(e),
                    }
                } else {
                    let raw = args.get("text").and_then(Value::as_str).unwrap_or("");
                    if raw.is_empty() {
                        return ToolExecutionOutput::err(
                            "type requires non-empty `text` or `credential_id`",
                        );
                    }
                    (raw.to_owned(), None)
                };
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_type");
                if let Some(sel) = args
                    .get("selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    match self.resolve_selector_center(&mgr, sel, tab_id).await {
                        Ok((x, y)) => {
                            let _ = mgr
                                .dispatch_input(&json!({
                                    "type": "pointerdown", "x": x, "y": y,
                                    "button": "left", "buttons": 1, "click_count": 1,
                                }))
                                .await;
                            let _ = mgr
                                .dispatch_input(&json!({
                                    "type": "pointerup", "x": x, "y": y,
                                    "button": "left", "buttons": 0, "click_count": 1,
                                }))
                                .await;
                        }
                        Err(e) => return ToolExecutionOutput::err(e),
                    }
                }
                if args.get("clear").and_then(Value::as_bool).unwrap_or(false) {
                    let _ = mgr
                        .dispatch_input(&json!({ "type": "key", "key": "Control+a" }))
                        .await;
                    let _ = mgr
                        .dispatch_input(&json!({ "type": "key", "key": "backspace" }))
                        .await;
                }
                if let Err(e) = mgr
                    .dispatch_input(&json!({ "type": "type", "text": text_owned }))
                    .await
                {
                    return ToolExecutionOutput::err(e);
                }
                if args.get("submit").and_then(Value::as_bool).unwrap_or(false) {
                    let _ = mgr
                        .dispatch_input(&json!({ "type": "key", "key": "enter" }))
                        .await;
                }
                let mut payload = json!({
                    "ok": true,
                    "typed_chars": text_owned.chars().count(),
                });
                if let Some(cid) = from_credential {
                    payload["credential_id"] = json!(cid);
                    payload["redacted"] = json!(true);
                }
                ToolExecutionOutput::ok_json(payload)
            }

            "fill_credential" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let Some(cid) = args
                    .get("credential_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("fill_credential requires `credential_id`");
                };
                let user_sel = args
                    .get("username_selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let pass_sel = args
                    .get("password_selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if user_sel.is_none() && pass_sel.is_none() {
                    return ToolExecutionOutput::err(
                        "fill_credential requires at least one of `username_selector` or `password_selector`",
                    );
                }
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_fill_credential");
                let mut filled = Vec::new();
                if let Some(sel) = user_sel {
                    let val = match self
                        .resolve_browser_credential_field(&mgr, ctx, cid, Some("username"), tab_id)
                        .await
                    {
                        Ok(v) => v,
                        Err(e) => return ToolExecutionOutput::err(e),
                    };
                    if let Err(e) = self.click_clear_and_type(&mgr, sel, &val, tab_id).await {
                        return ToolExecutionOutput::err(e);
                    }
                    filled.push("username");
                }
                if let Some(sel) = pass_sel {
                    let val = match self
                        .resolve_browser_credential_field(&mgr, ctx, cid, Some("password"), tab_id)
                        .await
                    {
                        Ok(v) => v,
                        Err(e) => return ToolExecutionOutput::err(e),
                    };
                    if let Err(e) = self.click_clear_and_type(&mgr, sel, &val, tab_id).await {
                        return ToolExecutionOutput::err(e);
                    }
                    filled.push("password");
                }
                if let Some(sub_sel) = args
                    .get("submit_selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    match self.resolve_selector_center(&mgr, sub_sel, tab_id).await {
                        Ok((x, y)) => {
                            let _ = mgr
                                .dispatch_input(&json!({
                                    "type": "pointerdown", "x": x, "y": y,
                                    "button": "left", "buttons": 1, "click_count": 1,
                                }))
                                .await;
                            let _ = mgr
                                .dispatch_input(&json!({
                                    "type": "pointerup", "x": x, "y": y,
                                    "button": "left", "buttons": 0, "click_count": 1,
                                }))
                                .await;
                        }
                        Err(e) => return ToolExecutionOutput::err(e),
                    }
                } else if args.get("submit").and_then(Value::as_bool).unwrap_or(false) {
                    let _ = mgr
                        .dispatch_input(&json!({ "type": "key", "key": "enter" }))
                        .await;
                }
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "credential_id": cid,
                    "filled_fields": filled,
                    "redacted": true,
                }))
            }

            "key" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let key = args
                    .get("key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(key) = key else {
                    return ToolExecutionOutput::err("key requires non-empty `key`");
                };
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_key");
                match mgr
                    .dispatch_input(&json!({ "type": "key", "key": key }))
                    .await
                {
                    Ok(()) => ToolExecutionOutput::ok_json(json!({ "ok": true, "key": key })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "scroll" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let vp = mgr.current_viewport();
                let delta_x = args.get("delta_x").and_then(Value::as_f64).unwrap_or(0.0);
                let delta_y = args.get("delta_y").and_then(Value::as_f64).unwrap_or(420.0);
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_scroll");
                match mgr
                    .dispatch_input(&json!({
                        "type": "scroll",
                        "x": (vp.width as f64) / 2.0,
                        "y": (vp.height as f64) / 2.0,
                        "deltaX": delta_x,
                        "deltaY": delta_y,
                    }))
                    .await
                {
                    Ok(()) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "delta_x": delta_x,
                        "delta_y": delta_y,
                    })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "navigate" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let nav = args
                    .get("nav_action")
                    .and_then(Value::as_str)
                    .unwrap_or("reload");
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_navigate");
                match mgr.navigate(nav, tab_id).await {
                    Ok(()) => ToolExecutionOutput::ok_json(json!({ "ok": true, "nav_action": nav })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "eval" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let expr = args
                    .get("expression")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(expr) = expr else {
                    return ToolExecutionOutput::err("eval requires non-empty `expression`");
                };
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_evaluate");
                match mgr.evaluate_js(expr, tab_id).await {
                    Ok(val) => ToolExecutionOutput::ok_json(json!({ "ok": true, "value": val })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "screenshot" => match mgr.capture_screenshot_only().await {
                Ok(bytes) => {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    let vp = mgr.current_viewport();
                    let mut out = ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "width": vp.width,
                        "height": vp.height,
                        "bytes": bytes.len(),
                        "source": "cdp",
                    }));
                    out.images.push(ImageAttachment {
                        mime_type: "image/png".to_owned(),
                        data_base64: b64,
                    });
                    out
                }
                Err(e) => ToolExecutionOutput::err(e),
            },

            "wait_for" => {
                let selector = args
                    .get("selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let text = args
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let url_contains = args
                    .get("url_contains")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if selector.is_none() && text.is_none() && url_contains.is_none() {
                    return ToolExecutionOutput::err(
                        "wait_for requires at least one of `selector`, `text`, or `url_contains`",
                    );
                }
                let timeout_ms = args
                    .get("timeout_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(5000)
                    .clamp(200, 15_000);
                let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
                let splitter = split_text_pseudo_selector_js();
                let sel_j = serde_json::to_string(&selector.unwrap_or("")).unwrap_or_else(|_| "\"\"".into());
                let txt_j = serde_json::to_string(&text.unwrap_or("")).unwrap_or_else(|_| "\"\"".into());
                let url_j = serde_json::to_string(&url_contains.unwrap_or("")).unwrap_or_else(|_| "\"\"".into());
                let check_js = format!(
                    r#"(() => {{
  const sel = {sel_j}, txt = {txt_j}, u = {url_j};
  const urlOk = !u || location.href.includes(u);
  const txtOk = !txt || (document.body && document.body.innerText && document.body.innerText.includes(txt));
  let selOk = !sel;
  if (sel) {{
    try {{
      {splitter}
      const [base_sel, has_text] = __splitTextPseudo(sel);
      let all = Array.from(document.querySelectorAll(base_sel));
      if (has_text !== null) {{
        // Innermost-visible selection: drop outer wrappers (html/body/div#root) that merely
        // CONTAIN the real target. Prefer the innermost VISIBLE match; if no match is visible,
        // report on the innermost match anyway (hidden) rather than a full-screen container.
        const matched = all.filter(n => n.textContent && n.textContent.includes(has_text));
        const visible = matched.filter(n => {{ const r = n.getBoundingClientRect(); return r.width > 0 && r.height > 0; }});
        const innermostVisible = visible.filter(n => !visible.some(other => other !== n && n.contains(other)));
        const innermostAny = matched.filter(n => !matched.some(other => other !== n && n.contains(other)));
        all = innermostVisible.length ? innermostVisible : (innermostAny.length ? innermostAny : matched);
      }}
      selOk = all.some(n => {{ const r = n.getBoundingClientRect(); return r.width > 0 && r.height > 0; }});
    }} catch (_) {{ selOk = false; }}
  }}
  return {{ matched: urlOk && txtOk && selOk, url: location.href, title: document.title || '' }};
}})()"#
                );
                loop {
                    if let Ok(val) = mgr.evaluate_js(&check_js, tab_id).await {
                        if val.get("matched").and_then(Value::as_bool) == Some(true) {
                            return ToolExecutionOutput::ok_json(json!({
                                "ok": true,
                                "matched": true,
                                "url": val["url"],
                                "title": val["title"],
                            }));
                        }
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return ToolExecutionOutput::err(format!(
                            "wait_for timed out after {timeout_ms}ms"
                        ));
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            }

            "switch_tab" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let Some(tid) = tab_id else {
                    return ToolExecutionOutput::err("switch_tab requires `tab_id`");
                };
                match mgr.activate_tab(tid).await {
                    Ok(()) => ToolExecutionOutput::ok_json(json!({ "ok": true, "tab_id": tid })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "close_tab" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let Some(tid) = tab_id else {
                    return ToolExecutionOutput::err("close_tab requires `tab_id`");
                };
                match mgr.close_tab(tid).await {
                    Ok(()) => ToolExecutionOutput::ok_json(json!({ "ok": true, "closed": tid })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "request_human" => {
                let reason = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("需要人工完成登录、验证码或二次确认");
                let ctrl = mgr.set_control_mode(ControlMode::HumanRequested, &ctx.agent.id, reason);
                ToolExecutionOutput::ok_json(json!({ "ok": true, "control": ctrl }))
            }

            other => ToolExecutionOutput::err(format!(
                "unsupported browser_control action `{other}` (use state|snapshot|screenshot|wait_for|inspect|logs|open|click|type|fill_credential|key|scroll|navigate|switch_tab|close_tab|eval|request_human)"
            )),
        }
    }

    async fn click_clear_and_type(
        &self,
        mgr: &BrowserManager,
        selector: &str,
        text: &str,
        tab_id: Option<&str>,
    ) -> Result<(), String> {
        let (x, y) = self.resolve_selector_center(mgr, selector, tab_id).await?;
        let _ = mgr
            .dispatch_input(&json!({
                "type": "pointerdown", "x": x, "y": y,
                "button": "left", "buttons": 1, "click_count": 1,
            }))
            .await;
        let _ = mgr
            .dispatch_input(&json!({
                "type": "pointerup", "x": x, "y": y,
                "button": "left", "buttons": 0, "click_count": 1,
            }))
            .await;
        let _ = mgr
            .dispatch_input(&json!({ "type": "key", "key": "Control+a" }))
            .await;
        let _ = mgr
            .dispatch_input(&json!({ "type": "key", "key": "backspace" }))
            .await;
        mgr.dispatch_input(&json!({ "type": "type", "text": text }))
            .await
    }

    async fn resolve_browser_credential_field(
        &self,
        mgr: &BrowserManager,
        ctx: &ToolContext,
        cred_id: &str,
        field: Option<&str>,
        tab_id: Option<&str>,
    ) -> Result<String, String> {
        let Some(store) = mgr.credentials() else {
            return Err("credential vault is not attached to browser manager".to_owned());
        };
        let actor = format!("agent:{}", ctx.agent.id);
        let resolved = store
            .resolve_for_agent(cred_id, &ctx.agent, true)
            .map_err(|e| e.to_string())?;

        // Verify current active page host against the credential's host allowlist to block phishing exfiltration!
        let current_url = mgr
            .evaluate_js("location.href", tab_id)
            .await
            .ok()
            .and_then(|v| v.as_str().map(ToOwned::to_owned))
            .unwrap_or_default();
        let page_host = reqwest::Url::parse(&current_url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
            .unwrap_or_default();

        let allowed_hosts = resolved.effective_allowed_hosts();
        if !allowed_hosts.is_empty()
            && (page_host.is_empty() || !host_matches_allowlist(&page_host, &allowed_hosts))
        {
            let msg =
                format!(
                "blocked filling credential '{}' into page host '{}' outside allowed_hosts {:?}",
                resolved.view.id,
                if page_host.is_empty() { "(unknown)" } else { &page_host },
                allowed_hosts
            );
            let _ = store.record_usage(
                &resolved.view.id,
                &actor,
                &ctx.session_id,
                "browser_fill",
                &page_host,
                false,
                &msg,
                false,
            );
            return Err(msg);
        }

        let value = match field {
            Some("username") => resolved
                .field("username")
                .or_else(|| resolved.field("user"))
                .or_else(|| resolved.field("email"))
                .or_else(|| resolved.field("account")),
            Some("password") => resolved
                .field("password")
                .or_else(|| resolved.field("pass"))
                .or_else(|| resolved.primary_secret()),
            Some(name) => resolved.field(name),
            None => resolved.primary_secret(),
        }
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            format!(
                "credential '{}' does not contain requested field '{}'",
                resolved.view.id,
                field.unwrap_or("(primary)")
            )
        })?;

        let _ = store.record_usage(
            &resolved.view.id,
            &actor,
            &ctx.session_id,
            "browser_fill",
            &page_host,
            true,
            &format!("filled field '{}'", field.unwrap_or("primary")),
            true,
        );
        Ok(value)
    }

    async fn resolve_selector_center(
        &self,
        mgr: &BrowserManager,
        selector: &str,
        tab_id: Option<&str>,
    ) -> Result<(f64, f64), String> {
        let sel_json = serde_json::to_string(selector).map_err(|e| e.to_string())?;
        let splitter = split_text_pseudo_selector_js();
        let expr = format!(
            r#"(() => {{
  {splitter}
  const [base_sel, has_text] = __splitTextPseudo({sel_json});
  let all = Array.from(document.querySelectorAll(base_sel));
  if (has_text !== null) {{
    // Innermost-visible selection: drop outer wrappers (html/body/div#root) that merely
    // CONTAIN the real target, so clicks land on the target element itself, never on a
    // full-screen container center. Prefer the innermost VISIBLE match; if all matches are
    // invisible, fall back to the innermost match (hidden) rather than an outer container.
    const matched = all.filter(n => n.textContent && n.textContent.includes(has_text));
    const visible = matched.filter(n => {{ const r = n.getBoundingClientRect(); return r.width > 0 && r.height > 0; }});
    const innermostVisible = visible.filter(n => !visible.some(other => other !== n && n.contains(other)));
    const innermostAny = matched.filter(n => !matched.some(other => other !== n && n.contains(other)));
    all = innermostVisible.length ? innermostVisible : (innermostAny.length ? innermostAny : matched);
  }}
  if (!all.length) return {{ status: 'missing' }};
  const visible = all.find(n => {{
    const b = n.getBoundingClientRect();
    return b.width > 0 && b.height > 0;
  }});
  if (!visible) return {{ status: 'hidden' }};
  if (typeof visible.scrollIntoView === 'function') visible.scrollIntoView({{ block: 'center', inline: 'center' }});
  const r = visible.getBoundingClientRect();
  return {{ status: 'ok', x: r.left + r.width / 2, y: r.top + r.height / 2 }};
}})()"#
        );
        let val = mgr.evaluate_js(&expr, tab_id).await?;
        match val.get("status").and_then(Value::as_str) {
            Some("hidden") => {
                return Err(format!(
                    "匹配选择器 `{selector}` 的元素当前不可见（0×0），请先调用 snapshot 获取可见交互元素的选择器"
                ));
            }
            Some("ok") => {}
            _ => return Err(format!("未找到匹配选择器 `{selector}` 的可见元素")),
        }
        let x = val
            .get("x")
            .and_then(Value::as_f64)
            .ok_or_else(|| format!("未找到匹配选择器 `{selector}` 的可见元素"))?;
        let y = val
            .get("y")
            .and_then(Value::as_f64)
            .ok_or_else(|| format!("未找到匹配选择器 `{selector}` 的可见元素"))?;
        Ok((x, y))
    }
}

fn browser_control_tool_def() -> ToolDefinition {
    ToolDefinition {
        name: "browser_control".to_owned(),
        description: "Control and visually inspect this agent's isolated Workbench browser (Desktop Native WebView or CDP Chromium with per-agent persistent profile). Use `snapshot` for structured DOM/interactive elements, `screenshot` to visually inspect the rendered page with vision, `wait_for` to wait for async UI/AJAX elements, `inspect` to pick an element, `logs` for Console/Network errors, `open`/`click`/`type`/`fill_credential`/`key`/`scroll`/`navigate`/`switch_tab`/`close_tab`/`eval` to interact (supports zero-leak Credential Vault autofill via `credential_id`), or `request_human` for login/CAPTCHA.".to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["state", "snapshot", "screenshot", "wait_for", "inspect", "logs", "open", "click", "type", "fill_credential", "key", "scroll", "navigate", "switch_tab", "close_tab", "eval", "request_human"],
                    "description": "Browser operation to perform."
                },
                "url": { "type": "string", "description": "URL for `open`." },
                "new_tab": { "type": "boolean", "description": "Open in a new tab for `open`." },
                "selector": { "type": "string", "description": "CSS selector for `click`, `type`, `inspect`, or `wait_for`." },
                "x": { "type": "number", "description": "Viewport X coordinate for `click` or `inspect`." },
                "y": { "type": "number", "description": "Viewport Y coordinate for `click` or `inspect`." },
                "text": { "type": "string", "description": "Text to insert (`type`) or wait for (`wait_for`)." },
                "credential_id": { "type": "string", "description": "Saved Credential Vault ID for zero-leak secret typing (`type` or `fill_credential`)." },
                "credential_field": { "type": "string", "description": "Credential field name to type when using `type` with `credential_id` (e.g. 'username', 'password', 'token')." },
                "username_selector": { "type": "string", "description": "CSS selector for username/email input in `fill_credential`." },
                "password_selector": { "type": "string", "description": "CSS selector for password input in `fill_credential`." },
                "submit_selector": { "type": "string", "description": "Optional CSS selector for login submit button in `fill_credential`." },
                "url_contains": { "type": "string", "description": "Substring to wait for in `location.href` (`wait_for`)." },
                "timeout_ms": { "type": "integer", "description": "Timeout in ms for `wait_for` (200-15000, default 5000)." },
                "clear": { "type": "boolean", "description": "Clear input before typing (`type`) or clear log buffers (`logs`)." },
                "submit": { "type": "boolean", "description": "Press Enter after typing (`type` or `fill_credential`)." },
                "key": { "type": "string", "description": "Key or combo for `key` (e.g. `enter`, `escape`, `Control+a`, `up`)." },
                "delta_x": { "type": "number", "description": "Horizontal scroll delta for `scroll`." },
                "delta_y": { "type": "number", "description": "Vertical scroll delta for `scroll`." },
                "nav_action": { "type": "string", "enum": ["back", "forward", "reload"], "description": "History action for `navigate`." },
                "expression": { "type": "string", "description": "JavaScript expression for `eval`." },
                "reason": { "type": "string", "description": "Reason shown to the user for `request_human`." },
                "tab_id": { "type": "string", "description": "Optional target tab ID (required for `switch_tab`/`close_tab`)." }
            },
            "required": ["action"]
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_agent_id_prevents_path_traversal_and_preserves_default() {
        assert_eq!(normalize_browser_agent_id(None), DEFAULT_BROWSER_AGENT_ID);
        assert_eq!(
            normalize_browser_agent_id(Some("")),
            DEFAULT_BROWSER_AGENT_ID
        );
        assert_eq!(
            normalize_browser_agent_id(Some("  ")),
            DEFAULT_BROWSER_AGENT_ID
        );
        assert_eq!(
            normalize_browser_agent_id(Some("default")),
            DEFAULT_BROWSER_AGENT_ID
        );
        assert_eq!(
            normalize_browser_agent_id(Some(HUB_AGENT_ID)),
            DEFAULT_BROWSER_AGENT_ID
        );
        assert_eq!(
            normalize_browser_agent_id(Some("proj-astmora")),
            "proj-astmora"
        );
        assert_eq!(
            normalize_browser_agent_id(Some("product-experience-officer")),
            "product-experience-officer"
        );
        let traversal = normalize_browser_agent_id(Some("../../etc/passwd"));
        assert!(!traversal.contains('/'));
        assert!(!traversal.contains('\\'));
        assert!(!traversal.contains('.'));
        assert_eq!(traversal, "etc_passwd");
    }

    #[test]
    fn for_agent_isolates_profile_dir_policy_control_and_bridge() {
        let tmp = tempfile::tempdir().unwrap();
        let root = BrowserManager::new(tmp.path().to_path_buf());
        root.set_server_origin("http://127.0.0.1:9999/".to_owned());

        let hub_slot = root.for_agent(None);
        let dev_slot = root.for_agent(Some("proj-astmora"));
        let peo_slot = root.for_agent(Some("product-experience-officer"));

        assert_eq!(hub_slot.agent_id(), DEFAULT_BROWSER_AGENT_ID);
        assert_eq!(hub_slot.profile_dir(), tmp.path().join("browser-profile"));
        assert_eq!(dev_slot.agent_id(), "proj-astmora");
        assert_eq!(
            dev_slot.profile_dir(),
            tmp.path().join("browser-profiles").join("proj-astmora")
        );
        assert_eq!(peo_slot.agent_id(), "product-experience-officer");
        assert_eq!(
            peo_slot.profile_dir(),
            tmp.path()
                .join("browser-profiles")
                .join("product-experience-officer")
        );
        assert_eq!(dev_slot.server_origin(), "http://127.0.0.1:9999");

        // Mutating policy & control on proj-astmora must NOT bleed into product-experience-officer or hub.
        dev_slot.set_policy_mode(PolicyMode::ReadOnly);
        dev_slot.set_control_mode(ControlMode::Human, "user", "login");
        assert_eq!(dev_slot.current_policy(), PolicyMode::ReadOnly);
        assert_eq!(dev_slot.current_control().mode, ControlMode::Human);
        assert_eq!(peo_slot.current_policy(), PolicyMode::Auto);
        assert_eq!(peo_slot.current_control().mode, ControlMode::Agent);
        assert_eq!(hub_slot.current_policy(), PolicyMode::Auto);

        // Native bridge on peo_slot must NOT affect dev_slot.
        let (tx, _rx) = mpsc::unbounded_channel();
        let bid = peo_slot.register_native_bridge(tx);
        assert!(peo_slot.has_native_bridge());
        assert!(!dev_slot.has_native_bridge());
        assert_eq!(
            peo_slot.state_snapshot()["agent_id"],
            "product-experience-officer"
        );
        assert_eq!(peo_slot.state_snapshot()["native_bridge_connected"], true);
        assert_eq!(dev_slot.state_snapshot()["agent_id"], "proj-astmora");
        assert_eq!(dev_slot.state_snapshot()["native_bridge_connected"], false);
        peo_slot.unregister_native_bridge(bid);

        // `list_profiles` includes all 3 slots plus any persisted on-disk directory.
        std::fs::create_dir_all(tmp.path().join("browser-profiles").join("persisted-only"))
            .unwrap();
        let list = root.list_profiles();
        let ids: Vec<String> = list["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| p["agent_id"].as_str().map(ToOwned::to_owned))
            .collect();
        assert!(ids.contains(&DEFAULT_BROWSER_AGENT_ID.to_owned()));
        assert!(ids.contains(&"proj-astmora".to_owned()));
        assert!(ids.contains(&"product-experience-officer".to_owned()));
        assert!(ids.contains(&"persisted-only".to_owned()));
    }

    #[test]
    fn split_text_pseudo_selector_shared_contract_from_browser_mod() {
        // The mod.rs side re-exports the cdp splitter; verify the shared contract used by
        // resolve_selector_center / wait_for / inspect.
        let (base, text) =
            cdp::split_text_pseudo_selector(r#"button[role="menuitem"]:has-text("Astmora")"#);
        assert_eq!(base, r#"button[role="menuitem"]"#);
        assert_eq!(text.as_deref(), Some("Astmora"));

        let (base, text) = cdp::split_text_pseudo_selector("button:has-text('去设置')");
        assert_eq!(base, "button");
        assert_eq!(text.as_deref(), Some("去设置"));

        let (base, text) = cdp::split_text_pseudo_selector("#plain-id");
        assert_eq!(base, "#plain-id");
        assert!(text.is_none());
    }

    #[test]
    fn parse_screencast_format_defaults_to_png_and_accepts_jpeg() {
        assert_eq!(parse_screencast_format(None), ScreencastFormat::Png);
        assert_eq!(parse_screencast_format(Some("")), ScreencastFormat::Png);
        assert_eq!(parse_screencast_format(Some("png")), ScreencastFormat::Png);
        assert_eq!(
            parse_screencast_format(Some("  unknown ")),
            ScreencastFormat::Png
        );
        assert_eq!(
            parse_screencast_format(Some("jpeg")),
            ScreencastFormat::Jpeg { quality: 92 }
        );
        assert_eq!(
            parse_screencast_format(Some(" JPG ")),
            ScreencastFormat::Jpeg { quality: 92 }
        );
    }

    #[test]
    fn extract_encoded_image_dimensions_parses_png_and_jpeg_headers() {
        // Minimal PNG header + IHDR (2520 x 1425)
        let mut png = Vec::from(&b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"[..]);
        png.extend_from_slice(&2520u32.to_be_bytes());
        png.extend_from_slice(&1425u32.to_be_bytes());
        assert_eq!(extract_encoded_image_dimensions(&png), Some((2520, 1425)));

        // Minimal JPEG SOI + APP0 (length 4) + SOF0 (length 8, precision 8, h=1188, w=2100)
        let jpeg_sof0 = [
            0xFF, 0xD8, // SOI
            0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, // APP0 dummy
            0xFF, 0xC0, 0x00, 0x08, 0x08, // SOF0 header
            0x04, 0xA4, // height 1188
            0x08, 0x34, // width 2100
            0x01, // 1 component
        ];
        assert_eq!(
            extract_encoded_image_dimensions(&jpeg_sof0),
            Some((2100, 1188))
        );

        // Minimal JPEG with fill 0xFF bytes + SOF2 progressive (h=950, w=1680)
        let jpeg_sof2 = [
            0xFF, 0xD8, 0xFF, 0xFF, 0xC2, 0x00, 0x07, 0x08, 0x03, 0xB6, // 950
            0x06, 0x90, // 1680
        ];
        assert_eq!(
            extract_encoded_image_dimensions(&jpeg_sof2),
            Some((1680, 950))
        );

        // Invalid / truncated inputs
        assert_eq!(extract_encoded_image_dimensions(&[]), None);
        assert_eq!(extract_encoded_image_dimensions(b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(extract_encoded_image_dimensions(&[0xFF, 0xD8, 0xFF]), None);
    }

    #[test]
    fn screencast_frame_alignment_accepts_normal_and_rejects_compositor_glitches() {
        // Normal 1x, 1.25x, 1.5x, 2x frames pass
        let vp_1x = ViewportState {
            width: 1680,
            height: 950,
            dpr: 1.0,
            mobile: false,
            target: None,
        };
        assert!(is_screencast_frame_aligned(
            Some(&json!({ "deviceWidth": 1680, "deviceHeight": 950 })),
            Some((1680, 950)),
            &vp_1x
        ));

        // 1.1x zoom fractional rounding (1919x1079 vs expected 1920x1079) stays within 2px tolerance
        let vp_1_1x = ViewportState {
            width: 1745,
            height: 981,
            dpr: 1.1,
            mobile: false,
            target: None,
        };
        assert!(is_screencast_frame_aligned(
            Some(&json!({ "deviceWidth": 1745, "deviceHeight": 981 })),
            Some((1919, 1079)),
            &vp_1_1x
        ));

        // 1.25x normal vs Chromium concurrent captureScreenshot anomaly (dw=1050, dh=593, 2097x1186)
        let vp_1_25x = ViewportState {
            width: 1680,
            height: 950,
            dpr: 1.25,
            mobile: false,
            target: None,
        };
        assert!(is_screencast_frame_aligned(
            Some(&json!({ "deviceWidth": 1680, "deviceHeight": 950 })),
            Some((2100, 1188)),
            &vp_1_25x
        ));
        assert!(!is_screencast_frame_aligned(
            Some(&json!({ "deviceWidth": 1050, "deviceHeight": 593 })),
            Some((2097, 1186)),
            &vp_1_25x
        ));

        // 1.5x normal vs compositor glitch (dw=1260, dh=712)
        let vp_1_5x = ViewportState {
            width: 1680,
            height: 950,
            dpr: 1.5,
            mobile: false,
            target: None,
        };
        assert!(is_screencast_frame_aligned(
            Some(&json!({ "deviceWidth": 1680, "deviceHeight": 950 })),
            Some((2520, 1425)),
            &vp_1_5x
        ));
        assert!(!is_screencast_frame_aligned(
            Some(&json!({ "deviceWidth": 1260, "deviceHeight": 712 })),
            Some((2520, 1424)),
            &vp_1_5x
        ));

        // Stale pre-resize pixel frame (1380x920 when viewport expects 1680x950)
        assert!(!is_screencast_frame_aligned(
            Some(&json!({ "deviceWidth": 1680, "deviceHeight": 950 })),
            Some((1380, 920)),
            &vp_1x
        ));

        // 2x normal
        let vp_2x = ViewportState {
            width: 1680,
            height: 950,
            dpr: 2.0,
            mobile: false,
            target: None,
        };
        assert!(is_screencast_frame_aligned(
            Some(&json!({ "deviceWidth": 1680, "deviceHeight": 950 })),
            Some((3360, 1900)),
            &vp_2x
        ));
    }
}
