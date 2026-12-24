//! Embedded pure-Rust zero-WebView native Astmora Desktop Intelligence Hub Robot.
//!
//! Renders on Wayland via dynamically loaded `zwlr_layer_shell_v1` (`libgtk-layer-shell.so.0`)
//! + Cairo 2D vectors & embedded ceramic robot surface inside the unified `astmora-desktop-tauri`
//! GTK3 loop, keeping the floating robot non-focus-stealing with shaped click-through transparency,
//! custom-drawn Obsidian Liquid Glass Hover Pill & Right-Click Command Card, and full voice/live control.

mod layer_shell;
mod live_client;
mod overlay_draw;
mod robot_draw;
mod smart_intent;
pub(crate) mod sys_metrics;
mod voice_engine;

use std::{
    cell::RefCell,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Mutex, Once,
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

static NATIVE_PET_VISIBLE: AtomicBool = AtomicBool::new(false);
static HELPER_PIP_OPEN: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_CB: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);
static CSS_INIT: Once = Once::new();
static HELPER_STDOUT_LOCK: Mutex<()> = Mutex::new(());
static WAYLAND_HELPER: Mutex<Option<WaylandHelperProcess>> = Mutex::new(None);

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum HelperCommand {
    Show,
    Hide,
    Toggle,
    TogglePip,
    ToggleVoice,
    EmergencyStop,
    PipState { open: bool },
    Shutdown,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum HelperEvent {
    Visible {
        visible: bool,
    },
    ShowMainWindow,
    ToggleLiveHud,
    PetState {
        enabled: bool,
        visible: bool,
    },
    SetIsolatedPip {
        show: bool,
        device_id: String,
        title: String,
        is_phone: bool,
        platform: Option<String>,
        display: Option<String>,
    },
    AttachScreenshot {
        path: String,
    },
    Quit,
}

struct WaylandHelperProcess {
    child: Child,
    stdin: ChildStdin,
}

fn should_use_wayland_helper() -> bool {
    std::env::var("GDK_BACKEND").is_ok_and(|v| v.eq_ignore_ascii_case("x11"))
        && std::env::var_os("WAYLAND_DISPLAY").is_some()
}

fn emit_helper_event(event: &HelperEvent) {
    let Ok(line) = serde_json::to_string(event) else {
        return;
    };
    let _guard = HELPER_STDOUT_LOCK.lock();
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

#[derive(Clone)]
enum PetHost {
    InProcess(AppHandle),
    HelperIpc,
}

impl PetHost {
    fn show_main_window(&self) {
        match self {
            Self::InProcess(handle) => crate::tray::show_main_window(handle),
            Self::HelperIpc => emit_helper_event(&HelperEvent::ShowMainWindow),
        }
    }

    fn toggle_live_hud(&self) {
        match self {
            Self::InProcess(handle) => crate::live_overlay::toggle_live_hud_sync(handle),
            Self::HelperIpc => emit_helper_event(&HelperEvent::ToggleLiveHud),
        }
    }

    fn persist_pet_state(&self, enabled: bool, visible: bool) {
        match self {
            Self::InProcess(handle) => {
                let _ = crate::pet::persist_and_emit_pet_state(handle, enabled, visible);
            }
            Self::HelperIpc => emit_helper_event(&HelperEvent::PetState { enabled, visible }),
        }
    }

    fn has_open_isolated_pip(&self) -> bool {
        match self {
            Self::InProcess(handle) => handle
                .webview_windows()
                .keys()
                .any(|label| label.starts_with("remote-pip-")),
            Self::HelperIpc => HELPER_PIP_OPEN.load(Ordering::Acquire),
        }
    }

    fn set_isolated_pip(
        &self,
        show: bool,
        dev_id: String,
        title: String,
        is_phone: bool,
        platform: Option<String>,
        display: Option<String>,
    ) {
        match self {
            Self::InProcess(handle) => {
                let handle = handle.clone();
                if !show {
                    for (label, win) in handle.webview_windows() {
                        if label.starts_with("remote-pip-") {
                            let _ = win.close();
                        }
                    }
                    return;
                }
                tauri::async_runtime::spawn(async move {
                    let _ = crate::remote_window::open_remote_control_window(
                        handle,
                        dev_id,
                        Some(title),
                        Some(is_phone),
                        platform,
                        Some("control".to_owned()),
                        display,
                        Some(0),
                        Some(true),
                        Some(false),
                        Some(!is_phone),
                    )
                    .await;
                });
            }
            Self::HelperIpc => {
                HELPER_PIP_OPEN.store(show, Ordering::Release);
                emit_helper_event(&HelperEvent::SetIsolatedPip {
                    show,
                    device_id: dev_id,
                    title,
                    is_phone,
                    platform,
                    display,
                });
            }
        }
    }

    fn attach_screenshot(&self, path: PathBuf) {
        match self {
            Self::InProcess(handle) => {
                let handle = handle.clone();
                crate::tray::show_main_window(&handle);
                tauri::async_runtime::spawn(async move {
                    if let Ok(attachment) = crate::upload_local_attachment(&path, "main").await {
                        let _ = handle.emit_to("main", "desktop://screenshot-completed", attachment);
                    }
                });
            }
            Self::HelperIpc => emit_helper_event(&HelperEvent::AttachScreenshot {
                path: path.to_string_lossy().into_owned(),
            }),
        }
    }

    fn notify_visible(&self, visible: bool) {
        NATIVE_PET_VISIBLE.store(visible, Ordering::Release);
        if matches!(self, Self::HelperIpc) {
            emit_helper_event(&HelperEvent::Visible { visible });
        }
    }

    fn quit(&self) {
        match self {
            Self::InProcess(handle) => handle.exit(0),
            Self::HelperIpc => {
                emit_helper_event(&HelperEvent::Quit);
                gtk::main_quit();
            }
        }
    }
}

struct NativePetController {
    state: Rc<RefCell<PetUiState>>,
    refs: Rc<UiRefs>,
}

thread_local! {
    static CONTROLLER: RefCell<Option<NativePetController>> = const { RefCell::new(None) };
}

use gdk::{Cursor, CursorType, EventMask, NotifyType};
use glib::Propagation;
use gtk::prelude::*;
use gtk::{
    Align, CssProvider, DrawingArea, EventBox, Label, Overlay, StyleContext, Window, WindowType,
};

use layer_shell::{Edge, KeyboardMode, Layer};
use live_client::{
    normalize_http_base, spawn_live_client, ConfirmRequest, ControlMode, DeviceOption,
    LiveClientHandle, LiveInbound, LiveOutbound,
};
use overlay_draw::{draw_live_overlays, ActiveOverlay};
use robot_draw::{
    build_robot_input_region_ex, draw_astmora_robot, RobotHit, RobotLayout, RobotMood,
    RobotRenderState, ROBOT_CANVAS_H, ROBOT_CANVAS_W,
};
use smart_intent::{
    is_emergency_stop_voice_command, is_end_dialogue_voice_command, is_noise_or_dismissive_filler,
    is_stop_voice_control_command, match_confirm_voice_decision, match_pip_window_voice_command,
    match_proactive_toggle_voice_command, match_wake_standby_toggle_voice_command, WakeWordMatch,
};
use sys_metrics::SystemMetricsSampler;
use voice_engine::{
    spawn_voice_engine, VoiceCmd, VoiceEvent, VoiceHandle, VoiceMode, VoicePhase,
};

const PET_W: i32 = ROBOT_CANVAS_W;
const PET_H: i32 = ROBOT_CANVAS_H;

const APP_CSS: &str = r#"
window.astmora-transparent {
    background-color: transparent;
}
.astmora-whisper {
    background-color: rgba(11, 18, 34, 0.95);
    color: #e2f1ff;
    border: 1px solid rgba(56, 189, 248, 0.44);
    border-radius: 16px;
    padding: 5px 12px;
    font-size: 11.5px;
    font-weight: 600;
}
.astmora-whisper-alert {
    background-color: rgba(34, 22, 10, 0.95);
    color: #fef3c7;
    border: 1px solid rgba(251, 191, 36, 0.72);
    border-radius: 16px;
    padding: 5px 12px;
    font-size: 11.5px;
    font-weight: 600;
}
.astmora-whisper-action {
    background-color: rgba(8, 28, 26, 0.95);
    color: #d1fae5;
    border: 1px solid rgba(45, 212, 191, 0.65);
    border-radius: 16px;
    padding: 5px 12px;
    font-size: 11.5px;
    font-weight: 600;
}
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReactionKind {
    Sleep,
    Stop,
}

enum ScreenshotOutcome {
    Captured(PathBuf),
    Cancelled,
    Error(String),
}

pub fn clamp_pet_margins(
    margin_right: i32,
    margin_bottom: i32,
    mon_w: i32,
    mon_h: i32,
    win_w: i32,
    win_h: i32,
) -> (i32, i32) {
    let max_r = (mon_w - win_w - 8).max(8);
    let max_b = (mon_h - win_h - 8).max(8);
    (margin_right.clamp(8, max_r), margin_bottom.clamp(8, max_b))
}

fn enable_rgba_transparency(win: &Window) {
    win.set_app_paintable(true);
    if let Some(screen) = WidgetExt::screen(win) {
        if let Some(visual) = screen.rgba_visual() {
            win.set_visual(Some(&visual));
        }
    }
}

fn all_monitor_geoms() -> Vec<(i32, i32, i32, i32)> {
    let Some(display) = gdk::Display::default() else {
        return Vec::new();
    };
    let n = display.n_monitors();
    let mut out = Vec::with_capacity(n.max(0) as usize);
    for i in 0..n {
        if let Some(m) = display.monitor(i) {
            let g = m.geometry();
            out.push((g.x(), g.y(), g.width(), g.height()));
        }
    }
    out
}

fn current_monitor_index_for(win: &Window, fallback_idx: usize) -> usize {
    let Some(display) = gdk::Display::default() else {
        return fallback_idx;
    };
    let n = display.n_monitors().max(0) as usize;
    if n == 0 {
        return 0;
    }
    if let Some(cur_mon) = WidgetExt::window(win).and_then(|w| display.monitor_at_window(&w)) {
        let cur_g = cur_mon.geometry();
        for i in 0..n {
            if let Some(m) = display.monitor(i as i32) {
                if m.geometry() == cur_g {
                    return i;
                }
            }
        }
    }
    fallback_idx.min(n - 1)
}

/// Finds the nearest neighboring monitor in direction `(dir_x, dir_y)` where
/// `dir_x = -1` (left) / `+1` (right), `dir_y = -1` (up) / `+1` (down).
pub fn find_adjacent_monitor(
    monitors: &[(i32, i32, i32, i32)],
    current_idx: usize,
    dir_x: i32,
    dir_y: i32,
) -> Option<usize> {
    let &(cx, cy, cw, ch) = monitors.get(current_idx)?;
    let cx2 = cx + cw;
    let cy2 = cy + ch;
    let c_mid_x = cx + cw / 2;
    let c_mid_y = cy + ch / 2;

    let mut best: Option<(usize, i64)> = None;
    for (idx, &(mx, my, mw, mh)) in monitors.iter().enumerate() {
        if idx == current_idx {
            continue;
        }
        let mx2 = mx + mw;
        let my2 = my + mh;
        let m_mid_x = mx + mw / 2;
        let m_mid_y = my + mh / 2;

        let primary_gap: Option<i64> = if dir_x > 0 {
            let v_overlap = (cy2.min(my2) - cy.max(my)) > 0;
            if v_overlap && m_mid_x > c_mid_x {
                Some((mx - cx2).abs() as i64 * 10 + (m_mid_y - c_mid_y).abs() as i64)
            } else {
                None
            }
        } else if dir_x < 0 {
            let v_overlap = (cy2.min(my2) - cy.max(my)) > 0;
            if v_overlap && m_mid_x < c_mid_x {
                Some((cx - mx2).abs() as i64 * 10 + (m_mid_y - c_mid_y).abs() as i64)
            } else {
                None
            }
        } else if dir_y < 0 {
            let h_overlap = (cx2.min(mx2) - cx.max(mx)) > 0;
            if h_overlap && m_mid_y < c_mid_y {
                Some((cy - my2).abs() as i64 * 10 + (m_mid_x - c_mid_x).abs() as i64)
            } else {
                None
            }
        } else if dir_y > 0 {
            let h_overlap = (cx2.min(mx2) - cx.max(mx)) > 0;
            if h_overlap && m_mid_y > c_mid_y {
                Some((my - cy2).abs() as i64 * 10 + (m_mid_x - c_mid_x).abs() as i64)
            } else {
                None
            }
        } else {
            None
        };

        if let Some(score) = primary_gap {
            if best.is_none_or(|(_, best_score)| score < best_score) {
                best = Some((idx, score));
            }
        }
    }
    best.map(|(idx, _)| idx)
}

fn monitor_size_for(win: &Window) -> (i32, i32) {
    if let Some(display) = gdk::Display::default() {
        if let Some(mon) = WidgetExt::window(win)
            .and_then(|w| display.monitor_at_window(&w))
            .or_else(|| display.primary_monitor())
            .or_else(|| display.monitor(0))
        {
            let geom = mon.geometry();
            return (geom.width(), geom.height());
        }
    }
    (1920, 1080)
}

fn move_pet_to_monitor(
    state: &mut PetUiState,
    refs: &UiRefs,
    target_idx: usize,
    enter_margin_r: Option<i32>,
    enter_margin_b: Option<i32>,
) -> bool {
    let Some(display) = gdk::Display::default() else {
        return false;
    };
    let n = display.n_monitors().max(0) as usize;
    if n <= 1 || target_idx >= n {
        return false;
    }
    let Some(mon) = display.monitor(target_idx as i32) else {
        return false;
    };
    let geom = mon.geometry();
    let (mw, mh) = (geom.width().max(640), geom.height().max(480));
    let desired_r = enter_margin_r.unwrap_or(state.margin_r);
    let desired_b = enter_margin_b.unwrap_or(state.margin_b);
    let (nr, nb) = clamp_pet_margins(desired_r, desired_b, mw, mh, PET_W, PET_H);

    state.current_monitor_idx = target_idx;
    state.margin_r = nr;
    state.margin_b = nb;
    state.drag_down = None;
    state.drag_moved = false;
    state.edge_push_x = 0;
    state.edge_push_y = 0;
    state.last_monitor_hop = Instant::now();

    let prefer_left = nr < (mw - PET_W - 140).max(160);
    state.dock_on_left = prefer_left;

    // On Wayland zwlr_layer_shell_v1, unmapping and remapping guarantees the compositor binds
    // the layer surface cleanly to the new wl_output (works on niri, Hyprland, Sway, River, KWin).
    let was_visible = state.pet_visible;
    if layer_shell::is_supported() {
        if was_visible {
            refs.pet_win.hide();
        }
        layer_shell::set_monitor(&refs.pet_win, &mon);
        layer_shell::set_monitor(&refs.overlay_win, &mon);
        layer_shell::set_margin(&refs.pet_win, Edge::Right, nr);
        layer_shell::set_margin(&refs.pet_win, Edge::Bottom, nb);
        if was_visible {
            refs.pet_win.show_all();
            if !state.bubble_visible {
                refs.whisper_box.hide();
            }
        }
    } else {
        let px = geom.x() + (mw - PET_W - nr).max(0);
        let py = geom.y() + (mh - PET_H - nb).max(0);
        refs.pet_win.move_(px, py);
    }

    sync_whisper_alignment(state, refs);
    state.last_input_shape = (!state.dock_on_left, false, false, false);
    sync_input_shape_if_needed(state, refs);
    let mon_name = mon
        .model()
        .map(|s| s.to_string())
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!("已移至屏幕 {}/{} ({})", target_idx + 1, n, s.chars().take(12).collect::<String>()))
        .unwrap_or_else(|| format!("已移至屏幕 {}/{}", target_idx + 1, n));
    set_whisper_text(state, refs, &mon_name, 2200);
    refs.drawing.queue_draw();
    true
}

fn resolve_server_url(app: &AppHandle) -> String {
    if let Some(bridge) = app.try_state::<crate::node_bridge::DesktopNodeBridge>() {
        let base = bridge.active_base_url();
        if !base.trim().is_empty() {
            return normalize_http_base(&base);
        }
    }
    if let Ok(env_url) = std::env::var("ASTMORA_PET_SERVER") {
        if !env_url.trim().is_empty() {
            return normalize_http_base(&env_url);
        }
    }
    normalize_http_base(&crate::fallback_backend_base_url())
}

fn resolve_initial_device_id(app: &AppHandle) -> (String, Option<String>) {
    if let Some(bridge) = app.try_state::<crate::node_bridge::DesktopNodeBridge>() {
        let self_name = bridge.device_name();
        let self_opt = if self_name.is_empty() {
            None
        } else {
            Some(self_name.clone())
        };
        if bridge.is_remote_server_mode() && !self_name.is_empty() {
            return (self_name, self_opt);
        }
        return ("local".to_owned(), self_opt);
    }
    ("local".to_owned(), None)
}

fn strip_target_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("[→ ") {
        if let Some(idx) = rest.find("] ") {
            return rest[idx + 2..].trim();
        }
    }
    trimmed
}

struct PetUiState {
    host: PetHost,
    pet_visible: bool,
    client: LiveClientHandle,
    voice: VoiceHandle,
    ws_connected: bool,
    voice_ready: bool,
    voice_mode: VoiceMode,
    voice_phase: VoicePhase,
    voice_level: f64,
    tts_reply_enabled: bool,
    wake_word_enabled: bool,
    external_voice_busy: bool,
    proactive_dialogue_enabled: bool,
    proactive_interval_secs: u64,
    last_interaction_at: Instant,
    proactive_unanswered_streak: u32,
    proactive_request_in_flight: Option<Instant>,
    last_handled_call_id: Option<String>,
    pending_speak_hint: Option<String>,
    active_overlays: Vec<ActiveOverlay>,
    tick_count: u64,
    mode: ControlMode,
    initial_mode_synced: bool,
    human_takeover: bool,
    pending_confirms: Vec<ConfirmRequest>,
    reaction: Option<(ReactionKind, Option<Instant>)>,
    whisper_until: Option<Instant>,
    phase: f64,
    gaze_x: f64,
    gaze_y: f64,
    margin_r: i32,
    margin_b: i32,
    current_monitor_idx: usize,
    edge_push_x: i32,
    edge_push_y: i32,
    last_monitor_hop: Instant,
    drag_down: Option<(f64, f64)>,
    drag_moved: bool,
    last_drag_step: Instant,
    devices: Vec<DeviceOption>,
    current_device: String,
    // Unified ceramic robot hover pill + Obsidian command card + host telemetry state
    metrics_sampler: SystemMetricsSampler,
    telemetry_mode: u8,
    hovered: bool,
    hovered_hit: RobotHit,
    hover_t: f64,
    dock_open: f64,
    dock_on_left: bool,
    leave_at: Option<Instant>,
    click_t: f64,
    menu_open: bool,
    last_robot_click_at: Option<Instant>,
    pending_single_click: Option<Instant>,
    pending_screenshot_path: Option<PathBuf>,
    screenshot_rx: Option<mpsc::Receiver<ScreenshotOutcome>>,
    bubble_visible: bool,
    last_input_shape: (bool, bool, bool, bool),
}

impl PetUiState {
    fn current_mood(&self) -> RobotMood {
        if self.human_takeover {
            return RobotMood::Stopped;
        }
        if let Some((rk, _)) = self.reaction {
            return match rk {
                ReactionKind::Sleep => RobotMood::Sleeping,
                ReactionKind::Stop => RobotMood::Stopped,
            };
        }
        if !self.pending_confirms.is_empty() {
            return RobotMood::Confirm;
        }
        match self.voice_phase {
            VoicePhase::Listening | VoicePhase::Connecting | VoicePhase::Transcribing => {
                return RobotMood::Listening;
            }
            VoicePhase::Thinking => return RobotMood::Thinking,
            VoicePhase::Speaking => return RobotMood::Speaking,
            VoicePhase::Idle | VoicePhase::Standby => {}
        }
        RobotMood::from_mode(self.mode)
    }

    fn current_device_label(&self) -> String {
        self.devices
            .iter()
            .find(|d| d.id == self.current_device)
            .map(|d| d.name.trim_start_matches("💻 ").trim().to_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "本机".to_owned())
    }
}

struct UiRefs {
    pet_win: Window,
    overlay_win: Window,
    overlay_area: DrawingArea,
    drawing: DrawingArea,
    whisper_box: EventBox,
    whisper_lbl: Label,
}

fn sync_input_shape_if_needed(state: &mut PetUiState, refs: &UiRefs) {
    let dock_active = !state.menu_open && (state.hovered || state.dock_open > 0.05);
    let next = (state.dock_on_left, dock_active, state.menu_open, state.bubble_visible);
    if next != state.last_input_shape {
        state.last_input_shape = next;
        let region = build_robot_input_region_ex(PET_W, PET_H, next.0, next.1, next.2, next.3);
        refs.pet_win.input_shape_combine_region(Some(&region));
    }
}

fn sync_whisper_alignment(state: &PetUiState, refs: &UiRefs) {
    if state.dock_on_left {
        refs.whisper_box.set_halign(Align::End);
        refs.whisper_box.set_margin_end(12);
        refs.whisper_box.set_margin_start(248);
    } else {
        refs.whisper_box.set_halign(Align::Start);
        refs.whisper_box.set_margin_start(12);
        refs.whisper_box.set_margin_end(248);
    }
}

fn sync_badge_and_buttons(_state: &PetUiState, refs: &UiRefs) {
    refs.drawing.queue_draw();
}

fn sync_voice_buttons(_state: &PetUiState, refs: &UiRefs) {
    refs.drawing.queue_draw();
}

fn maybe_resume_wake_standby(s: &PetUiState) {
    let sleeping = matches!(s.reaction, Some((ReactionKind::Sleep, _)));
    if s.pet_visible
        && s.voice_ready
        && s.wake_word_enabled
        && !s.external_voice_busy
        && !sleeping
        && s.voice_phase == VoicePhase::Idle
    {
        s.voice.send(VoiceCmd::StartWakeStandby);
    }
}

fn start_proactive_voice_dialogue(
    s: &mut PetUiState,
    refs: &UiRefs,
    call_id: Option<String>,
    opening_line: String,
    listen_idle_timeout_secs: u64,
    is_proactive_outreach: bool,
) {
    let clean = opening_line.trim().to_owned();
    if clean.is_empty() {
        return;
    }
    if let Some(ref cid) = call_id {
        s.last_handled_call_id = Some(cid.clone());
    }
    s.proactive_request_in_flight = None;
    s.last_interaction_at = Instant::now();
    s.voice_mode = VoiceMode::FullDuplex;
    set_whisper_text(s, refs, &clean, 8000);
    s.voice.send(VoiceCmd::StartProactiveDialogue {
        call_id,
        opening_line: clean,
        listen_idle_timeout_secs,
        is_proactive_outreach,
    });
    sync_voice_buttons(s, refs);
}

fn has_open_isolated_pip(s: &PetUiState) -> bool {
    s.host.has_open_isolated_pip()
}

fn open_or_close_isolated_pip(s: &PetUiState, show: bool) {
    let dev_id = s.current_device.clone();
    let matched = s.devices.iter().find(|d| d.id == dev_id);
    let is_phone = matched.is_some_and(|d| d.kind == "phone");
    let platform = matched.map(|d| d.host_platform.clone());
    let title = matched
        .map(|d| d.name.clone())
        .unwrap_or_else(|| "home-server".to_owned());
    let display = if is_phone {
        None
    } else if s.mode == ControlMode::Background {
        Some("ISO-X11".to_owned())
    } else {
        Some("main".to_owned())
    };
    s.host
        .set_isolated_pip(show, dev_id, title, is_phone, platform, display);
}

fn toggle_isolated_pip(s: &mut PetUiState, refs: &UiRefs) {
    let open_now = !has_open_isolated_pip(s);
    open_or_close_isolated_pip(s, open_now);
    let msg = if open_now {
        if s.mode == ControlMode::Background {
            "已打开隔离屏小窗"
        } else {
            "已打开主屏幕小窗"
        }
    } else {
        "已收起屏幕预览"
    };
    set_whisper_text(s, refs, msg, 2200);
}

#[allow(dead_code)]
fn trigger_manual_proactive_dialogue(state: &Rc<RefCell<PetUiState>>, refs: &Rc<UiRefs>) {
    let mut s = state.borrow_mut();
    if s.human_takeover {
        s.human_takeover = false;
        s.client.send(LiveOutbound::ResumeAgent);
    }
    s.proactive_dialogue_enabled = true;
    s.proactive_unanswered_streak = 0;
    s.last_interaction_at = Instant::now();
    s.proactive_request_in_flight = Some(Instant::now());
    set_whisper_text(&mut s, refs, "正在发起主动对话…", 5000);
    s.client.send(LiveOutbound::TriggerProactive {
        trigger: "manual".to_owned(),
        context: None,
    });
    sync_voice_buttons(&s, refs);
}

fn toggle_voice_action(
    state: &Rc<RefCell<PetUiState>>,
    refs: &Rc<UiRefs>,
    forced_mode: Option<VoiceMode>,
) {
    let mut s = state.borrow_mut();
    s.drag_down = None;
    s.drag_moved = false;
    s.last_interaction_at = Instant::now();
    s.proactive_unanswered_streak = 0;
    if s.human_takeover {
        s.human_takeover = false;
        s.client.send(LiveOutbound::ResumeAgent);
    }

    if let Some(m) = forced_mode {
        if !matches!(s.voice_phase, VoicePhase::Idle | VoicePhase::Standby) && s.voice_mode == m {
            s.voice.send(VoiceCmd::StopListening);
            s.voice.send(VoiceCmd::InterruptPlayback);
        } else {
            s.voice_mode = m;
            s.voice.send(VoiceCmd::StartListening { mode: m });
            let hint = if m == VoiceMode::LiveControl {
                "声控已开启，请直接说指令"
            } else {
                "正在开启连续语音对话…"
            };
            set_whisper_text(&mut s, refs, hint, 5000);
        }
    } else {
        match s.voice_phase {
            VoicePhase::Idle | VoicePhase::Standby => {
                let mode = s.voice_mode;
                s.voice.send(VoiceCmd::StartListening { mode });
                let hint = if mode == VoiceMode::LiveControl {
                    "声控已开启，请直接说指令"
                } else {
                    "正在开启连续语音对话…"
                };
                set_whisper_text(&mut s, refs, hint, 5000);
            }
            VoicePhase::Speaking if s.voice_mode == VoiceMode::LiveControl => {
                s.voice.send(VoiceCmd::InterruptPlayback);
                set_whisper_text(&mut s, refs, "已打断播报", 2000);
            }
            _ => {
                s.voice.send(VoiceCmd::StopListening);
                s.voice.send(VoiceCmd::InterruptPlayback);
            }
        }
    }
    sync_voice_buttons(&s, refs);
    refs.drawing.queue_draw();
}

fn set_whisper_styled(
    state: &mut PetUiState,
    refs: &UiRefs,
    text: &str,
    ttl_ms: u64,
    style_class: &str,
) {
    let sc = refs.whisper_lbl.style_context();
    for cls in ["astmora-whisper", "astmora-whisper-alert", "astmora-whisper-action"] {
        sc.remove_class(cls);
    }
    sc.add_class(style_class);

    let trimmed = text.trim();
    if trimmed.is_empty() || state.menu_open {
        refs.whisper_box.hide();
        state.whisper_until = None;
        state.bubble_visible = false;
    } else {
        sync_whisper_alignment(state, refs);
        refs.whisper_lbl.set_text(trimmed);
        refs.whisper_box.show_all();
        state.whisper_until = Some(Instant::now() + Duration::from_millis(ttl_ms));
        state.bubble_visible = true;
    }
    sync_input_shape_if_needed(state, refs);
}

fn set_whisper_text(state: &mut PetUiState, refs: &UiRefs, text: &str, ttl_ms: u64) {
    let style = if text.contains("待确认") || text.contains("急停") || text.contains("失败") {
        "astmora-whisper-alert"
    } else if text.contains("截图已复制") {
        "astmora-whisper-action"
    } else {
        "astmora-whisper"
    };
    set_whisper_styled(state, refs, text, ttl_ms, style);
}

fn trigger_pet_screenshot(state: &Rc<RefCell<PetUiState>>, refs: &Rc<UiRefs>) {
    let rx = {
        let mut s = state.borrow_mut();
        if s.screenshot_rx.is_some() {
            return;
        }
        s.hovered = false;
        s.hovered_hit = RobotHit::None;
        s.menu_open = false;
        s.leave_at = None;
        s.dock_open = 0.0;
        s.hover_t = 0.0;
        s.bubble_visible = false;
        s.whisper_until = None;
        refs.whisper_box.hide();
        refs.overlay_win.hide();
        refs.pet_win.hide();

        let (tx, rx) = mpsc::channel::<ScreenshotOutcome>();
        s.screenshot_rx = Some(rx);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(90));
            let outcome = match crate::platform::capture_region_interactive() {
                Ok(Some(path)) => {
                    let _ = crate::platform::copy_png_to_clipboard(&path);
                    ScreenshotOutcome::Captured(path)
                }
                Ok(None) => ScreenshotOutcome::Cancelled,
                Err(err) => ScreenshotOutcome::Error(err),
            };
            let _ = tx.send(outcome);
        });
        true
    };
    let _ = rx;
}

fn send_pending_screenshot_to_workbench(state: &mut PetUiState, refs: &UiRefs) {
    let Some(path) = state.pending_screenshot_path.take() else {
        return;
    };
    let host = state.host.clone();
    set_whisper_text(state, refs, "已发送截图到工作台", 2400);
    host.attach_screenshot(path);
}

fn dispatch_routed_input(s: &mut PetUiState, refs: &UiRefs, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    s.last_interaction_at = Instant::now();
    s.proactive_unanswered_streak = 0;
    if is_noise_or_dismissive_filler(trimmed) {
        set_whisper_text(s, refs, "我在，想打开或处理什么直接说", 2400);
        return;
    }
    s.pending_speak_hint = None;
    set_whisper_text(s, refs, "正在执行指令…", 6000);
    let display_cmd = (s.mode == ControlMode::Background).then(|| "@virtual".to_owned());
    s.client.send(LiveOutbound::Command {
        text: trimmed.to_owned(),
        display: display_cmd,
    });
}

fn trigger_emergency_stop_inner(state: &Rc<RefCell<PetUiState>>, refs: &Rc<UiRefs>) {
    let mut st = state.borrow_mut();
    st.pending_confirms.clear();
    st.active_overlays.clear();
    st.pending_speak_hint = None;
    st.human_takeover = true;
    st.reaction = Some((ReactionKind::Stop, Some(Instant::now() + Duration::from_secs(4))));
    st.client.send(LiveOutbound::EmergencyStop);
    st.voice.send(VoiceCmd::StopListening);
    st.voice.send(VoiceCmd::InterruptPlayback);
    set_whisper_text(&mut st, refs, "已急停！全部键鼠已松开", 4000);
    sync_badge_and_buttons(&st, refs);
    sync_voice_buttons(&st, refs);
    refs.overlay_win.hide();
    refs.drawing.queue_draw();
}

fn apply_reaction(state: &Rc<RefCell<PetUiState>>, refs: &Rc<UiRefs>, kind: ReactionKind) {
    let mut st = state.borrow_mut();
    match kind {
        ReactionKind::Sleep => {
            if matches!(st.reaction, Some((ReactionKind::Sleep, _))) {
                st.reaction = None;
                set_whisper_text(&mut st, refs, "醒啦，随时可语音唤醒！", 3200);
                maybe_resume_wake_standby(&st);
            } else {
                st.reaction = Some((ReactionKind::Sleep, None));
                st.voice.send(VoiceCmd::StopListening);
                st.voice.send(VoiceCmd::InterruptPlayback);
                set_whisper_text(&mut st, refs, "晚安打个盹（已暂停监听）…", 3500);
            }
        }
        ReactionKind::Stop => {
            st.reaction = Some((ReactionKind::Stop, Some(Instant::now() + Duration::from_secs(4))));
            set_whisper_text(&mut st, refs, "已急停 · 键鼠已释放", 3600);
        }
    }
    refs.drawing.queue_draw();
}

fn toggle_obsidian_menu(state: &Rc<RefCell<PetUiState>>, refs: &Rc<UiRefs>) {
    let mut s = state.borrow_mut();
    s.menu_open = !s.menu_open;
    s.pending_single_click = None;
    if s.menu_open {
        s.leave_at = None;
        s.hovered_hit = RobotHit::None;
        s.metrics_sampler.sample();
        s.client.send(LiveOutbound::RefreshDevices);
        // Hide whisper bubble cleanly while command card occupies space
        refs.whisper_box.hide();
        s.bubble_visible = false;
    }
    sync_input_shape_if_needed(&mut s, refs);
    refs.drawing.queue_draw();
}

fn close_obsidian_menu(state: &mut PetUiState, refs: &UiRefs) {
    if !state.menu_open {
        return;
    }
    state.menu_open = false;
    state.hovered_hit = RobotHit::None;
    sync_input_shape_if_needed(state, refs);
    refs.drawing.queue_draw();
}

fn handle_obsidian_menu_click(
    hit: RobotHit,
    state: &Rc<RefCell<PetUiState>>,
    refs: &Rc<UiRefs>,
) {
    match hit {
        RobotHit::MenuClose => {
            let mut s = state.borrow_mut();
            close_obsidian_menu(&mut s, refs);
        }
        RobotHit::MenuSwitchMonitor => {
            let mut s = state.borrow_mut();
            let geoms = all_monitor_geoms();
            if geoms.len() > 1 {
                let cur = current_monitor_index_for(&refs.pet_win, s.current_monitor_idx);
                let next = (cur + 1) % geoms.len();
                close_obsidian_menu(&mut s, refs);
                move_pet_to_monitor(&mut s, refs, next, Some(24), Some(20));
            }
        }
        RobotHit::MenuConfirmApprove => {
            let mut s = state.borrow_mut();
            if let Some(top) = s.pending_confirms.first().cloned() {
                s.pending_confirms.retain(|c| c.confirm_id != top.confirm_id);
                s.client.send(LiveOutbound::ConfirmResponse {
                    confirm_id: top.confirm_id,
                    allow: true,
                });
                close_obsidian_menu(&mut s, refs);
                set_whisper_text(&mut s, refs, "已确认执行", 2400);
            }
        }
        RobotHit::MenuConfirmDeny => {
            let mut s = state.borrow_mut();
            if let Some(top) = s.pending_confirms.first().cloned() {
                s.pending_confirms.retain(|c| c.confirm_id != top.confirm_id);
                s.client.send(LiveOutbound::ConfirmResponse {
                    confirm_id: top.confirm_id,
                    allow: false,
                });
                close_obsidian_menu(&mut s, refs);
                set_whisper_text(&mut s, refs, "已拒绝该操作", 2400);
            }
        }
        RobotHit::MenuModeBackground | RobotHit::MenuModeDrive => {
            let mode = if hit == RobotHit::MenuModeDrive {
                ControlMode::Drive
            } else {
                ControlMode::Background
            };
            let mut s = state.borrow_mut();
            s.mode = mode;
            s.human_takeover = false;
            s.client.send(LiveOutbound::SetMode(mode));
            refs.drawing.queue_draw();
        }
        RobotHit::MenuOpenWorkbench => {
            let host = {
                let mut s = state.borrow_mut();
                close_obsidian_menu(&mut s, refs);
                s.host.clone()
            };
            host.show_main_window();
        }
        RobotHit::MenuCommandHub => {
            let host = {
                let mut s = state.borrow_mut();
                close_obsidian_menu(&mut s, refs);
                s.click_t = 0.75;
                s.host.clone()
            };
            host.toggle_live_hud();
        }
        RobotHit::MenuScreenshot => {
            trigger_pet_screenshot(state, refs);
        }
        RobotHit::MenuTogglePip => {
            let mut s = state.borrow_mut();
            close_obsidian_menu(&mut s, refs);
            toggle_isolated_pip(&mut s, refs);
        }
        RobotHit::MenuToggleTts => {
            let mut s = state.borrow_mut();
            s.tts_reply_enabled = !s.tts_reply_enabled;
            if !s.tts_reply_enabled {
                s.voice.send(VoiceCmd::InterruptPlayback);
            }
            refs.drawing.queue_draw();
        }
        RobotHit::MenuToggleWake => {
            let mut s = state.borrow_mut();
            s.wake_word_enabled = !s.wake_word_enabled;
            if s.wake_word_enabled {
                maybe_resume_wake_standby(&s);
            } else if s.voice_phase == VoicePhase::Standby {
                s.voice.send(VoiceCmd::StopListening);
            }
            refs.drawing.queue_draw();
        }
        RobotHit::MenuToggleProactive => {
            let mut s = state.borrow_mut();
            s.proactive_dialogue_enabled = !s.proactive_dialogue_enabled;
            s.proactive_unanswered_streak = 0;
            s.last_interaction_at = Instant::now();
            refs.drawing.queue_draw();
        }
        RobotHit::MenuCycleDevice => {
            let mut s = state.borrow_mut();
            if s.devices.len() > 1 {
                let cur_idx = s
                    .devices
                    .iter()
                    .position(|d| d.id == s.current_device)
                    .unwrap_or(0);
                let next_idx = (cur_idx + 1) % s.devices.len();
                let next_id = s.devices[next_idx].id.clone();
                s.current_device = next_id.clone();
                s.client.send(LiveOutbound::SwitchDevice(next_id));
            } else {
                s.client.send(LiveOutbound::RefreshDevices);
            }
            refs.drawing.queue_draw();
        }
        RobotHit::MenuEmergencyStop => {
            {
                let mut s = state.borrow_mut();
                close_obsidian_menu(&mut s, refs);
            }
            trigger_emergency_stop_inner(state, refs);
        }
        RobotHit::MenuToggleSleep => {
            {
                let mut s = state.borrow_mut();
                close_obsidian_menu(&mut s, refs);
            }
            apply_reaction(state, refs, ReactionKind::Sleep);
        }
        RobotHit::MenuHide => {
            {
                let mut s = state.borrow_mut();
                close_obsidian_menu(&mut s, refs);
            }
            hide_controller(state, refs);
            let host = state.borrow().host.clone();
            host.persist_pet_state(false, false);
        }
        RobotHit::MenuQuit => {
            let host = {
                let s = state.borrow();
                s.voice.send(VoiceCmd::Shutdown);
                s.host.clone()
            };
            host.quit();
        }
        _ => {}
    }
}

fn show_controller(state: &Rc<RefCell<PetUiState>>, refs: &Rc<UiRefs>) {
    let (host, show_whisper) = {
        let mut s = state.borrow_mut();
        s.pet_visible = true;
        s.menu_open = false;
        s.metrics_sampler.sample();
        maybe_resume_wake_standby(&s);
        let active = s.whisper_until.is_some_and(|until| Instant::now() < until);
        s.bubble_visible = active;
        (s.host.clone(), active)
    };
    host.notify_visible(true);
    refs.pet_win.show_all();
    if !show_whisper {
        refs.whisper_box.hide();
    }
    {
        let mut s = state.borrow_mut();
        s.last_input_shape = (!s.dock_on_left, true, true, !show_whisper);
        sync_input_shape_if_needed(&mut s, refs);
    }
    refs.drawing.queue_draw();
}

fn hide_controller(state: &Rc<RefCell<PetUiState>>, refs: &Rc<UiRefs>) {
    let host = {
        let mut s = state.borrow_mut();
        s.pet_visible = false;
        s.menu_open = false;
        s.voice.send(VoiceCmd::StopListening);
        s.voice.send(VoiceCmd::InterruptPlayback);
        s.host.clone()
    };
    host.notify_visible(false);
    refs.overlay_win.hide();
    refs.pet_win.hide();
}

fn ensure_css_installed() {
    CSS_INIT.call_once(|| {
        if let Some(screen) = gdk::Screen::default() {
            let provider = CssProvider::new();
            if let Err(err) = provider.load_from_data(APP_CSS.as_bytes()) {
                eprintln!("[native_pet] CSS load warning: {err}");
            } else {
                StyleContext::add_provider_for_screen(
                    &screen,
                    &provider,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
                );
            }
        }
    });
}

fn build_controller(app: &AppHandle) -> NativePetController {
    let server_url = resolve_server_url(app);
    let (init_dev, self_dev) = resolve_initial_device_id(app);
    build_controller_inner(PetHost::InProcess(app.clone()), server_url, init_dev, self_dev)
}

fn build_controller_inner(
    host: PetHost,
    server_url: String,
    init_dev: String,
    self_dev: Option<String>,
) -> NativePetController {
    ensure_css_installed();

    let layer_supported = layer_shell::is_supported();
    if !layer_supported {
        eprintln!("[native_pet] zwlr_layer_shell_v1 not active, running as fallback floating window");
    }

    let client = spawn_live_client(server_url.clone(), init_dev.clone(), self_dev.clone());
    let voice = spawn_voice_engine(server_url);

    let voice_shutdown_tx = voice.clone_cmd_sender();
    if let Ok(mut cb) = SHUTDOWN_CB.lock() {
        *cb = Some(Box::new(move || {
            let _ = voice_shutdown_tx.send(VoiceCmd::Shutdown);
        }));
    }

    // 1. Native transparent Layer-Shell Robot Hub Window (never steals focus!)
    let pet_win = Window::new(WindowType::Toplevel);
    pet_win.set_title("Astmora 智能中枢");
    pet_win.set_decorated(false);
    pet_win.set_resizable(false);
    pet_win.set_skip_taskbar_hint(true);
    pet_win.set_skip_pager_hint(true);
    pet_win.set_accept_focus(false);
    pet_win.set_size_request(PET_W, PET_H);
    pet_win.style_context().add_class("astmora-transparent");
    enable_rgba_transparency(&pet_win);

    if layer_supported {
        layer_shell::init_for_window(&pet_win);
        layer_shell::set_namespace(&pet_win, "astmora-hub");
        layer_shell::set_layer(&pet_win, Layer::Overlay);
        layer_shell::set_anchor(&pet_win, Edge::Right, true);
        layer_shell::set_anchor(&pet_win, Edge::Bottom, true);
        layer_shell::set_margin(&pet_win, Edge::Right, 24);
        layer_shell::set_margin(&pet_win, Edge::Bottom, 20);
        layer_shell::set_exclusive_zone(&pet_win, 0);
        layer_shell::set_keyboard_mode(&pet_win, KeyboardMode::None);
    } else {
        pet_win.set_keep_above(true);
        pet_win.stick();
    }

    let pet_overlay = Overlay::new();
    let drawing = DrawingArea::new();
    drawing.set_size_request(PET_W, PET_H);
    pet_overlay.add(&drawing);

    // Clickable floating Obsidian toast: 100% hidden when idle; floats cleanly above ceramic robot.
    let whisper_box = EventBox::new();
    whisper_box.set_visible_window(false);
    whisper_box.set_halign(Align::End);
    whisper_box.set_valign(Align::Start);
    whisper_box.set_margin_top(174);
    whisper_box.set_margin_end(14);
    whisper_box.set_no_show_all(true);

    let whisper_lbl = Label::new(None);
    whisper_lbl.style_context().add_class("astmora-whisper");
    whisper_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
    whisper_lbl.set_max_width_chars(15);
    whisper_box.add(&whisper_lbl);
    whisper_box.hide();

    pet_overlay.add_overlay(&whisper_box);
    pet_win.add(&pet_overlay);

    pet_win.add_events(
        EventMask::BUTTON_PRESS_MASK
            | EventMask::BUTTON_RELEASE_MASK
            | EventMask::POINTER_MOTION_MASK
            | EventMask::ENTER_NOTIFY_MASK
            | EventMask::LEAVE_NOTIFY_MASK
            | EventMask::KEY_PRESS_MASK,
    );
    pet_win.connect_realize(|w| {
        let region = build_robot_input_region_ex(PET_W, PET_H, true, false, false, false);
        w.input_shape_combine_region(Some(&region));
    });

    // 2. Fullscreen click-through Layer-Shell Overlay Window (shown only when shapes are active!)
    let overlay_win = Window::new(WindowType::Toplevel);
    overlay_win.set_title("Astmora Live Overlay");
    overlay_win.set_decorated(false);
    overlay_win.set_resizable(false);
    overlay_win.set_skip_taskbar_hint(true);
    overlay_win.set_skip_pager_hint(true);
    overlay_win.set_accept_focus(false);
    overlay_win.style_context().add_class("astmora-transparent");
    enable_rgba_transparency(&overlay_win);

    if layer_supported {
        layer_shell::init_for_window(&overlay_win);
        layer_shell::set_namespace(&overlay_win, "astmora-pet-overlay");
        layer_shell::set_layer(&overlay_win, Layer::Overlay);
        layer_shell::set_anchor(&overlay_win, Edge::Top, true);
        layer_shell::set_anchor(&overlay_win, Edge::Bottom, true);
        layer_shell::set_anchor(&overlay_win, Edge::Left, true);
        layer_shell::set_anchor(&overlay_win, Edge::Right, true);
        layer_shell::set_exclusive_zone(&overlay_win, -1);
        layer_shell::set_keyboard_mode(&overlay_win, KeyboardMode::None);
    } else {
        let (mw, mh) = monitor_size_for(&pet_win);
        overlay_win.set_size_request(mw, mh);
        overlay_win.set_keep_above(true);
    }

    let overlay_area = DrawingArea::new();
    overlay_win.add(&overlay_area);
    overlay_win.connect_realize(|w| {
        let empty = gtk::cairo::Region::create_rectangles(&[]);
        w.input_shape_combine_region(Some(&empty));
    });

    let initial_label = self_dev
        .as_deref()
        .map(|n| format!("本机 ({n})"))
        .unwrap_or_else(|| "本机".to_owned());

    let wake_enabled = std::env::var("ASTMORA_PET_WAKE_ENABLED")
        .ok()
        .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
        .unwrap_or(true);
    let proactive_enabled = std::env::var("ASTMORA_PET_PROACTIVE_ENABLED")
        .ok()
        .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
        .unwrap_or(true);
    let proactive_interval_secs = std::env::var("ASTMORA_PET_PROACTIVE_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| s.clamp(60, 7200))
        .unwrap_or(900);

    let state = Rc::new(RefCell::new(PetUiState {
        host,
        pet_visible: false,
        client,
        voice,
        ws_connected: false,
        voice_ready: false,
        voice_mode: VoiceMode::FullDuplex,
        voice_phase: VoicePhase::Idle,
        voice_level: 0.0,
        tts_reply_enabled: true,
        wake_word_enabled: wake_enabled,
        external_voice_busy: false,
        proactive_dialogue_enabled: proactive_enabled,
        proactive_interval_secs,
        last_interaction_at: Instant::now(),
        proactive_unanswered_streak: 0,
        proactive_request_in_flight: None,
        last_handled_call_id: None,
        pending_speak_hint: None,
        active_overlays: Vec::new(),
        tick_count: 0,
        mode: ControlMode::Background,
        initial_mode_synced: false,
        human_takeover: false,
        pending_confirms: Vec::new(),
        reaction: None,
        whisper_until: None,
        phase: 0.0,
        gaze_x: 0.0,
        gaze_y: 0.0,
        margin_r: 22,
        margin_b: 20,
        current_monitor_idx: 0,
        edge_push_x: 0,
        edge_push_y: 0,
        last_monitor_hop: Instant::now() - Duration::from_secs(5),
        drag_down: None,
        drag_moved: false,
        last_drag_step: Instant::now(),
        devices: vec![DeviceOption {
            id: init_dev.clone(),
            name: initial_label,
            kind: "desktop".to_owned(),
            host_platform: std::env::consts::OS.to_owned(),
            is_local: true,
        }],
        current_device: init_dev,
        metrics_sampler: SystemMetricsSampler::new(),
        telemetry_mode: 0,
        hovered: false,
        hovered_hit: RobotHit::None,
        hover_t: 0.0,
        dock_open: 0.0,
        dock_on_left: true,
        leave_at: None,
        click_t: 0.0,
        menu_open: false,
        last_robot_click_at: None,
        pending_single_click: None,
        pending_screenshot_path: None,
        screenshot_rx: None,
        bubble_visible: false,
        last_input_shape: (true, false, false, false),
    }));

    let refs = Rc::new(UiRefs {
        pet_win: pet_win.clone(),
        overlay_win: overlay_win.clone(),
        overlay_area: overlay_area.clone(),
        drawing: drawing.clone(),
        whisper_box: whisper_box.clone(),
        whisper_lbl: whisper_lbl.clone(),
    });

    // Clicking the floating notification bubble triggers contextual action (e.g. send screenshot to AI)
    {
        let st = state.clone();
        let rf = refs.clone();
        whisper_box.connect_button_release_event(move |_, ev| {
            if ev.button() != 1 {
                return Propagation::Proceed;
            }
            let mut s = st.borrow_mut();
            if s.pending_screenshot_path.is_some() {
                send_pending_screenshot_to_workbench(&mut s, &rf);
            } else if !s.pending_confirms.is_empty() {
                let host = s.host.clone();
                host.show_main_window();
                set_whisper_text(&mut s, &rf, "", 0);
            } else {
                set_whisper_text(&mut s, &rf, "", 0);
            }
            Propagation::Stop
        });
    }

    {
        let st = state.clone();
        overlay_area.connect_draw(move |widget, cr| {
            let s = st.borrow();
            let w = widget.allocated_width() as f64;
            let h = widget.allocated_height() as f64;
            draw_live_overlays(cr, w, h, s.phase, &s.active_overlays);
            Propagation::Proceed
        });
    }

    // Drawing handler
    {
        let st = state.clone();
        drawing.connect_draw(move |widget, cr| {
            let s = st.borrow();
            let w = widget.allocated_width() as f64;
            let h = widget.allocated_height() as f64;
            let cycle = s.phase % 4.6;
            let blink = cycle > 4.42;
            let voice_active = !matches!(s.voice_phase, VoicePhase::Idle | VoicePhase::Standby);
            let pip_open = has_open_isolated_pip(&s);
            let sleeping = matches!(s.reaction, Some((ReactionKind::Sleep, _)));
            let rstate = RobotRenderState {
                mood: s.current_mood(),
                mode: s.mode,
                ws_connected: s.ws_connected,
                human_takeover: s.human_takeover,
                phase: s.phase,
                gaze_x: s.gaze_x,
                gaze_y: s.gaze_y,
                blink,
                voice_level: s.voice_level,
                hover_t: s.hover_t,
                dock_open: s.dock_open,
                dock_on_left: s.dock_on_left,
                hovered_hit: s.hovered_hit,
                click_t: s.click_t,
                menu_open: s.menu_open,
                metrics: s.metrics_sampler.latest(),
                telemetry_mode: s.telemetry_mode,
                voice_active,
                pip_open,
                tts_enabled: s.tts_reply_enabled,
                wake_enabled: s.wake_word_enabled,
                proactive_enabled: s.proactive_dialogue_enabled,
                sleeping,
                device_label: s.current_device_label(),
                device_count: s.devices.len(),
                monitor_count: gdk::Display::default()
                    .map(|d| d.n_monitors().max(1) as usize)
                    .unwrap_or(1),
                confirm_summary: s.pending_confirms.first().map(|c| c.summary.clone()),
            };
            draw_astmora_robot(cr, w, h, &rstate);
            Propagation::Proceed
        });
    }

    // Hover enter / leave for smooth Obsidian Quick Pill slide-out & robot focus
    {
        let st = state.clone();
        let rf = refs.clone();
        pet_win.connect_enter_notify_event(move |_, ev| {
            let (x, y) = ev.position();
            let mut s = st.borrow_mut();
            let has_confirm = !s.pending_confirms.is_empty();
            let layout = RobotLayout::for_canvas_with_confirm(
                PET_W as f64,
                PET_H as f64,
                s.dock_on_left,
                has_confirm,
            );
            let hit = layout.hit_test(x, y, s.dock_open.max(0.5), s.menu_open);
            if hit != RobotHit::None {
                s.hovered = true;
                s.leave_at = None;
                s.hovered_hit = hit;
                s.metrics_sampler.sample();
                sync_input_shape_if_needed(&mut s, &rf);
                rf.drawing.queue_draw();
            }
            Propagation::Proceed
        });
    }
    {
        let st = state.clone();
        let rf = refs.clone();
        pet_win.connect_leave_notify_event(move |_, ev| {
            if ev.detail() == NotifyType::Inferior {
                return Propagation::Proceed;
            }
            let mut s = st.borrow_mut();
            if s.drag_down.is_none() {
                s.hovered_hit = RobotHit::None;
                if s.hovered && !s.menu_open {
                    s.leave_at = Some(Instant::now());
                }
                if let Some(win) = WidgetExt::window(&rf.pet_win) {
                    win.set_cursor(None);
                }
                rf.drawing.queue_draw();
            }
            Propagation::Proceed
        });
    }

    // Mouse press / drag / click / double-click / right-click on floating robot hub
    {
        let st = state.clone();
        pet_win.connect_button_press_event(move |_, ev| {
            if ev.button() == 1 {
                let (x, y) = ev.position();
                let mut s = st.borrow_mut();
                let has_confirm = !s.pending_confirms.is_empty();
                let layout = RobotLayout::for_canvas_with_confirm(
                    PET_W as f64,
                    PET_H as f64,
                    s.dock_on_left,
                    has_confirm,
                );
                let hit = layout.hit_test(x, y, s.dock_open, s.menu_open);
                if hit == RobotHit::Robot {
                    s.drag_down = Some((x, y));
                    s.drag_moved = false;
                    s.edge_push_x = 0;
                    s.edge_push_y = 0;
                } else {
                    s.drag_down = None;
                    s.drag_moved = false;
                }
            }
            Propagation::Proceed
        });
    }
    {
        let st = state.clone();
        let rf = refs.clone();
        pet_win.connect_motion_notify_event(move |_, ev| {
            let (x, y) = ev.position();
            let mut need_redraw = false;
            let mut want_pointer_cursor = false;
            {
                let mut s = st.borrow_mut();
                let has_confirm = !s.pending_confirms.is_empty();
                let layout = RobotLayout::for_canvas_with_confirm(
                    PET_W as f64,
                    PET_H as f64,
                    s.dock_on_left,
                    has_confirm,
                );
                let rcx = layout.robot_rect.x + layout.robot_rect.w * 0.5;
                let rcy = layout.robot_rect.y + layout.robot_rect.h * 0.46;
                s.gaze_x = ((x - rcx) / 48.0).clamp(-3.2, 3.2);
                s.gaze_y = ((y - rcy) / 48.0).clamp(-2.4, 2.4);

                if let Some((dx0, dy0)) = s.drag_down {
                    let dx = x - dx0;
                    let dy = y - dy0;
                    if (dx * dx + dy * dy).sqrt() > 5.0 {
                        s.drag_moved = true;
                        s.pending_single_click = None;
                    }
                    if s.drag_moved && s.last_drag_step.elapsed() >= Duration::from_millis(16) {
                        s.last_drag_step = Instant::now();
                        let step_r = (-dx * 0.6).round() as i32;
                        let step_b = (-dy * 0.6).round() as i32;
                        if step_r != 0 || step_b != 0 {
                            let (mw, mh) = monitor_size_for(&rf.pet_win);
                            let max_r = (mw - PET_W - 8).max(8);
                            let max_b = (mh - PET_H - 8).max(8);
                            let raw_r = s.margin_r + step_r;
                            let raw_b = s.margin_b + step_b;

                            // Accumulate deliberate edge push for seamless multi-monitor crossing
                            if raw_r < 8 {
                                s.edge_push_x = (s.edge_push_x + (8 - raw_r)).min(200);
                            } else if raw_r > max_r {
                                s.edge_push_x = (s.edge_push_x - (raw_r - max_r)).max(-200);
                            } else {
                                s.edge_push_x = 0;
                            }
                            if raw_b < 8 {
                                s.edge_push_y = (s.edge_push_y + (8 - raw_b)).min(200);
                            } else if raw_b > max_b {
                                s.edge_push_y = (s.edge_push_y - (raw_b - max_b)).max(-200);
                            } else {
                                s.edge_push_y = 0;
                            }

                            let mut hopped = false;
                            if s.last_monitor_hop.elapsed() >= Duration::from_millis(360) {
                                let hop_dir = if s.edge_push_x >= 34 {
                                    Some((1, 0))
                                } else if s.edge_push_x <= -34 {
                                    Some((-1, 0))
                                } else if s.edge_push_y <= -34 {
                                    Some((0, -1))
                                } else if s.edge_push_y >= 34 {
                                    Some((0, 1))
                                } else {
                                    None
                                };
                                if let Some((dir_x, dir_y)) = hop_dir {
                                    let geoms = all_monitor_geoms();
                                    let cur_idx = current_monitor_index_for(&rf.pet_win, s.current_monitor_idx);
                                    if let Some(next_idx) = find_adjacent_monitor(&geoms, cur_idx, dir_x, dir_y) {
                                        let (_, _, nw, nh) = geoms[next_idx];
                                        let enter_r = if dir_x > 0 {
                                            Some((nw - PET_W - 24).max(8))
                                        } else if dir_x < 0 {
                                            Some(24)
                                        } else {
                                            None
                                        };
                                        let enter_b = if dir_y > 0 {
                                            Some((nh - PET_H - 20).max(8))
                                        } else if dir_y < 0 {
                                            Some(20)
                                        } else {
                                            None
                                        };
                                        hopped = move_pet_to_monitor(&mut s, &rf, next_idx, enter_r, enter_b);
                                    }
                                }
                            }

                            if !hopped {
                                let (nr, nb) = clamp_pet_margins(raw_r, raw_b, mw, mh, PET_W, PET_H);
                                s.margin_r = nr;
                                s.margin_b = nb;
                                let prefer_left = nr < (mw - PET_W - 140).max(160);
                                if s.dock_on_left != prefer_left {
                                    s.dock_on_left = prefer_left;
                                    sync_whisper_alignment(&s, &rf);
                                    sync_input_shape_if_needed(&mut s, &rf);
                                }
                                layer_shell::set_margin(&rf.pet_win, Edge::Right, nr);
                                layer_shell::set_margin(&rf.pet_win, Edge::Bottom, nb);
                            }
                        }
                    }
                } else {
                    let hit = layout.hit_test(x, y, s.dock_open, s.menu_open);
                    if hit != RobotHit::None {
                        if !s.hovered {
                            s.hovered = true;
                            s.metrics_sampler.sample();
                        }
                        s.leave_at = None;
                        s.hovered_hit = hit;
                        sync_input_shape_if_needed(&mut s, &rf);
                        want_pointer_cursor = !matches!(
                            hit,
                            RobotHit::None | RobotHit::DockBody | RobotHit::MenuBody
                        );
                    } else if s.hovered && !s.menu_open && s.leave_at.is_none() {
                        s.hovered_hit = RobotHit::None;
                        s.leave_at = Some(Instant::now());
                    }
                    need_redraw = true;
                }
            }
            if let Some(win) = WidgetExt::window(&rf.pet_win) {
                if want_pointer_cursor {
                    let cur = Cursor::for_display(&win.display(), CursorType::Hand2);
                    win.set_cursor(cur.as_ref());
                } else {
                    win.set_cursor(None);
                }
            }
            if need_redraw {
                rf.drawing.queue_draw();
            }
            Propagation::Proceed
        });
    }
    {
        let st = state.clone();
        let rf = refs.clone();
        pet_win.connect_button_release_event(move |_, ev| {
            let button = ev.button();
            if button == 3 {
                // Right-Click: Toggle custom Obsidian Liquid Glass Command Card (zero ugly grey GTK3 menu!)
                toggle_obsidian_menu(&st, &rf);
                return Propagation::Stop;
            }
            if button == 2 {
                // Middle-Click: Instant hands-free voice toggle
                toggle_voice_action(&st, &rf, None);
                return Propagation::Stop;
            }
            if button == 1 {
                let (x, y) = ev.position();
                let (was_drag, hit) = {
                    let mut s = st.borrow_mut();
                    let moved = s.drag_moved;
                    s.drag_down = None;
                    s.drag_moved = false;
                    let has_confirm = !s.pending_confirms.is_empty();
                    let layout = RobotLayout::for_canvas_with_confirm(
                        PET_W as f64,
                        PET_H as f64,
                        s.dock_on_left,
                        has_confirm,
                    );
                    (moved, layout.hit_test(x, y, s.dock_open, s.menu_open))
                };
                if !was_drag {
                    match hit {
                        RobotHit::DockTelemetry => {
                            let mut s = st.borrow_mut();
                            s.telemetry_mode = if s.telemetry_mode == 0 { 1 } else { 0 };
                            s.metrics_sampler.sample();
                            rf.drawing.queue_draw();
                        }
                        RobotHit::DockCommandHub => {
                            let host = {
                                let mut s = st.borrow_mut();
                                s.click_t = 0.75;
                                s.host.clone()
                            };
                            host.toggle_live_hud();
                            rf.drawing.queue_draw();
                        }
                        RobotHit::DockVoice => {
                            toggle_voice_action(&st, &rf, None);
                        }
                        RobotHit::DockScreenshot => {
                            trigger_pet_screenshot(&st, &rf);
                        }
                        RobotHit::DockPip => {
                            let mut s = st.borrow_mut();
                            s.click_t = 0.7;
                            toggle_isolated_pip(&mut s, &rf);
                            rf.drawing.queue_draw();
                        }
                        RobotHit::Robot => {
                            // Unified Left-Click:
                            // - If Obsidian right-click card is open -> close it cleanly.
                            // - If speaking -> instant barge-in interrupt.
                            // - If pending confirm -> open Obsidian Command Card directly.
                            // - Single-click -> toggle Astmora Live Command Hub (Spotlight AI bar).
                            // - Double-click -> open & focus Astmora Main Workbench Window.
                            let mut open_workbench_now = false;
                            let host = {
                                let mut s = st.borrow_mut();
                                s.click_t = 1.0;
                                if s.menu_open {
                                    close_obsidian_menu(&mut s, &rf);
                                } else if s.voice_phase == VoicePhase::Speaking {
                                    s.voice.send(VoiceCmd::InterruptPlayback);
                                    set_whisper_text(&mut s, &rf, "已打断播报", 2000);
                                } else if !s.pending_confirms.is_empty() {
                                    s.menu_open = true;
                                    s.leave_at = None;
                                    rf.whisper_box.hide();
                                    s.bubble_visible = false;
                                    sync_input_shape_if_needed(&mut s, &rf);
                                } else {
                                    let now = Instant::now();
                                    let is_double = s.last_robot_click_at.is_some_and(|prev| {
                                        now.duration_since(prev) <= Duration::from_millis(250)
                                    });
                                    if is_double {
                                        s.last_robot_click_at = None;
                                        s.pending_single_click = None;
                                        open_workbench_now = true;
                                    } else {
                                        s.last_robot_click_at = Some(now);
                                        s.pending_single_click =
                                            Some(now + Duration::from_millis(230));
                                    }
                                }
                                s.host.clone()
                            };
                            if open_workbench_now {
                                host.show_main_window();
                            }
                            rf.drawing.queue_draw();
                        }
                        RobotHit::MenuClose
                        | RobotHit::MenuSwitchMonitor
                        | RobotHit::MenuConfirmApprove
                        | RobotHit::MenuConfirmDeny
                        | RobotHit::MenuModeBackground
                        | RobotHit::MenuModeDrive
                        | RobotHit::MenuOpenWorkbench
                        | RobotHit::MenuCommandHub
                        | RobotHit::MenuScreenshot
                        | RobotHit::MenuTogglePip
                        | RobotHit::MenuToggleTts
                        | RobotHit::MenuToggleWake
                        | RobotHit::MenuToggleProactive
                        | RobotHit::MenuCycleDevice
                        | RobotHit::MenuEmergencyStop
                        | RobotHit::MenuToggleSleep
                        | RobotHit::MenuHide
                        | RobotHit::MenuQuit => {
                            handle_obsidian_menu_click(hit, &st, &rf);
                        }
                        RobotHit::MenuBody | RobotHit::DockBody | RobotHit::None => {}
                    }
                }
            }
            Propagation::Proceed
        });
    }

    {
        let st = state.clone();
        let rf = refs.clone();
        pet_win.connect_delete_event(move |_, _| {
            hide_controller(&st, &rf);
            let host = st.borrow().host.clone();
            host.persist_pet_state(false, false);
            Propagation::Stop
        });
    }

    // Periodic UI + Live WS + Voice + 1Hz Telemetry + Animation pump
    {
        let st = state.clone();
        let rf = refs.clone();
        glib::timeout_add_local(Duration::from_millis(33), move || {
            let (events, voice_events) = {
                let s = st.borrow();
                (s.client.drain_inbound(), s.voice.drain_events())
            };
            let mut badge_dirty = false;
            let mut voice_dirty = false;
            let mut overlay_changed = false;
            let mut redraw_pet = false;
            let has_overlays;

            // Poll background screenshot capture completion even while pet window is hidden!
            let shot_outcome = {
                let mut s = st.borrow_mut();
                if let Some(rx) = s.screenshot_rx.as_ref() {
                    match rx.try_recv() {
                        Ok(out) => {
                            s.screenshot_rx = None;
                            Some(out)
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            s.screenshot_rx = None;
                            Some(ScreenshotOutcome::Cancelled)
                        }
                        Err(mpsc::TryRecvError::Empty) => None,
                    }
                } else {
                    None
                }
            };
            if let Some(outcome) = shot_outcome {
                let should_reshow = st.borrow().pet_visible;
                if should_reshow {
                    rf.pet_win.show_all();
                    rf.whisper_box.hide();
                }
                let mut s = st.borrow_mut();
                match outcome {
                    ScreenshotOutcome::Captured(path) => {
                        s.pending_screenshot_path = Some(path);
                        s.click_t = 0.85;
                        set_whisper_styled(
                            &mut s,
                            &rf,
                            "截图已复制 · 点此发给 AI",
                            8000,
                            "astmora-whisper-action",
                        );
                    }
                    ScreenshotOutcome::Cancelled => {
                        sync_input_shape_if_needed(&mut s, &rf);
                    }
                    ScreenshotOutcome::Error(err) => {
                        set_whisper_styled(
                            &mut s,
                            &rf,
                            &format!("截图失败: {err}"),
                            4000,
                            "astmora-whisper-alert",
                        );
                    }
                }
                redraw_pet = true;
            }

            let pet_visible_now;
            {
                let mut s = st.borrow_mut();
                pet_visible_now = s.pet_visible;
                s.tick_count = s.tick_count.wrapping_add(1);
                s.phase += 0.055;
                if s.voice_phase != VoicePhase::Listening {
                    s.voice_level *= 0.80;
                }

                // 1Hz host telemetry sampling (when hover pill or Obsidian menu is visible)
                if s.pet_visible
                    && ((s.tick_count % 30 == 0 && (s.dock_open > 0.01 || s.hovered || s.menu_open))
                        || s.tick_count % 90 == 0)
                {
                    s.metrics_sampler.sample();
                    if s.dock_open > 0.01 || s.menu_open {
                        redraw_pet = true;
                    }
                }

                // Grace delay before collapsing hover pill when cursor leaves
                if let Some(left_at) = s.leave_at {
                    if Instant::now().duration_since(left_at) >= Duration::from_millis(380) {
                        s.leave_at = None;
                        if !s.menu_open {
                            s.hovered = false;
                            s.hovered_hit = RobotHit::None;
                        }
                    }
                }

                // Smooth hover focus & quick-pill slide-out interpolation
                let hover_target = if s.hovered || s.menu_open { 1.0 } else { 0.0 };
                let dock_target = if s.hovered && !s.menu_open { 1.0 } else { 0.0 };
                if (s.hover_t - hover_target).abs() > 0.005 {
                    s.hover_t += (hover_target - s.hover_t) * 0.28;
                    if (s.hover_t - hover_target).abs() <= 0.01 {
                        s.hover_t = hover_target;
                    }
                    redraw_pet = true;
                }
                if (s.dock_open - dock_target).abs() > 0.005 {
                    s.dock_open += (dock_target - s.dock_open) * 0.26;
                    if (s.dock_open - dock_target).abs() <= 0.01 {
                        s.dock_open = dock_target;
                    }
                    redraw_pet = true;
                }
                if s.click_t > 0.005 {
                    s.click_t = (s.click_t - 0.075).max(0.0);
                    redraw_pet = true;
                }

                // Fire debounced single-click -> toggle Astmora Live Command Hub (unified with mobile!)
                if let Some(fire_at) = s.pending_single_click {
                    if Instant::now() >= fire_at {
                        s.pending_single_click = None;
                        let host = s.host.clone();
                        host.toggle_live_hud();
                        redraw_pet = true;
                    }
                }

                if let Some((_, Some(until))) = s.reaction {
                    if Instant::now() >= until {
                        s.reaction = None;
                        redraw_pet = true;
                    }
                }
                if let Some(until) = s.whisper_until {
                    if Instant::now() >= until {
                        s.whisper_until = None;
                        s.bubble_visible = false;
                        s.pending_screenshot_path = None;
                        rf.whisper_box.hide();
                    }
                }
                sync_input_shape_if_needed(&mut s, &rf);

                let before_ov = s.active_overlays.len();
                let now_ov = Instant::now();
                s.active_overlays.retain(|ov| now_ov < ov.expires_at);
                if s.active_overlays.len() != before_ov {
                    overlay_changed = true;
                }

                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                let before_confirms = s.pending_confirms.len();
                s.pending_confirms.retain(|c| c.expires_at_ms > now_ms);
                if s.pending_confirms.len() != before_confirms {
                    redraw_pet = true;
                }

                for vev in voice_events {
                    redraw_pet = true;
                    match vev {
                        VoiceEvent::StatusLoaded { voice_ready, .. } => {
                            s.voice_ready = voice_ready;
                            voice_dirty = true;
                            if voice_ready {
                                maybe_resume_wake_standby(&s);
                                if s.whisper_until.is_some() {
                                    let hint = if s.wake_word_enabled {
                                        "语音已就绪 · 单击指令 · 右键面板"
                                    } else {
                                        "单击呼出指令 · 右键控制面板"
                                    };
                                    set_whisper_text(&mut s, &rf, hint, 3600);
                                }
                            }
                        }
                        VoiceEvent::PhaseChanged(phase) => {
                            s.voice_phase = phase;
                            if phase != VoicePhase::Listening {
                                s.voice_level = 0.0;
                            }
                            voice_dirty = true;
                            match phase {
                                VoicePhase::Connecting => set_whisper_text(&mut s, &rf, "正在连接语音…", 3000),
                                VoicePhase::Listening => set_whisper_text(&mut s, &rf, "正在聆听…", 8000),
                                VoicePhase::Transcribing => set_whisper_text(&mut s, &rf, "正在识别…", 4000),
                                VoicePhase::Thinking => set_whisper_text(&mut s, &rf, "智能中枢思考中…", 6000),
                                VoicePhase::Speaking => set_whisper_text(&mut s, &rf, "正在语音回应…", 10000),
                                VoicePhase::Standby | VoicePhase::Idle => {}
                            }
                        }
                        VoiceEvent::WakeTriggered(matched) => {
                            s.last_interaction_at = Instant::now();
                            s.proactive_unanswered_streak = 0;
                            match matched {
                                WakeWordMatch::BareWake => {
                                    if s.human_takeover {
                                        s.human_takeover = false;
                                        s.client.send(LiveOutbound::ResumeAgent);
                                        badge_dirty = true;
                                    }
                                    start_proactive_voice_dialogue(
                                        &mut s,
                                        &rf,
                                        None,
                                        "我在，你说".to_owned(),
                                        25,
                                        false,
                                    );
                                    voice_dirty = true;
                                }
                                WakeWordMatch::WithPayload(payload) => {
                                    if let Some(show_pip) = match_pip_window_voice_command(&payload) {
                                        open_or_close_isolated_pip(&s, show_pip);
                                        let msg = if show_pip { "已为你打开隔离屏小窗" } else { "已关闭小窗" };
                                        set_whisper_text(&mut s, &rf, msg, 2600);
                                        if s.tts_reply_enabled && s.voice_ready {
                                            s.voice.send(VoiceCmd::SpeakText { text: msg.to_owned() });
                                        }
                                    } else if let Some(enable) = match_wake_standby_toggle_voice_command(&payload) {
                                        s.wake_word_enabled = enable;
                                        voice_dirty = true;
                                        let msg = if enable {
                                            "好的，语音唤醒开着呢"
                                        } else {
                                            s.voice.send(VoiceCmd::StopListening);
                                            "好的，已关闭语音唤醒"
                                        };
                                        set_whisper_text(&mut s, &rf, msg, 2600);
                                        if s.tts_reply_enabled && s.voice_ready {
                                            s.voice.send(VoiceCmd::SpeakText { text: msg.to_owned() });
                                        }
                                    } else if let Some(enable) = match_proactive_toggle_voice_command(&payload) {
                                        s.proactive_dialogue_enabled = enable;
                                        voice_dirty = true;
                                        let msg = if enable {
                                            "好的，已开启主动对话"
                                        } else {
                                            "好的，已关闭主动对话"
                                        };
                                        set_whisper_text(&mut s, &rf, msg, 2600);
                                        if s.tts_reply_enabled && s.voice_ready {
                                            s.voice.send(VoiceCmd::SpeakText { text: msg.to_owned() });
                                        }
                                    } else if !s.pending_confirms.is_empty()
                                        && match_confirm_voice_decision(&payload).is_some()
                                    {
                                        let allow = match_confirm_voice_decision(&payload).unwrap_or(false);
                                        if let Some(top) = s.pending_confirms.first().cloned() {
                                            s.client.send(LiveOutbound::ConfirmResponse {
                                                confirm_id: top.confirm_id.clone(),
                                                allow,
                                            });
                                            s.pending_confirms.retain(|c| c.confirm_id != top.confirm_id);
                                            let msg = if allow { "已语音确认执行" } else { "已语音取消操作" };
                                            set_whisper_text(&mut s, &rf, msg, 3000);
                                            if s.tts_reply_enabled && s.voice_ready {
                                                s.voice.send(VoiceCmd::SpeakText { text: msg.to_owned() });
                                            }
                                        }
                                    } else if is_emergency_stop_voice_command(&payload) {
                                        s.pending_confirms.clear();
                                        s.active_overlays.clear();
                                        s.pending_speak_hint = None;
                                        s.human_takeover = true;
                                        s.reaction = Some((
                                            ReactionKind::Stop,
                                            Some(Instant::now() + Duration::from_secs(4)),
                                        ));
                                        s.client.send(LiveOutbound::EmergencyStop);
                                        s.voice.send(VoiceCmd::InterruptPlayback);
                                        set_whisper_text(
                                            &mut s,
                                            &rf,
                                            "已急停 · 说「继续」可恢复",
                                            4200,
                                        );
                                        badge_dirty = true;
                                        overlay_changed = true;
                                    } else {
                                        if s.human_takeover {
                                            s.human_takeover = false;
                                            s.client.send(LiveOutbound::ResumeAgent);
                                            badge_dirty = true;
                                        }
                                        s.voice_mode = VoiceMode::FullDuplex;
                                        set_whisper_text(&mut s, &rf, "正在处理…", 6000);
                                        s.voice.send(VoiceCmd::StartFullDuplexWithUserText {
                                            text: payload,
                                            listen_idle_timeout_secs: 35,
                                        });
                                        voice_dirty = true;
                                    }
                                }
                            }
                        }
                        VoiceEvent::SessionEnded => {
                            maybe_resume_wake_standby(&s);
                        }
                        VoiceEvent::InputLevel(lvl) => {
                            s.voice_level = s.voice_level * 0.55 + (lvl as f64) * 0.45;
                        }
                        VoiceEvent::PartialTranscript(t) => {
                            set_whisper_text(&mut s, &rf, &format!("听: {t}"), 4000);
                        }
                        VoiceEvent::FinalLiveCommand(text) => {
                            s.last_interaction_at = Instant::now();
                            s.proactive_unanswered_streak = 0;
                            if let Some(show_pip) = match_pip_window_voice_command(&text) {
                                open_or_close_isolated_pip(&s, show_pip);
                                let msg = if show_pip { "已为你打开隔离屏小窗" } else { "已关闭小窗" };
                                set_whisper_text(&mut s, &rf, msg, 2600);
                                if s.tts_reply_enabled && s.voice_ready {
                                    s.voice.send(VoiceCmd::SpeakText { text: msg.to_owned() });
                                }
                            } else if let Some(enable) = match_wake_standby_toggle_voice_command(&text) {
                                s.wake_word_enabled = enable;
                                voice_dirty = true;
                                let msg = if enable {
                                    "好的，已开启语音唤醒"
                                } else {
                                    s.voice.send(VoiceCmd::StopListening);
                                    "好的，已关闭语音唤醒"
                                };
                                set_whisper_text(&mut s, &rf, msg, 2800);
                                if s.tts_reply_enabled && s.voice_ready {
                                    s.voice.send(VoiceCmd::SpeakText {
                                        text: msg.to_owned(),
                                    });
                                }
                            } else if let Some(enable) = match_proactive_toggle_voice_command(&text) {
                                s.proactive_dialogue_enabled = enable;
                                voice_dirty = true;
                                let msg = if enable {
                                    "好的，已开启主动对话"
                                } else {
                                    "好的，已关闭主动对话，先不打扰你"
                                };
                                set_whisper_text(&mut s, &rf, msg, 2800);
                                if s.tts_reply_enabled && s.voice_ready {
                                    s.voice.send(VoiceCmd::SpeakText {
                                        text: msg.to_owned(),
                                    });
                                }
                            } else if is_stop_voice_control_command(&text) {
                                s.voice.send(VoiceCmd::StopListening);
                                s.voice.send(VoiceCmd::InterruptPlayback);
                                set_whisper_text(&mut s, &rf, "已关闭声控", 2400);
                            } else if !s.pending_confirms.is_empty()
                                && match_confirm_voice_decision(&text).is_some()
                            {
                                let allow = match_confirm_voice_decision(&text).unwrap_or(false);
                                if let Some(top) = s.pending_confirms.first().cloned() {
                                    s.client.send(LiveOutbound::ConfirmResponse {
                                        confirm_id: top.confirm_id.clone(),
                                        allow,
                                    });
                                    s.pending_confirms.retain(|c| c.confirm_id != top.confirm_id);
                                    let msg = if allow { "已语音确认执行" } else { "已语音取消操作" };
                                    set_whisper_text(&mut s, &rf, msg, 3000);
                                    if s.tts_reply_enabled && s.voice_ready {
                                        s.voice.send(VoiceCmd::SpeakText {
                                            text: msg.to_owned(),
                                        });
                                    }
                                }
                            } else if is_emergency_stop_voice_command(&text) {
                                s.pending_confirms.clear();
                                s.active_overlays.clear();
                                s.pending_speak_hint = None;
                                s.human_takeover = true;
                                s.reaction = Some((ReactionKind::Stop, Some(Instant::now() + Duration::from_secs(4))));
                                s.client.send(LiveOutbound::EmergencyStop);
                                s.voice.send(VoiceCmd::InterruptPlayback);
                                set_whisper_text(&mut s, &rf, "已急停 · 说「继续」可恢复", 4200);
                                badge_dirty = true;
                                overlay_changed = true;
                            } else {
                                dispatch_routed_input(&mut s, &rf, &text);
                            }
                        }
                        VoiceEvent::UserUtterance {
                            text,
                            deferred_to_live,
                        } => {
                            s.last_interaction_at = Instant::now();
                            s.proactive_unanswered_streak = 0;
                            if let Some(show_pip) = match_pip_window_voice_command(&text) {
                                open_or_close_isolated_pip(&s, show_pip);
                                let msg = if show_pip { "已为你打开隔离屏小窗" } else { "已关闭小窗" };
                                set_whisper_text(&mut s, &rf, msg, 2600);
                                if s.tts_reply_enabled && s.voice_ready {
                                    s.voice.send(VoiceCmd::SpeakText { text: msg.to_owned() });
                                }
                                continue;
                            }
                            if let Some(enable) = match_wake_standby_toggle_voice_command(&text) {
                                s.wake_word_enabled = enable;
                                voice_dirty = true;
                                let msg = if enable {
                                    "好的，已开启语音唤醒"
                                } else {
                                    "好的，已关闭语音唤醒"
                                };
                                s.voice.send(VoiceCmd::StopListening);
                                s.voice.send(VoiceCmd::InterruptPlayback);
                                set_whisper_text(&mut s, &rf, msg, 2800);
                                if s.tts_reply_enabled && s.voice_ready {
                                    s.voice.send(VoiceCmd::SpeakText {
                                        text: msg.to_owned(),
                                    });
                                }
                                continue;
                            }
                            if let Some(enable) = match_proactive_toggle_voice_command(&text) {
                                s.proactive_dialogue_enabled = enable;
                                voice_dirty = true;
                                let msg = if enable {
                                    "好的，已开启主动对话"
                                } else {
                                    "好的，已关闭主动对话，先不打扰你"
                                };
                                s.voice.send(VoiceCmd::StopListening);
                                s.voice.send(VoiceCmd::InterruptPlayback);
                                set_whisper_text(&mut s, &rf, msg, 2800);
                                if s.tts_reply_enabled && s.voice_ready {
                                    s.voice.send(VoiceCmd::SpeakText {
                                        text: msg.to_owned(),
                                    });
                                }
                                continue;
                            }
                            if !s.pending_confirms.is_empty()
                                && match_confirm_voice_decision(&text).is_some()
                            {
                                let allow = match_confirm_voice_decision(&text).unwrap_or(false);
                                if let Some(top) = s.pending_confirms.first().cloned() {
                                    s.client.send(LiveOutbound::ConfirmResponse {
                                        confirm_id: top.confirm_id.clone(),
                                        allow,
                                    });
                                    s.pending_confirms.retain(|c| c.confirm_id != top.confirm_id);
                                    s.voice.send(VoiceCmd::StopListening);
                                    s.voice.send(VoiceCmd::InterruptPlayback);
                                    let msg = if allow { "已语音确认执行" } else { "已语音取消操作" };
                                    set_whisper_text(&mut s, &rf, msg, 3000);
                                    if s.tts_reply_enabled && s.voice_ready {
                                        s.voice.send(VoiceCmd::SpeakText {
                                            text: msg.to_owned(),
                                        });
                                    }
                                }
                                continue;
                            }
                            if is_end_dialogue_voice_command(&text) {
                                s.voice.send(VoiceCmd::StopListening);
                                s.voice.send(VoiceCmd::InterruptPlayback);
                                set_whisper_text(&mut s, &rf, "好的，有事随时叫我", 2400);
                                continue;
                            }
                            if is_noise_or_dismissive_filler(&text) {
                                continue;
                            }
                            if deferred_to_live {
                                s.pending_speak_hint = None;
                                set_whisper_text(&mut s, &rf, "正在执行指令…", 6000);
                                let display_cmd = (s.mode == ControlMode::Background).then(|| "@virtual".to_owned());
                                s.client.send(LiveOutbound::Command {
                                    text,
                                    display: display_cmd,
                                });
                            } else {
                                set_whisper_text(&mut s, &rf, &format!("你: {text}"), 4000);
                            }
                        }
                        VoiceEvent::AssistantReply(text) => {
                            set_whisper_text(&mut s, &rf, &text, 5500);
                        }
                        VoiceEvent::ProactiveTimedOut => {
                            s.proactive_unanswered_streak =
                                s.proactive_unanswered_streak.saturating_add(1).min(4);
                            s.last_interaction_at = Instant::now();
                            set_whisper_text(&mut s, &rf, "没听到回应，有需要随时叫我", 2400);
                        }
                        VoiceEvent::Notice(msg) => {
                            set_whisper_text(&mut s, &rf, &msg, 2600);
                        }
                        VoiceEvent::Error(msg) => {
                            set_whisper_text(&mut s, &rf, &format!("语音: {msg}"), 4200);
                        }
                    }
                }

                for ev in events {
                    redraw_pet = true;
                    match ev {
                        LiveInbound::Connected { .. } => {
                            s.ws_connected = true;
                            if !s.initial_mode_synced {
                                s.initial_mode_synced = true;
                                s.mode = ControlMode::Background;
                                s.client.send(LiveOutbound::SetMode(ControlMode::Background));
                            }
                            s.voice.send(VoiceCmd::RefreshStatus);
                            badge_dirty = true;
                        }
                        LiveInbound::Disconnected => {
                            s.ws_connected = false;
                            badge_dirty = true;
                        }
                        LiveInbound::StateUpdated {
                            mode,
                            human_takeover,
                            pending_confirms,
                        } => {
                            s.mode = mode;
                            s.human_takeover = human_takeover;
                            if let Some(list) = pending_confirms {
                                s.pending_confirms = list;
                            }
                            badge_dirty = true;
                        }
                        LiveInbound::OverlaysSync(list) => {
                            s.active_overlays = list
                                .into_iter()
                                .filter(|ov| ov.kind != "clear")
                                .map(ActiveOverlay::from_shape)
                                .collect();
                            overlay_changed = true;
                        }
                        LiveInbound::OverlayDraw(ov) => {
                            if ov.kind == "clear" {
                                s.active_overlays.clear();
                            } else {
                                s.active_overlays.retain(|x| x.shape.id != ov.id);
                                s.active_overlays.push(ActiveOverlay::from_shape(ov));
                            }
                            overlay_changed = true;
                        }
                        LiveInbound::ConfirmRequested(req) => {
                            s.pending_confirms.retain(|c| c.confirm_id != req.confirm_id);
                            set_whisper_text(&mut s, &rf, &format!("待确认: {}（说确认或右键）", req.summary), 10000);
                            let prompt = format!("需要确认，{}，直接说确认或取消", req.summary);
                            if s.proactive_dialogue_enabled
                                && s.tts_reply_enabled
                                && s.voice_ready
                                && !s.human_takeover
                                && matches!(s.voice_phase, VoicePhase::Idle | VoicePhase::Standby)
                            {
                                start_proactive_voice_dialogue(&mut s, &rf, None, prompt, 18, false);
                                voice_dirty = true;
                            } else if s.tts_reply_enabled
                                && s.voice_ready
                                && (matches!(s.voice_phase, VoicePhase::Idle | VoicePhase::Standby)
                                    || (s.voice_mode == VoiceMode::LiveControl
                                        && s.voice_phase == VoicePhase::Listening))
                            {
                                s.voice.send(VoiceCmd::SpeakText { text: prompt });
                            }
                            s.pending_confirms.push(req);
                        }
                        LiveInbound::ConfirmResolved { confirm_id } => {
                            s.pending_confirms.retain(|c| c.confirm_id != confirm_id);
                        }
                        LiveInbound::VoiceCall { event, call } => {
                            if event == "ringing" {
                                let already_handled = s
                                    .last_handled_call_id
                                    .as_deref()
                                    .is_some_and(|cid| cid == call.call_id);
                                let sleeping = matches!(s.reaction, Some((ReactionKind::Sleep, _)));
                                let can_answer = !already_handled
                                    && s.pet_visible
                                    && !s.external_voice_busy
                                    && s.proactive_dialogue_enabled
                                    && s.tts_reply_enabled
                                    && s.voice_ready
                                    && !s.human_takeover
                                    && !sleeping
                                    && (matches!(s.voice_phase, VoicePhase::Idle | VoicePhase::Standby)
                                        || (call.urgency.eq_ignore_ascii_case("urgent")
                                            && s.voice_mode == VoiceMode::LiveControl
                                            && s.voice_phase == VoicePhase::Listening));
                                let opening = if call.opening_line.trim().is_empty() {
                                    call.reason.clone()
                                } else {
                                    call.opening_line.clone()
                                };
                                if can_answer && !opening.trim().is_empty() {
                                    start_proactive_voice_dialogue(
                                        &mut s,
                                        &rf,
                                        Some(call.call_id),
                                        opening,
                                        22,
                                        true,
                                    );
                                    voice_dirty = true;
                                } else if !already_handled && !opening.trim().is_empty() {
                                    s.last_handled_call_id = Some(call.call_id);
                                    set_whisper_text(&mut s, &rf, &opening, 5500);
                                }
                            }
                        }
                        LiveInbound::ExternalVoiceState { active } => {
                            if s.external_voice_busy != active {
                                s.external_voice_busy = active;
                                if active {
                                    // Pause background pet mic & TTS immediately so Workbench
                                    // VoiceCallDialog never suffers dual-mic / speaker-echo loops.
                                    s.voice.send(VoiceCmd::StopListening);
                                    s.voice.send(VoiceCmd::InterruptPlayback);
                                } else {
                                    maybe_resume_wake_standby(&s);
                                }
                                voice_dirty = true;
                            }
                        }
                        LiveInbound::PlannerStep { .. } => {}
                        LiveInbound::CommandResult { ok, text, total_ms } => {
                            s.last_interaction_at = Instant::now();
                            let hint = s.pending_speak_hint.take();
                            let display_text = if ok {
                                hint.clone().unwrap_or_else(|| text.clone())
                            } else {
                                text.clone()
                            };
                            let full = match total_ms {
                                Some(ms) => format!("{display_text} · {ms}ms"),
                                None => display_text.clone(),
                            };
                            set_whisper_text(&mut s, &rf, &full, 3600);
                            if !ok
                                && s.proactive_dialogue_enabled
                                && s.tts_reply_enabled
                                && s.voice_ready
                                && !s.human_takeover
                                && matches!(s.voice_phase, VoicePhase::Idle | VoicePhase::Standby)
                            {
                                let clean_err: String = strip_target_prefix(&text)
                                    .chars()
                                    .take(36)
                                    .collect();
                                let opener = format!(
                                    "刚才没执行成功，{clean_err}，要我换个方式再试试吗？"
                                );
                                start_proactive_voice_dialogue(&mut s, &rf, None, opener, 18, false);
                                voice_dirty = true;
                            } else if s.tts_reply_enabled
                                && s.voice_ready
                                && s.voice_phase != VoicePhase::Connecting
                            {
                                let spoken_raw = if ok {
                                    hint.unwrap_or(text)
                                } else {
                                    text
                                };
                                let clean_spoken = strip_target_prefix(&spoken_raw);
                                s.voice.send(VoiceCmd::SpeakText {
                                    text: clean_spoken.to_owned(),
                                });
                            }
                        }
                        LiveInbound::TargetSwitched { device_id } => {
                            s.current_device = device_id;
                        }
                        LiveInbound::DevicesLoaded(devs) => {
                            s.devices = devs;
                            if let Some(matched) = s.devices.iter().find(|d| {
                                d.id == s.current_device
                                    || d.name.eq_ignore_ascii_case(&s.current_device)
                            }) {
                                if matched.id != s.current_device {
                                    s.current_device = matched.id.clone();
                                }
                            } else if let Some(first) = s
                                .devices
                                .iter()
                                .find(|d| d.is_local)
                                .or_else(|| s.devices.first())
                            {
                                s.current_device = first.id.clone();
                            }
                        }
                    }
                }

                // Ambient context-aware proactive check-in (once per second evaluation, exponential
                // backoff when unanswered so it feels alive without ever being spammy).
                if s.tick_count % 30 == 0
                    && s.pet_visible
                    && s.ws_connected
                    && s.voice_ready
                    && !s.external_voice_busy
                    && s.proactive_dialogue_enabled
                    && s.proactive_unanswered_streak < 2
                    && s.tts_reply_enabled
                    && matches!(s.voice_phase, VoicePhase::Idle | VoicePhase::Standby)
                    && !s.human_takeover
                    && !matches!(s.reaction, Some((ReactionKind::Sleep, _)))
                    && s.pending_confirms.is_empty()
                {
                    let backoff_mult = 1u64 << s.proactive_unanswered_streak.min(2);
                    let cooldown = Duration::from_secs(
                        s.proactive_interval_secs.saturating_mul(backoff_mult),
                    );
                    let in_flight = s
                        .proactive_request_in_flight
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(60));
                    if !in_flight && s.last_interaction_at.elapsed() >= cooldown {
                        s.proactive_request_in_flight = Some(Instant::now());
                        s.last_interaction_at = Instant::now();
                        s.client.send(LiveOutbound::TriggerProactive {
                            trigger: "idle_checkin".to_owned(),
                            context: None,
                        });
                    }
                }

                if badge_dirty {
                    sync_badge_and_buttons(&s, &rf);
                }
                if voice_dirty {
                    sync_voice_buttons(&s, &rf);
                }

                has_overlays = s.pet_visible && s.screenshot_rx.is_none() && !s.active_overlays.is_empty();
                let high_fps = redraw_pet
                    || !matches!(s.voice_phase, VoicePhase::Idle | VoicePhase::Standby)
                    || !s.pending_confirms.is_empty()
                    || s.reaction.is_some()
                    || s.drag_down.is_some()
                    || s.human_takeover;
                redraw_pet = s.pet_visible && s.screenshot_rx.is_none() && (high_fps || (s.tick_count % 3 == 0));
            }

            if !pet_visible_now {
                rf.overlay_win.hide();
                return glib::ControlFlow::Continue;
            }

            if overlay_changed {
                if has_overlays {
                    rf.overlay_win.show_all();
                    rf.overlay_area.queue_draw();
                } else {
                    rf.overlay_win.hide();
                }
            } else if has_overlays {
                rf.overlay_area.queue_draw();
            }

            if redraw_pet {
                rf.drawing.queue_draw();
            }
            glib::ControlFlow::Continue
        });
    }

    NativePetController { state, refs }
}

fn with_or_init_controller<F>(app: &AppHandle, f: F)
where
    F: FnOnce(&NativePetController),
{
    CONTROLLER.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if borrow.is_none() {
            *borrow = Some(build_controller(app));
        }
        if let Some(ctrl) = borrow.as_ref() {
            f(ctrl);
        }
    });
}

fn with_controller<F>(f: F)
where
    F: FnOnce(&NativePetController),
{
    CONTROLLER.with(|cell| {
        if let Some(ctrl) = cell.borrow().as_ref() {
            f(ctrl);
        }
    });
}

fn send_wayland_helper_cmd(app: Option<&AppHandle>, cmd: &HelperCommand, spawn_if_missing: bool) {
    let Ok(line) = serde_json::to_string(cmd) else {
        return;
    };
    let Ok(mut slot) = WAYLAND_HELPER.lock() else {
        return;
    };

    let alive = slot
        .as_mut()
        .is_some_and(|proc| matches!(proc.child.try_wait(), Ok(None)));
    if !alive {
        *slot = None;
    }

    if slot.is_none() {
        if !spawn_if_missing {
            return;
        }
        let Some(app_handle) = app else {
            return;
        };
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let server_url = resolve_server_url(app_handle);
        let (init_dev, self_dev) = resolve_initial_device_id(app_handle);
        let mut child_cmd = Command::new(exe);
        child_cmd
            .arg("--native-pet-helper")
            .env("GDK_BACKEND", "wayland")
            .env_remove("GDK_SCALE")
            .env_remove("GDK_DPI_SCALE")
            .env("ASTMORA_PET_SERVER", &server_url)
            .env("ASTMORA_PET_INITIAL_DEVICE", &init_dev)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if let Some(name) = self_dev {
            child_cmd.env("ASTMORA_PET_SELF_DEVICE", name);
        } else {
            child_cmd.env_remove("ASTMORA_PET_SELF_DEVICE");
        }
        let Ok(mut child) = child_cmd.spawn() else {
            eprintln!("[native_pet] failed to spawn Wayland layer-shell helper");
            return;
        };
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            return;
        };
        if let Some(stdout) = child.stdout.take() {
            let app_clone = app_handle.clone();
            let _ = std::thread::Builder::new()
                .name("astmora-pet-helper-ipc".into())
                .spawn(move || {
                    for raw in BufReader::new(stdout).lines().map_while(Result::ok) {
                        let Ok(ev) = serde_json::from_str::<HelperEvent>(&raw) else {
                            continue;
                        };
                        match ev {
                            HelperEvent::Visible { visible } => {
                                NATIVE_PET_VISIBLE.store(visible, Ordering::Release);
                            }
                            HelperEvent::ShowMainWindow => {
                                crate::tray::show_main_window(&app_clone);
                            }
                            HelperEvent::ToggleLiveHud => {
                                crate::live_overlay::toggle_live_hud_sync(&app_clone);
                            }
                            HelperEvent::PetState { enabled, visible } => {
                                NATIVE_PET_VISIBLE.store(visible, Ordering::Release);
                                let _ = crate::pet::persist_and_emit_pet_state(
                                    &app_clone, enabled, visible,
                                );
                            }
                            HelperEvent::SetIsolatedPip {
                                show,
                                device_id,
                                title,
                                is_phone,
                                platform,
                                display,
                            } => {
                                let host = PetHost::InProcess(app_clone.clone());
                                host.set_isolated_pip(
                                    show, device_id, title, is_phone, platform, display,
                                );
                                send_wayland_helper_cmd(
                                    None,
                                    &HelperCommand::PipState { open: show },
                                    false,
                                );
                            }
                            HelperEvent::AttachScreenshot { path } => {
                                let host = PetHost::InProcess(app_clone.clone());
                                host.attach_screenshot(PathBuf::from(path));
                            }
                            HelperEvent::Quit => {
                                app_clone.exit(0);
                            }
                        }
                    }
                    NATIVE_PET_VISIBLE.store(false, Ordering::Release);
                });
        }
        *slot = Some(WaylandHelperProcess { child, stdin });
    }

    if let Some(proc) = slot.as_mut() {
        if writeln!(proc.stdin, "{line}").is_err() || proc.stdin.flush().is_err() {
            let _ = proc.child.kill();
            let _ = proc.child.wait();
            *slot = None;
        }
    }
}

/// Entrypoint for `--native-pet-helper`: runs the pure-GTK3 + `zwlr_layer_shell_v1` desktop robot
/// on native Wayland while the main Tauri workbench runs under XWayland for crisp fractional DPI.
pub fn run_wayland_helper() {
    if let Err(err) = gtk::init() {
        eprintln!("[native_pet] helper gtk::init failed: {err}");
        return;
    }

    let server_url = std::env::var("ASTMORA_PET_SERVER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|s| normalize_http_base(&s))
        .unwrap_or_else(|| normalize_http_base(&crate::fallback_backend_base_url()));
    let init_dev = std::env::var("ASTMORA_PET_INITIAL_DEVICE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "local".to_owned());
    let self_dev = std::env::var("ASTMORA_PET_SELF_DEVICE")
        .ok()
        .filter(|s| !s.trim().is_empty());

    let ctrl = build_controller_inner(PetHost::HelperIpc, server_url, init_dev, self_dev);
    CONTROLLER.with(|cell| {
        *cell.borrow_mut() = Some(ctrl);
    });

    let (tx, rx) = mpsc::channel::<Option<HelperCommand>>();
    let _ = std::thread::Builder::new()
        .name("astmora-pet-helper-stdin".into())
        .spawn(move || {
            let stdin = std::io::stdin();
            for line in BufReader::new(stdin.lock()).lines() {
                match line {
                    Ok(raw) => {
                        if let Ok(cmd) = serde_json::from_str::<HelperCommand>(&raw) {
                            let is_shutdown = matches!(cmd, HelperCommand::Shutdown);
                            let _ = tx.send(Some(cmd));
                            if is_shutdown {
                                return;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = tx.send(None);
        });

    glib::timeout_add_local(Duration::from_millis(25), move || {
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Some(HelperCommand::Show) => {
                    with_controller(|c| show_controller(&c.state, &c.refs));
                }
                Some(HelperCommand::Hide) => {
                    with_controller(|c| hide_controller(&c.state, &c.refs));
                }
                Some(HelperCommand::Toggle) => {
                    if is_visible() {
                        with_controller(|c| hide_controller(&c.state, &c.refs));
                    } else {
                        with_controller(|c| show_controller(&c.state, &c.refs));
                    }
                }
                Some(HelperCommand::TogglePip) => {
                    with_controller(|c| {
                        let mut s = c.state.borrow_mut();
                        toggle_isolated_pip(&mut s, &c.refs);
                    });
                }
                Some(HelperCommand::ToggleVoice) => {
                    with_controller(|c| toggle_voice_action(&c.state, &c.refs, None));
                }
                Some(HelperCommand::EmergencyStop) => {
                    with_controller(|c| trigger_emergency_stop_inner(&c.state, &c.refs));
                }
                Some(HelperCommand::PipState { open }) => {
                    HELPER_PIP_OPEN.store(open, Ordering::Release);
                    with_controller(|c| c.refs.drawing.queue_draw());
                }
                Some(HelperCommand::Shutdown) | None => {
                    shutdown_in_process();
                    gtk::main_quit();
                    return glib::ControlFlow::Break;
                }
            }
        }
        glib::ControlFlow::Continue
    });

    gtk::main();
    shutdown_in_process();
}

pub fn is_visible() -> bool {
    NATIVE_PET_VISIBLE.load(Ordering::Acquire)
}

pub fn show(app: &AppHandle) {
    if should_use_wayland_helper() {
        NATIVE_PET_VISIBLE.store(true, Ordering::Release);
        send_wayland_helper_cmd(Some(app), &HelperCommand::Show, true);
        return;
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        with_or_init_controller(&handle, |ctrl| {
            show_controller(&ctrl.state, &ctrl.refs);
        });
    });
}

pub fn hide(app: &AppHandle) {
    if should_use_wayland_helper() {
        NATIVE_PET_VISIBLE.store(false, Ordering::Release);
        send_wayland_helper_cmd(None, &HelperCommand::Hide, false);
        return;
    }
    let _ = app.run_on_main_thread(move || {
        with_controller(|ctrl| {
            hide_controller(&ctrl.state, &ctrl.refs);
        });
    });
}

#[allow(dead_code)]
pub fn toggle(app: &AppHandle) {
    if should_use_wayland_helper() {
        send_wayland_helper_cmd(Some(app), &HelperCommand::Toggle, true);
        return;
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if is_visible() {
            with_controller(|ctrl| {
                hide_controller(&ctrl.state, &ctrl.refs);
            });
        } else {
            with_or_init_controller(&handle, |ctrl| {
                show_controller(&ctrl.state, &ctrl.refs);
            });
        }
    });
}

pub fn toggle_pip(app: &AppHandle) {
    if should_use_wayland_helper() {
        send_wayland_helper_cmd(Some(app), &HelperCommand::TogglePip, true);
        return;
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        with_or_init_controller(&handle, |ctrl| {
            let mut s = ctrl.state.borrow_mut();
            toggle_isolated_pip(&mut s, &ctrl.refs);
        });
    });
}

pub fn toggle_voice(app: &AppHandle) {
    if should_use_wayland_helper() {
        send_wayland_helper_cmd(Some(app), &HelperCommand::ToggleVoice, true);
        return;
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        with_or_init_controller(&handle, |ctrl| {
            toggle_voice_action(&ctrl.state, &ctrl.refs, None);
        });
    });
}

pub fn trigger_emergency_stop(app: &AppHandle) {
    if should_use_wayland_helper() {
        send_wayland_helper_cmd(None, &HelperCommand::EmergencyStop, false);
        return;
    }
    let _ = app.run_on_main_thread(move || {
        with_controller(|ctrl| {
            trigger_emergency_stop_inner(&ctrl.state, &ctrl.refs);
        });
    });
}

fn shutdown_in_process() {
    NATIVE_PET_VISIBLE.store(false, Ordering::Release);
    if let Ok(mut guard) = SHUTDOWN_CB.lock() {
        if let Some(cb) = guard.take() {
            cb();
        }
    }
}

pub fn shutdown() {
    shutdown_in_process();
    if let Ok(mut slot) = WAYLAND_HELPER.lock() {
        if let Some(mut proc) = slot.take() {
            if let Ok(line) = serde_json::to_string(&HelperCommand::Shutdown) {
                let _ = writeln!(proc.stdin, "{line}");
                let _ = proc.stdin.flush();
            }
            drop(proc.stdin);
            for _ in 0..8 {
                if !matches!(proc.child.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = proc.child.kill();
            let _ = proc.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_pet_margins_inside_monitor() {
        assert_eq!(
            clamp_pet_margins(5000, -20, 1920, 1080, PET_W, PET_H),
            (1920 - PET_W - 8, 8)
        );
        assert_eq!(clamp_pet_margins(28, 24, 1920, 1080, PET_W, PET_H), (28, 24));
    }

    #[test]
    fn finds_adjacent_monitors_horizontally_and_vertically() {
        let dual = [(2560, 0, 2560, 1440), (5120, 0, 2560, 1440)];
        assert_eq!(find_adjacent_monitor(&dual, 0, 1, 0), Some(1));
        assert_eq!(find_adjacent_monitor(&dual, 0, -1, 0), None);
        assert_eq!(find_adjacent_monitor(&dual, 1, -1, 0), Some(0));
        assert_eq!(find_adjacent_monitor(&dual, 1, 1, 0), None);

        let stacked = [(0, 1080, 1920, 1080), (0, 0, 1920, 1080)];
        assert_eq!(find_adjacent_monitor(&stacked, 0, 0, -1), Some(1));
        assert_eq!(find_adjacent_monitor(&stacked, 1, 0, 1), Some(0));
    }
}
