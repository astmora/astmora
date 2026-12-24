use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, OnceLock},
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::broadcast;

const AUTO_TAKEOVER_AI_WINDOW_MS: i64 = 120_000;
const MAX_ACTIVE_OVERLAYS_PER_DEVICE: usize = 24;

/// Operating mode for live device control & human-in-the-loop safety.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ControlMode {
    DryRun,
    Background,
    #[default]
    Drive,
    Guide,
}

impl ControlMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dry_run" | "dry-run" | "dryrun" => Some(Self::DryRun),
            "background" | "bg" => Some(Self::Background),
            "drive" => Some(Self::Drive),
            "guide" => Some(Self::Guide),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::DryRun => "dry_run",
            Self::Background => "background",
            Self::Drive => "drive",
            Self::Guide => "guide",
        }
    }
}

/// Trigger surface for emergency stop copy (fb_84e28511ac4f).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmergencyStopSource {
    /// Desktop Workbench / floating window / voice channel: `Esc×2` hint is meaningful.
    Desktop,
    /// Android client (MoraLink phone app / overlay) — no keyboard hotkeys exist.
    Phone,
    /// Trigger surface unknown — derive wording from the target device kind.
    #[default]
    Auto,
}

impl EmergencyStopSource {
    /// Resolves the copy source against the target device kind (`"phone"` ⇒ phone wording).
    pub fn resolve(self, device_kind: &str) -> Self {
        match self {
            Self::Desktop => Self::Desktop,
            Self::Phone => Self::Phone,
            Self::Auto => {
                if device_kind.trim().eq_ignore_ascii_case("phone") {
                    Self::Phone
                } else {
                    Self::Desktop
                }
            }
        }
    }

    /// Default emergency-stop reason wording for this surface (fb_84e28511ac4f).
    pub fn default_reason(self) -> String {
        match self {
            Self::Phone => "用户触发紧急停止".to_owned(),
            Self::Desktop | Self::Auto => "用户触发紧急停止（Esc×2）".to_owned(),
        }
    }
}

/// Who initiated a human takeover / emergency stop. Persisted inside `DeviceTakeoverSnapshot`
/// so the safety gate can tell a user-issued stop apart from an AI-tool-issued one
/// (fb_cc7f35537a33): an AI tool call must never be able to lift a takeover the user started.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeoverInitiator {
    /// Real human action: web/desktop UI button, floating window, Esc×2 hotkey, voice command.
    User,
    /// An AI agent invoked a control tool (`device_control` / MCP) that triggered this state.
    AgentTool,
    /// Automatic internal logic: on-human-input auto takeover, watchdog, offline benchmarks.
    SystemAuto,
}

impl TakeoverInitiator {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::AgentTool => "agent_tool",
            Self::SystemAuto => "system_auto",
        }
    }

    /// Reads the persisted attribution off a snapshot. Absent/unknown values (legacy snapshots
    /// serialized before the field existed) map to [`Self::SystemAuto`], which keeps the
    /// pre-upgrade semantics: only an explicit `user` attribution arms the anti-AI gate.
    pub fn of_snapshot(snap: &DeviceTakeoverSnapshot) -> Self {
        match snap.takeover_initiator.as_deref() {
            Some("user") => Self::User,
            Some("agent_tool") => Self::AgentTool,
            _ => Self::SystemAuto,
        }
    }
}

/// Live human-vs-agent takeover state for any controllable device (desktop or Android phone).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceTakeoverSnapshot {
    pub device_id: String,
    pub human_takeover: bool,
    /// `"human"` | `"agent"` | `"idle"`
    pub owner: String,
    #[serde(default)]
    pub control_mode: ControlMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<String>,
    /// Who initiated the current human takeover / emergency stop
    /// (`"user" | "agent_tool" | "system_auto"`). `None` while no takeover is active or for
    /// legacy snapshots serialized before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeover_initiator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_ai_action: Option<String>,
    pub last_ai_display_id: i32,
    pub last_ai_at_ms: i64,
    pub updated_at: String,
}

impl DeviceTakeoverSnapshot {
    fn idle(device_id: &str) -> Self {
        Self {
            device_id: device_id.to_owned(),
            human_takeover: false,
            owner: "idle".to_owned(),
            control_mode: ControlMode::Drive,
            pause_reason: None,
            takeover_initiator: None,
            last_ai_action: None,
            last_ai_display_id: 0,
            last_ai_at_ms: 0,
            updated_at: Utc::now().to_rfc3339(),
        }
    }

    pub fn to_control_state_json(&self) -> Value {
        json!({
            "human_takeover": self.human_takeover,
            "owner": self.owner,
            "control_mode": self.control_mode.as_str(),
            "pause_reason": self.pause_reason,
            "takeover_initiator": self.takeover_initiator,
            "last_ai_action": self.last_ai_action,
            "last_ai_display_id": self.last_ai_display_id,
            "updated_at": self.updated_at,
        })
    }
}

/// Returns `true` for control actions that mutate UI/device state and therefore must pause while
/// a human has taken over the device. Read-only inspection (`status`, `screen.capture`,
/// `ui.screen`, `ui.snapshot`, `virtual.list`, `android.apps`) remains allowed so the agent can
/// observe changes and resume cleanly once the human hands control back.
pub fn is_mutating_control_action(action: &str) -> bool {
    matches!(
        action.trim(),
        "ui.action"
            | "ui.steps"
            | "input.action"
            | "desktop.ui_action"
            | "desktop.open_url"
            | "desktop.open_app"
            | "browser.cdp"
            | "control.act"
            | "control.batch"
            | "virtual.open"
            | "virtual.show"
            | "virtual.close"
            | "virtual.resize"
            | "virtual.mute"
            | "display.virtual.apply"
            | "app.open"
            | "url.open"
            | "clipboard.set"
            | "volume.set"
            | "brightness.set"
            | "torch.set"
            | "alarm.set"
            | "timer.set"
            | "reminder.set"
            | "notification.post"
    )
}

/// Visual gesture cue emitted whenever an AI agent performs a pointer/touch/keyboard action,
/// streamed directly to remote control viewer overlays for crisp real-time visual feedback.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AiGestureEvent {
    pub device_id: String,
    pub display_id: i32,
    /// `"tap"` | `"long_press"` | `"swipe"` | `"type"` | `"key"` | `"move"`
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x2: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y2: Option<f64>,
    /// True when coordinates are already normalized in `[0.0, 1.0]` (e.g. directional scroll).
    #[serde(default)]
    pub normalized: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    pub label: String,
}

/// Visual guide / dry-run annotation primitive streamed to native transparent overlays and remote viewers.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OverlayDrawEvent {
    pub id: String,
    pub device_id: String,
    pub display_id: i32,
    /// `"point"` | `"circle"` | `"arrow"` | `"highlight"` | `"clear"`
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x2: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y2: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    #[serde(default)]
    pub normalized: bool,
    #[serde(default)]
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u64>,
    #[serde(default)]
    pub dry_run: bool,
}

fn num_field(v: &Value, keys: &[&str]) -> Option<f64> {
    for k in keys {
        if let Some(n) = v.get(*k).and_then(Value::as_f64) {
            if n.is_finite() {
                return Some(n);
            }
        }
    }
    None
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let mut s: String = trimmed.chars().take(max_chars).collect();
        s.push('…');
        s
    }
}

/// Derives a visual gesture overlay event from an AI control RPC invocation (`input.action` /
/// `ui.action` / `desktop.ui_action`). Returns `None` for non-visual/read-only actions.
pub fn build_ai_gesture_event(
    device_id: &str,
    display_id: i32,
    rpc_action: &str,
    params: &Value,
) -> Option<AiGestureEvent> {
    if !matches!(
        rpc_action.trim(),
        "input.action" | "ui.action" | "desktop.ui_action" | "shell.input"
    ) {
        return None;
    }

    let kind_raw = params
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let op_raw = params
        .get("operation")
        .or_else(|| params.get("action"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let x = num_field(params, &["x", "x1"]);
    let y = num_field(params, &["y", "y1"]);
    let x2 = num_field(params, &["x2"]);
    let y2 = num_field(params, &["y2"]);
    let duration_ms = params
        .get("duration_ms")
        .or_else(|| params.get("durationMs"))
        .and_then(Value::as_u64);
    let target_label = params
        .get("target")
        .or_else(|| params.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Text / typing
    if kind_raw == "text" || op_raw == "type" {
        let text = params.get("text").and_then(Value::as_str).unwrap_or("");
        let label = if text.trim().is_empty() {
            "AI 输入".to_owned()
        } else {
            format!("AI 输入：{}", truncate_chars(text, 18))
        };
        return Some(AiGestureEvent {
            device_id: device_id.to_owned(),
            display_id: display_id.max(0),
            kind: "type".to_owned(),
            x,
            y,
            x2: None,
            y2: None,
            normalized: false,
            duration_ms: None,
            label,
        });
    }

    // Keys & hotkeys
    if matches!(kind_raw.as_str(), "key" | "hotkey")
        || matches!(
            op_raw.as_str(),
            "key" | "back" | "home" | "recents" | "enter" | "power"
        )
    {
        let key_name = params
            .get("key")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(op_raw.as_str());
        let nice = match key_name.to_ascii_lowercase().as_str() {
            "back" => "返回".to_owned(),
            "home" => "主页".to_owned(),
            "recents" => "多任务".to_owned(),
            "enter" | "return" => "回车".to_owned(),
            other => truncate_chars(other, 16),
        };
        return Some(AiGestureEvent {
            device_id: device_id.to_owned(),
            display_id: display_id.max(0),
            kind: "key".to_owned(),
            x: None,
            y: None,
            x2: None,
            y2: None,
            normalized: true,
            duration_ms: None,
            label: format!("AI 按键：{nice}"),
        });
    }

    // Mouse move
    if (kind_raw == "mouse" && op_raw == "move") || op_raw == "move" {
        if let (Some(px), Some(py)) = (x, y) {
            return Some(AiGestureEvent {
                device_id: device_id.to_owned(),
                display_id: display_id.max(0),
                kind: "move".to_owned(),
                x: Some(px),
                y: Some(py),
                x2: None,
                y2: None,
                normalized: false,
                duration_ms: None,
                label: String::new(),
            });
        }
        return None;
    }

    // Swipe / drag
    if matches!(op_raw.as_str(), "swipe" | "drag") || kind_raw == "drag" {
        if let (Some(sx), Some(sy), Some(ex), Some(ey)) = (x, y, x2, y2) {
            return Some(AiGestureEvent {
                device_id: device_id.to_owned(),
                display_id: display_id.max(0),
                kind: "swipe".to_owned(),
                x: Some(sx),
                y: Some(sy),
                x2: Some(ex),
                y2: Some(ey),
                normalized: false,
                duration_ms: duration_ms.or(Some(360)),
                label: "AI 滑动".to_owned(),
            });
        }
    }

    // Directional scroll (phone or desktop wheel)
    if op_raw == "scroll" || kind_raw == "scroll" {
        let dir = params
            .get("direction")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_else(|| {
                let dy = params.get("dy").and_then(Value::as_i64).unwrap_or(-1);
                if dy < 0 { "down" } else { "up" }.to_owned()
            });
        let (nx1, ny1, nx2, ny2, lbl) = match dir.as_str() {
            "up" => (0.5, 0.35, 0.5, 0.70, "AI 向上滚动"),
            "left" => (0.72, 0.5, 0.28, 0.5, "AI 向左滑动"),
            "right" => (0.28, 0.5, 0.72, 0.5, "AI 向右滑动"),
            _ => (0.5, 0.70, 0.5, 0.35, "AI 向下滚动"),
        };
        return Some(AiGestureEvent {
            device_id: device_id.to_owned(),
            display_id: display_id.max(0),
            kind: "swipe".to_owned(),
            x: Some(nx1),
            y: Some(ny1),
            x2: Some(nx2),
            y2: Some(ny2),
            normalized: true,
            duration_ms: Some(360),
            label: lbl.to_owned(),
        });
    }

    // Tap / click / double click / long press
    let is_long_press = matches!(op_raw.as_str(), "long_press" | "longtap")
        || params
            .get("long_press")
            .or_else(|| params.get("longPress"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    if let (Some(px), Some(py)) = (x, y) {
        let button = params
            .get("button")
            .and_then(Value::as_str)
            .unwrap_or("left")
            .trim()
            .to_ascii_lowercase();
        let label = if is_long_press {
            "AI 长按".to_owned()
        } else if matches!(op_raw.as_str(), "double" | "double_click") {
            "AI 双击".to_owned()
        } else if button == "right" {
            "AI 右键".to_owned()
        } else if let Some(t) = target_label {
            format!("AI 点击「{}」", truncate_chars(t, 12))
        } else {
            "AI 点击".to_owned()
        };
        return Some(AiGestureEvent {
            device_id: device_id.to_owned(),
            display_id: display_id.max(0),
            kind: if is_long_press { "long_press" } else { "tap" }.to_owned(),
            x: Some(px),
            y: Some(py),
            x2: None,
            y2: None,
            normalized: false,
            duration_ms: if is_long_press { Some(580) } else { Some(300) },
            label,
        });
    }

    // Semantic click without pre-known coordinates: show micro badge (coordinates may follow if returned)
    if matches!(op_raw.as_str(), "click" | "tap") {
        if let Some(t) = target_label {
            return Some(AiGestureEvent {
                device_id: device_id.to_owned(),
                display_id: display_id.max(0),
                kind: "key".to_owned(),
                x: None,
                y: None,
                x2: None,
                y2: None,
                normalized: true,
                duration_ms: None,
                label: format!("AI 点击「{}」", truncate_chars(t, 14)),
            });
        }
    }

    None
}

/// Process-wide human/agent takeover arbiter shared across `/api/control/*`, `/api/live-control/*`
/// HTTP/WS handlers and the native `device_control` ToolProvider.
pub struct DeviceTakeoverArbiter {
    entries: Mutex<HashMap<String, DeviceTakeoverSnapshot>>,
    updates_tx: broadcast::Sender<DeviceTakeoverSnapshot>,
    gestures_tx: broadcast::Sender<AiGestureEvent>,
    overlays_tx: broadcast::Sender<OverlayDrawEvent>,
    active_overlays: Mutex<HashMap<String, Vec<OverlayDrawEvent>>>,
    virtual_screens: Mutex<HashSet<String>>,
}

impl DeviceTakeoverArbiter {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<DeviceTakeoverArbiter> = OnceLock::new();
        INSTANCE.get_or_init(Self::new)
    }

    pub fn new() -> Self {
        let (updates_tx, _) = broadcast::channel(128);
        let (gestures_tx, _) = broadcast::channel(128);
        let (overlays_tx, _) = broadcast::channel(128);
        Self {
            entries: Mutex::new(HashMap::new()),
            updates_tx,
            gestures_tx,
            overlays_tx,
            active_overlays: Mutex::new(HashMap::new()),
            virtual_screens: Mutex::new(HashSet::new()),
        }
    }

    pub fn set_virtual_screen_active(&self, device_id: &str, active: bool) {
        let key = device_id.trim();
        if key.is_empty() {
            return;
        }
        let mut guard = self
            .virtual_screens
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if active {
            guard.insert(key.to_owned());
        } else {
            guard.remove(key);
        }
    }

    pub fn has_virtual_screen(&self, device_id: &str) -> bool {
        let key = device_id.trim();
        if key.is_empty() {
            return false;
        }
        self.virtual_screens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(key)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DeviceTakeoverSnapshot> {
        self.updates_tx.subscribe()
    }

    pub fn subscribe_gestures(&self) -> broadcast::Receiver<AiGestureEvent> {
        self.gestures_tx.subscribe()
    }

    pub fn subscribe_overlays(&self) -> broadcast::Receiver<OverlayDrawEvent> {
        self.overlays_tx.subscribe()
    }

    pub fn emit_gesture(&self, ev: AiGestureEvent) {
        let _ = self.gestures_tx.send(ev);
    }

    pub fn emit_overlay(&self, ev: OverlayDrawEvent) {
        {
            let mut guard = self
                .active_overlays
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if ev.kind.eq_ignore_ascii_case("clear") {
                guard.remove(&ev.device_id);
            } else {
                let list = guard.entry(ev.device_id.clone()).or_default();
                list.push(ev.clone());
                if list.len() > MAX_ACTIVE_OVERLAYS_PER_DEVICE {
                    let excess = list.len() - MAX_ACTIVE_OVERLAYS_PER_DEVICE;
                    list.drain(0..excess);
                }
            }
        }
        let _ = self.overlays_tx.send(ev);
    }

    pub fn active_overlays(&self, device_id: &str) -> Vec<OverlayDrawEvent> {
        let key = device_id.trim();
        let guard = self
            .active_overlays
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.get(key).cloned().unwrap_or_default()
    }

    pub fn snapshot(&self, device_id: &str) -> DeviceTakeoverSnapshot {
        let key = device_id.trim();
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(key)
            .cloned()
            .unwrap_or_else(|| DeviceTakeoverSnapshot::idle(key))
    }

    pub fn set_control_mode(&self, device_id: &str, mode: ControlMode) -> DeviceTakeoverSnapshot {
        let key = device_id.trim().to_owned();
        let snap = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .entry(key.clone())
                .or_insert_with(|| DeviceTakeoverSnapshot::idle(&key));
            entry.control_mode = mode;
            entry.updated_at = Utc::now().to_rfc3339();
            entry.clone()
        };
        let _ = self.updates_tx.send(snap.clone());
        snap
    }

    pub fn emergency_stop(
        &self,
        device_id: Option<&str>,
        reason: Option<String>,
    ) -> Vec<DeviceTakeoverSnapshot> {
        // fb_84e28511ac4f: legacy callers that pass no reason used to get the desktop-only
        // `Esc×2` wording even for Android phones; route through the source-aware entry so
        // the fallback copy matches the target device kind.
        self.emergency_stop_by_source(
            device_id,
            reason,
            TakeoverInitiator::User,
            EmergencyStopSource::Auto,
        )
    }

    /// Emergency stop with an explicit trigger surface (fb_84e28511ac4f): Android-sourced
    /// stops keep phone-appropriate wording even when the device id looks desktop-like.
    pub fn emergency_stop_from(
        &self,
        device_id: Option<&str>,
        reason: Option<String>,
        initiator: TakeoverInitiator,
        source: EmergencyStopSource,
    ) -> Vec<DeviceTakeoverSnapshot> {
        self.emergency_stop_by_source(device_id, reason, initiator, source)
    }

    /// Attribution-carrying emergency stop (fb_cc7f35537a33). User-originated stops persist
    /// `takeover_initiator = "user"` so the AI tool channel can no longer silently lift them;
    /// AI-tool or system stops keep the pre-fix relaxable behavior.
    pub fn emergency_stop_by(
        &self,
        device_id: Option<&str>,
        reason: Option<String>,
        initiator: TakeoverInitiator,
    ) -> Vec<DeviceTakeoverSnapshot> {
        self.emergency_stop_by_source(
            device_id,
            reason,
            initiator,
            EmergencyStopSource::Auto,
        )
    }

    /// Fully-parameterized emergency stop (fb_84e28511ac4f): attribution + trigger-surface
    /// aware default reason. `None`/empty reasons fall back to wording that matches the
    /// target device kind (phone ⇒ no `Esc×2` hotkey hint).
    pub fn emergency_stop_by_source(
        &self,
        device_id: Option<&str>,
        reason: Option<String>,
        initiator: TakeoverInitiator,
        source: EmergencyStopSource,
    ) -> Vec<DeviceTakeoverSnapshot> {
        let explicit_reason = reason.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let initiator_str = initiator.as_str().to_owned();
        let initiator_str = initiator.as_str().to_owned();

        let targets: Vec<String> = if let Some(id) = device_id.map(str::trim).filter(|s| !s.is_empty())
        {
            vec![id.to_owned()]
        } else {
            let mut keys: HashSet<String> = {
                let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
                guard.keys().cloned().collect()
            };
            keys.insert("local".to_owned());
            keys.into_iter().collect()
        };

        let now = Utc::now().to_rfc3339();
        let mut stopped = Vec::with_capacity(targets.len());
        {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            for key in &targets {
                let entry = guard
                    .entry(key.clone())
                    .or_insert_with(|| DeviceTakeoverSnapshot::idle(key));
                // fb_84e28511ac4f: when no explicit reason was given and the caller
                // didn't know the trigger surface, derive the default wording from the
                // actual target kind so Android never shows the desktop-only Esc×2 hint.
                let reason_for_entry = explicit_reason.clone().unwrap_or_else(|| {
                    source
                        .resolve(device_kind_hint(key))
                        .default_reason()
                });
                entry.human_takeover = true;
                entry.owner = "human".to_owned();
                entry.pause_reason = Some(reason_for_entry);
                entry.takeover_initiator = Some(initiator_str.clone());
                entry.updated_at = now.clone();
                stopped.push(entry.clone());
            }
        }

        for snap in &stopped {
            let _ = self.updates_tx.send(snap.clone());
            self.emit_overlay(OverlayDrawEvent {
                id: format!("clear-{}", snap.device_id),
                device_id: snap.device_id.clone(),
                display_id: snap.last_ai_display_id.max(0),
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
            });
        }
        stopped
    }

    pub fn check_ai_action_allowed(&self, device_id: &str, action: &str) -> Result<(), String> {
        if !is_mutating_control_action(action) {
            return Ok(());
        }
        let snap = self.snapshot(device_id);
        if snap.control_mode == ControlMode::Guide {
            return Err(
                "guide_mode_active: 当前处于引导模式（Guide），仅允许屏幕标注与讲解，禁止执行键鼠/控制操作。"
                    .to_owned(),
            );
        }
        if snap.human_takeover {
            let reason = snap
                .pause_reason
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("用户在悬浮窗人工接管");
            return Err(format!(
                "human_takeover_active: {reason}。AI 操控已暂停，请等待用户点击「交还 AI」后再继续。"
            ));
        }
        Ok(())
    }

    pub fn record_ai_activity(
        &self,
        device_id: &str,
        action: &str,
        display_id: i32,
    ) -> DeviceTakeoverSnapshot {
        let key = device_id.trim().to_owned();
        let now = Utc::now();
        let snap = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .entry(key.clone())
                .or_insert_with(|| DeviceTakeoverSnapshot::idle(&key));
            let mutating = is_mutating_control_action(action);
            if !entry.human_takeover && mutating {
                entry.owner = "agent".to_owned();
                entry.last_ai_at_ms = now.timestamp_millis();
            }
            entry.last_ai_action = Some(action.trim().to_owned());
            if display_id >= 0 {
                entry.last_ai_display_id = display_id;
            }
            entry.updated_at = now.to_rfc3339();
            entry.clone()
        };
        let _ = self.updates_tx.send(snap.clone());
        snap
    }

    pub fn set_human_takeover(
        &self,
        device_id: &str,
        reason: Option<String>,
    ) -> DeviceTakeoverSnapshot {
        self.set_human_takeover_by(device_id, reason, TakeoverInitiator::User)
    }

    /// Attribution-carrying human takeover. See [`Self::emergency_stop_by`].
    pub fn set_human_takeover_by(
        &self,
        device_id: &str,
        reason: Option<String>,
        initiator: TakeoverInitiator,
    ) -> DeviceTakeoverSnapshot {
        let key = device_id.trim().to_owned();
        let clean_reason = reason
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| Some("用户主动接管".to_owned()));
        let initiator_str = initiator.as_str().to_owned();
        let snap = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .entry(key.clone())
                .or_insert_with(|| DeviceTakeoverSnapshot::idle(&key));
            entry.human_takeover = true;
            entry.owner = "human".to_owned();
            entry.pause_reason = clean_reason;
            entry.takeover_initiator = Some(initiator_str);
            entry.updated_at = Utc::now().to_rfc3339();
            entry.clone()
        };
        let _ = self.updates_tx.send(snap.clone());
        snap
    }

    pub fn resume_agent(&self, device_id: &str) -> DeviceTakeoverSnapshot {
        match self.resume_agent_by(device_id, TakeoverInitiator::User) {
            (snap, None) => snap,
            // Legacy callers (human HTTP/WS channels) never hit this arm because they resume
            // with `TakeoverInitiator::User`; kept total so the signature stays unchanged.
            (snap, Some(_)) => snap,
        }
    }

    /// Attribution-aware agent resume (fb_cc7f35537a33). Returns `(snapshot, denial)`:
    /// - `None` denial → takeover lifted, AI control resumes as before;
    /// - `Some(reason)` → the active takeover is **user-initiated**, so only the human channel
    ///   may lift it. The snapshot is returned unchanged (state fully intact) and the AI tool
    ///   path must surface the denial as a tool_error instead of reporting success.
    pub fn resume_agent_by(
        &self,
        device_id: &str,
        initiator: TakeoverInitiator,
    ) -> (DeviceTakeoverSnapshot, Option<String>) {
        let key = device_id.trim().to_owned();
        let (snap, denial) = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .entry(key.clone())
                .or_insert_with(|| DeviceTakeoverSnapshot::idle(&key));
            if entry.human_takeover
                && matches!(TakeoverInitiator::of_snapshot(entry), TakeoverInitiator::User)
                && !matches!(initiator, TakeoverInitiator::User)
            {
                let reason = entry
                    .pause_reason
                    .clone()
                    .unwrap_or_else(|| "用户主动接管".to_owned());
                (
                    entry.clone(),
                    Some(format!(
                        "takeover_user_locked: 用户已通过人工接管/急停暂停 AI 控制（{reason}）。\
                         AI 工具无权解除该状态，请提示用户在界面上点击「交还 AI」或双击 Esc 恢复。"
                    )),
                )
            } else {
                entry.human_takeover = false;
                entry.owner = "agent".to_owned();
                entry.pause_reason = None;
                entry.takeover_initiator = None;
                entry.updated_at = Utc::now().to_rfc3339();
                (entry.clone(), None)
            }
        };
        // Broadcast only real state changes; a denied attempt keeps the current state (and the
        // UI stays on "user takeover") so clients cannot mistake a rejected lift for a success.
        if denial.is_none() {
            let _ = self.updates_tx.send(snap.clone());
        }
        (snap, denial)
    }

    /// Returns true when an AI agent is actively operating this device (within the auto-takeover
    /// recency window) and the user has not taken over.
    pub fn is_ai_recently_active(&self, device_id: &str) -> bool {
        let key = device_id.trim();
        let now_ms = Utc::now().timestamp_millis();
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get(key) else {
            return false;
        };
        !entry.human_takeover
            && entry.owner == "agent"
            && entry.last_ai_at_ms > 0
            && now_ms.saturating_sub(entry.last_ai_at_ms) <= AUTO_TAKEOVER_AI_WINDOW_MS
    }

    /// Called when the user interacts directly with the device screen in the remote floating window.
    /// If an AI agent was actively operating this device recently, automatically switches to human
    /// takeover so the AI never fights the user's touch/mouse input.
    pub fn on_human_input(&self, device_id: &str) -> Option<DeviceTakeoverSnapshot> {
        let key = device_id.trim().to_owned();
        let now_ms = Utc::now().timestamp_millis();
        let changed = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(&key)?;
            let ai_recent = entry.owner == "agent"
                && entry.last_ai_at_ms > 0
                && now_ms.saturating_sub(entry.last_ai_at_ms) <= AUTO_TAKEOVER_AI_WINDOW_MS;
            if entry.human_takeover || !ai_recent {
                return None;
            }
            entry.human_takeover = true;
            entry.owner = "human".to_owned();
            entry.pause_reason = Some("用户在悬浮窗直接操作，已自动接管".to_owned());
            entry.updated_at = Utc::now().to_rfc3339();
            entry.clone()
        };
        let _ = self.updates_tx.send(changed.clone());
        Some(changed)
    }
}

impl Default for DeviceTakeoverArbiter {
    fn default() -> Self {
        Self::new()
    }
}

/// Kind hint for the per-device default emergency-stop reason (fb_84e28511ac4f).
/// Device registry lookups live outside this lock-free arbiter, so the hint is derived
/// from the device id: `"local"`/`"self"` ⇒ the workstation desktop, mesh node ids
/// (paired Android phones in this build) ⇒ phone, everything else ⇒ desktop.
fn device_kind_hint(device_id: &str) -> &str {
    let key = device_id.trim();
    if key.eq_ignore_ascii_case("local") || key.eq_ignore_ascii_case("self") {
        return "desktop";
    }
    if key.to_ascii_lowercase().starts_with("mesh-") {
        return "phone";
    }
    "desktop"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeover_blocks_mutating_ai_actions_and_resumes_cleanly() {
        let arbiter = DeviceTakeoverArbiter::new();
        let dev = "android-test-takeover";

        // Initially idle -> allowed.
        assert!(arbiter.check_ai_action_allowed(dev, "ui.action").is_ok());

        // AI starts operating -> owner becomes "agent".
        let s1 = arbiter.record_ai_activity(dev, "ui.action", 2);
        assert_eq!(s1.owner, "agent");
        assert!(!s1.human_takeover);
        assert_eq!(s1.last_ai_display_id, 2);

        // Human clicks in floating window -> auto-takeover!
        let s2 = arbiter.on_human_input(dev).expect("auto takeover");
        assert!(s2.human_takeover);
        assert_eq!(s2.owner, "human");

        // Mutating AI action is blocked, read-only observation stays allowed.
        let err = arbiter.check_ai_action_allowed(dev, "ui.action").unwrap_err();
        assert!(err.contains("human_takeover_active"), "err={err}");
        let cdp_err = arbiter.check_ai_action_allowed(dev, "browser.cdp").unwrap_err();
        assert!(cdp_err.contains("human_takeover_active"), "cdp_err={cdp_err}");
        assert!(arbiter.check_ai_action_allowed(dev, "ui.screen").is_ok());
        assert!(arbiter.check_ai_action_allowed(dev, "device.status").is_ok());

        // Human hands control back to AI.
        let s3 = arbiter.resume_agent(dev);
        assert!(!s3.human_takeover);
        assert_eq!(s3.owner, "agent");
        assert!(arbiter.check_ai_action_allowed(dev, "ui.action").is_ok());
        assert!(arbiter.check_ai_action_allowed(dev, "browser.cdp").is_ok());
    }

    #[test]
    fn guide_mode_overlay_and_emergency_stop_work() {
        let arbiter = DeviceTakeoverArbiter::new();
        let dev = "local-guide-test";

        let s_guide = arbiter.set_control_mode(dev, ControlMode::Guide);
        assert_eq!(s_guide.control_mode, ControlMode::Guide);
        let err = arbiter.check_ai_action_allowed(dev, "input.action").unwrap_err();
        assert!(err.contains("guide_mode_active"), "err={err}");
        let cdp_err = arbiter.check_ai_action_allowed(dev, "browser.cdp").unwrap_err();
        assert!(cdp_err.contains("guide_mode_active"), "cdp_err={cdp_err}");
        assert!(arbiter.check_ai_action_allowed(dev, "screen.capture").is_ok());

        arbiter.emit_overlay(OverlayDrawEvent {
            id: "ov-1".to_owned(),
            device_id: dev.to_owned(),
            display_id: 0,
            kind: "point".to_owned(),
            x: Some(500.0),
            y: Some(300.0),
            x2: None,
            y2: None,
            radius: None,
            width: None,
            height: None,
            normalized: false,
            label: "点击设置".to_owned(),
            color: None,
            ttl_ms: Some(4000),
            dry_run: false,
        });
        assert_eq!(arbiter.active_overlays(dev).len(), 1);

        let stopped = arbiter.emergency_stop(Some(dev), Some("双击 Esc".to_owned()));
        assert_eq!(stopped.len(), 1);
        assert!(stopped[0].human_takeover);
        assert_eq!(stopped[0].owner, "human");
        assert!(arbiter.active_overlays(dev).is_empty());
    }

    #[test]
    fn agent_tool_cannot_lift_user_initiated_takeover() {
        let arbiter = DeviceTakeoverArbiter::new();
        let dev = "local-user-lock";

        // User stops the agent (web button / Esc×2 hotkey → User attribution).
        let snap = arbiter.set_human_takeover_by(dev, Some("用户接管".to_owned()), TakeoverInitiator::User);
        assert!(snap.human_takeover);
        assert_eq!(snap.takeover_initiator.as_deref(), Some("user"));

        // AI tool attempts to resume → denied, state must stay fully intact.
        let (snap2, denial) = arbiter.resume_agent_by(dev, TakeoverInitiator::AgentTool);
        assert!(snap2.human_takeover);
        assert_eq!(snap2.owner, "human");
        let denial = denial.expect("agent_tool resume must be denied on user-locked takeover");
        assert!(denial.contains("takeover_user_locked"), "denial={denial}");
        assert!(arbiter.check_ai_action_allowed(dev, "ui.action").is_err());

        // The human channel can still lift it (unchanged power).
        let (snap3, denial3) = arbiter.resume_agent_by(dev, TakeoverInitiator::User);
        assert!(!snap3.human_takeover);
        assert_eq!(snap3.owner, "agent");
        assert!(denial3.is_none());
        assert!(arbiter.check_ai_action_allowed(dev, "ui.action").is_ok());
    }

    #[test]
    fn agent_tool_can_lift_own_own_takeover_and_legacy_resume_stays_user_channel() {
        let arbiter = DeviceTakeoverArbiter::new();
        let dev = "local-agent-lift";

        // AI tool puts itself on pause (AgentTool attribution) → it may lift its own pause.
        let snap = arbiter.set_human_takeover_by(
            dev,
            Some("AI 暂停等待确认".to_owned()),
            TakeoverInitiator::AgentTool,
        );
        assert!(snap.human_takeover);
        assert_eq!(snap.takeover_initiator.as_deref(), Some("agent_tool"));

        let (snap2, denial) = arbiter.resume_agent_by(dev, TakeoverInitiator::AgentTool);
        assert!(!snap2.human_takeover);
        assert!(denial.is_none());
        assert!(arbiter.check_ai_action_allowed(dev, "ui.action").is_ok());
    }

    #[test]
    fn emergency_stop_default_reason_matches_target_device_kind() {
        // fb_84e28511ac4f: an Android-targeted stop with no explicit reason must not
        // show the desktop-only Esc×2 hotkey wording.
        let arbiter = DeviceTakeoverArbiter::new();

        // Desktop target (id heuristics ⇒ desktop).
        let stopped = arbiter.emergency_stop(Some("workstation-a"), None);
        assert_eq!(stopped.len(), 1);
        assert_eq!(
            stopped[0].pause_reason.as_deref(),
            Some("用户触发紧急停止（Esc×2）")
        );

        // Phone-like mesh target ⇒ neutral wording without Esc×2.
        let stopped_phone = arbiter.emergency_stop(Some("mesh-android-1"), None);
        assert_eq!(
            stopped_phone[0].pause_reason.as_deref(),
            Some("用户触发紧急停止")
        );

        // Explicit reason always wins over device-kind fallback.
        let stopped_explicit = arbiter.emergency_stop(
            Some("mesh-android-1"),
            Some("Android 组网声控急停".to_owned()),
        );
        assert_eq!(
            stopped_explicit[0].pause_reason.as_deref(),
            Some("Android 组网声控急停")
        );
    }

    #[test]
    fn emergency_stop_source_overrides_kind_hint() {
        let arbiter = DeviceTakeoverArbiter::new();

        // Callers that know their trigger surface (Android client) get phone wording
        // even when the device-id heuristic would say desktop.
        let stopped = arbiter.emergency_stop_from(
            Some("local"),
            None,
            TakeoverInitiator::User,
            EmergencyStopSource::Phone,
        );
        assert_eq!(stopped[0].pause_reason.as_deref(), Some("用户触发紧急停止"));

        // Desktop-sourced stop keeps the Esc×2 hint.
        let stopped_desktop = arbiter.emergency_stop_from(
            Some("local"),
            None,
            TakeoverInitiator::User,
            EmergencyStopSource::Desktop,
        );
        assert_eq!(
            stopped_desktop[0].pause_reason.as_deref(),
            Some("用户触发紧急停止（Esc×2）")
        );

        // Helper semantics: Auto resolves by kind, explicit surfaces stay pinned.
        assert_eq!(
            EmergencyStopSource::Auto.resolve("phone"),
            EmergencyStopSource::Phone
        );
        assert_eq!(
            EmergencyStopSource::Auto.resolve("desktop"),
            EmergencyStopSource::Desktop
        );
        assert_eq!(
            EmergencyStopSource::Phone.resolve("desktop"),
            EmergencyStopSource::Phone
        );
        assert_eq!(
            EmergencyStopSource::Desktop.resolve("phone"),
            EmergencyStopSource::Desktop
        );
    }
}
