//! Astmora Live Local Real-Time Visual-Motor Engine (`live_motor`).
//!
//! Native Rust implementation of the OpenSkydive-9B (`v0.2`) real-time desktop motor contract,
//! talking directly to a local OpenAI-compatible `llama-server` (Vulkan/ROCm/CUDA) or SASH server
//! without any external Python runtime dependency:
//! 1. Verbatim 1280x720 motor system prompt (`build_motor_system_prompt`)
//! 2. Strict `<|thought_start|>...<|action_start|>dx dy wheel<|action_sep|>S0..S5<|action_end|>` parser
//! 3. 6-slice chunk motion planner (`plan_motor_chunk`: move_or_key / click_align / drag_*)
//! 4. Sliding-window temporal history for llama-server KV/GDN prefix cache reuse
//! 5. Closed-loop `run_motor_episode` with 4-mode `DeviceTakeoverArbiter` safety gates,
//!    instant cancellation, stuck-key reset, `LiveFrameRing` sharing, and `SixClocks` telemetry.

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    future::Future,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use base64::Engine as _;
use chrono::Utc;
use image::{imageops::FilterType, DynamicImage, Rgb, RgbImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::devices::{
    live_control::{LiveMetricsStore, SixClocksRecord},
    live_evolve::{LiveTrajectoryRecorder, LiveTrajectoryStep},
    live_vision::{apply_private_window_mask, LiveFrameRing},
    super_control::{encode_rgb_jpeg, extract_image_from_capture},
    takeover::{AiGestureEvent, ControlMode, DeviceTakeoverArbiter, OverlayDrawEvent},
};

pub const DEFAULT_MOTOR_ENDPOINT: &str = "http://127.0.0.1:11440/v1";
pub const DEFAULT_MOTOR_MODEL: &str = "OpenSkydive-9B-preview";
pub const DEFAULT_LOCAL_GROUNDER_ENDPOINT: &str = "http://127.0.0.1:11439/v1";
pub const DEFAULT_LOCAL_GROUNDER_MODEL: &str = "Qwen3VL-4B-Instruct";
pub const MOTOR_W: u32 = 1280;
pub const MOTOR_H: u32 = 720;
pub const NUM_SLICES: usize = 6;
pub const MAX_MOUSE_DELTA: i32 = 10_000;
pub const MAX_WHEEL_DELTA: i32 = 120;

const ACTION_START: &str = "<|action_start|>";
const ACTION_SEP: &str = "<|action_sep|>";
const ACTION_END: &str = "<|action_end|>";
const THOUGHT_START: &str = "<|thought_start|>";
const THOUGHT_END: &str = "<|thought_end|>";

const DEFAULT_SLICE_MS: u64 = 33;
const DEFAULT_HISTORY_TURNS: usize = 10;
const DEFAULT_MAX_STEPS: usize = 40;
const DEFAULT_MAX_SECONDS: u64 = 30;
const DEFAULT_IDLE_STOP_RUN: usize = 2;
const DEFAULT_MAX_PARSE_ERRORS: usize = 4;

const SYSTEM_PROMPT_TEMPLATE: &str = r#"You are an experienced PC user with advanced keyboard and mouse skills. You understand desktop interfaces, applications, and timing, quickly identify relevant information in real-time screen images, and make precise decisions based on the current objective.

You receive consecutive historical images sampled at 200 ms intervals, along with their corresponding executed actions. Use the historical images, historical actions, current image, and current objective to plan the next 200 ms of input. Each action contains 6 time slices spaced 33 ms apart; the input for each slice remains active for 33 ms until the next slice begins.

You have two operating modes:

1. Instant mode
- Always output actions only.
- Do not output any reasoning.

2. Adaptive Thinking mode
- Output actions only by default.
- Output reasoning only when the situation changes significantly, the previous strategy no longer applies, or you need to reassess the objective or adjust your tactics.
- If the previous strategy still applies, the objective has not changed, and the image provides no significant new information, output actions directly without reasoning.
- Whenever you output reasoning, you must also output actions.

**Output format**
- In Instant mode, or when reasoning is unnecessary in Adaptive Thinking mode:
<|action_start|>dx dy wheel<|action_sep|> k1 k2 k3<|action_sep|> k4 k5<|action_sep|> k6<|action_sep|> k7<|action_sep|> k8<|action_sep|> k9 k10<|action_end|>

- When reasoning is necessary in Adaptive Thinking mode:
<|thought_start|>reasoning text<|thought_end|><|action_start|>dx dy wheel<|action_sep|> k1 k2 k3<|action_sep|> k4 k5<|action_sep|> k6<|action_sep|> k7<|action_sep|> k8<|action_sep|> k9 k10<|action_end|>

**Instructions**
1. Always output keyboard and mouse actions inside <|action_start|> and <|action_end|>.
2. In Adaptive Thinking mode, output reasoning only when necessary, inside <|thought_start|> and <|thought_end|>.
3. Mouse movement: first specify the relative displacement dx, dy and the scroll amount wheel.
- dx>0 moves the mouse right; dx<0 moves it left.
- dy>0 moves the mouse down; dy<0 moves it up.
- wheel>0 scrolls up; wheel<0 scrolls down.
4. Key sequence: after the mouse movement, provide exactly 6 groups of keys, each covering 33 ms.
- Separate multiple keys within a group with spaces.
- Separate groups with <|action_sep|>.
- If a group has no keys, leave it empty but retain <|action_sep|>.
5. Use key names exactly as listed under "Valid key names" below.
6. Output only a single string in the required format, with no line breaks, explanations, or quotation marks.

**Valid key names**
- Mouse buttons: LB RB MB
- Number keys: Zero One Two Three Four Five Six Seven Eight Nine
- Letter keys: A B C D E F G H I J K L M N O P Q R S T U V W X Y Z
- Function keys: F1 F2 F3 F4 F5 F6 F7 F8 F9 F10 F11 F12
- Control keys: Caps Esc Alt Ctrl Shift RAlt RCtrl RShift Space Tab Backspace Enter
- Screenshot key: PrintScreen
- Editing keys: Insert Delete
- Navigation keys: Home End PageUp PageDown Left Up Right Down
- Symbol keys: ; = , - . / ` [ \ ] '

**Key constraints**
- Alt, Ctrl, and Shift mean the left Alt, Ctrl, and Shift keys; RAlt, RCtrl, and RShift mean their right-side counterparts.
- Use English names for number keys: output One for 1 and Two for 2; do not output literal 1/2/3/4 as key names.
- Use LB/RB/MB for the left, right, and middle mouse buttons respectively; do not output LMB/RMB/MMB.
- Do not output any key name outside the valid key list.

**Current environment**
Ubuntu Linux Desktop (1280x720 view of 1920x1080 screen)

**Basic desktop controls**
- Move the visible cursor with relative dx, dy to hover over buttons, menus, tabs, or text fields.
- Left click: press LB for 1-2 slices; double-click: LB, empty slice, LB; right click: RB.
- Scroll: wheel>0 up, wheel<0 down.
- Typing & shortcuts: press letter/number/symbol keys or hold Ctrl/Shift/Alt with another key (e.g. Ctrl S to save, Ctrl L for browser address bar, Enter to confirm).

**Operating mode**
<operating_mode>

**Overall objective**
<instruction>"#;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocalMotorConfig {
    pub endpoint: String,
    pub model: String,
    #[serde(skip_serializing)]
    pub api_key: Option<String>,
    pub timeout_ms: u64,
    pub history_turns: usize,
}

impl LocalMotorConfig {
    pub fn from_env() -> Self {
        let flag = std::env::var("ASTMORA_MOTOR_ENABLED")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let explicit_disabled = flag
            .as_deref()
            .is_some_and(|v| matches!(v, "0" | "false" | "off" | "no" | "disabled"));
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

        // Never implicitly probe `127.0.0.1:11440` when unconfigured or disabled; pure-cloud
        // SaaS installs skip visual-motor at 0ms and fall back cleanly to accessibility + cloud VLM.
        let endpoint = if explicit_disabled {
            String::new()
        } else {
            let raw = std::env::var("ASTMORA_MOTOR_ENDPOINT")
                .ok()
                .map(|s| s.trim().trim_end_matches('/').to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_default();
            if raw.is_empty()
                || (cloud_only
                    && !explicit_enabled
                    && crate::http::audio::is_local_or_private_endpoint(&raw))
            {
                String::new()
            } else {
                raw
            }
        };
        let model = std::env::var("ASTMORA_MOTOR_MODEL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_MOTOR_MODEL.to_owned());
        let api_key = std::env::var("ASTMORA_MOTOR_API_KEY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let timeout_ms = std::env::var("ASTMORA_MOTOR_TIMEOUT_MS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|v| v.clamp(2_000, 60_000))
            .unwrap_or(15_000);
        let history_turns = std::env::var("ASTMORA_MOTOR_HISTORY_TURNS")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .map(|v| v.clamp(0, 14))
            .unwrap_or(DEFAULT_HISTORY_TURNS);
        Self {
            endpoint,
            model,
            api_key,
            timeout_ms,
            history_turns,
        }
    }

    pub fn is_enabled(&self) -> bool {
        !self.endpoint.trim().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MotorAnnotation {
    pub raw: String,
    pub label: String,
    pub x: Option<i32>,
    pub y: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MotorAction {
    pub dx: i32,
    pub dy: i32,
    pub wheel: i32,
    pub keys: Vec<BTreeSet<String>>,
    pub thought: String,
    pub annotation: Option<MotorAnnotation>,
}

impl MotorAction {
    pub fn is_noop(&self) -> bool {
        self.dx == 0
            && self.dy == 0
            && self.wheel == 0
            && self.keys.iter().all(BTreeSet::is_empty)
    }

    pub fn describe(&self) -> String {
        let groups = self
            .keys
            .iter()
            .map(|ks| {
                if ks.is_empty() {
                    "-".to_owned()
                } else {
                    ks.iter().cloned().collect::<Vec<_>>().join(" ")
                }
            })
            .collect::<Vec<_>>()
            .join(" | ");
        format!(
            "move=({:+},{:+}) wheel={:+} keys=[{}]",
            self.dx, self.dy, self.wheel, groups
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MotorChunkPlan {
    pub dx: Vec<i32>,
    pub dy: Vec<i32>,
    pub wheel: Vec<i32>,
    pub keys: Vec<BTreeSet<String>>,
    pub press_before_move: Vec<bool>,
    /// `move_or_key` | `click_align` | `drag_start` | `drag_continue` | `drag_end`
    pub mode: String,
}

pub fn build_motor_system_prompt(objective: &str, action_only: bool) -> Result<String, String> {
    let clean = objective.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        return Err("motor objective 不能为空".to_owned());
    }
    let op_mode = if action_only {
        "Instant"
    } else {
        "Adaptive Thinking"
    };
    Ok(SYSTEM_PROMPT_TEMPLATE
        .replace("<operating_mode>", op_mode)
        .replace("<instruction>", &clean))
}

pub fn format_motor_hint(
    next_step: &str,
    target: Option<(f64, f64)>,
    until: Option<&str>,
) -> String {
    let mut parts = Vec::new();
    let clean_step: String = next_step
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(220)
        .collect();
    if !clean_step.is_empty() {
        parts.push(format!("Next step: {clean_step}"));
    }
    if let Some((tx, ty)) = target {
        let px = (tx.clamp(0.0, 1.0) * 100.0).round() as i32;
        let py = (ty.clamp(0.0, 1.0) * 100.0).round() as i32;
        parts.push(format!("Target location: ({px}% from left, {py}% from top)"));
    }
    if let Some(u) = until {
        let clean_u: String = u
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(120)
            .collect();
        if !clean_u.is_empty() {
            parts.push(format!("Until: {clean_u}"));
        }
    }
    parts.join(" | ")
}

fn canonical_motor_key(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "lb" | "lmb" => Some("LMB"),
        "rb" | "rmb" => Some("RMB"),
        "mb" | "mmb" => Some("MMB"),
        "zero" | "0" => Some("0"),
        "one" | "1" => Some("1"),
        "two" | "2" => Some("2"),
        "three" | "3" => Some("3"),
        "four" | "4" => Some("4"),
        "five" | "5" => Some("5"),
        "six" | "6" => Some("6"),
        "seven" | "7" => Some("7"),
        "eight" | "8" => Some("8"),
        "nine" | "9" => Some("9"),
        "a" => Some("a"),
        "b" => Some("b"),
        "c" => Some("c"),
        "d" => Some("d"),
        "e" => Some("e"),
        "f" => Some("f"),
        "g" => Some("g"),
        "h" => Some("h"),
        "i" => Some("i"),
        "j" => Some("j"),
        "k" => Some("k"),
        "l" => Some("l"),
        "m" => Some("m"),
        "n" => Some("n"),
        "o" => Some("o"),
        "p" => Some("p"),
        "q" => Some("q"),
        "r" => Some("r"),
        "s" => Some("s"),
        "t" => Some("t"),
        "u" => Some("u"),
        "v" => Some("v"),
        "w" => Some("w"),
        "x" => Some("x"),
        "y" => Some("y"),
        "z" => Some("z"),
        "f1" => Some("f1"),
        "f2" => Some("f2"),
        "f3" => Some("f3"),
        "f4" => Some("f4"),
        "f5" => Some("f5"),
        "f6" => Some("f6"),
        "f7" => Some("f7"),
        "f8" => Some("f8"),
        "f9" => Some("f9"),
        "f10" => Some("f10"),
        "f11" => Some("f11"),
        "f12" => Some("f12"),
        "caps" | "capslock" => Some("capslock"),
        "esc" | "escape" => Some("esc"),
        "alt" | "lalt" => Some("alt"),
        "ctrl" | "lctrl" => Some("ctrl"),
        "shift" | "lshift" => Some("shift"),
        "ralt" | "altright" => Some("altright"),
        "rctrl" | "ctrlright" => Some("ctrlright"),
        "rshift" | "shiftright" => Some("shiftright"),
        "space" => Some("space"),
        "tab" => Some("tab"),
        "backspace" => Some("backspace"),
        "enter" | "return" => Some("enter"),
        "printscreen" => Some("printscreen"),
        "insert" => Some("insert"),
        "delete" => Some("delete"),
        "home" => Some("home"),
        "end" => Some("end"),
        "pageup" => Some("pageup"),
        "pagedown" => Some("pagedown"),
        "left" => Some("left"),
        "up" => Some("up"),
        "right" => Some("right"),
        "down" => Some("down"),
        ";" => Some(";"),
        "=" => Some("="),
        "," => Some(","),
        "-" => Some("-"),
        "." => Some("."),
        "/" => Some("/"),
        "`" => Some("`"),
        "[" => Some("["),
        "\\" => Some("\\"),
        "]" => Some("]"),
        "'" => Some("'"),
        _ => None,
    }
}

fn is_mouse_button(key: &str) -> bool {
    matches!(key, "LMB" | "RMB" | "MMB")
}

fn is_modifier_key(key: &str) -> bool {
    matches!(
        key,
        "ctrl" | "ctrlright" | "alt" | "altright" | "shift" | "shiftright"
    )
}

fn mouse_button_name(key: &str) -> &'static str {
    match key {
        "RMB" => "right",
        "MMB" => "middle",
        _ => "left",
    }
}

fn clean_thought(raw: &str) -> String {
    let mut text = raw.to_owned();
    while let (Some(s), Some(e)) = (text.find("<think>"), text.find("</think>")) {
        if e > s {
            text.replace_range(s..(e + "</think>".len()), "");
        } else {
            break;
        }
    }
    if let Some(pos) = text.rfind("<think>") {
        text.truncate(pos);
    }
    for tok in [
        "</think>",
        "<|im_start|>",
        "<|im_end|>",
        "<|endoftext|>",
        THOUGHT_START,
        THOUGHT_END,
    ] {
        text = text.replace(tok, "");
    }
    text.trim().to_owned()
}

pub fn extract_annotation(thought: &str) -> Option<MotorAnnotation> {
    let start = thought.find("[ANNOTATE:")?;
    let rest = &thought[start + "[ANNOTATE:".len()..];
    let end = rest.find(']')?;
    let body = rest[..end].trim();
    if body.is_empty() {
        return None;
    }

    let mut nums = Vec::new();
    let mut label_tokens = Vec::new();
    for tok in body.split(|c: char| c.is_whitespace() || c == ',' || c == ':') {
        let t = tok.trim().trim_matches(|c| matches!(c, '(' | ')' | '"'));
        if t.is_empty() {
            continue;
        }
        if nums.len() < 2 {
            if let Ok(v) = t.parse::<i32>() {
                nums.push(v);
                continue;
            }
        }
        label_tokens.push(t);
    }

    let label = if label_tokens.is_empty() {
        body.to_owned()
    } else {
        label_tokens.join(" ")
    };

    Some(MotorAnnotation {
        raw: body.to_owned(),
        label,
        x: nums.first().copied(),
        y: nums.get(1).copied(),
    })
}

pub fn thought_signals_done(thought: &str) -> bool {
    let trimmed = thought
        .trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
    let Some(last) = trimmed.split_whitespace().last() else {
        return false;
    };
    matches!(last, "DONE" | "FAIL")
}

pub fn parse_motor_action(raw: &str) -> Result<MotorAction, String> {
    let start_count = raw.matches(ACTION_START).count();
    let end_count = raw.matches(ACTION_END).count();
    if start_count != 1 || end_count != 1 {
        return Err(format!(
            "motor 回复缺少唯一 action 标记（start={start_count}, end={end_count}）"
        ));
    }
    let a_start = raw.find(ACTION_START).unwrap();
    let a_end = raw.find(ACTION_END).unwrap();
    if a_end <= a_start {
        return Err("motor 回复 action 标记顺序错误".to_owned());
    }

    let before = &raw[..a_start];
    let thought_raw = if let (Some(ts), Some(te)) = (before.find(THOUGHT_START), before.find(THOUGHT_END)) {
        if te > ts {
            &before[ts + THOUGHT_START.len()..te]
        } else {
            before
        }
    } else {
        before
    };
    let thought = clean_thought(thought_raw);
    let annotation = extract_annotation(&thought);

    let inner = &raw[a_start + ACTION_START.len()..a_end];
    let parts: Vec<&str> = inner.split(ACTION_SEP).collect();
    if parts.len() != NUM_SLICES + 1 {
        return Err(format!(
            "期望 {} 个切片分组，实际得到 {}",
            NUM_SLICES,
            parts.len().saturating_sub(1)
        ));
    }

    let mouse_tokens: Vec<&str> = parts[0].split_whitespace().collect();
    if mouse_tokens.len() != 3 {
        return Err(format!("鼠标位移头格式错误: `{}`", parts[0].trim()));
    }
    let dx = mouse_tokens[0]
        .parse::<i32>()
        .map_err(|_| format!("无效 dx: `{}`", mouse_tokens[0]))?;
    let dy = mouse_tokens[1]
        .parse::<i32>()
        .map_err(|_| format!("无效 dy: `{}`", mouse_tokens[1]))?;
    let wheel = mouse_tokens[2]
        .parse::<i32>()
        .map_err(|_| format!("无效 wheel: `{}`", mouse_tokens[2]))?;

    if dx.abs() > MAX_MOUSE_DELTA || dy.abs() > MAX_MOUSE_DELTA || wheel.abs() > MAX_WHEEL_DELTA {
        return Err(format!(
            "鼠标位移或滚轮超出安全范围: dx={dx}, dy={dy}, wheel={wheel}"
        ));
    }

    let mut keys = Vec::with_capacity(NUM_SLICES);
    for group in &parts[1..] {
        let mut slice_keys = BTreeSet::new();
        for tok in group.split_whitespace() {
            let Some(canon) = canonical_motor_key(tok) else {
                return Err(format!("未知按键名: `{tok}`"));
            };
            slice_keys.insert(canon.to_owned());
        }
        keys.push(slice_keys);
    }

    Ok(MotorAction {
        dx,
        dy,
        wheel,
        keys,
        thought,
        annotation,
    })
}

pub fn split_int(total: i32, n: usize) -> Vec<i32> {
    if n == 0 {
        return Vec::new();
    }
    let sign = if total < 0 { -1 } else { 1 };
    let abs = total.unsigned_abs() as usize;
    let q = (abs / n) as i32;
    let r = abs % n;
    (0..n)
        .map(|i| sign * (q + if i < r { 1 } else { 0 }))
        .collect()
}

pub fn plan_motor_chunk(
    action: &MotorAction,
    scale_x: f64,
    scale_y: f64,
    held_mouse_at_start: bool,
) -> MotorChunkPlan {
    let n = action.keys.len();
    let sdx = ((action.dx as f64) * scale_x).round() as i32;
    let sdy = ((action.dy as f64) * scale_y).round() as i32;
    let wheel = split_int(action.wheel, n);
    let mut press_before = vec![false; n];

    let button_slices: Vec<usize> = action
        .keys
        .iter()
        .enumerate()
        .filter_map(|(i, ks)| ks.iter().any(|k| is_mouse_button(k)).then_some(i))
        .collect();

    if held_mouse_at_start {
        if let Some(&last_btn) = button_slices.last() {
            if last_btn < n.saturating_sub(1) {
                let move_n = last_btn + 1;
                let mut dxs = split_int(sdx, move_n);
                let mut dys = split_int(sdy, move_n);
                dxs.resize(n, 0);
                dys.resize(n, 0);
                return MotorChunkPlan {
                    dx: dxs,
                    dy: dys,
                    wheel,
                    keys: action.keys.clone(),
                    press_before_move: press_before,
                    mode: "drag_end".to_owned(),
                };
            }
        }
        return MotorChunkPlan {
            dx: split_int(sdx, n),
            dy: split_int(sdy, n),
            wheel,
            keys: action.keys.clone(),
            press_before_move: press_before,
            mode: "drag_continue".to_owned(),
        };
    }

    if button_slices.is_empty() {
        return MotorChunkPlan {
            dx: split_int(sdx, n),
            dy: split_int(sdy, n),
            wheel,
            keys: action.keys.clone(),
            press_before_move: press_before,
            mode: "move_or_key".to_owned(),
        };
    }

    let first = button_slices[0];
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for ks in &action.keys {
        for k in ks {
            if is_mouse_button(k) {
                *counts.entry(k.as_str()).or_insert(0) += 1;
            }
        }
    }
    let max_hold = counts.values().copied().max().unwrap_or(0);
    if max_hold >= 3 && (sdx != 0 || sdy != 0) {
        press_before[first] = true;
        return MotorChunkPlan {
            dx: split_int(sdx, n),
            dy: split_int(sdy, n),
            wheel,
            keys: action.keys.clone(),
            press_before_move: press_before,
            mode: "drag_start".to_owned(),
        };
    }

    let move_n = first + 1;
    let mut dxs = split_int(sdx, move_n);
    let mut dys = split_int(sdy, move_n);
    dxs.resize(n, 0);
    dys.resize(n, 0);
    MotorChunkPlan {
        dx: dxs,
        dy: dys,
        wheel,
        keys: action.keys.clone(),
        press_before_move: press_before,
        mode: "click_align".to_owned(),
    }
}

/// Draws a crisp high-contrast arrow cursor reticle onto a 1280x720 RGB image when the capture
/// source (e.g., virtual display / headless compositor) omits the hardware cursor.
fn draw_cursor_arrow(img: &mut RgbImage, cx: i32, cy: i32) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    for row in 0..16i32 {
        let span = if row < 11 { row + 1 } else { (16 - row).max(2) };
        for col in 0..span {
            let px = cx + col;
            let py = cy + row;
            if px < 0 || py < 0 || px >= w || py >= h {
                continue;
            }
            let is_border = col == 0 || col == span - 1 || row == 0 || row == 15;
            let color = if is_border {
                Rgb([12, 12, 12])
            } else {
                Rgb([255, 255, 255])
            };
            img.put_pixel(px as u32, py as u32, color);
        }
    }
}

/// Crops a `zoom`× close-up region centered around `(center_x, center_y)` from the full-resolution
/// capture, resizes it to `1280x720`, and draws a crisp cursor reticle at the predicted click point
/// so `OpenSkydive-9B` can fine-tune small buttons (~24–32px tall) to ~2–4px center precision.
pub fn prepare_fovea_crop_jpeg(
    raw_bytes: &[u8],
    device_id: &str,
    center_x: f64,
    center_y: f64,
    zoom: f64,
    draw_cursor: bool,
    quality: u8,
) -> Result<(String, u32, u32, u32, u32), String> {
    let decoded =
        image::load_from_memory(raw_bytes).map_err(|e| format!("解码 Fovea 截屏帧失败: {e}"))?;
    let orig_w = decoded.width().max(1);
    let orig_h = decoded.height().max(1);
    let mut rgb = decoded.to_rgb8();

    let private_cfg = LiveFrameRing::global().get_private_mode(device_id);
    if private_cfg.enabled {
        if let Some(rect) = private_cfg.mask_rect {
            apply_private_window_mask(&mut rgb, rect);
        }
    }

    let eff_zoom = zoom.clamp(1.25, 4.0);
    let crop_w = ((f64::from(orig_w) / eff_zoom).round() as u32)
        .clamp(320.min(orig_w), orig_w);
    let crop_h = ((f64::from(orig_h) / eff_zoom).round() as u32)
        .clamp(180.min(orig_h), orig_h);
    let max_x0 = orig_w.saturating_sub(crop_w) as i64;
    let max_y0 = orig_h.saturating_sub(crop_h) as i64;
    let x0 = (center_x.round() as i64 - (crop_w as i64) / 2).clamp(0, max_x0) as u32;
    let y0 = (center_y.round() as i64 - (crop_h as i64) / 2).clamp(0, max_y0) as u32;

    let dyn_img = DynamicImage::ImageRgb8(rgb);
    let cropped = dyn_img.crop_imm(x0, y0, crop_w, crop_h);
    let mut motor_rgb = cropped
        .resize_exact(MOTOR_W, MOTOR_H, FilterType::Triangle)
        .to_rgb8();

    if draw_cursor {
        let cmx = (((center_x - f64::from(x0)) / f64::from(crop_w.max(1))) * f64::from(MOTOR_W))
            .round() as i32;
        let cmy = (((center_y - f64::from(y0)) / f64::from(crop_h.max(1))) * f64::from(MOTOR_H))
            .round() as i32;
        draw_cursor_arrow(&mut motor_rgb, cmx, cmy);
    }

    let jpeg = encode_rgb_jpeg(&motor_rgb, quality.clamp(45, 92))?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
    Ok((b64, x0, y0, crop_w, crop_h))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoveaRefineOutcome {
    pub applied: bool,
    pub aborted_click: bool,
    pub refine_dx: i32,
    pub refine_dy: i32,
}

/// Applies a 2× Fovea Zoom close-up correction to a pending `click_align` chunk.
/// - If the zoomed model confirms with a mouse button press, shifts the landing point by the
///   zoom-scaled `(refine_dx, refine_dy)` while preserving exact slice alignment.
/// - If the zoomed model abstains from clicking and moves away (`>= 20px`), safely aborts the
///   click (`mode = "fovea_realign"`) and repositions the cursor instead of misclicking.
pub fn apply_fovea_refinement(
    plan: &mut MotorChunkPlan,
    zoom_action: &MotorAction,
    crop_w: u32,
    crop_h: u32,
) -> FoveaRefineOutcome {
    if plan.mode != "click_align" || plan.keys.is_empty() {
        return FoveaRefineOutcome {
            applied: false,
            aborted_click: false,
            refine_dx: 0,
            refine_dy: 0,
        };
    }

    let scale_x = f64::from(crop_w.max(1)) / f64::from(MOTOR_W);
    let scale_y = f64::from(crop_h.max(1)) / f64::from(MOTOR_H);
    let max_dx = ((crop_w as i32) * 35 / 100).max(24);
    let max_dy = ((crop_h as i32) * 35 / 100).max(24);
    let rdx = ((f64::from(zoom_action.dx) * scale_x).round() as i32).clamp(-max_dx, max_dx);
    let rdy = ((f64::from(zoom_action.dy) * scale_y).round() as i32).clamp(-max_dy, max_dy);

    let zoom_has_btn = zoom_action
        .keys
        .iter()
        .any(|ks| ks.iter().any(|k| is_mouse_button(k)));

    let orig_sdx: i32 = plan.dx.iter().sum();
    let orig_sdy: i32 = plan.dy.iter().sum();
    let n = plan.keys.len();

    if zoom_has_btn {
        let Some(first_btn) = plan
            .keys
            .iter()
            .position(|ks| ks.iter().any(|k| is_mouse_button(k)))
        else {
            return FoveaRefineOutcome {
                applied: false,
                aborted_click: false,
                refine_dx: 0,
                refine_dy: 0,
            };
        };
        let move_n = first_btn + 1;
        let mut dxs = split_int(orig_sdx + rdx, move_n);
        let mut dys = split_int(orig_sdy + rdy, move_n);
        dxs.resize(n, 0);
        dys.resize(n, 0);
        plan.dx = dxs;
        plan.dy = dys;
        return FoveaRefineOutcome {
            applied: true,
            aborted_click: false,
            refine_dx: rdx,
            refine_dy: rdy,
        };
    }

    if rdx.abs() + rdy.abs() >= 20 {
        for ks in &mut plan.keys {
            ks.retain(|k| !is_mouse_button(k));
        }
        plan.dx = split_int(orig_sdx + rdx, n);
        plan.dy = split_int(orig_sdy + rdy, n);
        plan.mode = "fovea_realign".to_owned();
        return FoveaRefineOutcome {
            applied: true,
            aborted_click: true,
            refine_dx: rdx,
            refine_dy: rdy,
        };
    }

    FoveaRefineOutcome {
        applied: false,
        aborted_click: false,
        refine_dx: 0,
        refine_dy: 0,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalGroundingResult {
    pub objective: String,
    pub target_norm: Option<(f64, f64)>,
    pub latency_ms: u64,
}

pub fn objective_has_non_ascii(s: &str) -> bool {
    !s.is_ascii()
}

pub fn is_multi_point_drag_objective(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    let has_drag = lower.contains("drag") || s.contains("框选") || s.contains("画框");
    let has_two_points = (lower.contains("start") && lower.contains("end"))
        || (lower.contains("from") && lower.contains("to"))
        || lower.contains("diagonal")
        || (s.contains("从") && s.contains("到"));
    has_drag && has_two_points
}

pub fn parse_local_grounding_json(
    raw: &str,
    original_objective: &str,
    latency_ms: u64,
) -> Option<LocalGroundingResult> {
    let cleaned = clean_thought(raw);
    let start = cleaned.find('{')?;
    let end = cleaned.rfind('}')?;
    if end <= start {
        return None;
    }
    let val: Value = serde_json::from_str(&cleaned[start..=end]).ok()?;
    let eng_obj = val
        .get("objective")
        .and_then(Value::as_str)
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| original_objective.to_owned());

    let x_raw = val
        .get("x")
        .or_else(|| val.get("x_1000"))
        .or_else(|| val.get("x_pct"))
        .and_then(Value::as_f64);
    let y_raw = val
        .get("y")
        .or_else(|| val.get("y_1000"))
        .or_else(|| val.get("y_pct"))
        .and_then(Value::as_f64);

    let target_norm = match (x_raw, y_raw) {
        (Some(x), Some(y)) if (0.0..=1000.0).contains(&x) && (0.0..=1000.0).contains(&y) => {
            Some(((x / 1000.0).clamp(0.0, 1.0), (y / 1000.0).clamp(0.0, 1.0)))
        }
        _ => None,
    };

    Some(LocalGroundingResult {
        objective: eng_obj,
        target_norm,
        latency_ms,
    })
}

/// Calls the co-resident local screen VLM (`127.0.0.1:11439`, Qwen3VL-4B-Instruct, ~450ms) once
/// at episode start to ground Chinese/bilingual instructions onto exact on-screen English labels
/// and normalized `0..1000` target coordinates before handing off to `OpenSkydive-9B`.
async fn ground_objective_via_local_vlm(
    raw_bytes: &[u8],
    device_id: &str,
    objective: &str,
) -> Option<LocalGroundingResult> {
    if std::env::var("ASTMORA_MOTOR_LOCAL_GROUNDING")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off"))
    {
        return None;
    }
    let endpoint = crate::devices::live_text_screen::configured_vlm_endpoint()?;
    let model = std::env::var("ASTMORA_SCREEN_VLM_MODEL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_LOCAL_GROUNDER_MODEL.to_owned());

    let decoded = image::load_from_memory(raw_bytes).ok()?;
    let mut rgb = decoded.to_rgb8();
    let private_cfg = LiveFrameRing::global().get_private_mode(device_id);
    if private_cfg.enabled {
        if let Some(rect) = private_cfg.mask_rect {
            apply_private_window_mask(&mut rgb, rect);
        }
    }
    let small = DynamicImage::ImageRgb8(rgb)
        .resize(960, 540, FilterType::Triangle)
        .to_rgb8();
    let jpeg = encode_rgb_jpeg(&small, 76).ok()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);

    let sys = "You ground a desktop GUI instruction onto the provided screenshot for an English visual-motor controller. \
               Translate any Chinese intent into a concise, actionable English sentence referencing the EXACT visible UI text/control and screen region (e.g. 'Drag the Exposure slider in the right Inspector panel to 85%' or 'Click the green Export button at the top-right'). \
               Also predict the center of the target control in 0-1000 normalized screen coordinates (x: 0=left..1000=right, y: 0=top..1000=bottom). \
               Reply ONLY with compact JSON: {\"objective\":\"...\",\"x\":500,\"y\":500}";
    let payload = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": sys },
            {
                "role": "user",
                "content": [
                    { "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{b64}") } },
                    { "type": "text", "text": format!("Instruction: {objective}") }
                ]
            }
        ],
        "temperature": 0.0,
        "max_tokens": 110,
        "stream": false,
    });

    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(3500))
        .build()
        .ok()?;
    let started = Instant::now();
    let resp = http
        .post(format!("{endpoint}/chat/completions"))
        .json(&payload)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: Value = resp.json().await.ok()?;
    let content = body
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)?;
    parse_local_grounding_json(content, objective, started.elapsed().as_millis() as u64)
}

pub fn prepare_motor_frame_jpeg(
    raw_bytes: &[u8],
    device_id: &str,
    draw_cursor: Option<(f64, f64, u32, u32)>,
    quality: u8,
) -> Result<(String, u32, u32), String> {
    let decoded =
        image::load_from_memory(raw_bytes).map_err(|e| format!("解码 Motor 截屏帧失败: {e}"))?;
    let orig_w = decoded.width().max(1);
    let orig_h = decoded.height().max(1);
    let mut rgb = decoded.to_rgb8();

    let private_cfg = LiveFrameRing::global().get_private_mode(device_id);
    if private_cfg.enabled {
        if let Some(rect) = private_cfg.mask_rect {
            apply_private_window_mask(&mut rgb, rect);
        }
    }

    let dyn_img = DynamicImage::ImageRgb8(rgb);
    let mut motor_rgb = if orig_w != MOTOR_W || orig_h != MOTOR_H {
        dyn_img
            .resize_exact(MOTOR_W, MOTOR_H, FilterType::Triangle)
            .to_rgb8()
    } else {
        dyn_img.to_rgb8()
    };

    if let Some((cx, cy, sw, sh)) = draw_cursor {
        let mx = ((cx / (sw.max(1) as f64)) * (MOTOR_W as f64)).round() as i32;
        let my = ((cy / (sh.max(1) as f64)) * (MOTOR_H as f64)).round() as i32;
        draw_cursor_arrow(&mut motor_rgb, mx, my);
    }

    let jpeg = encode_rgb_jpeg(&motor_rgb, quality.clamp(45, 92))?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
    Ok((b64, orig_w, orig_h))
}

#[derive(Clone, Debug)]
pub struct MotorHistoryTurn {
    pub frame_jpeg_b64: String,
    pub hint: Option<String>,
    pub reply_raw: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MotorInferReply {
    pub raw_text: String,
    pub latency_ms: u64,
    pub model: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MotorHealthStatus {
    pub healthy: bool,
    pub endpoint: String,
    pub configured_model: String,
    pub loaded_models: Vec<String>,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn build_motor_chat_messages(
    system_prompt: &str,
    history: &VecDeque<MotorHistoryTurn>,
    current_frame_b64: &str,
    hint: Option<&str>,
) -> Vec<Value> {
    let mut messages = Vec::with_capacity(1 + history.len() * 2 + 1);
    messages.push(json!({
        "role": "system",
        "content": system_prompt,
    }));
    for turn in history {
        let mut user_parts = vec![json!({
            "type": "image_url",
            "image_url": {
                "url": format!("data:image/jpeg;base64,{}", turn.frame_jpeg_b64)
            }
        })];
        if let Some(ref h) = turn.hint {
            if !h.trim().is_empty() {
                user_parts.push(json!({ "type": "text", "text": h }));
            }
        }
        messages.push(json!({ "role": "user", "content": user_parts }));
        messages.push(json!({ "role": "assistant", "content": turn.reply_raw }));
    }

    let mut cur_parts = vec![json!({
        "type": "image_url",
        "image_url": {
            "url": format!("data:image/jpeg;base64,{current_frame_b64}")
        }
    })];
    if let Some(h) = hint.map(str::trim).filter(|s| !s.is_empty()) {
        cur_parts.push(json!({ "type": "text", "text": h }));
    }
    messages.push(json!({ "role": "user", "content": cur_parts }));
    messages
}

fn motor_health_cache() -> &'static Mutex<HashMap<String, (Instant, MotorHealthStatus)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, MotorHealthStatus)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn invalidate_motor_health_cache() {
    if let Ok(mut cache) = motor_health_cache().lock() {
        cache.clear();
    }
}

#[derive(Clone)]
pub struct LocalMotorClient {
    config: LocalMotorConfig,
    http: reqwest::Client,
}

impl LocalMotorClient {
    pub fn from_env() -> Self {
        Self::new(LocalMotorConfig::from_env())
    }

    pub fn new(config: LocalMotorConfig) -> Self {
        let mut builder = reqwest::Client::builder().timeout(Duration::from_millis(config.timeout_ms));
        if config.endpoint.is_empty()
            || crate::http::audio::is_local_or_private_endpoint(&config.endpoint)
        {
            builder = builder.no_proxy();
        }
        let http = builder.build().unwrap_or_else(|_| reqwest::Client::new());
        Self { config, http }
    }

    pub fn is_enabled(&self) -> bool {
        self.config.is_enabled()
    }

    pub fn config(&self) -> &LocalMotorConfig {
        &self.config
    }

    pub async fn health(&self) -> MotorHealthStatus {
        if !self.is_enabled() {
            return MotorHealthStatus {
                healthy: false,
                endpoint: String::new(),
                configured_model: self.config.model.clone(),
                loaded_models: Vec::new(),
                latency_ms: 0,
                error: Some("visual_motor_disabled".to_owned()),
            };
        }
        if let Ok(cache) = motor_health_cache().lock() {
            if let Some((checked_at, status)) = cache.get(&self.config.endpoint) {
                if checked_at.elapsed() < Duration::from_secs(15) {
                    return status.clone();
                }
            }
        }
        let started = Instant::now();
        let url = format!("{}/models", self.config.endpoint);
        let mut req = self.http.get(&url).timeout(Duration::from_secs(4));
        if let Some(ref key) = self.config.api_key {
            req = req.bearer_auth(key);
        }
        let result = match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                let val: Value = resp.json().await.unwrap_or_else(|_| json!({}));
                let mut loaded = Vec::new();
                if let Some(arr) = val.get("data").and_then(Value::as_array) {
                    for item in arr {
                        if let Some(id) = item.get("id").and_then(Value::as_str) {
                            loaded.push(id.to_owned());
                        }
                    }
                }
                MotorHealthStatus {
                    healthy: true,
                    endpoint: self.config.endpoint.clone(),
                    configured_model: self.config.model.clone(),
                    loaded_models: loaded,
                    latency_ms: started.elapsed().as_millis() as u64,
                    error: None,
                }
            }
            Ok(resp) => MotorHealthStatus {
                healthy: false,
                endpoint: self.config.endpoint.clone(),
                configured_model: self.config.model.clone(),
                loaded_models: Vec::new(),
                latency_ms: started.elapsed().as_millis() as u64,
                error: Some(format!("HTTP {}", resp.status().as_u16())),
            },
            Err(err) => MotorHealthStatus {
                healthy: false,
                endpoint: self.config.endpoint.clone(),
                configured_model: self.config.model.clone(),
                loaded_models: Vec::new(),
                latency_ms: started.elapsed().as_millis() as u64,
                error: Some(err.to_string()),
            },
        };
        if let Ok(mut cache) = motor_health_cache().lock() {
            cache.insert(self.config.endpoint.clone(), (Instant::now(), result.clone()));
        }
        result
    }

    pub async fn infer_step(
        &self,
        history: &VecDeque<MotorHistoryTurn>,
        current_frame_b64: &str,
        objective: &str,
        hint: Option<&str>,
        action_only: bool,
    ) -> Result<MotorInferReply, String> {
        self.infer_step_with_cache(history, current_frame_b64, objective, hint, action_only, true)
            .await
    }

    pub async fn infer_fovea_step(
        &self,
        crop_frame_b64: &str,
        objective: &str,
    ) -> Result<MotorInferReply, String> {
        let empty = VecDeque::new();
        self.infer_step_with_cache(&empty, crop_frame_b64, objective, None, true, false)
            .await
    }

    async fn infer_step_with_cache(
        &self,
        history: &VecDeque<MotorHistoryTurn>,
        current_frame_b64: &str,
        objective: &str,
        hint: Option<&str>,
        action_only: bool,
        cache_prompt: bool,
    ) -> Result<MotorInferReply, String> {
        let sys_prompt = build_motor_system_prompt(objective, action_only)?;
        let messages = build_motor_chat_messages(&sys_prompt, history, current_frame_b64, hint);
        let payload = json!({
            "model": self.config.model,
            "messages": messages,
            "temperature": 0.0,
            "top_p": 1.0,
            "max_tokens": if action_only { 64 } else { 256 },
            "stream": false,
            "cache_prompt": cache_prompt,
        });

        let url = format!("{}/chat/completions", self.config.endpoint);
        let started = Instant::now();
        let mut req = self.http.post(&url).json(&payload);
        if let Some(ref key) = self.config.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("请求本地 Motor 服务失败 ({url}): {e}"))?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析本地 Motor 响应失败: {e}"))?;
        if !status.is_success() {
            return Err(format!("本地 Motor 返回错误 {status}: {body}"));
        }
        let raw_text = body
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .trim_end_matches("<|im_end|>")
            .trim_end_matches("<|endoftext|>")
            .trim()
            .to_owned();
        if raw_text.is_empty() {
            return Err("本地 Motor 返回空内容".to_owned());
        }
        Ok(MotorInferReply {
            raw_text,
            latency_ms: started.elapsed().as_millis() as u64,
            model: body
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or(&self.config.model)
                .to_owned(),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActiveMotorEpisode {
    pub episode_id: String,
    pub device_id: String,
    pub objective: String,
    pub started_at: String,
}

struct RunningEpisodeHandle {
    meta: ActiveMotorEpisode,
    cancel_tx: watch::Sender<bool>,
}

/// Global registry for active local motor episodes, enabling instant cancellation (< 1ms).
pub struct MotorEpisodeRegistry {
    running: Mutex<HashMap<String, RunningEpisodeHandle>>,
}

impl MotorEpisodeRegistry {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<MotorEpisodeRegistry> = OnceLock::new();
        INSTANCE.get_or_init(|| Self {
            running: Mutex::new(HashMap::new()),
        })
    }

    pub fn register(
        &self,
        device_id: &str,
        objective: &str,
    ) -> (ActiveMotorEpisode, watch::Receiver<bool>) {
        let key = device_id.trim().to_owned();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let meta = ActiveMotorEpisode {
            episode_id: format!("mot-{}", Uuid::new_v4().simple()),
            device_id: key.clone(),
            objective: objective.chars().take(180).collect(),
            started_at: Utc::now().to_rfc3339(),
        };
        let mut guard = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = guard.remove(&key) {
            let _ = prev.cancel_tx.send(true);
        }
        guard.insert(
            key,
            RunningEpisodeHandle {
                meta: meta.clone(),
                cancel_tx,
            },
        );
        (meta, cancel_rx)
    }

    pub fn finish(&self, device_id: &str, episode_id: &str) {
        let key = device_id.trim();
        let mut guard = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if guard
            .get(key)
            .is_some_and(|h| h.meta.episode_id == episode_id)
        {
            guard.remove(key);
        }
    }

    pub fn stop_device(&self, device_id: &str) -> bool {
        let key = device_id.trim();
        let mut guard = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = guard.remove(key) {
            let _ = handle.cancel_tx.send(true);
            true
        } else {
            false
        }
    }

    pub fn stop_all(&self) -> usize {
        let mut guard = self.running.lock().unwrap_or_else(|e| e.into_inner());
        let count = guard.len();
        for (_, handle) in guard.drain() {
            let _ = handle.cancel_tx.send(true);
        }
        count
    }

    pub fn list_active(&self) -> Vec<ActiveMotorEpisode> {
        let guard = self.running.lock().unwrap_or_else(|e| e.into_inner());
        guard.values().map(|h| h.meta.clone()).collect()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MotorRunOptions {
    pub objective: String,
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub display_id: i32,
    #[serde(default = "default_max_steps")]
    pub max_steps: usize,
    #[serde(default = "default_max_seconds")]
    pub max_seconds: u64,
    #[serde(default)]
    pub action_only: bool,
    #[serde(default = "default_slice_ms")]
    pub slice_ms: u64,
    #[serde(default)]
    pub draw_cursor: bool,
    #[serde(default = "default_fovea_zoom")]
    pub fovea_zoom: bool,
    #[serde(default)]
    pub pointer_x: Option<f64>,
    #[serde(default)]
    pub pointer_y: Option<f64>,
}

fn default_max_steps() -> usize {
    DEFAULT_MAX_STEPS
}
fn default_max_seconds() -> u64 {
    DEFAULT_MAX_SECONDS
}
fn default_slice_ms() -> u64 {
    DEFAULT_SLICE_MS
}
fn default_fovea_zoom() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MotorProgressEvent {
    Started {
        episode_id: String,
        device_id: String,
        model: String,
        mode: String,
    },
    Step {
        step: usize,
        infer_ms: u64,
        dispatch_ms: u64,
        chunk_mode: String,
        action: String,
        thought: String,
        cursor: [i64; 2],
    },
    Done {
        episode_id: String,
        reason: String,
        steps: usize,
        median_infer_ms: u64,
        total_ms: u64,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MotorRunReport {
    pub ok: bool,
    pub episode_id: String,
    pub device_id: String,
    pub model: String,
    pub control_mode: String,
    pub reason: String,
    pub steps: usize,
    pub parse_errors: usize,
    pub median_infer_ms: u64,
    pub total_ms: u64,
    pub final_cursor: [i64; 2],
    pub last_thought: String,
    pub step_logs: Vec<Value>,
}

/// Applies one planned 6-slice motor chunk against Astmora's `input.action` RPC, tracking
/// virtual cursor coordinates and held mouse buttons so drags remain continuous across chunks.
#[allow(clippy::too_many_arguments)]
async fn execute_motor_chunk<F, Fut>(
    device_id: &str,
    display_id: i32,
    mode: ControlMode,
    plan: &MotorChunkPlan,
    action: &MotorAction,
    screen_w: u32,
    screen_h: u32,
    cursor_x: &mut f64,
    cursor_y: &mut f64,
    held_buttons: &mut BTreeSet<String>,
    slice_ms: u64,
    invoke_raw: &mut F,
) -> Result<u64, String>
where
    F: FnMut(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let arbiter = DeviceTakeoverArbiter::global();
    let started = Instant::now();
    let sw = f64::from(screen_w.max(1));
    let sh = f64::from(screen_h.max(1));

    // Guide mode: emit screen annotation / pointer cue only; never mutate input.
    if mode == ControlMode::Guide {
        let next_x = (*cursor_x + f64::from(plan.dx.iter().sum::<i32>())).clamp(0.0, sw - 1.0);
        let next_y = (*cursor_y + f64::from(plan.dy.iter().sum::<i32>())).clamp(0.0, sh - 1.0);
        *cursor_x = next_x;
        *cursor_y = next_y;
        let (ox, oy, label) = if let Some(ref ann) = action.annotation {
            let ax = ann
                .x
                .map(|v| (f64::from(v) / f64::from(MOTOR_W)) * sw)
                .unwrap_or(next_x);
            let ay = ann
                .y
                .map(|v| (f64::from(v) / f64::from(MOTOR_H)) * sh)
                .unwrap_or(next_y);
            (ax, ay, ann.label.clone())
        } else {
            (
                next_x,
                next_y,
                if action.thought.is_empty() {
                    format!("[Motor] {}", plan.mode)
                } else {
                    action.thought.chars().take(60).collect()
                },
            )
        };
        arbiter.emit_overlay(OverlayDrawEvent {
            id: format!("mot-guide-{}", Uuid::new_v4().simple()),
            device_id: device_id.to_owned(),
            display_id,
            kind: "circle".to_owned(),
            x: Some(ox),
            y: Some(oy),
            x2: None,
            y2: None,
            radius: Some(26.0),
            width: None,
            height: None,
            normalized: false,
            label,
            color: Some("#10b981".to_owned()),
            ttl_ms: Some(3000),
            dry_run: false,
        });
        return Ok(started.elapsed().as_millis() as u64);
    }

    // DryRun mode: draw yellow dashed preview overlay without touching physical input.
    if mode == ControlMode::DryRun {
        let start_x = *cursor_x;
        let start_y = *cursor_y;
        let end_x = (start_x + f64::from(plan.dx.iter().sum::<i32>())).clamp(0.0, sw - 1.0);
        let end_y = (start_y + f64::from(plan.dy.iter().sum::<i32>())).clamp(0.0, sh - 1.0);
        *cursor_x = end_x;
        *cursor_y = end_y;
        let kind = if plan.mode.starts_with("drag") {
            "arrow"
        } else {
            "point"
        };
        arbiter.emit_overlay(OverlayDrawEvent {
            id: format!("mot-dry-{}", Uuid::new_v4().simple()),
            device_id: device_id.to_owned(),
            display_id,
            kind: kind.to_owned(),
            x: Some(start_x),
            y: Some(start_y),
            x2: Some(end_x),
            y2: Some(end_y),
            radius: None,
            width: None,
            height: None,
            normalized: false,
            label: format!("[演练 Motor] {}", action.describe()),
            color: Some("#f59e0b".to_owned()),
            ttl_ms: Some(2500),
            dry_run: true,
        });
        return Ok(started.elapsed().as_millis() as u64);
    }

    if let Err(err) = arbiter.check_ai_action_allowed(device_id, "input.action") {
        return Err(err);
    }

    // Also emit annotation overlay if the model requested `[ANNOTATE:...]` without clicking.
    if let Some(ref ann) = action.annotation {
        let ax = ann
            .x
            .map(|v| (f64::from(v) / f64::from(MOTOR_W)) * sw)
            .unwrap_or(*cursor_x);
        let ay = ann
            .y
            .map(|v| (f64::from(v) / f64::from(MOTOR_H)) * sh)
            .unwrap_or(*cursor_y);
        arbiter.emit_overlay(OverlayDrawEvent {
            id: format!("mot-ann-{}", Uuid::new_v4().simple()),
            device_id: device_id.to_owned(),
            display_id,
            kind: "circle".to_owned(),
            x: Some(ax),
            y: Some(ay),
            x2: None,
            y2: None,
            radius: Some(24.0),
            width: None,
            height: None,
            normalized: false,
            label: ann.label.clone(),
            color: Some("#22c55e".to_owned()),
            ttl_ms: Some(3500),
            dry_run: false,
        });
    }

    let mut prev_kbd: BTreeSet<String> = BTreeSet::new();
    let total_slices = plan.keys.len();

    for i in 0..total_slices {
        let dx_i = plan.dx[i];
        let dy_i = plan.dy[i];
        let wh_i = plan.wheel[i];
        let slice_keys = &plan.keys[i];

        let target_btns: BTreeSet<String> = slice_keys
            .iter()
            .filter(|k| is_mouse_button(k))
            .cloned()
            .collect();
        let target_kbd: BTreeSet<String> = slice_keys
            .iter()
            .filter(|k| !is_mouse_button(k))
            .cloned()
            .collect();

        // 1. If drag_start requests pressing before moving, press buttons first.
        if plan.press_before_move[i] {
            for btn in target_btns.difference(held_buttons) {
                invoke_raw(
                    "input.action".to_owned(),
                    json!({
                        "kind": "mouse",
                        "action": "down",
                        "button": mouse_button_name(btn),
                        "x": cursor_x.round() as i64,
                        "y": cursor_y.round() as i64,
                    }),
                )
                .await?;
            }
            for btn in target_btns.iter() {
                held_buttons.insert(btn.clone());
            }
        }

        // 2. Apply pointer movement for this slice.
        if dx_i != 0 || dy_i != 0 {
            *cursor_x = (*cursor_x + f64::from(dx_i)).clamp(0.0, sw - 1.0);
            *cursor_y = (*cursor_y + f64::from(dy_i)).clamp(0.0, sh - 1.0);
            invoke_raw(
                "input.action".to_owned(),
                json!({
                    "kind": "mouse",
                    "action": "move",
                    "x": cursor_x.round() as i64,
                    "y": cursor_y.round() as i64,
                }),
            )
            .await?;
        }

        // 3. Mouse button transitions (press newly active, release no-longer-held).
        let to_press: Vec<String> = target_btns.difference(held_buttons).cloned().collect();
        let to_release: Vec<String> = held_buttons.difference(&target_btns).cloned().collect();
        for btn in &to_press {
            invoke_raw(
                "input.action".to_owned(),
                json!({
                    "kind": "mouse",
                    "action": "down",
                    "button": mouse_button_name(btn),
                    "x": cursor_x.round() as i64,
                    "y": cursor_y.round() as i64,
                }),
            )
            .await?;
            held_buttons.insert(btn.clone());
        }
        for btn in &to_release {
            invoke_raw(
                "input.action".to_owned(),
                json!({
                    "kind": "mouse",
                    "action": "up",
                    "button": mouse_button_name(btn),
                    "x": cursor_x.round() as i64,
                    "y": cursor_y.round() as i64,
                }),
            )
            .await?;
            held_buttons.remove(btn);
        }

        // 4. Wheel scroll: OpenSkydive wheel > 0 = up, astmora-control dy > 0 = down.
        if wh_i != 0 {
            invoke_raw(
                "input.action".to_owned(),
                json!({
                    "kind": "mouse",
                    "action": "scroll",
                    "x": cursor_x.round() as i64,
                    "y": cursor_y.round() as i64,
                    "dy": -wh_i,
                }),
            )
            .await?;
        }

        // 5. Newly pressed keyboard keys/chords in this slice.
        let newly_pressed: Vec<String> = target_kbd.difference(&prev_kbd).cloned().collect();
        if !newly_pressed.is_empty() {
            let active_mods: Vec<String> = target_kbd
                .iter()
                .filter(|k| is_modifier_key(k))
                .cloned()
                .collect();
            let non_mods: Vec<String> = newly_pressed
                .iter()
                .filter(|k| !is_modifier_key(k))
                .cloned()
                .collect();
            for key in non_mods {
                let mut chord = active_mods.clone();
                chord.push(key);
                let is_hotkey = chord.len() > 1;
                invoke_raw(
                    "input.action".to_owned(),
                    json!({
                        "kind": if is_hotkey { "hotkey" } else { "key" },
                        "key": chord.join("+"),
                    }),
                )
                .await?;
            }
        }
        prev_kbd = target_kbd;

        if slice_ms > 0 && i + 1 < total_slices && (!action.is_noop() || !held_buttons.is_empty()) {
            tokio::time::sleep(Duration::from_millis(slice_ms.clamp(5, 80))).await;
        }
    }

    // Critical click_align fix: if OpenSkydive-9B placed a click (1-2 slices of LMB/RMB/MMB) on
    // the trailing slice (slice 5), release the button right after the slice dwell instead of
    // holding it across the ~650ms inference gap to the next chunk (which turned clicks into drags).
    if plan.mode == "click_align" && !held_buttons.is_empty() {
        if slice_ms > 0 {
            tokio::time::sleep(Duration::from_millis(slice_ms.clamp(12, 45))).await;
        }
        let release_all: Vec<String> = held_buttons.iter().cloned().collect();
        for btn in &release_all {
            invoke_raw(
                "input.action".to_owned(),
                json!({
                    "kind": "mouse",
                    "action": "up",
                    "button": mouse_button_name(btn),
                    "x": cursor_x.round() as i64,
                    "y": cursor_y.round() as i64,
                }),
            )
            .await?;
            held_buttons.remove(btn);
        }
    }

    arbiter.record_ai_activity(device_id, "input.action", display_id);
    LiveFrameRing::global().notify_action_burst(device_id, display_id, Duration::from_secs(2));

    if !action.is_noop() {
        arbiter.emit_gesture(AiGestureEvent {
            device_id: device_id.to_owned(),
            display_id,
            kind: if plan.mode.starts_with("drag") {
                "swipe".to_owned()
            } else if plan.mode == "click_align" {
                "tap".to_owned()
            } else {
                "move".to_owned()
            },
            x: Some(*cursor_x),
            y: Some(*cursor_y),
            x2: None,
            y2: None,
            normalized: false,
            duration_ms: Some((total_slices as u64) * slice_ms),
            label: format!("Motor {}", plan.mode),
        });
        LiveTrajectoryRecorder::global().record_step(
            device_id,
            LiveTrajectoryStep {
                op: plan.mode.clone(),
                target: None,
                x: Some(cursor_x.round() as i64),
                y: Some(cursor_y.round() as i64),
                text: None,
                key: None,
                url: None,
                recorded_at: Utc::now().to_rfc3339(),
            },
        );
    }

    Ok(started.elapsed().as_millis() as u64)
}

/// Runs a single local motor inference step (optionally executing it) against the target device.
#[allow(clippy::too_many_arguments)]
pub async fn run_motor_single_step<F, Fut>(
    client: &LocalMotorClient,
    device_id: &str,
    opts: &MotorRunOptions,
    execute: bool,
    mut invoke_raw: F,
) -> Result<Value, String>
where
    F: FnMut(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let mut cap_params = json!({
        "max_edge": 1920,
        "quality": 82,
    });
    if opts.display_id > 0 {
        cap_params["display_id"] = json!(opts.display_id);
        cap_params["displayId"] = json!(opts.display_id);
    }
    if let Some(ref d) = opts.display {
        if !d.trim().is_empty() {
            cap_params["display"] = json!(d.trim());
        }
    }

    let obs_start = Instant::now();
    let cap_val = invoke_raw("screen.capture".to_owned(), cap_params).await?;
    let (raw_bytes, sw, sh) = extract_image_from_capture(&cap_val)?;
    let _ = LiveFrameRing::global().ingest_frame_bytes(
        device_id,
        opts.display_id,
        &raw_bytes,
        0.5,
        None,
        None,
        1280,
        78,
    );
    let mut cursor_x = opts.pointer_x.unwrap_or_else(|| f64::from(sw.max(1)) / 2.0);
    let mut cursor_y = opts.pointer_y.unwrap_or_else(|| f64::from(sh.max(1)) / 2.0);
    let draw_hint = opts.draw_cursor.then_some((cursor_x, cursor_y, sw, sh));
    let (frame_b64, orig_w, orig_h) = prepare_motor_frame_jpeg(&raw_bytes, device_id, draw_hint, 82)?;
    let observe_ms = obs_start.elapsed().as_millis() as u64;

    let history = VecDeque::new();
    let reply = client
        .infer_step(
            &history,
            &frame_b64,
            &opts.objective,
            opts.hint.as_deref(),
            opts.action_only,
        )
        .await?;
    let action = parse_motor_action(&reply.raw_text)?;
    let scale_x = f64::from(orig_w) / f64::from(MOTOR_W);
    let scale_y = f64::from(orig_h) / f64::from(MOTOR_H);
    let mut plan = plan_motor_chunk(&action, scale_x, scale_y, false);

    let mode = DeviceTakeoverArbiter::global()
        .snapshot(device_id)
        .control_mode;
    let mut fovea_meta: Option<Value> = None;
    if execute
        && opts.fovea_zoom
        && plan.mode == "click_align"
        && matches!(mode, ControlMode::Drive | ControlMode::Background)
        && orig_w >= 800
        && orig_h >= 600
    {
        let pred_x = (cursor_x + f64::from(plan.dx.iter().sum::<i32>()))
            .clamp(0.0, f64::from(orig_w) - 1.0);
        let pred_y = (cursor_y + f64::from(plan.dy.iter().sum::<i32>()))
            .clamp(0.0, f64::from(orig_h) - 1.0);
        if let Ok((crop_b64, _x0, _y0, crop_w, crop_h)) =
            prepare_fovea_crop_jpeg(&raw_bytes, device_id, pred_x, pred_y, 2.0, true, 84)
        {
            if let Ok(z_reply) = client.infer_fovea_step(&crop_b64, &opts.objective).await {
                if let Ok(z_act) = parse_motor_action(&z_reply.raw_text) {
                    let outcome = apply_fovea_refinement(&mut plan, &z_act, crop_w, crop_h);
                    fovea_meta = Some(json!({
                        "applied": outcome.applied,
                        "aborted_click": outcome.aborted_click,
                        "refine_dx": outcome.refine_dx,
                        "refine_dy": outcome.refine_dy,
                        "infer_ms": z_reply.latency_ms,
                    }));
                }
            }
        }
    }

    let mut held = BTreeSet::new();
    let dispatch_ms = if execute {
        let d = execute_motor_chunk(
            device_id,
            opts.display_id,
            mode,
            &plan,
            &action,
            orig_w,
            orig_h,
            &mut cursor_x,
            &mut cursor_y,
            &mut held,
            opts.slice_ms,
            &mut invoke_raw,
        )
        .await?;
        if !held.is_empty() {
            let _ = invoke_raw("input.action".to_owned(), json!({ "kind": "reset" })).await;
        }
        d
    } else {
        0
    };

    Ok(json!({
        "ok": true,
        "device_id": device_id,
        "model": reply.model,
        "control_mode": mode.as_str(),
        "executed": execute,
        "observe_ms": observe_ms,
        "infer_ms": reply.latency_ms,
        "dispatch_ms": dispatch_ms,
        "screen": [orig_w, orig_h],
        "cursor": [cursor_x.round() as i64, cursor_y.round() as i64],
        "chunk_mode": plan.mode,
        "fovea_zoom": fovea_meta,
        "action": action,
        "plan": plan,
        "done_signal": action.is_noop() && thought_signals_done(&action.thought),
        "raw": reply.raw_text,
    }))
}

/// Runs a closed-loop local real-time visual-motor episode until DONE, timeout, step limit,
/// human takeover, or explicit stop.
#[allow(clippy::too_many_arguments)]
pub async fn run_motor_episode<F, Fut>(
    client: &LocalMotorClient,
    device_id: &str,
    opts: MotorRunOptions,
    progress_tx: Option<mpsc::UnboundedSender<MotorProgressEvent>>,
    mut invoke_raw: F,
) -> Result<MotorRunReport, String>
where
    F: FnMut(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let _ = build_motor_system_prompt(&opts.objective, opts.action_only)?;
    let health = client.health().await;
    if !health.healthy {
        return Err(format!(
            "本地 Motor 服务不可用（{}）：{}",
            health.endpoint,
            health.error.unwrap_or_else(|| "unknown error".to_owned())
        ));
    }

    let arbiter = DeviceTakeoverArbiter::global();
    let mode = arbiter.snapshot(device_id).control_mode;
    let (meta, cancel_rx) = MotorEpisodeRegistry::global().register(device_id, &opts.objective);
    let episode_id = meta.episode_id.clone();

    if let Some(ref tx) = progress_tx {
        let _ = tx.send(MotorProgressEvent::Started {
            episode_id: episode_id.clone(),
            device_id: device_id.to_owned(),
            model: client.config.model.clone(),
            mode: mode.as_str().to_owned(),
        });
    }

    let max_steps = opts.max_steps.clamp(1, 300);
    let max_secs = opts.max_seconds.clamp(3, 180);
    let history_cap = client.config.history_turns;

    let mut history: VecDeque<MotorHistoryTurn> = VecDeque::with_capacity(history_cap.max(1));
    let mut held_buttons: BTreeSet<String> = BTreeSet::new();
    let mut infer_latencies: Vec<u64> = Vec::new();
    let mut step_logs: Vec<Value> = Vec::new();
    let mut last_thought = String::new();
    let mut steps = 0usize;
    let mut parse_errors = 0usize;
    let mut parse_run = 0usize;
    let mut idle_run = 0usize;
    let mut last_click_pos: Option<(i64, i64)> = None;
    let mut same_click_streak = 0usize;
    let mut last_action_sig = String::new();
    let mut same_action_streak = 0usize;
    let mut cursor_x = opts.pointer_x.unwrap_or(960.0);
    let mut cursor_y = opts.pointer_y.unwrap_or(540.0);
    let mut cursor_initialized = false;
    let caller_supplied_cursor = opts.pointer_x.is_some() && opts.pointer_y.is_some();
    let mut effective_objective = opts.objective.clone();
    let mut effective_hint = opts.hint.clone();
    let mut grounding_done = false;
    let mut grounding_meta: Option<Value> = None;

    let ep_start = Instant::now();
    let mut reason = "step_limit".to_owned();

    let mut cap_params = json!({
        "max_edge": 1920,
        "quality": 80,
    });
    if opts.display_id > 0 {
        cap_params["display_id"] = json!(opts.display_id);
        cap_params["displayId"] = json!(opts.display_id);
    }
    if let Some(ref d) = opts.display {
        if !d.trim().is_empty() {
            cap_params["display"] = json!(d.trim());
        }
    }

    for step_idx in 0..max_steps {
        if *cancel_rx.borrow() {
            reason = "cancelled".to_owned();
            break;
        }
        if ep_start.elapsed() >= Duration::from_secs(max_secs) {
            reason = "time_limit".to_owned();
            break;
        }
        let snap = arbiter.snapshot(device_id);
        if snap.human_takeover {
            reason = "human_takeover".to_owned();
            break;
        }

        let obs_start = Instant::now();
        let cap_val = match invoke_raw("screen.capture".to_owned(), cap_params.clone()).await {
            Ok(v) => v,
            Err(err) => {
                reason = format!("capture_error: {err}");
                break;
            }
        };
        let (raw_bytes, sw, sh) = match extract_image_from_capture(&cap_val) {
            Ok(t) => t,
            Err(err) => {
                reason = format!("decode_error: {err}");
                break;
            }
        };
        if !cursor_initialized {
            if !caller_supplied_cursor {
                cursor_x = f64::from(sw.max(1)) / 2.0;
                cursor_y = f64::from(sh.max(1)) / 2.0;
            } else {
                cursor_x = cursor_x.clamp(0.0, f64::from(sw.max(1)) - 1.0);
                cursor_y = cursor_y.clamp(0.0, f64::from(sh.max(1)) - 1.0);
            }
            cursor_initialized = true;
            if mode == ControlMode::Drive || mode == ControlMode::Background {
                let _ = invoke_raw(
                    "input.action".to_owned(),
                    json!({
                        "kind": "mouse",
                        "action": "move",
                        "x": cursor_x.round() as i64,
                        "y": cursor_y.round() as i64,
                    }),
                )
                .await;
            }
        }
        let _ = LiveFrameRing::global().ingest_frame_bytes(
            device_id,
            opts.display_id,
            &raw_bytes,
            0.5,
            None,
            None,
            1280,
            78,
        );

        let draw_hint = opts.draw_cursor.then_some((cursor_x, cursor_y, sw, sh));
        let (frame_b64, orig_w, orig_h) =
            match prepare_motor_frame_jpeg(&raw_bytes, device_id, draw_hint, 80) {
                Ok(t) => t,
                Err(err) => {
                    reason = format!("frame_prep_error: {err}");
                    break;
                }
            };
        let observe_ms = obs_start.elapsed().as_millis() as u64;

        // Brain -> Motor precision feeding: on step 0, use co-resident local Qwen3VL-4B (~440ms)
        // to ground Chinese instructions into exact on-screen English labels and provide a coarse
        // (X%, Y%) spatial anchor so OpenSkydive-9B ignores nearby distractors.
        if !grounding_done && effective_hint.is_none() {
            grounding_done = true;
            let non_ascii = objective_has_non_ascii(&effective_objective);
            let multi_drag = is_multi_point_drag_objective(&effective_objective);
            if non_ascii || !multi_drag {
                if let Some(g) =
                    ground_objective_via_local_vlm(&raw_bytes, device_id, &effective_objective)
                        .await
                {
                    if non_ascii && g.objective.is_ascii() && g.objective.len() >= 6 {
                        effective_objective = g.objective.clone();
                    }
                    if let Some((nx, ny)) = g.target_norm {
                        if !multi_drag {
                            effective_hint = Some(format_motor_hint(
                                &effective_objective,
                                Some((nx, ny)),
                                None,
                            ));
                        }
                    }
                    grounding_meta = Some(json!({
                        "objective": effective_objective,
                        "hint": effective_hint,
                        "target_norm": g.target_norm,
                        "latency_ms": g.latency_ms,
                    }));
                }
            }
        }

        let reply = match client
            .infer_step(
                &history,
                &frame_b64,
                &effective_objective,
                effective_hint.as_deref(),
                opts.action_only,
            )
            .await
        {
            Ok(r) => r,
            Err(err) => {
                reason = format!("infer_error: {err}");
                break;
            }
        };
        infer_latencies.push(reply.latency_ms);

        // Re-check cancellation / human takeover right after inference completes.
        if *cancel_rx.borrow() {
            reason = "cancelled".to_owned();
            break;
        }
        if arbiter.snapshot(device_id).human_takeover {
            reason = "human_takeover".to_owned();
            break;
        }

        let action = match parse_motor_action(&reply.raw_text) {
            Ok(a) => {
                parse_run = 0;
                a
            }
            Err(err) => {
                parse_errors += 1;
                parse_run += 1;
                step_logs.push(json!({
                    "step": step_idx,
                    "parse_error": err,
                    "raw": reply.raw_text.chars().take(240).collect::<String>(),
                    "infer_ms": reply.latency_ms,
                }));
                if parse_run >= DEFAULT_MAX_PARSE_ERRORS {
                    reason = "parse_errors".to_owned();
                    break;
                }
                continue;
            }
        };

        if !action.thought.is_empty() {
            last_thought = action.thought.clone();
        }

        let scale_x = f64::from(orig_w) / f64::from(MOTOR_W);
        let scale_y = f64::from(orig_h) / f64::from(MOTOR_H);
        let mut plan = plan_motor_chunk(&action, scale_x, scale_y, !held_buttons.is_empty());

        let current_mode = arbiter.snapshot(device_id).control_mode;
        let mut fovea_meta: Option<Value> = None;
        if opts.fovea_zoom
            && plan.mode == "click_align"
            && matches!(current_mode, ControlMode::Drive | ControlMode::Background)
            && orig_w >= 800
            && orig_h >= 600
        {
            let pred_x = (cursor_x + f64::from(plan.dx.iter().sum::<i32>()))
                .clamp(0.0, f64::from(orig_w) - 1.0);
            let pred_y = (cursor_y + f64::from(plan.dy.iter().sum::<i32>()))
                .clamp(0.0, f64::from(orig_h) - 1.0);
            if let Ok((crop_b64, _x0, _y0, crop_w, crop_h)) =
                prepare_fovea_crop_jpeg(&raw_bytes, device_id, pred_x, pred_y, 2.0, true, 84)
            {
                if let Ok(z_reply) = client
                    .infer_fovea_step(&crop_b64, &effective_objective)
                    .await
                {
                    if let Ok(z_act) = parse_motor_action(&z_reply.raw_text) {
                        let outcome = apply_fovea_refinement(&mut plan, &z_act, crop_w, crop_h);
                        fovea_meta = Some(json!({
                            "applied": outcome.applied,
                            "aborted_click": outcome.aborted_click,
                            "refine_dx": outcome.refine_dx,
                            "refine_dy": outcome.refine_dy,
                            "infer_ms": z_reply.latency_ms,
                        }));
                    }
                }
            }
            if *cancel_rx.borrow() {
                reason = "cancelled".to_owned();
                break;
            }
            if arbiter.snapshot(device_id).human_takeover {
                reason = "human_takeover".to_owned();
                break;
            }
        }

        let dispatch_ms = match execute_motor_chunk(
            device_id,
            opts.display_id,
            current_mode,
            &plan,
            &action,
            orig_w,
            orig_h,
            &mut cursor_x,
            &mut cursor_y,
            &mut held_buttons,
            opts.slice_ms,
            &mut invoke_raw,
        )
        .await
        {
            Ok(ms) => ms,
            Err(err) => {
                reason = format!("dispatch_error: {err}");
                break;
            }
        };

        steps += 1;

        LiveMetricsStore::global().record(SixClocksRecord {
            id: format!("clk-{}", Uuid::new_v4().simple()),
            timestamp: Utc::now().to_rfc3339(),
            device_id: device_id.to_owned(),
            source: "live_motor".to_owned(),
            mode: current_mode.as_str().to_owned(),
            command: format!("motor:{}", plan.mode),
            observe_ms,
            transport_ms: 0,
            infer_ms: reply.latency_ms,
            gate_ms: 0,
            dispatch_ms,
            feedback_ms: 0,
            total_ms: observe_ms + reply.latency_ms + dispatch_ms,
            ok: true,
            detail: action.describe(),
        });

        step_logs.push(json!({
            "step": step_idx,
            "observe_ms": observe_ms,
            "infer_ms": reply.latency_ms,
            "dispatch_ms": dispatch_ms,
            "chunk_mode": plan.mode,
            "fovea_zoom": fovea_meta,
            "grounding": if step_idx == 0 { grounding_meta.clone() } else { None },
            "action": action.describe(),
            "thought": action.thought,
            "cursor": [cursor_x.round() as i64, cursor_y.round() as i64],
        }));

        if let Some(ref tx) = progress_tx {
            let _ = tx.send(MotorProgressEvent::Step {
                step: step_idx,
                infer_ms: reply.latency_ms,
                dispatch_ms,
                chunk_mode: plan.mode.clone(),
                action: action.describe(),
                thought: action.thought.clone(),
                cursor: [cursor_x.round() as i64, cursor_y.round() as i64],
            });
        }

        if history_cap > 0 {
            if history.len() >= history_cap {
                // Chunk-compact instead of per-step pop_front() so llama-server's KV/GDN prefix
                // cache stays hot across consecutive steps instead of missing every turn.
                let drop_n = (history_cap / 2).max(1).min(history.len());
                history.drain(..drop_n);
            }
            history.push_back(MotorHistoryTurn {
                frame_jpeg_b64: frame_b64,
                hint: effective_hint.clone(),
                reply_raw: reply.raw_text,
            });
        }

        if action.is_noop() && thought_signals_done(&action.thought) {
            reason = "model_done".to_owned();
            break;
        }
        if action.is_noop() {
            idle_run += 1;
            if idle_run >= DEFAULT_IDLE_STOP_RUN {
                reason = "idle_converged".to_owned();
                break;
            }
        } else {
            idle_run = 0;
            // Anti-stagnation guard: break early if motor keeps clicking the exact same spot
            // or repeating the identical action (e.g. target window covered by another app).
            let cur_pos = (cursor_x.round() as i64, cursor_y.round() as i64);
            if plan.mode == "click_align" {
                if let Some((lx, ly)) = last_click_pos {
                    if (cur_pos.0 - lx).abs() <= 30 && (cur_pos.1 - ly).abs() <= 30 {
                        same_click_streak += 1;
                    } else {
                        same_click_streak = 1;
                    }
                } else {
                    same_click_streak = 1;
                }
                last_click_pos = Some(cur_pos);
                if same_click_streak >= 2 {
                    reason = "stagnated_repeat_click".to_owned();
                    break;
                }
            }
            let sig = format!("{}:{}", plan.mode, action.describe());
            if sig == last_action_sig {
                same_action_streak += 1;
                if same_action_streak >= 3 {
                    reason = "stagnated_repeat_action".to_owned();
                    break;
                }
            } else {
                last_action_sig = sig;
                same_action_streak = 1;
            }
        }
    }

    // Fail-safe: release any held mouse buttons/keys when episode terminates.
    if !held_buttons.is_empty() {
        let _ = invoke_raw("input.action".to_owned(), json!({ "kind": "reset" })).await;
    }
    MotorEpisodeRegistry::global().finish(device_id, &episode_id);

    infer_latencies.sort_unstable();
    let median_infer_ms = if infer_latencies.is_empty() {
        0
    } else {
        infer_latencies[infer_latencies.len() / 2]
    };
    let total_ms = ep_start.elapsed().as_millis() as u64;

    if let Some(ref tx) = progress_tx {
        let _ = tx.send(MotorProgressEvent::Done {
            episode_id: episode_id.clone(),
            reason: reason.clone(),
            steps,
            median_infer_ms,
            total_ms,
        });
    }

    let ok = matches!(
        reason.as_str(),
        "model_done" | "idle_converged" | "step_limit" | "cancelled" | "human_takeover"
    );

    Ok(MotorRunReport {
        ok,
        episode_id,
        device_id: device_id.to_owned(),
        model: client.config.model.clone(),
        control_mode: mode.as_str().to_owned(),
        reason,
        steps,
        parse_errors,
        median_infer_ms,
        total_ms,
        final_cursor: [cursor_x.round() as i64, cursor_y.round() as i64],
        last_thought,
        step_logs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_instant_and_thinking_actions_strictly() {
        let instant = "<|action_start|>120 -45 0<|action_sep|><|action_sep|>LB<|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_end|><|im_end|>";
        let act = parse_motor_action(instant).unwrap();
        assert_eq!(act.dx, 120);
        assert_eq!(act.dy, -45);
        assert_eq!(act.wheel, 0);
        assert_eq!(act.keys.len(), 6);
        assert!(act.keys[0].is_empty());
        assert!(act.keys[1].contains("LMB"));
        assert!(!act.is_noop());

        let thinking = "<|thought_start|><think>internal</think>Point at save button [ANNOTATE: 640 360 Save] DONE<|thought_end|><|action_start|>0 0 0<|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_end|>";
        let act2 = parse_motor_action(thinking).unwrap();
        assert!(act2.is_noop());
        assert!(thought_signals_done(&act2.thought));
        let ann = act2.annotation.unwrap();
        assert_eq!(ann.x, Some(640));
        assert_eq!(ann.y, Some(360));
        assert_eq!(ann.label, "Save");

        assert!(parse_motor_action("not an action").is_err());
        assert!(parse_motor_action("<|action_start|>0 0 0<|action_sep|>BadKey<|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_end|>").is_err());
    }

    #[test]
    fn plans_click_align_and_drag_chunks_matching_openskydive_contract() {
        // Click at slice 2 -> whole movement finishes by slice 2 before/on button press
        let click = parse_motor_action(
            "<|action_start|>100 50 0<|action_sep|><|action_sep|><|action_sep|>LB<|action_sep|><|action_sep|><|action_sep|><|action_end|>",
        )
        .unwrap();
        let click_plan = plan_motor_chunk(&click, 1.5, 1.5, false);
        assert_eq!(click_plan.mode, "click_align");
        assert_eq!(click_plan.dx.iter().sum::<i32>(), 150);
        assert_eq!(click_plan.dx[3..], [0, 0, 0]);
        assert!(!click_plan.press_before_move[2]);

        // Drag start: LB held for 4 slices while moving -> press before moving at slice 0
        let drag = parse_motor_action(
            "<|action_start|>120 0 0<|action_sep|>LB<|action_sep|>LB<|action_sep|>LB<|action_sep|>LB<|action_sep|><|action_sep|><|action_end|>",
        )
        .unwrap();
        let drag_plan = plan_motor_chunk(&drag, 1.0, 1.0, false);
        assert_eq!(drag_plan.mode, "drag_start");
        assert!(drag_plan.press_before_move[0]);
        assert_eq!(drag_plan.dx.iter().sum::<i32>(), 120);

        // Drag end when already holding mouse at start
        let drag_end = plan_motor_chunk(&drag, 1.0, 1.0, true);
        assert_eq!(drag_end.mode, "drag_end");
        assert_eq!(drag_end.dx[4..], [0, 0]);
    }

    #[test]
    fn builds_sliding_window_messages_and_cancels_episodes() {
        let prompt = build_motor_system_prompt("Click Settings", true).unwrap();
        assert!(prompt.contains("Click Settings"));
        assert!(prompt.contains("Instant"));

        let mut hist = VecDeque::new();
        hist.push_back(MotorHistoryTurn {
            frame_jpeg_b64: "AAA".to_owned(),
            hint: Some("Next step: move".to_owned()),
            reply_raw: "<|action_start|>10 0 0<|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_end|>".to_owned(),
        });
        let msgs = build_motor_chat_messages(&prompt, &hist, "BBB", Some("Next step: click"));
        assert_eq!(msgs.len(), 4);
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[3]["role"], "user");

        let (ep, rx) = MotorEpisodeRegistry::global().register("mot-test-dev", "test");
        assert!(!*rx.borrow());
        assert!(MotorEpisodeRegistry::global().stop_device("mot-test-dev"));
        assert!(*rx.borrow());
        MotorEpisodeRegistry::global().finish("mot-test-dev", &ep.episode_id);
    }

    #[tokio::test]
    async fn guide_and_dry_run_modes_never_dispatch_physical_input() {
        let act = parse_motor_action(
            "<|thought_start|>[ANNOTATE: 640 360 Target]<|thought_end|><|action_start|>50 20 0<|action_sep|>LB<|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_end|>",
        )
        .unwrap();
        let plan = plan_motor_chunk(&act, 1.5, 1.5, false);
        let mut cx = 100.0;
        let mut cy = 100.0;
        let mut held = BTreeSet::new();
        let mut rpc_calls = 0usize;

        execute_motor_chunk(
            "mot-guide-dev",
            0,
            ControlMode::Guide,
            &plan,
            &act,
            1920,
            1080,
            &mut cx,
            &mut cy,
            &mut held,
            0,
            &mut |_a, _p| {
                rpc_calls += 1;
                async { Ok(json!({ "ok": true })) }
            },
        )
        .await
        .unwrap();
        assert_eq!(rpc_calls, 0);

        execute_motor_chunk(
            "mot-dry-dev",
            0,
            ControlMode::DryRun,
            &plan,
            &act,
            1920,
            1080,
            &mut cx,
            &mut cy,
            &mut held,
            0,
            &mut |_a, _p| {
                rpc_calls += 1;
                async { Ok(json!({ "ok": true })) }
            },
        )
        .await
        .unwrap();
        assert_eq!(rpc_calls, 0);
    }

    #[tokio::test]
    async fn click_align_on_last_slice_releases_button_within_same_chunk() {
        let act = parse_motor_action(
            "<|action_start|>100 0 0<|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|>LB<|action_end|>",
        )
        .unwrap();
        let plan = plan_motor_chunk(&act, 1.0, 1.0, false);
        assert_eq!(plan.mode, "click_align");
        let mut cx = 200.0;
        let mut cy = 200.0;
        let mut held = BTreeSet::new();
        let mut actions_seen: Vec<String> = Vec::new();

        execute_motor_chunk(
            "mot-click-release-dev",
            0,
            ControlMode::Drive,
            &plan,
            &act,
            1920,
            1080,
            &mut cx,
            &mut cy,
            &mut held,
            0,
            &mut |_a, params| {
                let sub = params
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                actions_seen.push(sub);
                async { Ok(json!({ "ok": true })) }
            },
        )
        .await
        .unwrap();

        assert!(held.is_empty(), "click_align must not leave LMB held across frames");
        assert_eq!(actions_seen.last().map(String::as_str), Some("up"));
        assert!(actions_seen.iter().any(|s| s == "down"));
    }

    #[test]
    fn fovea_refinement_adjusts_click_align_landing_and_aborts_on_large_shift() {
        let base_click = parse_motor_action(
            "<|action_start|>100 40 0<|action_sep|><|action_sep|><|action_sep|>LB<|action_sep|><|action_sep|><|action_sep|><|action_end|>",
        )
        .unwrap();
        // 1920x1080 screen -> scale (1.5, 1.5) -> base move is (+150, +60)
        let mut plan = plan_motor_chunk(&base_click, 1.5, 1.5, false);
        assert_eq!(plan.mode, "click_align");
        assert_eq!(plan.dx.iter().sum::<i32>(), 150);
        assert_eq!(plan.dy.iter().sum::<i32>(), 60);

        // 2x crop is 960x540 -> zoom scale is (0.75, 0.75) -> zoom (-16, -24) refines (-12, -18)
        let zoom_click = parse_motor_action(
            "<|action_start|>-16 -24 0<|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|>LB<|action_end|>",
        )
        .unwrap();
        let outcome = apply_fovea_refinement(&mut plan, &zoom_click, 960, 540);
        assert!(outcome.applied);
        assert!(!outcome.aborted_click);
        assert_eq!(outcome.refine_dx, -12);
        assert_eq!(outcome.refine_dy, -18);
        assert_eq!(plan.mode, "click_align");
        assert_eq!(plan.dx.iter().sum::<i32>(), 138);
        assert_eq!(plan.dy.iter().sum::<i32>(), 42);
        assert_eq!(plan.dx[3..], [0, 0, 0]);
        assert!(plan.keys[2].contains("LMB"));

        // Large non-click shift in zoomed view -> safely aborts click & converts to fovea_realign
        let mut plan2 = plan_motor_chunk(&base_click, 1.5, 1.5, false);
        let zoom_escape = parse_motor_action(
            "<|action_start|>200 -160 0<|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_end|>",
        )
        .unwrap();
        let outcome2 = apply_fovea_refinement(&mut plan2, &zoom_escape, 960, 540);
        assert!(outcome2.applied);
        assert!(outcome2.aborted_click);
        assert_eq!(plan2.mode, "fovea_realign");
        assert!(plan2.keys.iter().all(|ks| !ks.contains("LMB")));
        assert_eq!(plan2.dx.iter().sum::<i32>(), 300);
        assert_eq!(plan2.dy.iter().sum::<i32>(), -60);
    }

    #[test]
    fn prepare_fovea_crop_clamps_to_screen_edges_and_resizes_to_motor_dims() {
        let img = RgbImage::from_pixel(1920, 1080, Rgb([20, 30, 40]));
        let raw_jpeg = encode_rgb_jpeg(&img, 80).unwrap();

        let (b64_tl, x0, y0, cw, ch) =
            prepare_fovea_crop_jpeg(&raw_jpeg, "test-dev", 12.0, 8.0, 2.0, true, 82).unwrap();
        assert_eq!((x0, y0, cw, ch), (0, 0, 960, 540));
        let decoded = image::load_from_memory(
            &base64::engine::general_purpose::STANDARD.decode(&b64_tl).unwrap(),
        )
        .unwrap();
        assert_eq!((decoded.width(), decoded.height()), (MOTOR_W, MOTOR_H));

        let (_b64_br, x1, y1, cw2, ch2) =
            prepare_fovea_crop_jpeg(&raw_jpeg, "test-dev", 1915.0, 1075.0, 2.0, true, 82).unwrap();
        assert_eq!((x1, y1, cw2, ch2), (960, 540, 960, 540));
    }

    #[test]
    fn parses_local_vlm_grounding_json_and_detects_bilingual_and_multi_drag() {
        assert!(objective_has_non_ascii("帮我把右侧的曝光滑块拖到85%"));
        assert!(!objective_has_non_ascii("Click the green Export button"));
        assert!(is_multi_point_drag_objective(
            "Move to orange START dot and drag diagonally to green END dot"
        ));
        assert!(!is_multi_point_drag_objective(
            "Drag the Exposure slider to 85%"
        ));

        let g = parse_local_grounding_json(
            "```json\n{\"objective\":\"Drag the Exposure slider in the right panel to 85%\",\"x\":910,\"y\":360}\n```",
            "帮我把右侧的曝光滑块拖到85%",
            420,
        )
        .unwrap();
        assert_eq!(
            g.objective,
            "Drag the Exposure slider in the right panel to 85%"
        );
        let (nx, ny) = g.target_norm.unwrap();
        assert!((nx - 0.91).abs() < 1e-6);
        assert!((ny - 0.36).abs() < 1e-6);
    }
}
