//! Astmora Live control engine:
//! 1. 0ms bilingual (CN/EN) instant command grammar (`parse_instant_command`)
//! 2. Line-by-line streaming Action DSL (`parse_dsl_line`, `StreamingLineBuffer`)
//! 3. Synchronous 4-mode risk safety gate (`assess_command_risk`)
//! 4. Fail-closed countdown Confirm Pill broker (`LiveConfirmBroker`)
//! 5. Six-Clocks latency telemetry (`LiveMetricsStore`)
//! 6. Unified execution helpers (`execute_live_dsl_line`, `execute_live_input`)

use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

use crate::devices::{
    live_evolve::{LiveTrajectoryRecorder, LiveTrajectoryStep},
    live_motor::{run_motor_episode, LocalMotorClient, MotorRunOptions},
    live_vision::{LiveFrameRing, LocalVisualGrounder, PointerLaneClient},
    super_control::{
        cached_screen_dimensions, extract_image_from_capture, find_cached_mark_by_label,
        lookup_cached_mark, SomMark,
    },
    takeover::{build_ai_gesture_event, ControlMode, DeviceTakeoverArbiter, OverlayDrawEvent},
};

const REPEAT_SCROLL_TTL: Duration = Duration::from_secs(15);
const DEFAULT_CONFIRM_TIMEOUT_SECS: u64 = 30;
const MAX_METRICS_RECORDS: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub enum InstantCommand {
    Scroll {
        dx: i32,
        dy: i32,
        direction: &'static str,
    },
    RepeatScroll {
        half: bool,
    },
    Hotkey {
        key: String,
    },
    PointerClick {
        button: &'static str,
        double: bool,
    },
    TypeText {
        text: String,
    },
    OpenTarget {
        target: String,
    },
    SetMode(ControlMode),
    EmergencyStop,
    ClearOverlay,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LiveDslCommand {
    Move {
        x: f64,
        y: f64,
    },
    Click {
        x: f64,
        y: f64,
        button: String,
    },
    Double {
        x: f64,
        y: f64,
    },
    Drag {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    },
    Scroll {
        x: f64,
        y: f64,
        dx: i32,
        dy: i32,
    },
    PressMark {
        mark_id: u32,
    },
    TypeMark {
        mark_id: u32,
        text: String,
    },
    FocusMark {
        mark_id: u32,
    },
    TypeText {
        text: String,
    },
    Key {
        key: String,
    },
    Wait {
        ms: u64,
    },
    Open {
        target: String,
    },
    PointClick {
        description: String,
    },
    Motor {
        objective: String,
    },
    Point {
        x: f64,
        y: f64,
        label: String,
    },
    Circle {
        x: f64,
        y: f64,
        radius: f64,
        label: String,
    },
    Arrow {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        label: String,
    },
    Highlight {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        label: String,
    },
    Clear,
    Say {
        text: String,
    },
    Done {
        summary: String,
    },
}

impl LiveDslCommand {
    pub fn summary_name(&self) -> String {
        match self {
            Self::Move { x, y } => format!("move {} {}", *x as i64, *y as i64),
            Self::Click { x, y, button } => format!("click {} {} {}", *x as i64, *y as i64, button),
            Self::Double { x, y } => format!("double {} {}", *x as i64, *y as i64),
            Self::Drag { x1, y1, x2, y2 } => {
                format!(
                    "drag {} {} {} {}",
                    *x1 as i64, *y1 as i64, *x2 as i64, *y2 as i64
                )
            }
            Self::Scroll { x, y, dx, dy } => {
                format!("scroll {} {} {} {}", *x as i64, *y as i64, dx, dy)
            }
            Self::PressMark { mark_id } => format!("press #{mark_id}"),
            Self::TypeMark { mark_id, .. } => format!("type #{mark_id} \"...\""),
            Self::FocusMark { mark_id } => format!("focus #{mark_id}"),
            Self::TypeText { .. } => "type \"...\"".to_owned(),
            Self::Key { key } => format!("key {key}"),
            Self::Wait { ms } => format!("wait {ms}"),
            Self::Open { target } => format!("open \"{target}\""),
            Self::PointClick { description } => format!("point_click \"{description}\""),
            Self::Motor { objective } => format!("motor \"{objective}\""),
            Self::Point { x, y, .. } => format!("point {} {}", *x as i64, *y as i64),
            Self::Circle { x, y, radius, .. } => {
                format!("circle {} {} {}", *x as i64, *y as i64, *radius as i64)
            }
            Self::Arrow { x1, y1, x2, y2, .. } => {
                format!(
                    "arrow {} {} {} {}",
                    *x1 as i64, *y1 as i64, *x2 as i64, *y2 as i64
                )
            }
            Self::Highlight {
                x,
                y,
                width,
                height,
                ..
            } => format!(
                "highlight {} {} {} {}",
                *x as i64, *y as i64, *width as i64, *height as i64
            ),
            Self::Clear => "clear".to_owned(),
            Self::Say { .. } => "say".to_owned(),
            Self::Done { .. } => "done".to_owned(),
        }
    }

    pub fn is_mutating(&self) -> bool {
        !matches!(
            self,
            Self::Point { .. }
                | Self::Circle { .. }
                | Self::Arrow { .. }
                | Self::Highlight { .. }
                | Self::Clear
                | Self::Say { .. }
                | Self::Done { .. }
                | Self::Wait { .. }
        )
    }

    pub fn coords_hint(&self) -> Option<(f64, f64)> {
        match self {
            Self::Move { x, y }
            | Self::Click { x, y, .. }
            | Self::Double { x, y }
            | Self::Scroll { x, y, .. }
            | Self::Point { x, y, .. }
            | Self::Circle { x, y, .. } => Some((*x, *y)),
            Self::Drag { x1, y1, .. } | Self::Arrow { x1, y1, .. } => Some((*x1, *y1)),
            Self::Highlight {
                x,
                y,
                width,
                height,
                ..
            } => Some((*x + *width / 2.0, *y + *height / 2.0)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RiskDecision {
    Safe,
    DryRunPreview,
    ConfirmRequired {
        category: &'static str,
        reason: String,
    },
    Blocked {
        reason: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ConfirmRequest {
    pub confirm_id: String,
    pub device_id: String,
    pub display_id: i32,
    pub category: String,
    pub summary: String,
    pub command: String,
    pub timeout_secs: u64,
    pub expires_at_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ConfirmResolutionEvent {
    pub confirm_id: String,
    pub device_id: String,
    pub approved: bool,
    pub reason: String,
}

struct PendingConfirmEntry {
    req: ConfirmRequest,
    tx: oneshot::Sender<bool>,
}

/// Process-wide fail-closed broker for high-risk action Confirm Pills.
pub struct LiveConfirmBroker {
    pending: Mutex<HashMap<String, PendingConfirmEntry>>,
    request_tx: broadcast::Sender<ConfirmRequest>,
    resolved_tx: broadcast::Sender<ConfirmResolutionEvent>,
}

impl LiveConfirmBroker {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<LiveConfirmBroker> = OnceLock::new();
        INSTANCE.get_or_init(Self::new)
    }

    pub fn new() -> Self {
        let (request_tx, _) = broadcast::channel(64);
        let (resolved_tx, _) = broadcast::channel(64);
        Self {
            pending: Mutex::new(HashMap::new()),
            request_tx,
            resolved_tx,
        }
    }

    pub fn subscribe_requests(&self) -> broadcast::Receiver<ConfirmRequest> {
        self.request_tx.subscribe()
    }

    pub fn subscribe_resolutions(&self) -> broadcast::Receiver<ConfirmResolutionEvent> {
        self.resolved_tx.subscribe()
    }

    pub fn list_pending(&self, device_id: Option<&str>) -> Vec<ConfirmRequest> {
        let filter = device_id.map(str::trim).filter(|s| !s.is_empty());
        let guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .values()
            .filter(|entry| filter.is_none_or(|d| entry.req.device_id == d))
            .map(|entry| entry.req.clone())
            .collect()
    }

    /// Broadcasts a confirmation pill and waits until resolved or timeout (fail-closed: `false`).
    pub async fn request_confirmation(&self, mut req: ConfirmRequest) -> bool {
        let timeout_secs = req.timeout_secs.clamp(1, 120);
        req.timeout_secs = timeout_secs;
        if req.confirm_id.trim().is_empty() {
            req.confirm_id = format!("cfm-{}", Uuid::new_v4().simple());
        }
        if req.expires_at_ms <= 0 {
            req.expires_at_ms = Utc::now().timestamp_millis() + (timeout_secs as i64) * 1000;
        }
        let cid = req.confirm_id.clone();
        let dev_id = req.device_id.clone();
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(
                cid.clone(),
                PendingConfirmEntry {
                    req: req.clone(),
                    tx,
                },
            );
        }
        let _ = self.request_tx.send(req);

        match tokio::time::timeout(Duration::from_secs(timeout_secs), rx).await {
            Ok(Ok(approved)) => approved,
            Ok(Err(_)) => {
                let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                guard.remove(&cid);
                let _ = self.resolved_tx.send(ConfirmResolutionEvent {
                    confirm_id: cid,
                    device_id: dev_id,
                    approved: false,
                    reason: "确认通道已关闭".to_owned(),
                });
                false
            }
            Err(_) => {
                let removed = {
                    let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                    guard.remove(&cid)
                };
                if removed.is_some() {
                    let _ = self.resolved_tx.send(ConfirmResolutionEvent {
                        confirm_id: cid,
                        device_id: dev_id,
                        approved: false,
                        reason: "确认超时，已自动拒绝".to_owned(),
                    });
                }
                false
            }
        }
    }

    pub fn resolve(
        &self,
        confirm_id: &str,
        allow: bool,
        reason: &str,
    ) -> Result<ConfirmRequest, String> {
        let entry = {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(confirm_id.trim())
        }
        .ok_or_else(|| format!("确认请求 `{confirm_id}` 不存在或已过期"))?;
        let req = entry.req.clone();
        let _ = entry.tx.send(allow);
        let _ = self.resolved_tx.send(ConfirmResolutionEvent {
            confirm_id: req.confirm_id.clone(),
            device_id: req.device_id.clone(),
            approved: allow,
            reason: if reason.trim().is_empty() {
                if allow {
                    "用户已确认".to_owned()
                } else {
                    "用户已取消".to_owned()
                }
            } else {
                reason.trim().to_owned()
            },
        });
        Ok(req)
    }

    pub fn cancel_all(&self, device_id: Option<&str>, reason: &str) -> usize {
        let filter = device_id.map(str::trim).filter(|s| !s.is_empty());
        let entries: Vec<PendingConfirmEntry> = {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let ids: Vec<String> = guard
                .iter()
                .filter(|(_, entry)| filter.is_none_or(|d| entry.req.device_id == d))
                .map(|(k, _)| k.clone())
                .collect();
            ids.into_iter().filter_map(|k| guard.remove(&k)).collect()
        };
        let count = entries.len();
        let clean_reason = if reason.trim().is_empty() {
            "急停取消所有待确认动作"
        } else {
            reason.trim()
        };
        for entry in entries {
            let req = entry.req;
            let _ = entry.tx.send(false);
            let _ = self.resolved_tx.send(ConfirmResolutionEvent {
                confirm_id: req.confirm_id,
                device_id: req.device_id,
                approved: false,
                reason: clean_reason.to_owned(),
            });
        }
        count
    }
}

impl Default for LiveConfirmBroker {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SixClocksRecord {
    pub id: String,
    pub timestamp: String,
    pub device_id: String,
    pub source: String,
    pub mode: String,
    pub command: String,
    pub observe_ms: u64,
    pub transport_ms: u64,
    pub infer_ms: u64,
    pub gate_ms: u64,
    pub dispatch_ms: u64,
    pub feedback_ms: u64,
    pub total_ms: u64,
    pub ok: bool,
    pub detail: String,
}

/// Bounded ring-buffer telemetry store for Freefall-inspired Six Clocks benchmarking.
pub struct LiveMetricsStore {
    records: Mutex<VecDeque<SixClocksRecord>>,
}

impl LiveMetricsStore {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<LiveMetricsStore> = OnceLock::new();
        INSTANCE.get_or_init(Self::new)
    }

    pub fn new() -> Self {
        Self {
            records: Mutex::new(VecDeque::with_capacity(MAX_METRICS_RECORDS)),
        }
    }

    pub fn record(&self, rec: SixClocksRecord) {
        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= MAX_METRICS_RECORDS {
            guard.pop_front();
        }
        guard.push_back(rec);
    }

    pub fn summary(&self, device_id: Option<&str>) -> Value {
        let aliases: Vec<String> = device_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| vec![s.to_owned()])
            .unwrap_or_default();
        self.summary_for_aliases(&aliases)
    }

    pub fn summary_for_aliases(&self, aliases: &[String]) -> Value {
        let guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let filtered: Vec<SixClocksRecord> = guard
            .iter()
            .filter(|r| aliases.is_empty() || aliases.iter().any(|a| a == &r.device_id))
            .cloned()
            .collect();
        let count = filtered.len();
        if count == 0 {
            return json!({
                "count": 0,
                "success_rate": 1.0,
                "p50_total_ms": 0,
                "p95_total_ms": 0,
                "instant_p50_ms": 0,
                "recent": [],
            });
        }
        let ok_count = filtered.iter().filter(|r| r.ok).count();
        let success_rate = (ok_count as f64) / (count as f64);
        let all_totals: Vec<u64> = filtered.iter().map(|r| r.total_ms).collect();
        let instant_totals: Vec<u64> = filtered
            .iter()
            .filter(|r| r.source == "instant")
            .map(|r| r.total_ms)
            .collect();
        let p50_total_ms = percentile(&all_totals, 0.50);
        let p95_total_ms = percentile(&all_totals, 0.95);
        let instant_p50_ms = percentile(&instant_totals, 0.50);
        let recent: Vec<SixClocksRecord> = filtered.into_iter().rev().take(20).collect();

        json!({
            "count": count,
            "success_rate": success_rate,
            "p50_total_ms": p50_total_ms,
            "p95_total_ms": p95_total_ms,
            "instant_p50_ms": instant_p50_ms,
            "recent": recent,
        })
    }
}

impl Default for LiveMetricsStore {
    fn default() -> Self {
        Self::new()
    }
}

fn percentile(values: &[u64], q: f64) -> u64 {
    if values.is_empty() {
        return 0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let idx = ((sorted.len() - 1) as f64 * q.clamp(0.0, 1.0)).round() as usize;
    sorted[idx]
}

#[derive(Clone, Debug)]
struct LastScrollEntry {
    dx: i32,
    dy: i32,
    x: f64,
    y: f64,
    at: Instant,
}

fn last_scroll_store() -> &'static Mutex<HashMap<String, LastScrollEntry>> {
    static STORE: OnceLock<Mutex<HashMap<String, LastScrollEntry>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn record_last_scroll(device_id: &str, dx: i32, dy: i32, x: f64, y: f64) {
    let mut guard = last_scroll_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard.insert(
        device_id.to_owned(),
        LastScrollEntry {
            dx,
            dy,
            x,
            y,
            at: Instant::now(),
        },
    );
}

fn resolve_repeat_scroll(device_id: &str, half: bool) -> Result<(i32, i32, f64, f64), String> {
    let guard = last_scroll_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let entry = guard
        .get(device_id)
        .filter(|e| e.at.elapsed() <= REPEAT_SCROLL_TTL)
        .ok_or_else(|| "最近 15 秒内没有可重复的滚动记录".to_owned())?;
    let scale = |v: i32| -> i32 {
        if !half || v == 0 {
            v
        } else {
            let scaled = v / 2;
            if scaled == 0 {
                v.signum()
            } else {
                scaled
            }
        }
    };
    Ok((scale(entry.dx), scale(entry.dy), entry.x, entry.y))
}

fn strip_trailing_voice_punct(raw: &str) -> &str {
    raw.trim()
        .trim_end_matches(|c: char| matches!(c, '.' | '。' | '!' | '！' | '？' | '?' | ',' | '，'))
        .trim()
}

fn strip_matching_quotes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\''))
            || (trimmed.starts_with('“') && trimmed.ends_with('”')))
    {
        let mut chars = trimmed.chars();
        chars.next();
        chars.next_back();
        return chars.as_str().to_owned();
    }
    trimmed.to_owned()
}

/// 0ms zero-LLM matcher for high-frequency bilingual desktop & navigation commands.
pub fn parse_instant_command(raw: &str) -> Option<InstantCommand> {
    let clean = strip_trailing_voice_punct(raw);
    if clean.is_empty() || clean.contains('\n') {
        return None;
    }
    let lower = clean.to_ascii_lowercase();

    // Emergency stop & clear overlay
    if matches!(
        lower.as_str(),
        "stop" | "emergency stop" | "halt" | "停止" | "急停" | "停下"
    ) {
        return Some(InstantCommand::EmergencyStop);
    }
    if matches!(
        lower.as_str(),
        "clear" | "clear overlay" | "clear drawings" | "清除标注" | "清空标注"
    ) {
        return Some(InstantCommand::ClearOverlay);
    }

    // Mode switching
    if matches!(lower.as_str(), "guide" | "guide mode" | "引导模式" | "教学模式") {
        return Some(InstantCommand::SetMode(ControlMode::Guide));
    }
    if matches!(
        lower.as_str(),
        "dry run" | "dry-run" | "dryrun" | "dry run mode" | "演练模式"
    ) {
        return Some(InstantCommand::SetMode(ControlMode::DryRun));
    }
    if matches!(
        lower.as_str(),
        "background" | "background mode" | "后台模式"
    ) {
        return Some(InstantCommand::SetMode(ControlMode::Background));
    }
    if matches!(lower.as_str(), "drive" | "drive mode" | "接管模式") {
        return Some(InstantCommand::SetMode(ControlMode::Drive));
    }

    // Repeat scroll within 15s
    if matches!(lower.as_str(), "again" | "再来一次" | "再一次") {
        return Some(InstantCommand::RepeatScroll { half: false });
    }
    if matches!(
        lower.as_str(),
        "a little more" | "more" | "再多一点" | "再滚一点" | "再来一点"
    ) {
        return Some(InstantCommand::RepeatScroll { half: true });
    }

    // Navigation & view hotkeys
    if matches!(lower.as_str(), "next tab" | "下一个标签" | "下一标签页") {
        return Some(InstantCommand::Hotkey {
            key: "ctrl+tab".to_owned(),
        });
    }
    if matches!(
        lower.as_str(),
        "previous tab" | "prev tab" | "上一个标签" | "上一标签页"
    ) {
        return Some(InstantCommand::Hotkey {
            key: "ctrl+shift+tab".to_owned(),
        });
    }
    if matches!(lower.as_str(), "zoom in" | "放大") {
        return Some(InstantCommand::Hotkey {
            key: "ctrl+=".to_owned(),
        });
    }
    if matches!(lower.as_str(), "zoom out" | "缩小") {
        return Some(InstantCommand::Hotkey {
            key: "ctrl+-".to_owned(),
        });
    }
    if matches!(lower.as_str(), "go back" | "后退" | "返回上一页") {
        return Some(InstantCommand::Hotkey {
            key: "alt+Left".to_owned(),
        });
    }
    if matches!(lower.as_str(), "refresh" | "reload" | "刷新") {
        return Some(InstantCommand::Hotkey {
            key: "F5".to_owned(),
        });
    }
    if matches!(lower.as_str(), "enter" | "return" | "回车") {
        return Some(InstantCommand::Hotkey {
            key: "Return".to_owned(),
        });
    }
    if matches!(lower.as_str(), "escape" | "esc") {
        return Some(InstantCommand::Hotkey {
            key: "Escape".to_owned(),
        });
    }

    // Pointer clicks at current/fallback cursor
    if matches!(lower.as_str(), "click" | "点击") {
        return Some(InstantCommand::PointerClick {
            button: "left",
            double: false,
        });
    }
    if matches!(lower.as_str(), "double click" | "双击") {
        return Some(InstantCommand::PointerClick {
            button: "left",
            double: true,
        });
    }
    if matches!(lower.as_str(), "right click" | "右键") {
        return Some(InstantCommand::PointerClick {
            button: "right",
            double: false,
        });
    }

    // English scroll: `scroll down [N]` / `scroll up a bit` / `scroll left|right`
    if let Some(rest) = lower.strip_prefix("scroll ") {
        let rest = rest.trim();
        let (dir, rem): (&'static str, &str) = if let Some(r) = rest.strip_prefix("down") {
            ("down", r.trim())
        } else if let Some(r) = rest.strip_prefix("up") {
            ("up", r.trim())
        } else if let Some(r) = rest.strip_prefix("left") {
            ("left", r.trim())
        } else if let Some(r) = rest.strip_prefix("right") {
            ("right", r.trim())
        } else {
            return None;
        };
        if rem.is_empty() {
            return Some(directional_scroll(dir, 5));
        }
        if rem == "a bit" || rem == "a little" {
            return Some(directional_scroll(dir, 2));
        }
        if let Ok(n) = rem.parse::<i32>() {
            return Some(directional_scroll(dir, n.clamp(1, 30)));
        }
        return None;
    }

    // Chinese scroll
    for (prefix, dir) in [
        ("向下滚", "down"),
        ("往下滚", "down"),
        ("往下翻", "down"),
        ("向下翻", "down"),
        ("向上滚", "up"),
        ("往上滚", "up"),
        ("往上翻", "up"),
        ("向上翻", "up"),
        ("向左滑", "left"),
        ("往左滑", "left"),
        ("向右滑", "right"),
        ("往右滑", "right"),
    ] {
        if let Some(rem) = clean.strip_prefix(prefix) {
            let rem = rem.trim();
            if rem.is_empty() {
                return Some(directional_scroll(dir, 5));
            }
            if matches!(rem, "一点" | "一点点" | "一下") {
                return Some(directional_scroll(dir, 2));
            }
            if matches!(rem, "多一点" | "很多") {
                return Some(directional_scroll(dir, 10));
            }
            if let Ok(n) = rem.parse::<i32>() {
                return Some(directional_scroll(dir, n.clamp(1, 30)));
            }
            return None;
        }
    }

    // `press <key>` or `按 <key>` (skip DSL marks like `press #12`)
    if let Some(rest) = lower.strip_prefix("press ") {
        let orig_rest = clean[6..].trim();
        if !orig_rest.is_empty() && !orig_rest.starts_with('#') {
            return Some(InstantCommand::Hotkey {
                key: normalize_key_combo(rest.trim()),
            });
        }
    }
    if let Some(rest) = clean.strip_prefix("按") {
        let rest = rest.trim();
        if !rest.is_empty() && !rest.starts_with('#') && !rest.contains(' ') {
            return Some(InstantCommand::Hotkey {
                key: normalize_key_combo(rest),
            });
        }
    }

    // `type <text>` / `输入 <text>` (only if single line and not `type #N ...`)
    if let Some(rest) = lower.strip_prefix("type ") {
        let orig_rest = clean[5..].trim();
        if !orig_rest.is_empty() && !orig_rest.starts_with('#') {
            let _ = rest;
            return Some(InstantCommand::TypeText {
                text: strip_matching_quotes(orig_rest),
            });
        }
    }
    if let Some(rest) = clean.strip_prefix("输入") {
        let rest = rest.trim();
        if !rest.is_empty() && !rest.starts_with('#') {
            return Some(InstantCommand::TypeText {
                text: strip_matching_quotes(rest),
            });
        }
    }

    // Known web sites & instant searches (e.g. "打开百度", "浏览器打开百度", "浏览器打开百度 搜索qq")
    if let Some(url) = parse_instant_web_or_search(clean) {
        return Some(InstantCommand::OpenTarget { target: url });
    }

    // `open <target>` / `打开 <target>`
    if let Some(rest) = lower.strip_prefix("open ") {
        let _ = rest;
        let orig_rest = strip_trailing_voice_punct(clean[5..].trim());
        let target = strip_matching_quotes(orig_rest);
        if !target.is_empty() {
            return Some(InstantCommand::OpenTarget { target });
        }
    }
    if let Some(rest) = clean.strip_prefix("打开") {
        let target = strip_matching_quotes(strip_trailing_voice_punct(rest));
        if !target.is_empty() {
            return Some(InstantCommand::OpenTarget { target });
        }
    }

    None
}

fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix_lower: &str) -> Option<&'a str> {
    let mut s_chars = s.char_indices();
    for pc in prefix_lower.chars() {
        let (_, sc) = s_chars.next()?;
        if sc.to_ascii_lowercase() != pc {
            return None;
        }
    }
    match s_chars.next() {
        Some((idx, _)) => Some(&s[idx..]),
        None => Some(""),
    }
}

fn encode_url_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else if *b == b' ' {
            out.push_str("%20");
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

fn parse_instant_web_or_search(raw: &str) -> Option<String> {
    let mut cur = raw.trim();
    for wrapper in [
        "用浏览器打开并",
        "在浏览器里",
        "在浏览器中",
        "在浏览器上",
        "在浏览器",
        "用浏览器",
        "打开浏览器",
        "浏览器",
    ] {
        if let Some(rest) = cur.strip_prefix(wrapper) {
            let trimmed = strip_trailing_voice_punct(rest);
            if !trimmed.is_empty() {
                cur = trimmed;
                break;
            }
        }
    }

    for verb in ["打开", "访问", "进入", "去", "上"] {
        if let Some(rest) = cur.strip_prefix(verb) {
            let trimmed = strip_trailing_voice_punct(rest);
            if !trimmed.is_empty() {
                cur = trimmed;
                break;
            }
        }
    }

    const SITES: &[(&[&str], &str, &str)] = &[
        (&["百度", "baidu"], "https://www.baidu.com", "https://www.baidu.com/s?wd="),
        (&["谷歌", "google"], "https://www.google.com", "https://www.google.com/search?q="),
        (&["必应", "bing"], "https://www.bing.com", "https://www.bing.com/search?q="),
        (&["b站", "哔哩哔哩", "bilibili"], "https://www.bilibili.com", "https://search.bilibili.com/all?keyword="),
        (&["github"], "https://github.com", "https://github.com/search?q="),
        (&["知乎", "zhihu"], "https://www.zhihu.com", "https://www.zhihu.com/search?type=content&q="),
        (&["淘宝", "taobao"], "https://www.taobao.com", "https://s.taobao.com/search?q="),
        (&["京东", "jd"], "https://www.jd.com", "https://search.jd.com/Search?keyword="),
        (&["小红书", "xiaohongshu"], "https://www.xiaohongshu.com", "https://www.xiaohongshu.com/search_result?keyword="),
        (&["抖音", "douyin"], "https://www.douyin.com", "https://www.douyin.com/search/"),
        (&["微博", "weibo"], "https://weibo.com", "https://s.weibo.com/weibo?q="),
        (&["youtube", "油管"], "https://www.youtube.com", "https://www.youtube.com/results?search_query="),
        (&["chatgpt"], "https://chatgpt.com", "https://chatgpt.com"),
        (&["deepseek"], "https://chat.deepseek.com", "https://chat.deepseek.com"),
    ];

    let extract_search = |text: &str| -> Option<String> {
        let mut s = text.trim();
        for conn in ["然后", "并且", "里", "上", "中", "并", "去"] {
            if let Some(r) = s.strip_prefix(conn) {
                s = r.trim();
            }
        }
        for v in ["搜索一下", "搜一下", "搜一搜", "查一下", "查找", "搜索", "百度一下", "搜", "查", "找"] {
            if let Some(q) = s.strip_prefix(v) {
                let q = strip_matching_quotes(strip_trailing_voice_punct(q));
                if !q.is_empty() {
                    return Some(q);
                }
            }
        }
        None
    };

    for (aliases, home_url, search_prefix) in SITES {
        for alias in *aliases {
            if let Some(rest) = strip_prefix_ascii_ci(cur, alias) {
                // Avoid matching domains like "github.com" or longer ASCII identifiers
                if let Some(first_ch) = rest.chars().next() {
                    if first_ch == '.' || (alias.is_ascii() && first_ch.is_ascii_alphanumeric()) {
                        continue;
                    }
                }
                let rem = strip_trailing_voice_punct(rest);
                if rem.is_empty() {
                    return Some((*home_url).to_owned());
                }
                if let Some(q) = extract_search(rem) {
                    if search_prefix == home_url {
                        return Some((*home_url).to_owned());
                    }
                    return Some(format!("{search_prefix}{}", encode_url_query_component(&q)));
                }
            }
        }
    }

    if let Some(q) = extract_search(cur) {
        return Some(format!(
            "https://www.baidu.com/s?wd={}",
            encode_url_query_component(&q)
        ));
    }

    None
}

fn directional_scroll(dir: &'static str, mag: i32) -> InstantCommand {
    // Unified repo-wide scroll convention: dy > 0 = down, dy < 0 = up.
    let (dx, dy) = match dir {
        "up" => (0, -mag),
        "down" => (0, mag),
        "left" => (-mag, 0),
        "right" => (mag, 0),
        _ => (0, mag),
    };
    InstantCommand::Scroll {
        dx,
        dy,
        direction: dir,
    }
}

fn normalize_key_combo(raw: &str) -> String {
    raw.split('+')
        .map(|part| {
            let t = part.trim();
            match t.to_ascii_lowercase().as_str() {
                "cmd" | "command" | "super" | "win" | "meta" => "super".to_owned(),
                "control" | "ctrl" => "ctrl".to_owned(),
                "option" | "alt" => "alt".to_owned(),
                "shift" => "shift".to_owned(),
                "enter" | "return" => "Return".to_owned(),
                "esc" | "escape" => "Escape".to_owned(),
                "space" => "space".to_owned(),
                _ => t.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// Tokenizes one DSL line respecting `"..."` quotes and backslash escapes.
fn tokenize_dsl_line(line: &str) -> Result<Vec<DslToken>, String> {
    let mut tokens = Vec::new();
    let mut chars = line.char_indices().peekable();
    while let Some(&(_, ch)) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        if ch == '"' || ch == '\'' || ch == '“' || ch == '”' {
            let is_double_family = ch != '\'';
            chars.next();
            let mut buf = String::new();
            let mut closed = false;
            while let Some((_, c)) = chars.next() {
                if c == '\\' {
                    if let Some((_, esc)) = chars.next() {
                        match esc {
                            'n' => buf.push('\n'),
                            't' => buf.push('\t'),
                            '"' => buf.push('"'),
                            '\'' => buf.push('\''),
                            '\\' => buf.push('\\'),
                            other => {
                                buf.push('\\');
                                buf.push(other);
                            }
                        }
                    } else {
                        return Err("未闭合的引号字符串".to_owned());
                    }
                } else if (is_double_family && (c == '"' || c == '”')) || (!is_double_family && c == '\'') {
                    closed = true;
                    break;
                } else {
                    buf.push(c);
                }
            }
            if !closed {
                return Err("未闭合的引号字符串".to_owned());
            }
            tokens.push(DslToken::Quoted(buf));
        } else {
            let mut word = String::new();
            while let Some(&(_, c)) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                word.push(c);
                chars.next();
            }
            tokens.push(DslToken::Bare(word));
        }
    }
    Ok(tokens)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DslToken {
    Bare(String),
    Quoted(String),
}

impl DslToken {
    fn as_str(&self) -> &str {
        match self {
            Self::Bare(s) | Self::Quoted(s) => s.as_str(),
        }
    }
}

fn parse_f64(tok: Option<&DslToken>, field: &str) -> Result<f64, String> {
    let raw = tok
        .map(DslToken::as_str)
        .ok_or_else(|| format!("缺少数字参数 `{field}`"))?;
    let val = raw
        .parse::<f64>()
        .map_err(|_| format!("无效数字 `{field}`: {raw}"))?;
    if !val.is_finite() {
        return Err(format!("数字 `{field}` 非法: {raw}"));
    }
    Ok(val)
}

fn parse_i32(tok: Option<&DslToken>, field: &str) -> Result<i32, String> {
    let raw = tok
        .map(DslToken::as_str)
        .ok_or_else(|| format!("缺少整数参数 `{field}`"))?;
    raw.parse::<i32>()
        .map_err(|_| format!("无效整数 `{field}`: {raw}"))
}

fn parse_mark_id(raw: &str) -> Result<u32, String> {
    let stripped = raw
        .trim()
        .strip_prefix('#')
        .ok_or_else(|| format!("无效控件标记 `{raw}`"))?;
    let id = stripped
        .parse::<u32>()
        .map_err(|_| format!("无效控件编号 `{raw}`"))?;
    if id == 0 {
        return Err("控件编号必须 >= 1".to_owned());
    }
    Ok(id)
}

fn optional_label(tokens: &[DslToken], idx: usize) -> String {
    tokens
        .get(idx)
        .map(|t| t.as_str().trim().to_owned())
        .unwrap_or_default()
}

/// Parses one line of the Astmora Live Action DSL.
pub fn parse_dsl_line(line: &str) -> Result<Option<LiveDslCommand>, String> {
    let trimmed = line.trim().trim_matches('`').trim();
    if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with("# ") || trimmed == "#"
    {
        return Ok(None);
    }
    let tokens = tokenize_dsl_line(trimmed)?;
    let Some(head) = tokens.first() else {
        return Ok(None);
    };
    let op = head.as_str().to_ascii_lowercase();
    let rest = &tokens[1..];

    let cmd = match op.as_str() {
        "move" => LiveDslCommand::Move {
            x: parse_f64(rest.first(), "x")?,
            y: parse_f64(rest.get(1), "y")?,
        },
        "click" => {
            let x = parse_f64(rest.first(), "x")?;
            let y = parse_f64(rest.get(1), "y")?;
            let button = rest
                .get(2)
                .map(|t| t.as_str().to_ascii_lowercase())
                .filter(|b| matches!(b.as_str(), "left" | "right" | "middle"))
                .unwrap_or_else(|| "left".to_owned());
            LiveDslCommand::Click { x, y, button }
        }
        "double" => LiveDslCommand::Double {
            x: parse_f64(rest.first(), "x")?,
            y: parse_f64(rest.get(1), "y")?,
        },
        "drag" => LiveDslCommand::Drag {
            x1: parse_f64(rest.first(), "x1")?,
            y1: parse_f64(rest.get(1), "y1")?,
            x2: parse_f64(rest.get(2), "x2")?,
            y2: parse_f64(rest.get(3), "y2")?,
        },
        "scroll" => LiveDslCommand::Scroll {
            x: parse_f64(rest.first(), "x")?,
            y: parse_f64(rest.get(1), "y")?,
            dx: parse_i32(rest.get(2), "dx")?,
            dy: parse_i32(rest.get(3), "dy")?,
        },
        "press" => {
            let first = rest
                .first()
                .ok_or_else(|| "`press` 缺少参数（#N 或按键名）".to_owned())?
                .as_str();
            if first.starts_with('#') {
                LiveDslCommand::PressMark {
                    mark_id: parse_mark_id(first)?,
                }
            } else {
                LiveDslCommand::Key {
                    key: normalize_key_combo(first),
                }
            }
        }
        "focus" => {
            let first = rest
                .first()
                .ok_or_else(|| "`focus` 缺少 #N 参数".to_owned())?
                .as_str();
            LiveDslCommand::FocusMark {
                mark_id: parse_mark_id(first)?,
            }
        }
        "type" => {
            let first = rest
                .first()
                .ok_or_else(|| "`type` 缺少参数".to_owned())?;
            if matches!(first, DslToken::Bare(s) if s.starts_with('#')) {
                let mark_id = parse_mark_id(first.as_str())?;
                let text = rest
                    .get(1)
                    .ok_or_else(|| "`type #N` 缺少输入文本".to_owned())?
                    .as_str()
                    .to_owned();
                LiveDslCommand::TypeMark { mark_id, text }
            } else {
                let text = if rest.len() == 1 {
                    first.as_str().to_owned()
                } else {
                    rest.iter()
                        .map(DslToken::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                LiveDslCommand::TypeText { text }
            }
        }
        "key" | "hotkey" | "按键" => {
            let key = rest
                .first()
                .ok_or_else(|| "`key` 缺少按键名".to_owned())?
                .as_str();
            LiveDslCommand::Key {
                key: normalize_key_combo(key),
            }
        }
        "wait" | "sleep" | "等待" => {
            let raw_ms = rest
                .first()
                .map(|t| t.as_str().trim().trim_end_matches("ms").trim())
                .unwrap_or("300");
            let ms = raw_ms
                .parse::<i32>()
                .unwrap_or(300)
                .clamp(0, 10_000) as u64;
            LiveDslCommand::Wait { ms }
        }
        "open" => {
            let target = rest
                .iter()
                .map(DslToken::as_str)
                .collect::<Vec<_>>()
                .join(" ")
                .trim()
                .to_owned();
            if target.is_empty() {
                return Err("`open` 缺少目标网址或应用名".to_owned());
            }
            LiveDslCommand::Open { target }
        }
        "point_click" => {
            let description = rest
                .iter()
                .map(DslToken::as_str)
                .collect::<Vec<_>>()
                .join(" ")
                .trim()
                .to_owned();
            if description.is_empty() {
                return Err("`point_click` 缺少目标控件描述".to_owned());
            }
            LiveDslCommand::PointClick { description }
        }
        "motor" | "visual" => {
            let objective = rest
                .iter()
                .map(DslToken::as_str)
                .collect::<Vec<_>>()
                .join(" ")
                .trim()
                .to_owned();
            if objective.is_empty() {
                return Err("`motor` 缺少视觉操控目标描述".to_owned());
            }
            LiveDslCommand::Motor { objective }
        }
        "point" => LiveDslCommand::Point {
            x: parse_f64(rest.first(), "x")?,
            y: parse_f64(rest.get(1), "y")?,
            label: optional_label(rest, 2),
        },
        "circle" => LiveDslCommand::Circle {
            x: parse_f64(rest.first(), "x")?,
            y: parse_f64(rest.get(1), "y")?,
            radius: parse_f64(rest.get(2), "radius")?.max(4.0),
            label: optional_label(rest, 3),
        },
        "arrow" => LiveDslCommand::Arrow {
            x1: parse_f64(rest.first(), "x1")?,
            y1: parse_f64(rest.get(1), "y1")?,
            x2: parse_f64(rest.get(2), "x2")?,
            y2: parse_f64(rest.get(3), "y2")?,
            label: optional_label(rest, 4),
        },
        "highlight" => LiveDslCommand::Highlight {
            x: parse_f64(rest.first(), "x")?,
            y: parse_f64(rest.get(1), "y")?,
            width: parse_f64(rest.get(2), "width")?.max(8.0),
            height: parse_f64(rest.get(3), "height")?.max(8.0),
            label: optional_label(rest, 4),
        },
        "clear" => LiveDslCommand::Clear,
        "say" => {
            let text = rest
                .iter()
                .map(DslToken::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            LiveDslCommand::Say { text }
        }
        "done" => {
            let summary = rest
                .iter()
                .map(DslToken::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            LiveDslCommand::Done { summary }
        }
        other => return Err(format!("未知 Live DSL 指令 `{other}`")),
    };

    Ok(Some(cmd))
}

/// Accumulates streamed model chunks and yields complete lines immediately on newline.
#[derive(Default, Debug)]
pub struct StreamingLineBuffer {
    buf: String,
}

impl StreamingLineBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_chunk(&mut self, chunk: &str) -> Vec<String> {
        self.buf.push_str(chunk);
        let mut lines = Vec::new();
        while let Some(idx) = self.buf.find('\n') {
            let line = self.buf[..idx].trim_end_matches('\r').trim().to_owned();
            self.buf.drain(..=idx);
            if !line.is_empty() {
                lines.push(line);
            }
        }
        lines
    }

    pub fn finish(&mut self) -> Option<String> {
        let rem = self.buf.trim().to_owned();
        self.buf.clear();
        if rem.is_empty() {
            None
        } else {
            Some(rem)
        }
    }
}

fn is_destructive_hotkey(key: &str) -> bool {
    let lower = normalize_key_combo(key).to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "ctrl+q" | "super+q" | "alt+f4" | "super+backspace" | "ctrl+alt+del" | "shift+delete"
    )
}

fn detect_sensitive_category(text: &str) -> Option<(&'static str, &'static str)> {
    let lower = text.to_ascii_lowercase();
    for kw in [
        "rm -rf",
        "format",
        "delete",
        "remove",
        "删除",
        "清空",
        "卸载",
    ] {
        if lower.contains(kw) {
            return Some(("destructive", "检测到潜在删除或破坏性操作"));
        }
    }
    let payment_text = lower.replace("file transfer", "");
    for kw in [
        "pay",
        "checkout",
        "purchase",
        "transfer",
        "支付",
        "付款",
        "转账",
        "购买",
    ] {
        if payment_text.contains(kw) {
            return Some(("payment", "检测到潜在支付或转账操作"));
        }
    }
    for kw in ["send", "publish", "submit", "发送", "发布", "群发"] {
        if lower.contains(kw) {
            return Some(("outbound", "检测到对外发送或发布操作"));
        }
    }
    for kw in [
        "password",
        "passwd",
        "secret",
        "token",
        "密码",
        "验证码",
    ] {
        if lower.contains(kw) {
            return Some(("credential", "检测到凭证或密码相关输入"));
        }
    }
    None
}

/// Evaluates whether a DSL command can run immediately, needs preview, needs Confirm Pill, or is blocked.
pub fn assess_command_risk(
    mode: ControlMode,
    display_id: i32,
    cmd: &LiveDslCommand,
    target_label: Option<&str>,
) -> RiskDecision {
    assess_command_risk_with_virtual(mode, display_id, false, cmd, target_label)
}

/// Evaluates whether `cmd` is allowed under `mode`, unlocking raw coordinate input
/// when targeting an isolated virtual display (`display_id > 0 || has_virtual_display`).
pub fn assess_command_risk_with_virtual(
    mode: ControlMode,
    display_id: i32,
    has_virtual_display: bool,
    cmd: &LiveDslCommand,
    target_label: Option<&str>,
) -> RiskDecision {
    if !cmd.is_mutating() {
        return RiskDecision::Safe;
    }

    match mode {
        ControlMode::Guide => RiskDecision::Blocked {
            reason: "当前处于引导模式（Guide），仅允许屏幕画图与语音标注，禁止执行实际操作。"
                .to_owned(),
        },
        ControlMode::DryRun => RiskDecision::DryRunPreview,
        ControlMode::Background => {
            if display_id == 0
                && !has_virtual_display
                && matches!(
                    cmd,
                    LiveDslCommand::Move { .. }
                        | LiveDslCommand::Click { .. }
                        | LiveDslCommand::Double { .. }
                        | LiveDslCommand::Drag { .. }
                )
            {
                return RiskDecision::Blocked {
                    reason: "后台模式（Background）禁止在前台主屏注入物理坐标点击；请使用 `#N` 语义控件编号、虚拟屏（`display_id > 0`）或切换至接管模式（Drive）。".to_owned(),
                };
            }
            assess_sensitive_risk(cmd, target_label)
        }
        ControlMode::Drive => assess_sensitive_risk(cmd, target_label),
    }
}

fn assess_sensitive_risk(cmd: &LiveDslCommand, target_label: Option<&str>) -> RiskDecision {
    if let LiveDslCommand::Key { key } = cmd {
        if is_destructive_hotkey(key) {
            return RiskDecision::ConfirmRequired {
                category: "destructive",
                reason: format!("高危快捷键 `{key}` 需要用户确认"),
            };
        }
    }

    if let Some(label) = target_label {
        if let Some((cat, reason)) = detect_sensitive_category(label) {
            return RiskDecision::ConfirmRequired {
                category: cat,
                reason: format!("{reason}（目标「{label}」）"),
            };
        }
    }

    match cmd {
        LiveDslCommand::TypeText { text } | LiveDslCommand::TypeMark { text, .. } => {
            if let Some((cat, reason)) = detect_sensitive_category(text) {
                return RiskDecision::ConfirmRequired {
                    category: cat,
                    reason: reason.to_owned(),
                };
            }
        }
        LiveDslCommand::Open { target } => {
            if let Some((cat, reason)) = detect_sensitive_category(target) {
                return RiskDecision::ConfirmRequired {
                    category: cat,
                    reason: format!("{reason}（目标「{target}」）"),
                };
            }
        }
        LiveDslCommand::Motor { objective } => {
            if let Some((cat, reason)) = detect_sensitive_category(objective) {
                return RiskDecision::ConfirmRequired {
                    category: cat,
                    reason: format!("{reason}（Motor 目标「{objective}」）"),
                };
            }
        }
        _ => {}
    }

    RiskDecision::Safe
}

fn is_probably_url_or_domain(raw: &str) -> bool {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return true;
    }
    if trimmed.contains(char::is_whitespace) || !trimmed.contains('.') {
        return false;
    }
    let host = trimmed.split('/').next().unwrap_or("");
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    let tld = parts.last().copied().unwrap_or("");
    (2..=12).contains(&tld.len()) && tld.chars().all(|c| c.is_ascii_alphabetic())
}

fn normalize_open_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    }
}

fn dsl_overlay_event(
    device_id: &str,
    display_id: i32,
    cmd: &LiveDslCommand,
    dry_run: bool,
) -> Option<OverlayDrawEvent> {
    let id = format!("ov-{}", Uuid::new_v4().simple());
    let (norm_x, norm_y) = cmd.coords_hint().unwrap_or((0.5, 0.14));
    match cmd {
        LiveDslCommand::Point { x, y, label } => Some(OverlayDrawEvent {
            id,
            device_id: device_id.to_owned(),
            display_id,
            kind: "point".to_owned(),
            x: Some(*x),
            y: Some(*y),
            x2: None,
            y2: None,
            radius: None,
            width: None,
            height: None,
            normalized: is_normalized_pair(*x, *y),
            label: label.clone(),
            color: None,
            ttl_ms: Some(4500),
            dry_run,
        }),
        LiveDslCommand::Circle {
            x,
            y,
            radius,
            label,
        } => Some(OverlayDrawEvent {
            id,
            device_id: device_id.to_owned(),
            display_id,
            kind: "circle".to_owned(),
            x: Some(*x),
            y: Some(*y),
            x2: None,
            y2: None,
            radius: Some(*radius),
            width: None,
            height: None,
            normalized: is_normalized_pair(*x, *y),
            label: label.clone(),
            color: None,
            ttl_ms: Some(4500),
            dry_run,
        }),
        LiveDslCommand::Arrow {
            x1,
            y1,
            x2,
            y2,
            label,
        } => Some(OverlayDrawEvent {
            id,
            device_id: device_id.to_owned(),
            display_id,
            kind: "arrow".to_owned(),
            x: Some(*x1),
            y: Some(*y1),
            x2: Some(*x2),
            y2: Some(*y2),
            radius: None,
            width: None,
            height: None,
            normalized: is_normalized_pair(*x1, *y1) && is_normalized_pair(*x2, *y2),
            label: label.clone(),
            color: None,
            ttl_ms: Some(4500),
            dry_run,
        }),
        LiveDslCommand::Highlight {
            x,
            y,
            width,
            height,
            label,
        } => Some(OverlayDrawEvent {
            id,
            device_id: device_id.to_owned(),
            display_id,
            kind: "highlight".to_owned(),
            x: Some(*x),
            y: Some(*y),
            x2: None,
            y2: None,
            radius: None,
            width: Some(*width),
            height: Some(*height),
            normalized: is_normalized_pair(*x, *y),
            label: label.clone(),
            color: None,
            ttl_ms: Some(4500),
            dry_run,
        }),
        LiveDslCommand::Clear => Some(OverlayDrawEvent {
            id,
            device_id: device_id.to_owned(),
            display_id,
            kind: "clear".to_owned(),
            x: None,
            y: None,
            x2: None,
            y2: None,
            radius: None,
            width: None,
            height: None,
            normalized: true,
            label: String::new(),
            color: None,
            ttl_ms: None,
            dry_run: false,
        }),
        _ if dry_run => Some(OverlayDrawEvent {
            id,
            device_id: device_id.to_owned(),
            display_id,
            kind: "point".to_owned(),
            x: Some(norm_x),
            y: Some(norm_y),
            x2: None,
            y2: None,
            radius: None,
            width: None,
            height: None,
            normalized: cmd.coords_hint().is_none() || is_normalized_pair(norm_x, norm_y),
            label: format!("[演练] {}", cmd.summary_name()),
            color: Some("#f59e0b".to_owned()),
            ttl_ms: Some(3500),
            dry_run: true,
        }),
        _ => None,
    }
}

fn is_normalized_pair(x: f64, y: f64) -> bool {
    (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)
}

fn build_dry_run_preview_overlay(
    device_id: &str,
    display_id: i32,
    cmd: &LiveDslCommand,
    mark: Option<&SomMark>,
) -> OverlayDrawEvent {
    if let Some(m) = mark {
        return OverlayDrawEvent {
            id: format!("dry-{}", Uuid::new_v4().simple()),
            device_id: device_id.to_owned(),
            display_id,
            kind: "highlight".to_owned(),
            x: Some(f64::from(m.x)),
            y: Some(f64::from(m.y)),
            x2: None,
            y2: None,
            radius: None,
            width: Some(f64::from(m.width.max(12))),
            height: Some(f64::from(m.height.max(12))),
            normalized: false,
            label: format!("[演练] #{}: {}", m.id, m.label),
            color: Some("#f59e0b".to_owned()),
            ttl_ms: Some(3500),
            dry_run: true,
        };
    }
    dsl_overlay_event(device_id, display_id, cmd, true).unwrap_or_else(|| OverlayDrawEvent {
        id: format!("dry-{}", Uuid::new_v4().simple()),
        device_id: device_id.to_owned(),
        display_id,
        kind: "point".to_owned(),
        x: Some(0.5),
        y: Some(0.14),
        x2: None,
        y2: None,
        radius: None,
        width: None,
        height: None,
        normalized: true,
        label: format!("[演练] {}", cmd.summary_name()),
        color: Some("#f59e0b".to_owned()),
        ttl_ms: Some(3500),
        dry_run: true,
    })
}

fn command_to_rpc(
    is_phone: bool,
    display_id: i32,
    cmd: &LiveDslCommand,
    mark: Option<&SomMark>,
) -> Result<(String, Value), String> {
    if is_phone {
        let mut p = serde_json::Map::new();
        p.insert("display_id".to_owned(), json!(display_id));
        p.insert("displayId".to_owned(), json!(display_id));
        return match cmd {
            LiveDslCommand::Move { .. } => {
                Err("Android 手机不支持纯悬停 move 操作".to_owned())
            }
            LiveDslCommand::Click { x, y, .. } => {
                p.insert("operation".to_owned(), json!("tap"));
                p.insert("x".to_owned(), json!(*x as i64));
                p.insert("y".to_owned(), json!(*y as i64));
                Ok(("ui.action".to_owned(), Value::Object(p)))
            }
            LiveDslCommand::Double { x, y } => {
                p.insert("operation".to_owned(), json!("tap"));
                p.insert("x".to_owned(), json!(*x as i64));
                p.insert("y".to_owned(), json!(*y as i64));
                Ok(("ui.action".to_owned(), Value::Object(p)))
            }
            LiveDslCommand::Drag { x1, y1, x2, y2 } => {
                p.insert("operation".to_owned(), json!("swipe"));
                p.insert("x1".to_owned(), json!(*x1 as i64));
                p.insert("y1".to_owned(), json!(*y1 as i64));
                p.insert("x2".to_owned(), json!(*x2 as i64));
                p.insert("y2".to_owned(), json!(*y2 as i64));
                Ok(("ui.action".to_owned(), Value::Object(p)))
            }
            LiveDslCommand::Scroll { dx, dy, .. } => {
                // Unified repo-wide scroll convention: dy > 0 = down, dy < 0 = up.
                let dir = if *dy > 0 {
                    "down"
                } else if *dy < 0 {
                    "up"
                } else if *dx < 0 {
                    "left"
                } else {
                    "right"
                };
                p.insert("operation".to_owned(), json!("scroll"));
                p.insert("direction".to_owned(), json!(dir));
                Ok(("ui.action".to_owned(), Value::Object(p)))
            }
            LiveDslCommand::PressMark { .. } | LiveDslCommand::FocusMark { .. } => {
                let m = mark.ok_or_else(|| "未在最近观测缓存中找到该控件编号".to_owned())?;
                p.insert("operation".to_owned(), json!("tap"));
                p.insert("x".to_owned(), json!(m.cx));
                p.insert("y".to_owned(), json!(m.cy));
                p.insert("target".to_owned(), json!(m.label));
                Ok(("ui.action".to_owned(), Value::Object(p)))
            }
            LiveDslCommand::TypeMark { text, .. } => {
                let m = mark.ok_or_else(|| "未在最近观测缓存中找到该控件编号".to_owned())?;
                p.insert("operation".to_owned(), json!("type"));
                p.insert("x".to_owned(), json!(m.cx));
                p.insert("y".to_owned(), json!(m.cy));
                p.insert("text".to_owned(), json!(text));
                p.insert("target".to_owned(), json!(m.label));
                Ok(("ui.action".to_owned(), Value::Object(p)))
            }
            LiveDslCommand::TypeText { text } => {
                p.insert("operation".to_owned(), json!("type"));
                p.insert("text".to_owned(), json!(text));
                Ok(("ui.action".to_owned(), Value::Object(p)))
            }
            LiveDslCommand::Key { key } => {
                p.insert("operation".to_owned(), json!("key"));
                p.insert("key".to_owned(), json!(key));
                Ok(("ui.action".to_owned(), Value::Object(p)))
            }
            LiveDslCommand::Open { target } => {
                if is_probably_url_or_domain(target) {
                    Ok(("url.open".to_owned(), json!({ "url": normalize_open_url(target) })))
                } else {
                    Ok(("app.open".to_owned(), json!({ "app": target })))
                }
            }
            _ => Err("该指令无需远程 RPC".to_owned()),
        };
    }

    match cmd {
        LiveDslCommand::Move { x, y } => Ok((
            "input.action".to_owned(),
            json!({ "kind": "mouse", "action": "move", "x": *x as i64, "y": *y as i64 }),
        )),
        LiveDslCommand::Click { x, y, button } => Ok((
            "input.action".to_owned(),
            json!({ "kind": "mouse", "action": "click", "x": *x as i64, "y": *y as i64, "button": button }),
        )),
        LiveDslCommand::Double { x, y } => Ok((
            "input.action".to_owned(),
            json!({ "kind": "mouse", "action": "double_click", "x": *x as i64, "y": *y as i64 }),
        )),
        LiveDslCommand::Drag { x1, y1, x2, y2 } => Ok((
            "input.action".to_owned(),
            json!({ "kind": "mouse", "action": "drag", "x": *x1 as i64, "y": *y1 as i64, "x2": *x2 as i64, "y2": *y2 as i64 }),
        )),
        LiveDslCommand::Scroll { x, y, dx, dy } => Ok((
            "input.action".to_owned(),
            json!({ "kind": "mouse", "action": "scroll", "x": *x as i64, "y": *y as i64, "dx": dx, "dy": dy }),
        )),
        LiveDslCommand::PressMark { .. } | LiveDslCommand::FocusMark { .. } => {
            let m = mark.ok_or_else(|| "未在最近观测缓存中找到该控件编号".to_owned())?;
            Ok((
                "input.action".to_owned(),
                json!({ "kind": "mouse", "action": "click", "x": m.cx, "y": m.cy, "target": m.label }),
            ))
        }
        LiveDslCommand::TypeMark { text, .. } => {
            let m = mark.ok_or_else(|| "未在最近观测缓存中找到该控件编号".to_owned())?;
            Ok((
                "input.action".to_owned(),
                json!({ "kind": "text", "text": text, "x": m.cx, "y": m.cy, "target": m.label }),
            ))
        }
        LiveDslCommand::TypeText { text } => Ok((
            "input.action".to_owned(),
            json!({ "kind": "text", "text": text }),
        )),
        LiveDslCommand::Key { key } => Ok((
            "input.action".to_owned(),
            json!({
                "kind": if key.contains('+') { "hotkey" } else { "key" },
                "key": key,
            }),
        )),
        LiveDslCommand::Open { target } => {
            if is_probably_url_or_domain(target) {
                Ok((
                    "desktop.open_url".to_owned(),
                    json!({ "url": normalize_open_url(target) }),
                ))
            } else {
                Ok((
                    "desktop.open_app".to_owned(),
                    json!({ "app": target }),
                ))
            }
        }
        _ => Err("该指令无需远程 RPC".to_owned()),
    }
}

fn instant_to_dsl(
    device_id: &str,
    instant: &InstantCommand,
    pointer: Option<(f64, f64)>,
) -> Result<LiveDslCommand, String> {
    let (px, py) = pointer.unwrap_or((960.0, 540.0));
    match instant {
        InstantCommand::Scroll { dx, dy, .. } => {
            record_last_scroll(device_id, *dx, *dy, px, py);
            Ok(LiveDslCommand::Scroll {
                x: px,
                y: py,
                dx: *dx,
                dy: *dy,
            })
        }
        InstantCommand::RepeatScroll { half } => {
            let (dx, dy, lx, ly) = resolve_repeat_scroll(device_id, *half)?;
            let (rx, ry) = pointer.unwrap_or((lx, ly));
            record_last_scroll(device_id, dx, dy, rx, ry);
            Ok(LiveDslCommand::Scroll {
                x: rx,
                y: ry,
                dx,
                dy,
            })
        }
        InstantCommand::Hotkey { key } => Ok(LiveDslCommand::Key { key: key.clone() }),
        InstantCommand::PointerClick { button, double } => {
            if *double {
                Ok(LiveDslCommand::Double { x: px, y: py })
            } else {
                Ok(LiveDslCommand::Click {
                    x: px,
                    y: py,
                    button: (*button).to_owned(),
                })
            }
        }
        InstantCommand::TypeText { text } => Ok(LiveDslCommand::TypeText { text: text.clone() }),
        InstantCommand::OpenTarget { target } => Ok(LiveDslCommand::Open {
            target: target.clone(),
        }),
        InstantCommand::SetMode(_)
        | InstantCommand::EmergencyStop
        | InstantCommand::ClearOverlay => Err("meta_instant".to_owned()),
    }
}

async fn execute_parsed_dsl_command<F, Fut>(
    device_id: &str,
    is_phone: bool,
    display_id: i32,
    source: &str,
    cmd: LiveDslCommand,
    allow_confirm: bool,
    invoke_raw: &mut F,
) -> Result<Value, String>
where
    F: FnMut(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let step_start = Instant::now();
    let arbiter = DeviceTakeoverArbiter::global();
    let snap = arbiter.snapshot(device_id);
    let mode = snap.control_mode;

    let mut resolved_mark = match &cmd {
        LiveDslCommand::PressMark { mark_id }
        | LiveDslCommand::TypeMark { mark_id, .. }
        | LiveDslCommand::FocusMark { mark_id } => lookup_cached_mark(device_id, display_id, *mark_id),
        _ => None,
    };

    if matches!(
        cmd,
        LiveDslCommand::PressMark { .. }
            | LiveDslCommand::TypeMark { .. }
            | LiveDslCommand::FocusMark { .. }
    ) && resolved_mark.is_none()
        && mode != ControlMode::Guide
    {
        return Err("未找到对应的 `#N` 屏幕控件缓存，请先执行一次 `observe` 刷新标注。".to_owned());
    }

    // 3-Tier SOTA Hybrid Resolution for `point_click "description"`:
    //   Tier 1 (<1ms):  Cached native SoM semantic mark
    //   Tier 2a:        External Pointer Lane if configured
    //   Tier 2b (~550ms): Local Qwen3VL-4B Coarse-to-Fine Visual Grounder (Desktop AND Android!)
    //   Tier 3:         OpenSkydive-9B servo motor fallback (Desktop only)
    let cmd = if let LiveDslCommand::PointClick { description } = cmd {
        if mode == ControlMode::Guide {
            return Err("当前处于引导模式（Guide），禁止执行点击操作。".to_owned());
        }
        if let Some(mark) = find_cached_mark_by_label(device_id, display_id, &description) {
            let mark_id = mark.id;
            resolved_mark = Some(mark);
            LiveDslCommand::PressMark { mark_id }
        } else if let (Some(ptr), Some(frame)) = (
            PointerLaneClient::from_env(),
            LiveFrameRing::global().latest_fresh_frame(device_id, display_id, Duration::from_secs(10)),
        ) {
            let (sw, sh) =
                cached_screen_dimensions(device_id, display_id).unwrap_or((frame.width, frame.height));
            let hit = ptr.locate(&description, &frame.jpeg_b64, sw, sh).await?;
            LiveDslCommand::Click {
                x: hit.x,
                y: hit.y,
                button: "left".to_owned(),
            }
        } else {
            let grounder = LocalVisualGrounder::from_env();
            let mut resolved_click: Option<LiveDslCommand> = None;
            if grounder.is_available().await {
                let frame_data = if let Some(frame) = LiveFrameRing::global()
                    .latest_fresh_frame(device_id, display_id, Duration::from_secs(6))
                {
                    let (sw, sh) = cached_screen_dimensions(device_id, display_id)
                        .unwrap_or((frame.width, frame.height));
                    Some((frame.jpeg_bytes, sw, sh))
                } else {
                    let mut cap_p = json!({ "max_edge": 1280, "maxEdge": 1280, "quality": 80 });
                    if is_phone {
                        cap_p["displayId"] = json!(display_id);
                        cap_p["display_id"] = json!(display_id);
                    }
                    invoke_raw("screen.capture".to_owned(), cap_p)
                        .await
                        .ok()
                        .and_then(|val| extract_image_from_capture(&val).ok())
                };
                if let Some((raw_bytes, sw, sh)) = frame_data {
                    if let Ok(hit) = grounder
                        .locate_bytes(&description, &raw_bytes, sw, sh, true)
                        .await
                    {
                        resolved_click = Some(LiveDslCommand::Click {
                            x: hit.x,
                            y: hit.y,
                            button: "left".to_owned(),
                        });
                    }
                }
            }
            if let Some(click_cmd) = resolved_click {
                click_cmd
            } else if !is_phone && LocalMotorClient::from_env().health().await.healthy {
                LiveDslCommand::Motor {
                    objective: format!("Click {description}"),
                }
            } else {
                return Err(format!(
                    "未能在语义控件或本地视觉定位中找到「{description}」"
                ));
            }
        }
    } else {
        cmd
    };

    let summary = cmd.summary_name();

    let gate_start = Instant::now();
    let target_label = resolved_mark.as_ref().map(|m| m.label.as_str());
    let has_virtual = display_id > 0
        || arbiter.has_virtual_screen(device_id)
        || (device_id == "local" && astmora_control::active_virtual_display_rect().is_some());
    let risk = assess_command_risk_with_virtual(mode, display_id, has_virtual, &cmd, target_label);
    let gate_ms = gate_start.elapsed().as_millis() as u64;

    match risk {
        RiskDecision::Blocked { reason } => {
            LiveMetricsStore::global().record(SixClocksRecord {
                id: format!("clk-{}", Uuid::new_v4().simple()),
                timestamp: Utc::now().to_rfc3339(),
                device_id: device_id.to_owned(),
                source: source.to_owned(),
                mode: mode.as_str().to_owned(),
                command: summary,
                observe_ms: 0,
                transport_ms: 0,
                infer_ms: 0,
                gate_ms,
                dispatch_ms: 0,
                feedback_ms: 0,
                total_ms: step_start.elapsed().as_millis() as u64,
                ok: false,
                detail: reason.clone(),
            });
            Err(reason)
        }
        RiskDecision::DryRunPreview => {
            let overlay = build_dry_run_preview_overlay(
                device_id,
                display_id,
                &cmd,
                resolved_mark.as_ref(),
            );
            arbiter.emit_overlay(overlay.clone());
            let total_ms = step_start.elapsed().as_millis() as u64;
            LiveMetricsStore::global().record(SixClocksRecord {
                id: format!("clk-{}", Uuid::new_v4().simple()),
                timestamp: Utc::now().to_rfc3339(),
                device_id: device_id.to_owned(),
                source: source.to_owned(),
                mode: mode.as_str().to_owned(),
                command: summary,
                observe_ms: 0,
                transport_ms: 0,
                infer_ms: 0,
                gate_ms,
                dispatch_ms: 0,
                feedback_ms: 0,
                total_ms,
                ok: true,
                detail: "dry_run_preview".to_owned(),
            });
            Ok(json!({
                "ok": true,
                "dry_run": true,
                "previewed": true,
                "overlay": overlay,
                "total_ms": total_ms,
            }))
        }
        RiskDecision::ConfirmRequired { category, reason } => {
            if !allow_confirm {
                return Err(format!("confirm_required ({category}): {reason}"));
            }
            let coords = resolved_mark
                .as_ref()
                .map(|m| (f64::from(m.cx), f64::from(m.cy)))
                .or_else(|| cmd.coords_hint());
            let req = ConfirmRequest {
                confirm_id: format!("cfm-{}", Uuid::new_v4().simple()),
                device_id: device_id.to_owned(),
                display_id,
                category: category.to_owned(),
                summary: reason.clone(),
                command: summary.clone(),
                timeout_secs: DEFAULT_CONFIRM_TIMEOUT_SECS,
                expires_at_ms: Utc::now().timestamp_millis()
                    + (DEFAULT_CONFIRM_TIMEOUT_SECS as i64) * 1000,
                x: coords.map(|c| c.0),
                y: coords.map(|c| c.1),
            };
            let approved = LiveConfirmBroker::global().request_confirmation(req).await;
            if !approved {
                let err_msg = format!("操作被拒绝或超时未确认：{reason}");
                LiveMetricsStore::global().record(SixClocksRecord {
                    id: format!("clk-{}", Uuid::new_v4().simple()),
                    timestamp: Utc::now().to_rfc3339(),
                    device_id: device_id.to_owned(),
                    source: source.to_owned(),
                    mode: mode.as_str().to_owned(),
                    command: summary,
                    observe_ms: 0,
                    transport_ms: 0,
                    infer_ms: 0,
                    gate_ms: step_start.elapsed().as_millis() as u64,
                    dispatch_ms: 0,
                    feedback_ms: 0,
                    total_ms: step_start.elapsed().as_millis() as u64,
                    ok: false,
                    detail: "confirm_denied_or_timeout".to_owned(),
                });
                return Err(err_msg);
            }
            dispatch_verified_command(
                device_id,
                is_phone,
                display_id,
                source,
                mode,
                cmd,
                resolved_mark.as_ref(),
                step_start,
                gate_ms,
                invoke_raw,
            )
            .await
        }
        RiskDecision::Safe => {
            dispatch_verified_command(
                device_id,
                is_phone,
                display_id,
                source,
                mode,
                cmd,
                resolved_mark.as_ref(),
                step_start,
                gate_ms,
                invoke_raw,
            )
            .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_verified_command<F, Fut>(
    device_id: &str,
    is_phone: bool,
    display_id: i32,
    source: &str,
    mode: ControlMode,
    cmd: LiveDslCommand,
    resolved_mark: Option<&SomMark>,
    step_start: Instant,
    gate_ms: u64,
    invoke_raw: &mut F,
) -> Result<Value, String>
where
    F: FnMut(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let arbiter = DeviceTakeoverArbiter::global();
    let summary = cmd.summary_name();

    if let Some(overlay) = dsl_overlay_event(device_id, display_id, &cmd, false) {
        arbiter.emit_overlay(overlay.clone());
        let total_ms = step_start.elapsed().as_millis() as u64;
        LiveMetricsStore::global().record(SixClocksRecord {
            id: format!("clk-{}", Uuid::new_v4().simple()),
            timestamp: Utc::now().to_rfc3339(),
            device_id: device_id.to_owned(),
            source: source.to_owned(),
            mode: mode.as_str().to_owned(),
            command: summary,
            observe_ms: 0,
            transport_ms: 0,
            infer_ms: 0,
            gate_ms,
            dispatch_ms: total_ms.saturating_sub(gate_ms),
            feedback_ms: 0,
            total_ms,
            ok: true,
            detail: format!("overlay:{}", overlay.kind),
        });
        return Ok(json!({ "ok": true, "overlay": overlay, "total_ms": total_ms }));
    }

    match &cmd {
        LiveDslCommand::Wait { ms } => {
            tokio::time::sleep(Duration::from_millis(*ms)).await;
            let total_ms = step_start.elapsed().as_millis() as u64;
            return Ok(json!({ "ok": true, "waited_ms": ms, "total_ms": total_ms }));
        }
        LiveDslCommand::Say { text } => {
            return Ok(json!({ "ok": true, "say": text }));
        }
        LiveDslCommand::Done { summary: msg } => {
            return Ok(json!({ "ok": true, "done": msg }));
        }
        LiveDslCommand::Motor { objective } => {
            if is_phone {
                return Err("本地视觉 Motor 目前仅支持桌面设备".to_owned());
            }
            let client = LocalMotorClient::from_env();
            let opts = MotorRunOptions {
                objective: objective.clone(),
                hint: None,
                display: None,
                display_id,
                max_steps: 6,
                max_seconds: 12,
                action_only: false,
                slice_ms: 33,
                draw_cursor: true,
                fovea_zoom: true,
                pointer_x: None,
                pointer_y: None,
            };
            let report = run_motor_episode(&client, device_id, opts, None, |act, params| {
                invoke_raw(act, params)
            })
            .await?;
            return serde_json::to_value(report).map_err(|e| e.to_string());
        }
        _ => {}
    }

    if let LiveDslCommand::Scroll { x, y, dx, dy } = &cmd {
        record_last_scroll(device_id, *dx, *dy, *x, *y);
    }

    // Tier 1 Semantic-First execution for desktop SoM marks (`#N`) across BOTH Background and Drive
    // modes, passing `id` (native AT-SPI2 / UIA / AX path) + `target`, with automatic resilient
    // fallback to verified coordinate `input.action` if the widget lacks native accessibility actions.
    let semantic_attempt: Option<Value> = if !is_phone {
        match (&cmd, resolved_mark) {
            (LiveDslCommand::PressMark { .. }, Some(m))
                if m.native_id.is_some() || !m.label.trim().is_empty() =>
            {
                let mut sp = json!({ "operation": "click" });
                if let Some(ref nid) = m.native_id {
                    sp["id"] = json!(nid);
                }
                if !m.label.trim().is_empty() {
                    sp["target"] = json!(m.label);
                }
                Some(sp)
            }
            (LiveDslCommand::FocusMark { .. }, Some(m))
                if m.native_id.is_some() || !m.label.trim().is_empty() =>
            {
                let mut sp = json!({ "operation": "focus" });
                if let Some(ref nid) = m.native_id {
                    sp["id"] = json!(nid);
                }
                if !m.label.trim().is_empty() {
                    sp["target"] = json!(m.label);
                }
                Some(sp)
            }
            (LiveDslCommand::TypeMark { text, .. }, Some(m))
                if m.native_id.is_some() || !m.label.trim().is_empty() =>
            {
                let mut sp = json!({ "operation": "type", "text": text });
                if let Some(ref nid) = m.native_id {
                    sp["id"] = json!(nid);
                }
                if !m.label.trim().is_empty() {
                    sp["target"] = json!(m.label);
                }
                Some(sp)
            }
            _ => None,
        }
    } else {
        None
    };

    let (mut rpc_action, rpc_params) = command_to_rpc(is_phone, display_id, &cmd, resolved_mark)?;

    if let Err(err) = arbiter.check_ai_action_allowed(device_id, &rpc_action) {
        return Err(err);
    }

    let dispatch_start = Instant::now();
    if let Some(gesture) = build_ai_gesture_event(device_id, display_id, &rpc_action, &rpc_params) {
        arbiter.emit_gesture(gesture);
    }

    let mut result: Option<Result<Value, String>> = None;
    if let Some(sp) = semantic_attempt {
        if let Ok(sem_res) = invoke_raw("desktop.ui_action".to_owned(), sp).await {
            let sem_ok = sem_res.get("ok").and_then(Value::as_bool) != Some(false)
                && sem_res.get("verified").and_then(Value::as_bool) != Some(false);
            if sem_ok {
                rpc_action = "desktop.ui_action".to_owned();
                result = Some(Ok(sem_res));
            }
        }
    }
    let result = match result {
        Some(r) => r,
        None => {
            // Desktop TypeMark fallback: click target center to focus before typing text.
            if !is_phone && matches!(cmd, LiveDslCommand::TypeMark { .. }) {
                if let Some(m) = resolved_mark {
                    let _ = invoke_raw(
                        "input.action".to_owned(),
                        json!({ "kind": "mouse", "action": "click", "x": m.cx, "y": m.cy }),
                    )
                    .await;
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
            }
            invoke_raw(rpc_action.clone(), rpc_params).await
        }
    };
    let dispatch_ms = dispatch_start.elapsed().as_millis() as u64;
    let total_ms = step_start.elapsed().as_millis() as u64;

    match result {
        Ok(res) => {
            arbiter.record_ai_activity(device_id, &rpc_action, display_id);
            LiveFrameRing::global().notify_action_burst(
                device_id,
                display_id,
                Duration::from_secs(2),
            );
            record_trajectory_step(device_id, &cmd, resolved_mark);
            LiveMetricsStore::global().record(SixClocksRecord {
                id: format!("clk-{}", Uuid::new_v4().simple()),
                timestamp: Utc::now().to_rfc3339(),
                device_id: device_id.to_owned(),
                source: source.to_owned(),
                mode: mode.as_str().to_owned(),
                command: summary,
                observe_ms: 0,
                transport_ms: 0,
                infer_ms: 0,
                gate_ms,
                dispatch_ms,
                feedback_ms: 0,
                total_ms,
                ok: true,
                detail: rpc_action,
            });
            Ok(json!({
                "ok": true,
                "result": res,
                "total_ms": total_ms,
            }))
        }
        Err(err) => {
            LiveMetricsStore::global().record(SixClocksRecord {
                id: format!("clk-{}", Uuid::new_v4().simple()),
                timestamp: Utc::now().to_rfc3339(),
                device_id: device_id.to_owned(),
                source: source.to_owned(),
                mode: mode.as_str().to_owned(),
                command: summary,
                observe_ms: 0,
                transport_ms: 0,
                infer_ms: 0,
                gate_ms,
                dispatch_ms,
                feedback_ms: 0,
                total_ms,
                ok: false,
                detail: err.clone(),
            });
            Err(err)
        }
    }
}

/// Parses and executes a single Live DSL line against the target device.
pub async fn execute_live_dsl_line<F, Fut>(
    device_id: &str,
    is_phone: bool,
    display_id: i32,
    line: &str,
    allow_confirm: bool,
    invoke_raw: &mut F,
) -> Result<Value, String>
where
    F: FnMut(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let Some(cmd) = parse_dsl_line(line)? else {
        return Ok(json!({ "ok": true, "skipped": true }));
    };
    execute_parsed_dsl_command(
        device_id,
        is_phone,
        display_id,
        "dsl",
        cmd,
        allow_confirm,
        invoke_raw,
    )
    .await
}

/// Executes free-form text or multi-line DSL: tries 0ms instant commands first, else parses DSL lines.
pub async fn execute_live_input<F, Fut>(
    device_id: &str,
    is_phone: bool,
    display_id: i32,
    text: &str,
    pointer: Option<(f64, f64)>,
    allow_confirm: bool,
    mut invoke_raw: F,
) -> Result<Value, String>
where
    F: FnMut(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let started = Instant::now();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("指令内容为空".to_owned());
    }

    if let Some(instant) = parse_instant_command(trimmed) {
        let arbiter = DeviceTakeoverArbiter::global();
        match &instant {
            InstantCommand::SetMode(mode) => {
                let snap = arbiter.set_control_mode(device_id, *mode);
                let total_ms = started.elapsed().as_millis() as u64;
                LiveMetricsStore::global().record(SixClocksRecord {
                    id: format!("clk-{}", Uuid::new_v4().simple()),
                    timestamp: Utc::now().to_rfc3339(),
                    device_id: device_id.to_owned(),
                    source: "instant".to_owned(),
                    mode: mode.as_str().to_owned(),
                    command: format!("set_mode:{}", mode.as_str()),
                    observe_ms: 0,
                    transport_ms: 0,
                    infer_ms: 0,
                    gate_ms: 0,
                    dispatch_ms: total_ms,
                    feedback_ms: 0,
                    total_ms,
                    ok: true,
                    detail: "mode_switched".to_owned(),
                });
                return Ok(json!({
                    "ok": true,
                    "matched": true,
                    "source": "instant",
                    "mode": mode.as_str(),
                    "controlState": snap.to_control_state_json(),
                    "steps": [{ "kind": "set_mode", "mode": mode.as_str(), "ok": true }],
                    "clocks": { "total_ms": total_ms },
                }));
            }
            InstantCommand::EmergencyStop => {
                let cancelled =
                    LiveConfirmBroker::global().cancel_all(Some(device_id), "瞬时急停指令");
                let stopped =
                    arbiter.emergency_stop(Some(device_id), Some("语音/指令触发急停".to_owned()));
                if !is_phone {
                    let _ = invoke_raw(
                        "desktop.control".to_owned(),
                        json!({ "mode": "release_inputs" }),
                    )
                    .await;
                }
                let total_ms = started.elapsed().as_millis() as u64;
                let snap = stopped
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| arbiter.snapshot(device_id));
                return Ok(json!({
                    "ok": true,
                    "matched": true,
                    "source": "instant",
                    "mode": snap.control_mode.as_str(),
                    "cancelled_confirms": cancelled,
                    "controlState": snap.to_control_state_json(),
                    "steps": [{ "kind": "emergency_stop", "ok": true }],
                    "clocks": { "total_ms": total_ms },
                }));
            }
            InstantCommand::ClearOverlay => {
                let clear_cmd = LiveDslCommand::Clear;
                let step = execute_parsed_dsl_command(
                    device_id,
                    is_phone,
                    display_id,
                    "instant",
                    clear_cmd,
                    allow_confirm,
                    &mut invoke_raw,
                )
                .await?;
                let snap = arbiter.snapshot(device_id);
                let total_ms = started.elapsed().as_millis() as u64;
                return Ok(json!({
                    "ok": true,
                    "matched": true,
                    "source": "instant",
                    "mode": snap.control_mode.as_str(),
                    "steps": [step],
                    "clocks": { "total_ms": total_ms },
                }));
            }
            _ => {
                let dsl_cmd = instant_to_dsl(device_id, &instant, pointer)?;
                let step = execute_parsed_dsl_command(
                    device_id,
                    is_phone,
                    display_id,
                    "instant",
                    dsl_cmd,
                    allow_confirm,
                    &mut invoke_raw,
                )
                .await?;
                let snap = arbiter.snapshot(device_id);
                let total_ms = started.elapsed().as_millis() as u64;
                return Ok(json!({
                    "ok": true,
                    "matched": true,
                    "source": "instant",
                    "mode": snap.control_mode.as_str(),
                    "steps": [step],
                    "clocks": { "total_ms": total_ms },
                }));
            }
        }
    }

    let mut buffer = StreamingLineBuffer::new();
    let mut lines = buffer.push_chunk(trimmed);
    if let Some(last) = buffer.finish() {
        lines.push(last);
    }

    let mut steps = Vec::new();
    for line in lines {
        let Some(cmd) = parse_dsl_line(&line)? else {
            continue;
        };
        let step_res = execute_parsed_dsl_command(
            device_id,
            is_phone,
            display_id,
            "dsl",
            cmd,
            allow_confirm,
            &mut invoke_raw,
        )
        .await?;
        steps.push(step_res);
    }

    if steps.is_empty() {
        return Err("未能识别的 Live 指令".to_owned());
    }

    let snap = DeviceTakeoverArbiter::global().snapshot(device_id);
    let total_ms = started.elapsed().as_millis() as u64;
    Ok(json!({
        "ok": true,
        "matched": true,
        "source": "dsl",
        "mode": snap.control_mode.as_str(),
        "steps": steps,
        "clocks": { "total_ms": total_ms },
    }))
}

fn record_trajectory_step(device_id: &str, cmd: &LiveDslCommand, mark: Option<&SomMark>) {
    let step = match cmd {
        LiveDslCommand::Click { x, y, .. } => Some(LiveTrajectoryStep {
            op: "click".to_owned(),
            target: None,
            x: Some(*x as i64),
            y: Some(*y as i64),
            text: None,
            key: None,
            url: None,
            recorded_at: Utc::now().to_rfc3339(),
        }),
        LiveDslCommand::Double { x, y } => Some(LiveTrajectoryStep {
            op: "double_click".to_owned(),
            target: None,
            x: Some(*x as i64),
            y: Some(*y as i64),
            text: None,
            key: None,
            url: None,
            recorded_at: Utc::now().to_rfc3339(),
        }),
        LiveDslCommand::PressMark { .. } | LiveDslCommand::FocusMark { .. } => {
            mark.map(|m| LiveTrajectoryStep {
                op: "click".to_owned(),
                target: Some(m.label.clone()),
                x: Some(i64::from(m.cx)),
                y: Some(i64::from(m.cy)),
                text: None,
                key: None,
                url: None,
                recorded_at: Utc::now().to_rfc3339(),
            })
        }
        LiveDslCommand::TypeMark { text, .. } => mark.map(|m| LiveTrajectoryStep {
            op: "type".to_owned(),
            target: Some(m.label.clone()),
            x: Some(i64::from(m.cx)),
            y: Some(i64::from(m.cy)),
            text: Some(text.clone()),
            key: None,
            url: None,
            recorded_at: Utc::now().to_rfc3339(),
        }),
        LiveDslCommand::TypeText { text } => Some(LiveTrajectoryStep {
            op: "type".to_owned(),
            target: None,
            x: None,
            y: None,
            text: Some(text.clone()),
            key: None,
            url: None,
            recorded_at: Utc::now().to_rfc3339(),
        }),
        LiveDslCommand::Key { key } => Some(LiveTrajectoryStep {
            op: if key.contains('+') { "hotkey" } else { "key" }.to_owned(),
            target: None,
            x: None,
            y: None,
            text: None,
            key: Some(key.clone()),
            url: None,
            recorded_at: Utc::now().to_rfc3339(),
        }),
        LiveDslCommand::Open { target } => Some(LiveTrajectoryStep {
            op: if is_probably_url_or_domain(target) {
                "open_url"
            } else {
                "app_open"
            }
            .to_owned(),
            target: None,
            x: None,
            y: None,
            text: None,
            key: None,
            url: Some(target.clone()),
            recorded_at: Utc::now().to_rfc3339(),
        }),
        _ => None,
    };
    if let Some(s) = step {
        LiveTrajectoryRecorder::global().record_step(device_id, s);
    }
}

/// Parses an `OverlayDrawEvent` from tool/HTTP/WS JSON parameters.
pub fn overlay_event_from_params(
    device_id: &str,
    params: &Value,
    dry_run: bool,
) -> Result<OverlayDrawEvent, String> {
    let kind = params
        .get("kind")
        .or_else(|| params.get("op"))
        .and_then(Value::as_str)
        .unwrap_or("point")
        .trim()
        .to_ascii_lowercase();
    if !matches!(
        kind.as_str(),
        "point" | "circle" | "arrow" | "highlight" | "clear"
    ) {
        return Err(format!(
            "不支持的 overlay kind `{kind}`（可选：point / circle / arrow / highlight / clear）"
        ));
    }
    let display_id = params
        .get("display_id")
        .or_else(|| params.get("displayId"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0) as i32;
    let num = |keys: &[&str]| -> Option<f64> {
        for k in keys {
            if let Some(v) = params.get(*k).and_then(Value::as_f64) {
                if v.is_finite() {
                    return Some(v);
                }
            }
        }
        None
    };
    let x = num(&["x", "x1"]);
    let y = num(&["y", "y1"]);
    let x2 = num(&["x2"]);
    let y2 = num(&["y2"]);
    let radius = num(&["radius", "r"]).filter(|v| *v > 0.0);
    let width = num(&["width", "w"]).filter(|v| *v > 0.0);
    let height = num(&["height", "h"]).filter(|v| *v > 0.0);
    let normalized = params
        .get("normalized")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| match (x, y) {
            (Some(px), Some(py)) => is_normalized_pair(px, py),
            _ => true,
        });
    let label = params
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let color = params
        .get("color")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let ttl_ms = params
        .get("ttl_ms")
        .or_else(|| params.get("ttlMs"))
        .and_then(Value::as_u64)
        .or_else(|| if kind == "clear" { None } else { Some(4500) });

    Ok(OverlayDrawEvent {
        id: format!("ov-{}", Uuid::new_v4().simple()),
        device_id: device_id.to_owned(),
        display_id,
        kind,
        x,
        y,
        x2,
        y2,
        radius,
        width,
        height,
        normalized,
        label,
        color,
        ttl_ms,
        dry_run,
    })
}

/// Builds a `[演练]` preview overlay when an arbitrary mutating RPC is intercepted in DryRun mode.
pub fn preview_overlay_for_rpc(
    device_id: &str,
    display_id: i32,
    rpc_action: &str,
    params: &Value,
) -> OverlayDrawEvent {
    let x = params
        .get("x")
        .or_else(|| params.get("x1"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());
    let y = params
        .get("y")
        .or_else(|| params.get("y1"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());
    let x2 = params
        .get("x2")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());
    let y2 = params
        .get("y2")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());
    let (px, py, normalized) = match (x, y) {
        (Some(vx), Some(vy)) => (vx, vy, is_normalized_pair(vx, vy)),
        _ => (0.5, 0.14, true),
    };
    let kind = if x2.is_some() && y2.is_some() {
        "arrow".to_owned()
    } else {
        "point".to_owned()
    };
    let target_hint = params
        .get("target")
        .or_else(|| params.get("key"))
        .or_else(|| params.get("text"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!(": {}", s.chars().take(18).collect::<String>()))
        .unwrap_or_default();

    OverlayDrawEvent {
        id: format!("dry-{}", Uuid::new_v4().simple()),
        device_id: device_id.to_owned(),
        display_id,
        kind,
        x: Some(px),
        y: Some(py),
        x2,
        y2,
        radius: None,
        width: None,
        height: None,
        normalized,
        label: format!("[演练] {rpc_action}{target_hint}"),
        color: Some("#f59e0b".to_owned()),
        ttl_ms: Some(3500),
        dry_run: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn bilingual_instant_commands_and_repeat_scroll_work() {
        assert_eq!(
            parse_instant_command("scroll down 3."),
            Some(InstantCommand::Scroll {
                dx: 0,
                dy: 3,
                direction: "down"
            })
        );
        assert_eq!(
            parse_instant_command("向下滚一点！"),
            Some(InstantCommand::Scroll {
                dx: 0,
                dy: 2,
                direction: "down"
            })
        );
        assert_eq!(
            parse_instant_command("向上滚 4"),
            Some(InstantCommand::Scroll {
                dx: 0,
                dy: -4,
                direction: "up"
            })
        );
        // Verify phone scroll RPC agrees with repo-wide `dy > 0 = down` convention.
        let (phone_act, phone_p) = command_to_rpc(
            true,
            0,
            &LiveDslCommand::Scroll {
                x: 500.0,
                y: 500.0,
                dx: 0,
                dy: 3,
            },
            None,
        )
        .unwrap();
        assert_eq!(phone_act, "ui.action");
        assert_eq!(phone_p["direction"], "down");
        let (_, phone_up) = command_to_rpc(
            true,
            0,
            &LiveDslCommand::Scroll {
                x: 500.0,
                y: 500.0,
                dx: 0,
                dy: -3,
            },
            None,
        )
        .unwrap();
        assert_eq!(phone_up["direction"], "up");
        assert_eq!(
            parse_instant_command("下一个标签"),
            Some(InstantCommand::Hotkey {
                key: "ctrl+tab".to_owned()
            })
        );
        assert_eq!(
            parse_instant_command("Open github.com."),
            Some(InstantCommand::OpenTarget {
                target: "github.com".to_owned()
            })
        );
        assert_eq!(
            parse_instant_command("打开百度"),
            Some(InstantCommand::OpenTarget {
                target: "https://www.baidu.com".to_owned()
            })
        );
        assert_eq!(
            parse_instant_command("浏览器打开百度"),
            Some(InstantCommand::OpenTarget {
                target: "https://www.baidu.com".to_owned()
            })
        );
        assert_eq!(
            parse_instant_command("浏览器打开百度 搜索qq"),
            Some(InstantCommand::OpenTarget {
                target: "https://www.baidu.com/s?wd=qq".to_owned()
            })
        );
        assert_eq!(
            parse_instant_command("B站搜rust"),
            Some(InstantCommand::OpenTarget {
                target: "https://search.bilibili.com/all?keyword=rust".to_owned()
            })
        );
        assert_eq!(
            parse_instant_command("引导模式"),
            Some(InstantCommand::SetMode(ControlMode::Guide))
        );
        assert_eq!(
            parse_instant_command("再来一次"),
            Some(InstantCommand::RepeatScroll { half: false })
        );
        assert_eq!(
            parse_instant_command("a little more"),
            Some(InstantCommand::RepeatScroll { half: true })
        );

        let dev = "test-repeat-scroll-dev";
        record_last_scroll(dev, 0, -6, 300.0, 400.0);
        assert_eq!(resolve_repeat_scroll(dev, false).unwrap(), (0, -6, 300.0, 400.0));
        assert_eq!(resolve_repeat_scroll(dev, true).unwrap(), (0, -3, 300.0, 400.0));
    }

    #[test]
    fn streaming_line_buffer_and_dsl_parsing_work() {
        let mut buf = StreamingLineBuffer::new();
        assert!(buf.push_chunk("press #1").is_empty());
        let out = buf.push_chunk("2\npoint 500 300 \"点击这里\"\npart");
        assert_eq!(out, vec!["press #12", "point 500 300 \"点击这里\""]);
        assert_eq!(buf.finish().as_deref(), Some("part"));

        assert_eq!(
            parse_dsl_line("press #12").unwrap(),
            Some(LiveDslCommand::PressMark { mark_id: 12 })
        );
        assert_eq!(
            parse_dsl_line("type #5 \"hello \\\"world\\\"\"").unwrap(),
            Some(LiveDslCommand::TypeMark {
                mark_id: 5,
                text: "hello \"world\"".to_owned()
            })
        );
        assert_eq!(
            parse_dsl_line("arrow 100 100 400 300 \"看这里\"").unwrap(),
            Some(LiveDslCommand::Arrow {
                x1: 100.0,
                y1: 100.0,
                x2: 400.0,
                y2: 300.0,
                label: "看这里".to_owned()
            })
        );
        assert_eq!(
            parse_dsl_line("`open “https://www.baidu.com”`").unwrap(),
            Some(LiveDslCommand::Open {
                target: "https://www.baidu.com".to_owned()
            })
        );
        assert_eq!(parse_dsl_line("# comment only").unwrap(), None);
    }

    #[test]
    fn safety_gate_enforces_four_modes_and_sensitive_confirmations() {
        let click = LiveDslCommand::Click {
            x: 100.0,
            y: 200.0,
            button: "left".to_owned(),
        };
        let point = LiveDslCommand::Point {
            x: 100.0,
            y: 200.0,
            label: "提示".to_owned(),
        };
        let mark_press = LiveDslCommand::PressMark { mark_id: 3 };

        // Guide: hard-blocks clicks, allows drawings
        assert!(matches!(
            assess_command_risk(ControlMode::Guide, 0, &click, None),
            RiskDecision::Blocked { .. }
        ));
        assert_eq!(
            assess_command_risk(ControlMode::Guide, 0, &point, None),
            RiskDecision::Safe
        );

        // DryRun: previews mutating actions
        assert_eq!(
            assess_command_risk(ControlMode::DryRun, 0, &click, None),
            RiskDecision::DryRunPreview
        );

        // Background: blocks foreground raw coordinates, allows #N or virtual display
        assert!(matches!(
            assess_command_risk(ControlMode::Background, 0, &click, None),
            RiskDecision::Blocked { .. }
        ));
        assert_eq!(
            assess_command_risk(ControlMode::Background, 2, &click, None),
            RiskDecision::Safe
        );
        assert_eq!(
            assess_command_risk(ControlMode::Background, 0, &mark_press, Some("搜索")),
            RiskDecision::Safe
        );

        // Drive & sensitive actions require Confirm Pill
        let quit = LiveDslCommand::Key {
            key: "ctrl+q".to_owned(),
        };
        assert!(matches!(
            assess_command_risk(ControlMode::Drive, 0, &quit, None),
            RiskDecision::ConfirmRequired {
                category: "destructive",
                ..
            }
        ));
        let pay_click = LiveDslCommand::PressMark { mark_id: 8 };
        assert!(matches!(
            assess_command_risk(ControlMode::Drive, 0, &pay_click, Some("确认支付")),
            RiskDecision::ConfirmRequired {
                category: "payment",
                ..
            }
        ));
        let del_text = LiveDslCommand::TypeText {
            text: "删除全部文件".to_owned(),
        };
        assert!(matches!(
            assess_command_risk(ControlMode::Drive, 0, &del_text, None),
            RiskDecision::ConfirmRequired {
                category: "destructive",
                ..
            }
        ));
    }

    #[tokio::test]
    async fn confirm_broker_supports_approve_deny_timeout_and_cancel_all() {
        let broker = Arc::new(LiveConfirmBroker::new());

        // Approve
        let b1 = Arc::clone(&broker);
        let h1 = tokio::spawn(async move {
            b1.request_confirmation(ConfirmRequest {
                confirm_id: "c-approve".to_owned(),
                device_id: "dev1".to_owned(),
                display_id: 0,
                category: "payment".to_owned(),
                summary: "确认付款".to_owned(),
                command: "press #1".to_owned(),
                timeout_secs: 5,
                expires_at_ms: 0,
                x: None,
                y: None,
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(broker.list_pending(Some("dev1")).len(), 1);
        broker.resolve("c-approve", true, "ok").unwrap();
        assert!(h1.await.unwrap());

        // Deny
        let b2 = Arc::clone(&broker);
        let h2 = tokio::spawn(async move {
            b2.request_confirmation(ConfirmRequest {
                confirm_id: "c-deny".to_owned(),
                device_id: "dev1".to_owned(),
                display_id: 0,
                category: "destructive".to_owned(),
                summary: "删除".to_owned(),
                command: "key ctrl+q".to_owned(),
                timeout_secs: 5,
                expires_at_ms: 0,
                x: None,
                y: None,
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        broker.resolve("c-deny", false, "no").unwrap();
        assert!(!h2.await.unwrap());

        // Timeout fail-closed
        let timed_out = broker
            .request_confirmation(ConfirmRequest {
                confirm_id: "c-timeout".to_owned(),
                device_id: "dev1".to_owned(),
                display_id: 0,
                category: "outbound".to_owned(),
                summary: "发送".to_owned(),
                command: "press #2".to_owned(),
                timeout_secs: 1,
                expires_at_ms: 0,
                x: None,
                y: None,
            })
            .await;
        assert!(!timed_out);
        assert!(broker.list_pending(None).is_empty());

        // cancel_all
        let b3 = Arc::clone(&broker);
        let h3 = tokio::spawn(async move {
            b3.request_confirmation(ConfirmRequest {
                confirm_id: "c-cancel".to_owned(),
                device_id: "dev-x".to_owned(),
                display_id: 0,
                category: "payment".to_owned(),
                summary: "pay".to_owned(),
                command: "click 1 1".to_owned(),
                timeout_secs: 10,
                expires_at_ms: 0,
                x: None,
                y: None,
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(broker.cancel_all(Some("dev-x"), "stop"), 1);
        assert!(!h3.await.unwrap());
    }

    #[test]
    fn six_clocks_summary_computes_percentiles_accurately() {
        let store = LiveMetricsStore::new();
        for (i, (src, ms, ok)) in [
            ("instant", 10u64, true),
            ("instant", 20, true),
            ("instant", 30, true),
            ("dsl", 100, true),
            ("dsl", 200, false),
        ]
        .into_iter()
        .enumerate()
        {
            store.record(SixClocksRecord {
                id: format!("r-{i}"),
                timestamp: "2026-12-18T00:00:00Z".to_owned(),
                device_id: "dev-m".to_owned(),
                source: src.to_owned(),
                mode: "drive".to_owned(),
                command: "cmd".to_owned(),
                observe_ms: 0,
                transport_ms: 0,
                infer_ms: 0,
                gate_ms: 1,
                dispatch_ms: ms,
                feedback_ms: 0,
                total_ms: ms,
                ok,
                detail: "ok".to_owned(),
            });
        }
        let s = store.summary(Some("dev-m"));
        assert_eq!(s["count"], 5);
        assert_eq!(s["p50_total_ms"], 30);
        assert_eq!(s["p95_total_ms"], 200);
        assert_eq!(s["instant_p50_ms"], 20);
        assert!((s["success_rate"].as_f64().unwrap() - 0.8).abs() < 1e-6);
    }

    #[test]
    fn background_mode_allows_raw_clicks_on_virtual_display() {
        let click = LiveDslCommand::Click {
            x: 120.0,
            y: 240.0,
            button: "left".to_owned(),
        };
        assert!(matches!(
            assess_command_risk_with_virtual(ControlMode::Background, 0, false, &click, None),
            RiskDecision::Blocked { .. }
        ));
        assert!(matches!(
            assess_command_risk_with_virtual(ControlMode::Background, 0, true, &click, None),
            RiskDecision::Safe
        ));
    }
}
