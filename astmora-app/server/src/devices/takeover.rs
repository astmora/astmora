use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::broadcast;

const AUTO_TAKEOVER_AI_WINDOW_MS: i64 = 120_000;

/// Live human-vs-agent takeover state for any controllable device (desktop or Android phone).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceTakeoverSnapshot {
    pub device_id: String,
    pub human_takeover: bool,
    /// `"human"` | `"agent"` | `"idle"`
    pub owner: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<String>,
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
            pause_reason: None,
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
            "pause_reason": self.pause_reason,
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

/// Process-wide human/agent takeover arbiter shared across `/api/control/*` HTTP/WS handlers
/// and the native `device_control` ToolProvider.
pub struct DeviceTakeoverArbiter {
    entries: Mutex<HashMap<String, DeviceTakeoverSnapshot>>,
    updates_tx: broadcast::Sender<DeviceTakeoverSnapshot>,
    gestures_tx: broadcast::Sender<AiGestureEvent>,
}

impl DeviceTakeoverArbiter {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<DeviceTakeoverArbiter> = OnceLock::new();
        INSTANCE.get_or_init(Self::new)
    }

    pub fn new() -> Self {
        let (updates_tx, _) = broadcast::channel(128);
        let (gestures_tx, _) = broadcast::channel(128);
        Self {
            entries: Mutex::new(HashMap::new()),
            updates_tx,
            gestures_tx,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DeviceTakeoverSnapshot> {
        self.updates_tx.subscribe()
    }

    pub fn subscribe_gestures(&self) -> broadcast::Receiver<AiGestureEvent> {
        self.gestures_tx.subscribe()
    }

    pub fn emit_gesture(&self, ev: AiGestureEvent) {
        let _ = self.gestures_tx.send(ev);
    }

    pub fn snapshot(&self, device_id: &str) -> DeviceTakeoverSnapshot {
        let key = device_id.trim();
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(key)
            .cloned()
            .unwrap_or_else(|| DeviceTakeoverSnapshot::idle(key))
    }

    pub fn check_ai_action_allowed(&self, device_id: &str, action: &str) -> Result<(), String> {
        if !is_mutating_control_action(action) {
            return Ok(());
        }
        let snap = self.snapshot(device_id);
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
            if !entry.human_takeover {
                entry.owner = "agent".to_owned();
            }
            entry.last_ai_action = Some(action.trim().to_owned());
            if display_id >= 0 {
                entry.last_ai_display_id = display_id;
            }
            entry.last_ai_at_ms = now.timestamp_millis();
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
        let key = device_id.trim().to_owned();
        let clean_reason = reason
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| Some("用户主动接管".to_owned()));
        let snap = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .entry(key.clone())
                .or_insert_with(|| DeviceTakeoverSnapshot::idle(&key));
            entry.human_takeover = true;
            entry.owner = "human".to_owned();
            entry.pause_reason = clean_reason;
            entry.updated_at = Utc::now().to_rfc3339();
            entry.clone()
        };
        let _ = self.updates_tx.send(snap.clone());
        snap
    }

    pub fn resume_agent(&self, device_id: &str) -> DeviceTakeoverSnapshot {
        let key = device_id.trim().to_owned();
        let snap = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .entry(key.clone())
                .or_insert_with(|| DeviceTakeoverSnapshot::idle(&key));
            entry.human_takeover = false;
            entry.owner = "agent".to_owned();
            entry.pause_reason = None;
            entry.updated_at = Utc::now().to_rfc3339();
            entry.clone()
        };
        let _ = self.updates_tx.send(snap.clone());
        snap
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
        assert!(arbiter.check_ai_action_allowed(dev, "ui.screen").is_ok());
        assert!(arbiter.check_ai_action_allowed(dev, "device.status").is_ok());

        // Human hands control back to AI.
        let s3 = arbiter.resume_agent(dev);
        assert!(!s3.human_takeover);
        assert_eq!(s3.owner, "agent");
        assert!(arbiter.check_ai_action_allowed(dev, "ui.action").is_ok());
    }
}
