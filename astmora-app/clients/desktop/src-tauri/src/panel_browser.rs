//! One child webview per navigation-panel tab, placed over the panel content.
//! A separate window would be tiled by niri instead of staying inside the workbench.
//! New-window requests load in that same view. The view is not a second workbench:
//! only the main webview, on the hosted page, may call this command.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Url, Webview, WebviewBuilder,
    WebviewUrl,
    webview::{NewWindowResponse, PageLoadEvent},
};

const PREFIX: &str = "panel-";
const MAX_ALIVE_WEBVIEWS: usize = 4;
const HIDDEN_IDLE_TTL: Duration = Duration::from_secs(300);
/// Broadcast whenever a panel tab's lifecycle really ends — eviction over the alive cap,
/// idle reclaim, or a user close — so the frontend tab strip can reconcile (dormant card
/// with one-click restore) instead of silently drifting (#34).
const TAB_CLOSED_EVENT: &str = "panel-browser:tab_closed";
/// Bounded backoff for the "tab was just opened / just reclaimed" readiness race.
/// Each attempt re-checks the registry without holding the gate, so a concurrent
/// `show`/`navigate` that is about to create the view can still win the race.
const WEBVIEW_READY_ATTEMPTS: u32 = 3;
const WEBVIEW_READY_STEP: Duration = Duration::from_millis(80);
#[cfg(target_os = "linux")]
const SCRIPT_HANDLER_NAME: &str = "__astmora_panel";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PanelNavigatedEvent {
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    tab_id: String,
    url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    can_go_back: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    can_go_forward: Option<bool>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PanelLoadEvent {
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    tab_id: String,
    loading: bool,
    progress: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    can_go_back: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    can_go_forward: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PanelBridgeEvent {
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    tab_id: String,
    #[serde(rename = "type")]
    kind: String,
    payload: Value,
}

/// Why a panel tab was closed. Passive closes (`evicted_over_limit` / `idle_reclaim`)
/// must keep the frontend card restorable; `user_close` removes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelTabClosedReason {
    EvictedOverLimit,
    IdleReclaim,
    UserClose,
}

/// `panel-browser:tab_closed` payload: `{agentId, tabId, label, url, reason}`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PanelTabClosedEvent {
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    tab_id: String,
    label: String,
    url: String,
    reason: PanelTabClosedReason,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PanelAction {
    Show,
    Navigate,
    Reload,
    Stop,
    Back,
    Forward,
    Zoom,
    Hide,
    Close,
    Place,
    PickStart,
    PickStop,
    Snapshot,
    AgentAction,
}

/// Distinguishable failure codes for panel-browser actions that could not be executed.
/// `webview_not_ready`: the tab is still tracked but its native view is missing (being
/// created, or reclaimed by the idle reaper / MAX_ALIVE_WEBVIEWS eviction).
/// `tab_gone`: neither the view nor the lifecycle record exists — the tab is really gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelErrorCode {
    WebviewNotReady,
    TabGone,
}

/// Structured, machine-readable failure for a panel-browser action.
/// Serialized as `{"ok": false, "code": ..., "action": ..., "label": ..., "hint": ...}`
/// so the frontend never has to treat "nothing happened" as success.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelError {
    pub code: PanelErrorCode,
    pub action: String,
    pub label: String,
    pub hint: String,
    pub attempts: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

pub fn panel_action_name(action: PanelAction) -> &'static str {
    match action {
        PanelAction::Show => "show",
        PanelAction::Navigate => "navigate",
        PanelAction::Reload => "reload",
        PanelAction::Stop => "stop",
        PanelAction::Back => "back",
        PanelAction::Forward => "forward",
        PanelAction::Zoom => "zoom",
        PanelAction::Hide => "hide",
        PanelAction::Close => "close",
        PanelAction::Place => "place",
        PanelAction::PickStart => "pick_start",
        PanelAction::PickStop => "pick_stop",
        PanelAction::Snapshot => "snapshot",
        PanelAction::AgentAction => "agent_action",
    }
}

impl PanelError {
    pub fn new(code: PanelErrorCode, action: PanelAction, label: &str, hint: &str) -> Self {
        Self {
            code,
            action: panel_action_name(action).to_owned(),
            label: label.to_owned(),
            hint: hint.to_owned(),
            attempts: 0,
            detail: None,
        }
    }

    pub fn with_attempts(mut self, attempts: u32) -> Self {
        self.attempts = attempts;
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// `{"ok": false, "code": ..., ...}` — never `ok: true` for an action that did not run.
    pub fn to_value(&self) -> Value {
        let mut value = serde_json::to_value(self).unwrap_or_else(|_| json!({}));
        if let Value::Object(map) = &mut value {
            map.insert("ok".to_owned(), Value::Bool(false));
        }
        value
    }
}

/// Pure classifier for the "target view is missing" branch: a tracked tab that lost its
/// view is a readiness race (`webview_not_ready`), an untracked one is really gone.
pub fn missing_view_error(
    action: PanelAction,
    label: &str,
    tracked: bool,
    attempts: u32,
) -> PanelError {
    let (code, hint) = if tracked {
        (
            PanelErrorCode::WebviewNotReady,
            "标签页视图尚未就绪或已回收，请重试",
        )
    } else {
        (PanelErrorCode::TabGone, "标签页视图已关闭或被回收，请重新打开")
    };
    PanelError::new(code, action, label, hint).with_attempts(attempts)
}

/// Short-lived hidden-tab reclaim TTL used ONLY by the debug readiness harness
/// (`scripts/panel_browser_readiness_probe.sh`): lets a tester produce the
/// "hidden webview got reclaimed → next action must fail loudly" scenario in ~3s
/// instead of waiting 5 minutes for the production reaper. Zero overhead when absent.
/// Read from the runtime env first (so the documented `VAR=... ./binary` usage works),
/// with the compile-time `option_env!` as fallback.
#[cfg(debug_assertions)]
fn hidden_idle_ttl() -> Option<Duration> {
    let raw = std::env::var("ASTMORA_DEBUG_HIDDEN_TTL_SECS")
        .ok()
        .or_else(|| option_env!("ASTMORA_DEBUG_HIDDEN_TTL_SECS").map(str::to_owned))
        .unwrap_or_default();
    let secs: u64 = raw
        .trim()
        .parse()
        .unwrap_or(0);
    (secs > 0).then(|| Duration::from_secs(secs))
}

/// Debug-only alive-cap override for the #34 lifecycle harness: shrink MAX_ALIVE_WEBVIEWS
/// (e.g. `ASTMORA_DEBUG_MAX_ALIVE_WEBVIEWS=2`) to reproduce the eviction path without
/// opening 5 real tabs. Zero overhead when absent.
#[cfg(debug_assertions)]
fn debug_max_alive_webviews() -> Option<usize> {
    let raw = std::env::var("ASTMORA_DEBUG_MAX_ALIVE_WEBVIEWS")
        .ok()
        .or_else(|| option_env!("ASTMORA_DEBUG_MAX_ALIVE_WEBVIEWS").map(str::to_owned))
        .unwrap_or_default();
    let cap: usize = raw.trim().parse().unwrap_or(0);
    (cap > 0).then_some(cap)
}

fn max_alive_webviews() -> usize {
    #[cfg(debug_assertions)]
    {
        if let Some(cap) = debug_max_alive_webviews() {
            return cap.max(1);
        }
    }
    MAX_ALIVE_WEBVIEWS
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PanelBounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    #[serde(default)]
    viewport_width: Option<f64>,
    #[serde(default)]
    viewport_height: Option<f64>,
}

#[derive(Clone, Debug)]
struct TabLifecycle {
    last_used: Instant,
    hidden_since: Option<Instant>,
    last_margins: Option<(i32, i32, i32, i32)>,
    /// Last URL this tab navigated to, so a passive close broadcast can carry a restorable URL.
    last_url: Option<String>,
}

pub struct PanelBrowser {
    gate: tokio::sync::Mutex<()>,
    lifecycle: Mutex<HashMap<String, TabLifecycle>>,
}

impl Default for PanelBrowser {
    fn default() -> Self {
        Self {
            gate: tokio::sync::Mutex::new(()),
            lifecycle: Mutex::new(HashMap::new()),
        }
    }
}

impl PanelBrowser {
    fn mark_active(&self, label: &str) {
        if let Ok(mut map) = self.lifecycle.lock() {
            let entry = map.entry(label.to_owned()).or_insert(TabLifecycle {
                last_used: Instant::now(),
                hidden_since: None,
                last_margins: None,
                last_url: None,
            });
            entry.last_used = Instant::now();
            entry.hidden_since = None;
        }
    }

    fn mark_hidden(&self, label: &str) {
        if let Ok(mut map) = self.lifecycle.lock() {
            let entry = map.entry(label.to_owned()).or_insert(TabLifecycle {
                last_used: Instant::now(),
                hidden_since: Some(Instant::now()),
                last_margins: None,
                last_url: None,
            });
            if entry.hidden_since.is_none() {
                entry.hidden_since = Some(Instant::now());
            }
        }
    }

    fn remove_tab(&self, label: &str) {
        if let Ok(mut map) = self.lifecycle.lock() {
            map.remove(label);
        }
    }

    /// Records the latest URL seen for a tab (used by the tab_closed payload for restore).
    fn note_url(&self, label: &str, url: &str) {
        if url.is_empty() {
            return;
        }
        if let Ok(mut map) = self.lifecycle.lock() {
            let entry = map.entry(label.to_owned()).or_insert(TabLifecycle {
                last_used: Instant::now(),
                hidden_since: None,
                last_margins: None,
                last_url: None,
            });
            entry.last_url = Some(url.to_owned());
        }
    }

    /// Last URL the lifecycle record knows about (fallback when the view is already gone).
    fn last_known_url(&self, label: &str) -> String {
        self.lifecycle
            .lock()
            .ok()
            .and_then(|map| map.get(label).and_then(|t| t.last_url.clone()))
            .unwrap_or_default()
    }

    /// Whether this tab still has a lifecycle record (i.e. it was opened and not reclaimed).
    fn has_tab(&self, label: &str) -> bool {
        self.lifecycle
            .lock()
            .map(|map| map.contains_key(label))
            .unwrap_or(false)
    }

    fn update_margins(&self, label: &str, margins: (i32, i32, i32, i32)) -> bool {
        if let Ok(mut map) = self.lifecycle.lock() {
            let entry = map.entry(label.to_owned()).or_insert(TabLifecycle {
                last_used: Instant::now(),
                hidden_since: None,
                last_margins: None,
                last_url: None,
            });
            if entry.last_margins == Some(margins) {
                return false;
            }
            entry.last_margins = Some(margins);
            true
        } else {
            true
        }
    }

    /// Enforces the alive-view cap before a new child webview is created. Evicted tabs
    /// are broadcast via `panel-browser:tab_closed` (`evicted_over_limit`) so the frontend
    /// flips the card to a restorable dormant state instead of silently drifting (#34).
    fn evict_excess_hidden(&self, app: &AppHandle, keep_label: &str) {
        let cap = max_alive_webviews();
        let alive: Vec<String> = app
            .webviews()
            .into_keys()
            .filter(|label| label.starts_with(PREFIX))
            .collect();
        // open_site runs this BEFORE add_child: the keep label is about to be created, so
        // project it into the count and enforce the cap the moment the 5th tab opens.
        let pending_new = !alive.iter().any(|label| label == keep_label);
        let alive: Vec<(String, Instant)> = {
            let map = self.lifecycle.lock().ok();
            alive
                .into_iter()
                .map(|label| {
                    let ts = map
                        .as_ref()
                        .and_then(|m| m.get(&label))
                        .map(|t| t.last_used)
                        .unwrap_or_else(Instant::now);
                    (label, ts)
                })
                .collect()
        };
        for label in eviction_plan(alive, keep_label, cap, pending_new) {
            let url = tab_close_url(self, app, &label);
            if let Some(view) = app.get_webview(&label) {
                let _ = view.close();
            }
            self.remove_tab(&label);
            emit_tab_closed(app, &label, &url, PanelTabClosedReason::EvictedOverLimit);
        }
    }

    fn sweep_idle_hidden(&self, app: &AppHandle) {
        let now = Instant::now();
        // Debug-only readiness harness: allow an artificially short hidden-tab TTL so the
        // "reclaimed webview" failure path is reproducible in seconds (#20 acceptance).
        #[cfg(debug_assertions)]
        let ttl = hidden_idle_ttl().unwrap_or(HIDDEN_IDLE_TTL);
        #[cfg(not(debug_assertions))]
        let ttl = HIDDEN_IDLE_TTL;
        let expired = {
            let Ok(map) = self.lifecycle.lock() else {
                return;
            };
            expired_hidden_tabs(&map, now, ttl)
        };
        for label in expired {
            let url = tab_close_url(self, app, &label);
            if let Some(view) = app.get_webview(&label) {
                let _ = view.close();
            }
            self.remove_tab(&label);
            // Idle reclaim is passive: the frontend keeps the card (URL intact) as a
            // dormant, one-click-restorable tab instead of hitting a dead `tab_gone` card.
            emit_tab_closed(app, &label, &url, PanelTabClosedReason::IdleReclaim);
        }
    }
}

/// Pure selection: which alive panel labels must be closed so at most `cap` views stay
/// alive after `pending_new` counts the keep label that is about to be created.
/// `keep_label` itself is never selected; oldest `last_used` hibernates first.
fn eviction_plan(
    alive: Vec<(String, Instant)>,
    keep_label: &str,
    cap: usize,
    pending_new: bool,
) -> Vec<String> {
    let projected = alive.len() + usize::from(pending_new);
    if projected <= cap {
        return Vec::new();
    }
    let mut candidates: Vec<(String, Instant)> = alive
        .into_iter()
        .filter(|(label, _)| label != keep_label)
        .collect();
    candidates.sort_by_key(|(_, ts)| *ts);
    let to_close = projected.saturating_sub(cap);
    candidates
        .into_iter()
        .take(to_close)
        .map(|(label, _)| label)
        .collect()
}

/// Pure selection: hidden tabs whose `hidden_since` age has reached `ttl`.
fn expired_hidden_tabs(
    map: &HashMap<String, TabLifecycle>,
    now: Instant,
    ttl: Duration,
) -> Vec<String> {
    map.iter()
        .filter_map(|(label, meta)| {
            meta.hidden_since
                .filter(|since| now.duration_since(*since) >= ttl)
                .map(|_| label.clone())
        })
        .collect()
}

/// Best-effort URL for a tab being closed: live view URL first, then the last URL the
/// lifecycle record saw, so the `tab_closed` payload can restore the tab later.
fn tab_close_url(state: &PanelBrowser, app: &AppHandle, label: &str) -> String {
    if let Some(view) = app.get_webview(label) {
        if let Ok(url) = view.url() {
            let s = url.to_string();
            if !s.is_empty() && s != "about:blank" {
                return s;
            }
        }
    }
    state.last_known_url(label)
}

/// Broadcasts the close of a panel tab so the frontend tab strip can reconcile (#34).
fn emit_tab_closed(app: &AppHandle, label: &str, url: &str, reason: PanelTabClosedReason) {
    let (agent_opt, tab_id) = parse_scoped_label(label);
    let _ = app.emit_to(
        "main",
        TAB_CLOSED_EVENT,
        PanelTabClosedEvent {
            agent_id: agent_opt,
            tab_id,
            label: label.to_owned(),
            url: url.to_owned(),
            reason,
        },
    );
}

/// Spawns a low-frequency background task that reclaims hidden child WebViews idle for >5 min.
/// Frontend tab metadata (URL/title) stays intact and transparently restores on tab re-selection.
pub fn start_idle_reaper(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        // Debug readiness harness: reclaim every ~1s when an artificial TTL is set.
        #[cfg(debug_assertions)]
        let period = hidden_idle_ttl().unwrap_or(Duration::from_secs(60)).max(Duration::from_secs(1));
        #[cfg(not(debug_assertions))]
        let period = Duration::from_secs(60);
        let mut interval = tokio::time::interval(period);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval.tick().await; // skip immediate first tick
        loop {
            interval.tick().await;
            let state = app.state::<PanelBrowser>();
            let _gate = state.gate.lock().await;
            state.sweep_idle_hidden(&app);
        }
    });
}

pub fn public_site(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|host| !host.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
}

pub fn parse_site(value: &str) -> Result<Url, String> {
    if value.len() > 2000 {
        return Err("地址无效".into());
    }
    let url = Url::parse(value).map_err(|_| "地址无效".to_string())?;
    if !public_site(&url) {
        return Err("地址无效".into());
    }
    Ok(url)
}

pub fn tab_label(tab_id: &str) -> Result<String, String> {
    let rest = tab_id
        .strip_prefix('t')
        .or_else(|| tab_id.strip_prefix('a'))
        .ok_or("标签无效")?;
    if rest.is_empty() || rest.len() > 8 || !rest.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("标签无效".into());
    }
    Ok(format!("{PREFIX}{tab_id}"))
}

/// Sanitizes an optional agent ID for Tauri child WebView labels and profile directories.
/// Collapses consecutive `_` so `"__"` is strictly reserved as the `<agent>__<tab_id>` delimiter.
pub fn sanitize_agent_id(raw: Option<&str>) -> Option<String> {
    let trimmed = raw.map(str::trim).unwrap_or("");
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("default")
        || trimmed.eq_ignore_ascii_case("intelligence-hub")
    {
        return None;
    }
    let mut out = String::with_capacity(trimmed.len().min(48));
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
        out.push(mapped);
        if out.len() >= 48 {
            break;
        }
    }
    let cleaned = out.trim_matches('_').to_owned();
    if cleaned.is_empty()
        || cleaned.eq_ignore_ascii_case("default")
        || cleaned.eq_ignore_ascii_case("intelligence-hub")
    {
        None
    } else {
        Some(cleaned)
    }
}

/// Builds a child WebView label namespaced by `agent_id` so each agent owns isolated tabs & storage.
pub fn scoped_tab_label(agent_id: Option<&str>, tab_id: &str) -> Result<String, String> {
    let base = tab_label(tab_id)?;
    match sanitize_agent_id(agent_id) {
        None => Ok(base),
        Some(agent) => Ok(format!("{PREFIX}{agent}__{tab_id}")),
    }
}

/// Extracts `(agent_id, tab_id)` from a panel WebView label.
pub fn parse_scoped_label(label: &str) -> (Option<String>, String) {
    let stripped = label.strip_prefix(PREFIX).unwrap_or(label);
    if let Some((agent, tid)) = stripped.split_once("__") {
        if !agent.is_empty() && !tid.is_empty() {
            return (Some(agent.to_owned()), tid.to_owned());
        }
    }
    (None, stripped.to_owned())
}

fn agent_webview_data_dir(
    app: &AppHandle,
    agent_id: Option<&str>,
) -> Option<std::path::PathBuf> {
    let base = app.path().app_data_dir().ok()?;
    let bucket = agent_id.unwrap_or("intelligence-hub");
    let dir = base.join("browser-profiles").join(bucket).join("webview");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

pub fn fit_bounds(window_w: f64, window_h: f64, bounds: PanelBounds) -> Option<PanelBounds> {
    if ![
        bounds.x,
        bounds.y,
        bounds.width,
        bounds.height,
        window_w,
        window_h,
    ]
    .into_iter()
    .all(|value| value.is_finite())
        || window_w < 2.0
        || window_h < 2.0
    {
        return None;
    }
    let width = bounds.width.clamp(0.0, window_w);
    let height = bounds.height.clamp(0.0, window_h);
    if width < 2.0 || height < 2.0 {
        return None;
    }
    Some(PanelBounds {
        x: bounds.x.clamp(0.0, (window_w - width).max(0.0)),
        y: bounds.y.clamp(0.0, (window_h - height).max(0.0)),
        width,
        height,
        viewport_width: bounds.viewport_width,
        viewport_height: bounds.viewport_height,
    })
}

fn safe_workbench_query(url: &Url) -> bool {
    url.query().is_none()
        || url.query_pairs().all(|(key, value)| {
            let k = key.as_ref();
            let v = value.as_ref();
            !k.is_empty()
                && k.len() <= 64
                && k.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                && v.len() <= 400
                && !v.contains("://")
                && !v.to_ascii_lowercase().starts_with("javascript:")
                && !v.to_ascii_lowercase().starts_with("data:")
        })
}

fn is_allowed_workbench_host(url: &Url) -> bool {
    let scheme = url.scheme();
    let host = url.host_str().unwrap_or("");
    if matches!(scheme, "tauri" | "http" | "https")
        && matches!(host, "tauri.localhost" | "localhost")
        && (scheme == "tauri" || host == "tauri.localhost")
    {
        return true;
    }
    if scheme != "http" {
        return false;
    }
    if matches!(host, "localhost" | "127.0.0.1") && url.port().is_some() {
        return true;
    }
    if !matches!(url.port(), Some(3000) | Some(3012)) {
        return false;
    }
    host.starts_with("10.")
        || host.starts_with("192.168.")
        || is_rfc1918_172(host)
}

fn is_rfc1918_172(host: &str) -> bool {
    let Some(rest) = host.strip_prefix("172.") else {
        return false;
    };
    rest.split('.')
        .next()
        .and_then(|s| s.parse::<u8>().ok())
        .is_some_and(|n| (16..=31).contains(&n))
}

pub(crate) fn workbench_caller(label: &str, url: &Url) -> bool {
    let path = url.path();
    let safe_path = path.starts_with('/') && !path.contains("..") && path.len() <= 240;
    label == "main"
        && is_allowed_workbench_host(url)
        && url.username().is_empty()
        && url.password().is_none()
        && safe_workbench_query(url)
        && safe_path
}

#[cfg(target_os = "linux")]
pub fn prepare_main_overlay(app: &AppHandle) {
    use gtk::prelude::*;

    let Some(main) = app.get_window("main") else {
        return;
    };
    let Ok(vbox) = main.default_vbox() else {
        return;
    };
    let has_overlay = vbox
        .children()
        .into_iter()
        .any(|w| w.downcast::<gtk::Overlay>().is_ok());
    if has_overlay {
        return;
    }
    let existing = vbox.children();
    if existing.is_empty() {
        return;
    }
    let ov = gtk::Overlay::new();
    for widget in existing {
        vbox.remove(&widget);
        if ov.child().is_none() {
            ov.add(&widget);
            widget.show();
        } else {
            ov.add_overlay(&widget);
        }
    }
    vbox.pack_start(&ov, true, true, 0);
    ov.show();
}

#[cfg(not(target_os = "linux"))]
pub fn prepare_main_overlay(_app: &AppHandle) {}

#[cfg(target_os = "linux")]
fn set_webview_muted(view: &Webview, muted: bool) {
    use webkit2gtk::WebViewExt;
    let _ = view.with_webview(move |platform_wv| {
        platform_wv.inner().set_is_muted(muted);
    });
}

#[cfg(not(target_os = "linux"))]
fn set_webview_muted(_view: &Webview, _muted: bool) {}

#[cfg(not(target_os = "linux"))]
fn apply_bounds(
    _app: &AppHandle,
    _main: &tauri::Window,
    view: &Webview,
    bounds: PanelBounds,
    _window_size: (f64, f64),
    _bring_to_front: bool,
) -> Result<(), String> {
    view.set_position(LogicalPosition::new(bounds.x, bounds.y))
        .map_err(|error| error.to_string())?;
    view.set_size(LogicalSize::new(bounds.width, bounds.height))
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// On Linux (GTK3/WebKit2GTK), Tauri's `Window::add_child` packs child webviews vertically
/// into `default_vbox` (a `GtkBox`), stacking them below the main UI and ignoring `(x, y)`.
/// Reparenting into a `gtk::Overlay` over the full-size main webview with `Align::Fill` +
/// exact logical margins positions the native child WebView pixel-accurately inside the right
/// workbench panel while leaving the rest of the window 100% interactive.
#[cfg(target_os = "linux")]
fn apply_bounds(
    app: &AppHandle,
    main: &tauri::Window,
    view: &Webview,
    bounds: PanelBounds,
    window_size: (f64, f64),
    bring_to_front: bool,
) -> Result<(), String> {
    use gtk::prelude::*;

    let app_handle = app.clone();
    let label = view.label().to_owned();
    let main_win = main.clone();
    let (win_w, win_h) = window_size;

    view.with_webview(move |platform_wv| {
        let child_widget: gtk::Widget = platform_wv.inner().upcast();
        let Ok(vbox) = main_win.default_vbox() else {
            return;
        };

        let overlay = vbox
            .children()
            .into_iter()
            .find_map(|w| w.downcast::<gtk::Overlay>().ok())
            .unwrap_or_else(|| {
                let ov = gtk::Overlay::new();
                for existing in vbox.children() {
                    if existing == child_widget {
                        continue;
                    }
                    vbox.remove(&existing);
                    if ov.child().is_none() {
                        ov.add(&existing);
                        existing.show();
                    } else {
                        ov.add_overlay(&existing);
                    }
                }
                vbox.pack_start(&ov, true, true, 0);
                ov.show();
                ov
            });

        let already_in_overlay = child_widget
            .parent()
            .is_some_and(|p| p == overlay.clone().upcast::<gtk::Widget>());
        if !already_in_overlay {
            if let Some(parent) = child_widget
                .parent()
                .and_then(|p| p.dynamic_cast::<gtk::Container>().ok())
            {
                parent.remove(&child_widget);
            }
            overlay.add_overlay(&child_widget);
        }
        if bring_to_front {
            overlay.reorder_overlay(&child_widget, -1);
        }

        // Map JS viewport coordinates against the overlay's actual GTK allocation so margins
        // stay pixel-exact even under Wayland fractional scaling (125%/150%), CSD, or zoom.
        let alloc_w = overlay.allocated_width();
        let alloc_h = overlay.allocated_height();
        let target_w = if alloc_w > 10 { alloc_w as f64 } else { win_w };
        let target_h = if alloc_h > 10 { alloc_h as f64 } else { win_h };
        let scale_x = bounds
            .viewport_width
            .filter(|v| v.is_finite() && *v > 10.0)
            .map(|vw| target_w / vw)
            .unwrap_or(1.0);
        let scale_y = bounds
            .viewport_height
            .filter(|v| v.is_finite() && *v > 10.0)
            .map(|vh| target_h / vh)
            .unwrap_or(1.0);

        let x = (bounds.x * scale_x).clamp(0.0, target_w);
        let y = (bounds.y * scale_y).clamp(0.0, target_h);
        let w = (bounds.width * scale_x).clamp(1.0, (target_w - x).max(1.0));
        let h = (bounds.height * scale_y).clamp(1.0, (target_h - y).max(1.0));

        let margin_start = x.round().max(0.0) as i32;
        let margin_top = y.round().max(0.0) as i32;
        let margin_end = (target_w - x - w).round().max(0.0) as i32;
        let margin_bottom = (target_h - y - h).round().max(0.0) as i32;
        let margins = (margin_start, margin_end, margin_top, margin_bottom);
        let margins_changed = app_handle.state::<PanelBrowser>().update_margins(&label, margins);

        if !already_in_overlay || margins_changed {
            child_widget.set_size_request(1, 1);
            child_widget.set_halign(gtk::Align::Fill);
            child_widget.set_valign(gtk::Align::Fill);
            child_widget.set_margin_start(margin_start);
            child_widget.set_margin_end(margin_end);
            child_widget.set_margin_top(margin_top);
            child_widget.set_margin_bottom(margin_bottom);
            overlay.queue_resize();
        }
    })
    .map_err(|error| error.to_string())
}

/// Registers the isolated `__astmora_panel` WebKit2GTK script message handler, configures
/// smooth desktop browser WebKit settings, AND connects native `title`/`uri`/`load`/`progress`
/// notifications so fast loads, redirects, popups, and SPA navigation stay 100% synced.
#[cfg(target_os = "linux")]
fn attach_native_bridge(app: &AppHandle, view: &Webview, agent_id: Option<&str>, tab_id: &str) {
    use webkit2gtk::{LoadEvent, SettingsExt, UserContentManagerExt, WebViewExt};

    let app_handle = app.clone();
    let agent_owned = agent_id.map(ToOwned::to_owned);
    let tab_owned = tab_id.to_owned();
    let _ = view.with_webview(move |platform_wv| {
        let wv = platform_wv.inner();

        // Modern desktop browser ergonomics on WebKit2GTK:
        // - Allow async JS `window.open()` so `connect_create` / `on_new_window` fires reliably
        // - Enable smooth scrolling, WebGL, HTML5 media/MSE, modal dialogs, and DevTools Inspect
        if let Some(settings) = WebViewExt::settings(&wv) {
            settings.set_javascript_can_open_windows_automatically(true);
            settings.set_enable_smooth_scrolling(true);
            settings.set_enable_webgl(true);
            settings.set_enable_media(true);
            settings.set_enable_mediasource(true);
            settings.set_enable_media_capabilities(true);
            settings.set_allow_modal_dialogs(true);
            settings.set_enable_developer_extras(true);
        }

        // Native WebKit2GTK title & URI notifications (race-free even on 1ms localhost pages).
        let h_title = app_handle.clone();
        let a_title = agent_owned.clone();
        let t_title = tab_owned.clone();
        wv.connect_title_notify(move |web| {
            let url = web.uri().map(|u| u.to_string()).unwrap_or_default();
            let title = web.title().map(|t| t.to_string()).filter(|t| !t.is_empty());
            if !url.is_empty() {
                let _ = h_title.emit_to(
                    "main",
                    "panel-browser:navigated",
                    PanelNavigatedEvent {
                        agent_id: a_title.clone(),
                        tab_id: t_title.clone(),
                        url,
                        title,
                        can_go_back: Some(web.can_go_back()),
                        can_go_forward: Some(web.can_go_forward()),
                    },
                );
            }
        });
        let h_uri = app_handle.clone();
        let a_uri = agent_owned.clone();
        let t_uri = tab_owned.clone();
        wv.connect_uri_notify(move |web| {
            let url = web.uri().map(|u| u.to_string()).unwrap_or_default();
            let title = web.title().map(|t| t.to_string()).filter(|t| !t.is_empty());
            if !url.is_empty() {
                let _ = h_uri.emit_to(
                    "main",
                    "panel-browser:navigated",
                    PanelNavigatedEvent {
                        agent_id: a_uri.clone(),
                        tab_id: t_uri.clone(),
                        url,
                        title,
                        can_go_back: Some(web.can_go_back()),
                        can_go_forward: Some(web.can_go_forward()),
                    },
                );
            }
        });

        // Native loading state & progress bar updates.
        let h_load = app_handle.clone();
        let a_load = agent_owned.clone();
        let t_load = tab_owned.clone();
        wv.connect_load_changed(move |web, ev| {
            let (loading, progress) = match ev {
                LoadEvent::Started => (true, web.estimated_load_progress().max(0.08)),
                LoadEvent::Redirected => (true, web.estimated_load_progress().max(0.25)),
                LoadEvent::Committed => (true, web.estimated_load_progress().max(0.55)),
                LoadEvent::Finished => (false, 1.0),
                _ => (false, web.estimated_load_progress()),
            };
            let _ = h_load.emit_to(
                "main",
                "panel-browser:load",
                PanelLoadEvent {
                    agent_id: a_load.clone(),
                    tab_id: t_load.clone(),
                    loading,
                    progress,
                    can_go_back: Some(web.can_go_back()),
                    can_go_forward: Some(web.can_go_forward()),
                    error: None,
                },
            );
        });

        let h_prog = app_handle.clone();
        let a_prog = agent_owned.clone();
        let t_prog = tab_owned.clone();
        wv.connect_estimated_load_progress_notify(move |web| {
            let progress = web.estimated_load_progress().clamp(0.0, 1.0);
            let loading = progress < 0.999;
            let _ = h_prog.emit_to(
                "main",
                "panel-browser:load",
                PanelLoadEvent {
                    agent_id: a_prog.clone(),
                    tab_id: t_prog.clone(),
                    loading,
                    progress,
                    can_go_back: Some(web.can_go_back()),
                    can_go_forward: Some(web.can_go_forward()),
                    error: None,
                },
            );
        });

        let h_fail = app_handle.clone();
        let a_fail = agent_owned.clone();
        let t_fail = tab_owned.clone();
        wv.connect_load_failed(move |web, _ev, failing_uri, err| {
            let msg = err.message().to_string();
            // Ignore benign cancellation errors caused by rapid link clicks / redirects.
            let lower = msg.to_ascii_lowercase();
            if lower.contains("cancelled") || lower.contains("canceled") || lower.contains("frame load interrupted") {
                return false;
            }
            let _ = h_fail.emit_to(
                "main",
                "panel-browser:load",
                PanelLoadEvent {
                    agent_id: a_fail.clone(),
                    tab_id: t_fail.clone(),
                    loading: false,
                    progress: 0.0,
                    can_go_back: Some(web.can_go_back()),
                    can_go_forward: Some(web.can_go_forward()),
                    error: Some(format!("页面加载失败（{failing_uri}）：{msg}")),
                },
            );
            false
        });

        let Some(ucm) = wv.user_content_manager() else {
            return;
        };
        let registered = ucm.register_script_message_handler(SCRIPT_HANDLER_NAME);
        if !registered {
            return;
        }
        let handle = app_handle.clone();
        let agent_msg = agent_owned.clone();
        let tab = tab_owned.clone();
        ucm.connect_script_message_received(Some(SCRIPT_HANDLER_NAME), move |_mgr, js_res| {
            let Some(val) = js_res.js_value() else {
                return;
            };
            let raw = val.to_string();
            let Ok(parsed) = serde_json::from_str::<Value>(raw.as_str()) else {
                return;
            };
            let kind = parsed
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if !matches!(
                kind.as_str(),
                "picked" | "pick_exit" | "console" | "network" | "action_result" | "meta" | "new_tab"
            ) {
                return;
            }
            if kind == "new_tab" {
                let raw_url = parsed
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if let Ok(valid_url) = parse_site(raw_url) {
                    let _ = handle.emit_to(
                        "main",
                        "panel-browser:new_tab",
                        PanelNavigatedEvent {
                            agent_id: agent_msg.clone(),
                            tab_id: tab.clone(),
                            url: valid_url.to_string(),
                            title: None,
                            can_go_back: None,
                            can_go_forward: None,
                        },
                    );
                }
                return;
            }
            if kind == "meta" {
                let url = parsed
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let title = parsed
                    .get("title")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                if !url.is_empty() {
                    let _ = handle.emit_to(
                        "main",
                        "panel-browser:navigated",
                        PanelNavigatedEvent {
                            agent_id: agent_msg.clone(),
                            tab_id: tab.clone(),
                            url,
                            title,
                            can_go_back: None,
                            can_go_forward: None,
                        },
                    );
                }
                return;
            }
            let _ = handle.emit_to(
                "main",
                "panel-browser:bridge",
                PanelBridgeEvent {
                    agent_id: agent_msg.clone(),
                    tab_id: tab.clone(),
                    kind,
                    payload: parsed,
                },
            );
        });
    });
}

#[cfg(not(target_os = "linux"))]
fn attach_native_bridge(_app: &AppHandle, _view: &Webview, _agent_id: Option<&str>, _tab_id: &str) {}

/// Captures a crisp lossless PNG snapshot of the visible native WebKit2GTK viewport directly
/// from the compositor surface (no OS screenshot prompt required on Wayland/X11).
#[cfg(target_os = "linux")]
async fn capture_native_snapshot(view: &Webview) -> Result<Value, String> {
    use base64::Engine as _;
    use gtk::prelude::WidgetExt;
    use webkit2gtk::{SnapshotOptions, SnapshotRegion, WebViewExt};

    let (tx, rx) =
        tokio::sync::oneshot::channel::<Result<(Vec<u8>, u32, u32, u32, u32, u32), String>>();
    let tx_slot = std::sync::Arc::new(std::sync::Mutex::new(Some(tx)));
    let fired = Arc::new(AtomicBool::new(false));
    let tx_clone = tx_slot.clone();
    let fired_clone = fired.clone();

    view.with_webview(move |platform_wv| {
        let wv = platform_wv.inner();
        let alloc = wv.allocation();
        let scale = wv.scale_factor().max(1) as u32;
        let css_w = alloc.width().max(1) as u32;
        let css_h = alloc.height().max(1) as u32;
        let fallback_w = css_w * scale;
        let fallback_h = css_h * scale;

        wv.snapshot(
            SnapshotRegion::Visible,
            SnapshotOptions::NONE,
            gio::Cancellable::NONE,
            move |res| {
                if fired_clone.swap(true, Ordering::SeqCst) {
                    return;
                }
                let out = match res {
                    Ok(surface) => {
                        let mut buf = Vec::new();
                        match surface.write_to_png(&mut buf) {
                            Ok(()) => {
                                // Read exact PNG IHDR width/height when available.
                                let (w, h) = if buf.len() >= 24 && &buf[0..4] == b"\x89PNG" {
                                    (
                                        u32::from_be_bytes([buf[16], buf[17], buf[18], buf[19]]),
                                        u32::from_be_bytes([buf[20], buf[21], buf[22], buf[23]]),
                                    )
                                } else {
                                    (fallback_w, fallback_h)
                                };
                                Ok((buf, w, h, css_w, css_h, scale))
                            }
                            Err(e) => Err(format!("PNG 编码失败：{e}")),
                        }
                    }
                    Err(e) => Err(format!("捕获原生画面失败：{e}")),
                };
                if let Some(sender) = tx_clone.lock().ok().and_then(|mut g| g.take()) {
                    let _ = sender.send(out);
                }
            },
        );
    })
    .map_err(|e| e.to_string())?;

    let (png_bytes, width, height, css_width, css_height, dpr) =
        tokio::time::timeout(std::time::Duration::from_secs(6), rx)
            .await
            .map_err(|_| "原生视图截图超时".to_owned())?
            .map_err(|_| "原生视图截图通道关闭".to_owned())??;

    let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    Ok(json!({
        "dataUrl": format!("data:image/png;base64,{b64}"),
        "width": width,
        "height": height,
        "cssWidth": css_width,
        "cssHeight": css_height,
        "dpr": dpr,
    }))
}

#[cfg(not(target_os = "linux"))]
async fn capture_native_snapshot(_view: &Webview) -> Result<Value, String> {
    Err("当前平台暂未启用原生 WebView 直接截图".to_owned())
}

fn hide_others(app: &AppHandle, state: &PanelBrowser, except: &str) {
    for (label, view) in app.webviews() {
        if label.starts_with(PREFIX) && label != except {
            let _ = view.hide();
            set_webview_muted(&view, true);
            state.mark_hidden(&label);
        }
    }
}

fn fitted(main: &tauri::Window, bounds: PanelBounds) -> Result<(PanelBounds, (f64, f64)), String> {
    let scale = main.scale_factor().map_err(|error| error.to_string())?;
    if scale <= 0.0 {
        return Err("位置无效".into());
    }
    let inner = main.inner_size().map_err(|error| error.to_string())?;
    let win_w = inner.width as f64 / scale;
    let win_h = inner.height as f64 / scale;
    let fitted = fit_bounds(win_w, win_h, bounds).ok_or_else(|| "位置无效".to_string())?;
    Ok((fitted, (win_w, win_h)))
}

fn open_site(
    app: &AppHandle,
    main: &tauri::Window,
    state: &PanelBrowser,
    label: &str,
    url: Url,
    bounds: PanelBounds,
    window_size: (f64, f64),
) -> Result<(), String> {
    state.evict_excess_hidden(app, label);
    let (agent_opt, tab_id) = parse_scoped_label(label);
    state.note_url(label, url.as_str());
    let app_for_nav = app.clone();
    let agent_for_nav = agent_opt.clone();
    let tab_for_nav = tab_id.clone();
    let label_for_nav = label.to_owned();
    let app_for_load = app.clone();
    let agent_for_load = agent_opt.clone();
    let tab_for_load = tab_id.clone();
    let app_handle = app.clone();
    let agent_for_new = agent_opt.clone();
    let tab_for_new = tab_id.clone();
    let mut builder = WebviewBuilder::new(label, WebviewUrl::External(url))
        .initialization_script(NATIVE_BRIDGE_JS)
        .on_navigation(move |next| {
            if !public_site(next) {
                return false;
            }
            if let Some(nav_state) = app_for_nav.try_state::<PanelBrowser>() {
                nav_state.note_url(&label_for_nav, &next.to_string());
            }
            let _ = app_for_nav.emit_to(
                "main",
                "panel-browser:navigated",
                PanelNavigatedEvent {
                    agent_id: agent_for_nav.clone(),
                    tab_id: tab_for_nav.clone(),
                    url: next.to_string(),
                    title: None,
                    can_go_back: None,
                    can_go_forward: None,
                },
            );
            true
        })
        .on_page_load(move |_wv, payload| {
            let (loading, progress) = match payload.event() {
                PageLoadEvent::Started => (true, 0.25),
                PageLoadEvent::Finished => (false, 1.0),
            };
            let _ = app_for_load.emit_to(
                "main",
                "panel-browser:load",
                PanelLoadEvent {
                    agent_id: agent_for_load.clone(),
                    tab_id: tab_for_load.clone(),
                    loading,
                    progress,
                    can_go_back: None,
                    can_go_forward: None,
                    error: None,
                },
            );
        })
        .on_new_window(move |next, _features| {
            if public_site(&next) {
                let handle = app_handle.clone();
                let agent_emit = agent_for_new.clone();
                let tab_emit = tab_for_new.clone();
                let url_str = next.to_string();
                let _ = app_handle.run_on_main_thread(move || {
                    let _ = handle.emit_to(
                        "main",
                        "panel-browser:new_tab",
                        PanelNavigatedEvent {
                            agent_id: agent_emit,
                            tab_id: tab_emit,
                            url: url_str,
                            title: None,
                            can_go_back: None,
                            can_go_forward: None,
                        },
                    );
                });
            }
            NewWindowResponse::Deny
        });
    if let Some(data_dir) = agent_webview_data_dir(app, agent_opt.as_deref()) {
        builder = builder.data_directory(data_dir);
    }
    let view = main
        .add_child(
            builder,
            LogicalPosition::new(bounds.x, bounds.y),
            LogicalSize::new(bounds.width, bounds.height),
        )
        .map_err(|error| error.to_string())?;
    attach_native_bridge(app, &view, agent_opt.as_deref(), &tab_id);
    apply_bounds(app, main, &view, bounds, window_size, true)?;
    set_webview_muted(&view, false);
    view.show().map_err(|error| error.to_string())?;
    let _ = view.set_focus();
    state.mark_active(label);
    Ok(())
}

#[cfg(target_os = "linux")]
fn native_nav_cmd(view: &Webview, action: PanelAction) -> Result<(), String> {
    use webkit2gtk::WebViewExt;
    view.with_webview(move |platform_wv| {
        let wv = platform_wv.inner();
        match action {
            PanelAction::Reload => wv.reload(),
            PanelAction::Stop => wv.stop_loading(),
            PanelAction::Back => {
                if wv.can_go_back() {
                    wv.go_back();
                }
            }
            PanelAction::Forward => {
                if wv.can_go_forward() {
                    wv.go_forward();
                }
            }
            _ => {}
        }
    })
    .map_err(|e| e.to_string())
}

#[cfg(not(target_os = "linux"))]
fn native_nav_cmd(view: &Webview, action: PanelAction) -> Result<(), String> {
    let js = match action {
        PanelAction::Reload => "window.location.reload()",
        PanelAction::Stop => "window.stop()",
        PanelAction::Back => "window.history.back()",
        PanelAction::Forward => "window.history.forward()",
        _ => return Ok(()),
    };
    view.eval(js).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn desktop_panel_browser(
    app: AppHandle,
    webview: Webview,
    state: tauri::State<'_, PanelBrowser>,
    action: PanelAction,
    agent_id: Option<String>,
    tab_id: Option<String>,
    url: Option<String>,
    bounds: Option<PanelBounds>,
    zoom: Option<f64>,
    req_id: Option<String>,
    agent_action: Option<String>,
    payload: Option<Value>,
) -> Result<Value, String> {
    let caller = webview.url().map_err(|error| error.to_string())?;
    if !workbench_caller(webview.label(), &caller) {
        return Err("导航浏览器命令来源不匹配".into());
    }
    // View-dependent actions resolve their target WebView *before* taking the gate:
    // the readiness backoff must never sleep while holding it, otherwise the concurrent
    // `show`/`navigate` that is about to create the view could never win the race.
    let resolved = if matches!(
        action,
        PanelAction::Close
            | PanelAction::Show
            | PanelAction::Navigate
            | PanelAction::Reload
            | PanelAction::Stop
            | PanelAction::Back
            | PanelAction::Forward
            | PanelAction::Zoom
            | PanelAction::PickStart
            | PanelAction::PickStop
            | PanelAction::Place
    ) {
        let label = scoped_tab_label(agent_id.as_deref(), tab_id.as_deref().unwrap_or(""))?;
        // `place` is a layout sync fired on every resize: never make it wait.
        let attempts = if matches!(action, PanelAction::Place) {
            1
        } else {
            WEBVIEW_READY_ATTEMPTS
        };
        let view = require_webview(&app, &state, &label, action, attempts).await;
        Some((label, view))
    } else {
        None
    };
    let _gate = state.gate.lock().await;
    match action {
        PanelAction::Hide => {
            for (label, view) in app.webviews() {
                if label.starts_with(PREFIX) {
                    view.hide().map_err(|error| error.to_string())?;
                    set_webview_muted(&view, true);
                    state.mark_hidden(&label);
                }
            }
            Ok(json!({ "ok": true }))
        }
        PanelAction::Close => {
            let (label, view) = match resolved.expect("close resolves a view") {
                (label, Ok(view)) => (label, view),
                // The view is already gone: keep the lifecycle record untouched so backend
                // state never silently diverges from the frontend tab list, and let the
                // frontend decide what to do with `tab_gone` / `webview_not_ready`.
                (_, Err(error)) => return Ok(error.to_value()),
            };
            let url = tab_close_url(&state, &app, &label);
            view.close().map_err(|error| error.to_string())?;
            state.remove_tab(&label);
            // User-initiated close: broadcast so every surface holding this tab (strip,
            // remote bridge viewers) drops it instead of keeping a dead card (#34).
            emit_tab_closed(&app, &label, &url, PanelTabClosedReason::UserClose);
            Ok(json!({ "ok": true }))
        }
        PanelAction::Place => {
            let (_, view) = match resolved.expect("place resolves a view") {
                (label, Ok(view)) => (label, view),
                (_, Err(error)) => return Ok(error.to_value()),
            };
            let raw = bounds.ok_or("位置无效")?;
            let Some(main) = app.get_window("main") else {
                return Err("没有主窗口".into());
            };
            let (bounds, win_size) = fitted(&main, raw)?;
            apply_bounds(&app, &main, &view, bounds, win_size, false)?;
            Ok(json!({ "ok": true }))
        }
        PanelAction::Show => {
            let (label, view) = match resolved.expect("show resolves a view") {
                (label, Ok(view)) => (label, Some(view)),
                (_, Err(error)) => (error.label.clone(), None),
            };
            let target = parse_site(url.as_deref().unwrap_or(""))?;
            let raw = bounds.ok_or("位置无效")?;
            let Some(main) = app.get_window("main") else {
                return Err("没有主窗口".into());
            };
            let (bounds, win_size) = fitted(&main, raw)?;
            let recreated = match view {
                Some(view) => {
                    apply_bounds(&app, &main, &view, bounds, win_size, true)?;
                    set_webview_muted(&view, false);
                    view.show().map_err(|error| error.to_string())?;
                    let _ = view.set_focus();
                    state.mark_active(&label);
                    false
                }
                None => {
                    // View was reclaimed (or is still registering): transparently rebuild it
                    // instead of returning a silent no-op success. A failed rebuild is a
                    // structured failure.
                    if let Err(error) =
                        open_site(&app, &main, &state, &label, target, bounds, win_size)
                    {
                        return Ok(PanelError::new(
                            PanelErrorCode::WebviewNotReady,
                            action,
                            &label,
                            "标签页视图重建失败，请重试",
                        )
                        .with_detail(error)
                        .to_value());
                    }
                    true
                }
            };
            hide_others(&app, &state, &label);
            Ok(json!({ "ok": true, "recreated": recreated }))
        }
        PanelAction::Navigate => {
            let (label, view) = match resolved.expect("navigate resolves a view") {
                (label, Ok(view)) => (label, Some(view)),
                (_, Err(error)) => (error.label.clone(), None),
            };
            let target = parse_site(url.as_deref().unwrap_or(""))?;
            let raw = bounds.ok_or("位置无效")?;
            let Some(main) = app.get_window("main") else {
                return Err("没有主窗口".into());
            };
            let (bounds, win_size) = fitted(&main, raw)?;
            let recreated = match view {
                Some(view) => {
                    view.navigate(target).map_err(|error| error.to_string())?;
                    apply_bounds(&app, &main, &view, bounds, win_size, true)?;
                    set_webview_muted(&view, false);
                    view.show().map_err(|error| error.to_string())?;
                    let _ = view.set_focus();
                    state.mark_active(&label);
                    false
                }
                None => {
                    if let Err(error) =
                        open_site(&app, &main, &state, &label, target, bounds, win_size)
                    {
                        return Ok(PanelError::new(
                            PanelErrorCode::WebviewNotReady,
                            action,
                            &label,
                            "标签页视图重建失败，请重试",
                        )
                        .with_detail(error)
                        .to_value());
                    }
                    true
                }
            };
            hide_others(&app, &state, &label);
            Ok(json!({ "ok": true, "recreated": recreated }))
        }
        PanelAction::Reload | PanelAction::Stop | PanelAction::Back | PanelAction::Forward => {
            let (_, view) = match resolved.expect("nav action resolves a view") {
                (label, Ok(view)) => (label, view),
                (_, Err(error)) => return Ok(error.to_value()),
            };
            native_nav_cmd(&view, action)?;
            Ok(json!({ "ok": true }))
        }
        PanelAction::Zoom => {
            let (_, view) = match resolved.expect("zoom resolves a view") {
                (label, Ok(view)) => (label, view),
                (_, Err(error)) => return Ok(error.to_value()),
            };
            let scale = zoom.unwrap_or(1.0).clamp(0.5, 2.5);
            view.set_zoom(scale).map_err(|error| error.to_string())?;
            Ok(json!({ "ok": true, "zoom": scale }))
        }
        PanelAction::PickStart | PanelAction::PickStop => {
            let (_, view) = match resolved.expect("pick action resolves a view") {
                (label, Ok(view)) => (label, view),
                (_, Err(error)) => return Ok(error.to_value()),
            };
            let enabled = matches!(action, PanelAction::PickStart);
            let js = format!("window.__astmoraPanel && window.__astmoraPanel.setPickMode({enabled});");
            view.eval(&js).map_err(|error| error.to_string())?;
            if enabled {
                let _ = view.set_focus();
            }
            Ok(json!({ "ok": true }))
        }
        PanelAction::Snapshot => {
            let label = scoped_tab_label(agent_id.as_deref(), tab_id.as_deref().unwrap_or(""))?;
            let Some(view) = app.get_webview(&label) else {
                return Err("当前没有打开的原生浏览器视图".into());
            };
            capture_native_snapshot(&view).await
        }
        PanelAction::AgentAction => {
            let label = scoped_tab_label(agent_id.as_deref(), tab_id.as_deref().unwrap_or(""))?;
            let Some(view) = app.get_webview(&label) else {
                return Err("当前没有打开的原生浏览器视图".into());
            };
            let req = req_id.unwrap_or_default();
            let act = agent_action.unwrap_or_default();
            let params = payload.unwrap_or_else(|| json!({}));
            let req_json = serde_json::to_string(&req).unwrap_or_else(|_| "\"\"".into());
            let act_json = serde_json::to_string(&act).unwrap_or_else(|_| "\"\"".into());
            let params_json = serde_json::to_string(&params).unwrap_or_else(|_| "{}".into());
            let js = format!(
                "window.__astmoraPanel && window.__astmoraPanel.performAction({req_json}, {act_json}, {params_json});"
            );
            view.eval(&js).map_err(|error| error.to_string())?;
            Ok(json!({ "ok": true }))
        }
    }
}

/// Resolves the native child WebView for `label`, waiting out the readiness race window.
///
/// A tab that was just opened may not be registered yet, and the idle reaper /
/// `MAX_ALIVE_WEBVIEWS` eviction may be closing it concurrently. The gate is released
/// between attempts so a concurrent `show`/`navigate` that is about to create the view
/// can still win the race. When the view never shows up the caller gets a structured
/// [`PanelError`] — never a silent `ok: true`.
async fn require_webview(
    app: &AppHandle,
    state: &PanelBrowser,
    label: &str,
    action: PanelAction,
    attempts: u32,
) -> Result<Webview, PanelError> {
    let attempts = attempts.max(1);
    for attempt in 1..=attempts {
        {
            let _gate = state.gate.lock().await;
            if let Some(view) = app.get_webview(label) {
                return Ok(view);
            }
        }
        if attempt < attempts {
            tokio::time::sleep(WEBVIEW_READY_STEP).await;
        }
    }
    Err(missing_view_error(
        action,
        label,
        state.has_tab(label),
        attempts,
    ))
}

/// Self-contained in-page runtime injected into every native child WebView:
/// 1. Strips `window.__TAURI__` so external pages stay strictly sandboxed.
/// 2. Provides 60fps DevTools-style hover + click Element Picker (`setPickMode`).
/// 3. Captures Console logs/errors and Fetch/XHR network requests.
/// 4. Executes Agent actions (`snapshot/inspect/click/type/key/scroll/eval`) with live visual
///    AI cursor, highlight box, action pill, and click ripple animations!
const NATIVE_BRIDGE_JS: &str = r#"(() => {
  try { delete window.__TAURI__; } catch (_) {}
  try { delete window.__TAURI_INTERNALS__; } catch (_) {}
  if (window.__astmoraPanel) return;

  let telWinStart = 0;
  let telWinCount = 0;
  const hasNativeHandler = () => {
    try {
      const h = window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.__astmora_panel;
      return Boolean(h && typeof h.postMessage === 'function');
    } catch (_) {
      return false;
    }
  };
  const post = (obj) => {
    try {
      if (obj && (obj.type === 'console' || obj.type === 'network')) {
        const now = Date.now();
        if (now - telWinStart >= 1000) {
          telWinStart = now;
          telWinCount = 0;
        }
        if (++telWinCount > 20) return;
      }
      const h = window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.__astmora_panel;
      if (h && typeof h.postMessage === 'function') {
        h.postMessage(JSON.stringify(obj));
      }
    } catch (_) {}
  };

  // 0. Seamless link & popup handling:
  //    - Intercepts `window.open(url)` AND deferred `const w = window.open(); w.location.href = url`
  //      (common on Baidu/Zhihu/Bilibili/Feishu/OAuth redirects) so clicks never silently die.
  //    - Intercepts Ctrl/Cmd+Click and Middle-Click on <a href> to open in a new panel tab.
  const resolveHttpUrl = (raw) => {
    try {
      if (!raw || typeof raw !== 'string') return '';
      const trimmed = raw.trim();
      if (!trimmed || trimmed === 'about:blank' || trimmed.startsWith('javascript:')) return '';
      const resolved = new URL(trimmed, location.href);
      if (resolved.protocol !== 'http:' && resolved.protocol !== 'https:') return '';
      return resolved.href;
    } catch (_) {
      return '';
    }
  };
  try {
    const origOpen = window.open;
    window.open = function(url, target, features) {
      if (!hasNativeHandler()) {
        return typeof origOpen === 'function' ? origOpen.apply(window, arguments) : null;
      }
      const resolved = resolveHttpUrl(url);
      if (resolved) {
        if (target === '_self') {
          location.href = resolved;
          return window;
        }
        post({ type: 'new_tab', url: resolved });
        return null;
      }
      // Deferred popup pattern: `const w = window.open('', '_blank'); w.location.href = '...'`
      let pendingHref = '';
      const dispatchDeferred = (next) => {
        const nextUrl = resolveHttpUrl(next);
        if (nextUrl) {
          pendingHref = nextUrl;
          post({ type: 'new_tab', url: nextUrl });
        }
      };
      const stubLocation = {
        get href() { return pendingHref; },
        set href(v) { dispatchDeferred(v); },
        assign(v) { dispatchDeferred(v); },
        replace(v) { dispatchDeferred(v); },
      };
      const stubWin = {
        closed: false,
        opener: window,
        focus() {},
        close() { this.closed = true; },
        get location() { return stubLocation; },
        set location(v) { dispatchDeferred(v); },
      };
      return stubWin;
    };
  } catch (_) {}

  const findAnchor = (node) => {
    let cur = node;
    for (let i = 0; i < 8 && cur; i++) {
      if (cur.tagName === 'A' && cur.getAttribute && cur.getAttribute('href')) return cur;
      cur = cur.parentElement || (cur.getRootNode && cur.getRootNode().host) || null;
    }
    return null;
  };
  window.addEventListener('click', (ev) => {
    if (pickActive || ev.defaultPrevented) return;
    if (!hasNativeHandler()) return;
    if (!(ev.ctrlKey || ev.metaKey)) return;
    const a = findAnchor(ev.target);
    if (!a) return;
    const href = resolveHttpUrl(a.getAttribute('href'));
    if (!href) return;
    ev.preventDefault();
    ev.stopPropagation();
    post({ type: 'new_tab', url: href });
  }, true);
  window.addEventListener('auxclick', (ev) => {
    if (pickActive || ev.defaultPrevented || ev.button !== 1) return;
    if (!hasNativeHandler()) return;
    const a = findAnchor(ev.target);
    if (!a) return;
    const href = resolveHttpUrl(a.getAttribute('href'));
    if (!href) return;
    ev.preventDefault();
    ev.stopPropagation();
    post({ type: 'new_tab', url: href });
  }, true);

  // Report document title + URL on load, SPA pushState/replaceState, popstate, hashchange, and title mutations.
  let lastMeta = '';
  let metaTimer = 0;
  const sendMeta = () => {
    try {
      const key = location.href + '\0' + (document.title || '');
      if (key === lastMeta) return;
      lastMeta = key;
      post({ type: 'meta', url: location.href, title: document.title || '' });
    } catch (_) {}
  };
  const scheduleMeta = () => {
    if (metaTimer) return;
    metaTimer = setTimeout(() => {
      metaTimer = 0;
      sendMeta();
    }, 120);
  };
  if (document.readyState === 'loading') {
    window.addEventListener('DOMContentLoaded', sendMeta, { once: true });
  } else {
    setTimeout(sendMeta, 0);
  }
  window.addEventListener('load', sendMeta, { once: true });
  window.addEventListener('popstate', sendMeta);
  window.addEventListener('hashchange', sendMeta);
  try {
    const origPush = history.pushState;
    const origReplace = history.replaceState;
    if (typeof origPush === 'function') {
      history.pushState = function() {
        const ret = origPush.apply(this, arguments);
        setTimeout(sendMeta, 0);
        return ret;
      };
    }
    if (typeof origReplace === 'function') {
      history.replaceState = function() {
        const ret = origReplace.apply(this, arguments);
        setTimeout(sendMeta, 0);
        return ret;
      };
    }
    const observeTitle = () => {
      const titleEl = document.querySelector('title');
      const target = titleEl || document.head || document.documentElement;
      if (!target || typeof MutationObserver === 'undefined') return;
      new MutationObserver(scheduleMeta).observe(target, { subtree: true, childList: true, characterData: true });
    };
    if (document.head) observeTitle();
    else window.addEventListener('DOMContentLoaded', observeTitle, { once: true });
  } catch (_) {}

  // 1. Console & uncaught error capture
  const fmtArg = (a) => {
    if (typeof a === 'string') return a;
    if (a instanceof Error) return a.stack || a.message || String(a);
    try { return JSON.stringify(a); } catch (_) { return String(a); }
  };
  // wry 用 `connect_script_message_received(None)` 接管**所有** script message，因此本桥经
  // `window.webkit.messageHandlers.__astmora_panel.postMessage` 发送的遥测也会被丢进 Tauri 的
  // IPC 解析器；解析失败时 Tauri 会 `eval("console.error('JSON error: missing field `cmd` …')")`，
  // 而本桥又把这条 console error 回传 → 再次解析失败 → 自激循环（一次页面加载可产生数十条
  // 假 console error）。这类条目是本桥与 wry catch-all 处理器冲突产生的假阳性，不是页面真实
  // 报错：不回传、不再打印，直接丢弃以阻断循环。
  const TAURI_IPC_PARSE_NOISE = /^\s*JSON error: missing field `cmd`/;
  for (const level of ['error', 'warn', 'log', 'info']) {
    const orig = console[level];
    if (typeof orig !== 'function') continue;
    console[level] = function(...args) {
      const text = args.map(fmtArg).join(' ').slice(0, 800);
      if (TAURI_IPC_PARSE_NOISE.test(text)) return;
      try {
        post({
          type: 'console',
          entry: {
            ts_ms: Date.now(),
            level: level === 'warn' ? 'warning' : level,
            text,
            source: 'console',
            url: location.href,
            line: null,
          }
        });
      } catch (_) {}
      return orig.apply(this, args);
    };
  }
  window.addEventListener('error', (ev) => {
    post({
      type: 'console',
      entry: {
        ts_ms: Date.now(),
        level: 'exception',
        text: String(ev.message || 'Uncaught error').slice(0, 800),
        source: 'exception',
        url: String(ev.filename || location.href),
        line: ev.lineno || null,
      }
    });
  });
  window.addEventListener('unhandledrejection', (ev) => {
    post({
      type: 'console',
      entry: {
        ts_ms: Date.now(),
        level: 'exception',
        text: ('UnhandledRejection: ' + fmtArg(ev.reason)).slice(0, 800),
        source: 'exception',
        url: location.href,
        line: null,
      }
    });
  });

  // 2. Fetch & XHR network capture
  let reqSeq = 1;
  const origFetch = window.fetch;
  if (typeof origFetch === 'function') {
    window.fetch = function(input, init) {
      const id = 'nf_' + (reqSeq++);
      const ts = Date.now();
      const url = typeof input === 'string' ? input : (input && input.url ? input.url : String(input));
      const method = ((init && init.method) || (input && input.method) || 'GET').toUpperCase();
      return origFetch.apply(this, arguments).then((res) => {
        post({
          type: 'network',
          entry: {
            request_id: id,
            ts_ms: ts,
            method,
            url,
            resource_type: 'Fetch',
            status: res.status,
            status_text: res.statusText || '',
            duration_ms: Date.now() - ts,
            failed: res.status >= 400,
            error_text: '',
          }
        });
        return res;
      }, (err) => {
        post({
          type: 'network',
          entry: {
            request_id: id,
            ts_ms: ts,
            method,
            url,
            resource_type: 'Fetch',
            status: null,
            status_text: '',
            duration_ms: Date.now() - ts,
            failed: true,
            error_text: String(err && err.message ? err.message : err).slice(0, 240),
          }
        });
        throw err;
      });
    };
  }
  const origXhrOpen = XMLHttpRequest.prototype.open;
  const origXhrSend = XMLHttpRequest.prototype.send;
  XMLHttpRequest.prototype.open = function(method, url) {
    this.__astmoraReq = { id: 'nx_' + (reqSeq++), method: String(method || 'GET').toUpperCase(), url: String(url || '') };
    return origXhrOpen.apply(this, arguments);
  };
  XMLHttpRequest.prototype.send = function() {
    const meta = this.__astmoraReq;
    if (meta) {
      const ts = Date.now();
      this.addEventListener('loadend', () => {
        const failed = this.status === 0 || this.status >= 400;
        post({
          type: 'network',
          entry: {
            request_id: meta.id,
            ts_ms: ts,
            method: meta.method,
            url: this.responseURL || meta.url,
            resource_type: 'XHR',
            status: this.status || null,
            status_text: this.statusText || '',
            duration_ms: Date.now() - ts,
            failed,
            error_text: this.status === 0 ? 'XHR_ERROR' : '',
          }
        });
      }, { once: true });
    }
    return origXhrSend.apply(this, arguments);
  };

  // 3. Shared Shadow-DOM & Iframe-piercing DOM selector & inspect helpers
  const esc = (s) => {
    try { return CSS.escape(s); } catch (_) { return String(s).replace(/([^a-zA-Z0-9_-])/g, '\\$1'); }
  };
  const deepElementFromPoint = (clientX, clientY) => {
    let root = document;
    let cx = clientX, cy = clientY;
    let offsetX = 0, offsetY = 0;
    let el = null;
    for (let depth = 0; depth < 8; depth++) {
      const hit = root && typeof root.elementFromPoint === 'function' ? root.elementFromPoint(cx, cy) : null;
      if (!hit || hit.id === '__astmora_pick_box' || hit.id === '__astmora_pick_tip' || hit.id === '__astmora_agent_vis') break;
      el = hit;
      if (hit.shadowRoot && typeof hit.shadowRoot.elementFromPoint === 'function') {
        const inner = hit.shadowRoot.elementFromPoint(cx, cy);
        if (inner && inner !== hit) {
          root = hit.shadowRoot;
          el = inner;
          continue;
        }
      }
      if (hit.tagName === 'IFRAME') {
        try {
          const idoc = hit.contentDocument;
          if (!idoc) break;
          const r = hit.getBoundingClientRect();
          offsetX += r.left; offsetY += r.top;
          cx -= r.left; cy -= r.top;
          root = idoc;
          continue;
        } catch (_) { break; }
      }
      break;
    }
    return { el, offsetX, offsetY };
  };
  const buildLocalSelector = (node, rootNode) => {
    if (!node || node.nodeType !== 1) return '';
    const scope = rootNode && typeof rootNode.querySelectorAll === 'function' ? rootNode : document;
    if (node.id) {
      const byId = '#' + esc(node.id);
      try { if (scope.querySelectorAll(byId).length === 1) return byId; } catch (_) {}
    }
    const tid = node.getAttribute('data-testid') || node.getAttribute('data-test') || node.getAttribute('name');
    if (tid) {
      const attr = node.hasAttribute('data-testid') ? 'data-testid' : (node.hasAttribute('data-test') ? 'data-test' : 'name');
      const byAttr = node.tagName.toLowerCase() + '[' + attr + '="' + tid.replace(/"/g, '\\"') + '"]';
      try { if (scope.querySelectorAll(byAttr).length === 1) return byAttr; } catch (_) {}
    }
    const parts = [];
    let cur = node, steps = 0;
    while (cur && cur.nodeType === 1 && steps < 4) {
      let seg = cur.tagName.toLowerCase();
      if (cur.id) { parts.unshift('#' + esc(cur.id)); break; }
      const cls = Array.from(cur.classList || []).filter(c => c && c.length < 36 && !/^\d/.test(c)).slice(0, 2);
      if (cls.length) seg += '.' + cls.map(esc).join('.');
      const p = cur.parentElement;
      if (p) {
        const same = Array.from(p.children).filter(c => c.tagName === cur.tagName);
        if (same.length > 1) seg += ':nth-of-type(' + (same.indexOf(cur) + 1) + ')';
      }
      parts.unshift(seg);
      try { if (scope.querySelectorAll(parts.join(' > ')).length === 1) return parts.join(' > '); } catch (_) {}
      cur = p; steps++;
    }
    return parts.join(' > ');
  };
  const buildSelector = (node) => {
    if (!node || node.nodeType !== 1) return '';
    const chain = [];
    let cur = node;
    for (let depth = 0; depth < 6 && cur; depth++) {
      const root = typeof cur.getRootNode === 'function' ? cur.getRootNode() : document;
      chain.unshift(buildLocalSelector(cur, root));
      if (root && root.host) {
        cur = root.host;
      } else {
        break;
      }
    }
    return chain.join(' >>> ');
  };
  const querySelectorDeep = (selector) => {
    if (!selector) return null;
    if (selector.includes(' >>> ')) {
      const segs = selector.split(' >>> ').map(s => s.trim()).filter(Boolean);
      let root = document;
      let el = null;
      for (let i = 0; i < segs.length; i++) {
        el = root && typeof root.querySelector === 'function' ? root.querySelector(segs[i]) : null;
        if (!el) return null;
        if (i < segs.length - 1) {
          root = el.shadowRoot;
          if (!root) return null;
        }
      }
      return el;
    }
    const all = Array.from(document.querySelectorAll(selector));
    if (all.length <= 1) return all[0] || null;
    return all.find((n) => {
      const r = n.getBoundingClientRect();
      return r.width > 0 && r.height > 0;
    }) || all[0];
  };
  const inspectEl = (el, offsetX = 0, offsetY = 0) => {
    if (!el || el.nodeType !== 1) return null;
    const r = el.getBoundingClientRect();
    const cs = (el.ownerDocument && el.ownerDocument.defaultView ? el.ownerDocument.defaultView : window).getComputedStyle(el);
    const px = (v) => Math.round(parseFloat(v) || 0);
    const parentEl = el.parentElement && !['HTML', 'BODY'].includes(el.tagName) ? el.parentElement : null;
    const text = (el.innerText || el.textContent || el.value || el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.getAttribute('alt') || '').trim().replace(/\s+/g, ' ');
    return {
      tag: el.tagName.toLowerCase(),
      id: el.id || '',
      classes: Array.from(el.classList || []).slice(0, 12),
      role: el.getAttribute('role') || '',
      ariaLabel: el.getAttribute('aria-label') || '',
      selector: buildSelector(el),
      parentSelector: parentEl ? buildSelector(parentEl) : '',
      text: text.slice(0, 200),
      outerHtml: (el.outerHTML || '').slice(0, 600),
      rect: {
        x: Math.round(r.left + offsetX),
        y: Math.round(r.top + offsetY),
        width: Math.round(r.width),
        height: Math.round(r.height),
      },
      boxModel: {
        pt: px(cs.paddingTop), pr: px(cs.paddingRight), pb: px(cs.paddingBottom), pl: px(cs.paddingLeft),
        mt: px(cs.marginTop), mr: px(cs.marginRight), mb: px(cs.marginBottom), ml: px(cs.marginLeft),
      },
      styles: {
        color: cs.color, backgroundColor: cs.backgroundColor, fontSize: cs.fontSize,
        fontWeight: cs.fontWeight, display: cs.display, position: cs.position,
        padding: cs.padding, margin: cs.margin, borderRadius: cs.borderRadius,
      },
      url: location.href,
      title: document.title || '',
    };
  };

  // 4. 60fps DevTools-Grade Box-Model Element Picker Overlay
  let pickActive = false;
  let pickMarginBox = null;
  let pickBox = null;
  let pickContentBox = null;
  let pickTip = null;
  let lastHoverHit = null;

  const ensurePickNodes = () => {
    if (pickBox && document.documentElement.contains(pickBox)) return;
    pickMarginBox = document.createElement('div');
    pickMarginBox.id = '__astmora_pick_margin';
    Object.assign(pickMarginBox.style, {
      position: 'fixed', zIndex: '2147483645', pointerEvents: 'none',
      background: 'rgba(245,158,11,0.16)', border: '1px dashed rgba(245,158,11,0.55)',
      boxSizing: 'border-box', display: 'none', transition: 'all 35ms ease-out',
    });
    pickBox = document.createElement('div');
    pickBox.id = '__astmora_pick_box';
    Object.assign(pickBox.style, {
      position: 'fixed', zIndex: '2147483646', pointerEvents: 'none',
      border: '2px solid #3b82f6', background: 'rgba(34,197,94,0.16)',
      borderRadius: '3px', boxSizing: 'border-box', display: 'none',
      transition: 'all 35ms ease-out',
    });
    pickContentBox = document.createElement('div');
    pickContentBox.id = '__astmora_pick_content';
    Object.assign(pickContentBox.style, {
      position: 'absolute', background: 'rgba(59,130,246,0.18)', pointerEvents: 'none',
    });
    pickBox.appendChild(pickContentBox);
    pickTip = document.createElement('div');
    pickTip.id = '__astmora_pick_tip';
    Object.assign(pickTip.style, {
      position: 'fixed', zIndex: '2147483647', pointerEvents: 'none',
      background: 'rgba(15,23,42,0.96)', color: '#f8fafc', fontSize: '11px',
      fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace',
      padding: '3px 8px', borderRadius: '6px', whiteSpace: 'nowrap',
      boxShadow: '0 6px 18px rgba(0,0,0,0.42)', border: '1px solid rgba(59,130,246,0.55)',
      display: 'none', maxWidth: '380px', overflow: 'hidden', textOverflow: 'ellipsis',
      alignItems: 'center', gap: '6px',
    });
    document.documentElement.appendChild(pickMarginBox);
    document.documentElement.appendChild(pickBox);
    document.documentElement.appendChild(pickTip);
  };

  const hidePickNodes = () => {
    if (pickMarginBox) pickMarginBox.style.display = 'none';
    if (pickBox) pickBox.style.display = 'none';
    if (pickTip) pickTip.style.display = 'none';
    lastHoverHit = null;
  };

  const onPickMove = (ev) => {
    if (!pickActive) return;
    const hit = deepElementFromPoint(ev.clientX, ev.clientY);
    if (!hit.el) return;
    lastHoverHit = hit;
    const el = hit.el;
    ensurePickNodes();
    const r = el.getBoundingClientRect();
    const cs = (el.ownerDocument && el.ownerDocument.defaultView ? el.ownerDocument.defaultView : window).getComputedStyle(el);
    const px = (v) => Math.max(0, Math.round(parseFloat(v) || 0));
    const mt = px(cs.marginTop), mr = px(cs.marginRight), mb = px(cs.marginBottom), ml = px(cs.marginLeft);
    const pt = px(cs.paddingTop), pr = px(cs.paddingRight), pb = px(cs.paddingBottom), pl = px(cs.paddingLeft);

    const left = r.left + hit.offsetX;
    const top = r.top + hit.offsetY;
    if (mt || mr || mb || ml) {
      pickMarginBox.style.display = 'block';
      pickMarginBox.style.left = (left - ml) + 'px';
      pickMarginBox.style.top = (top - mt) + 'px';
      pickMarginBox.style.width = (r.width + ml + mr) + 'px';
      pickMarginBox.style.height = (r.height + mt + mb) + 'px';
    } else {
      pickMarginBox.style.display = 'none';
    }

    pickBox.style.display = 'block';
    pickBox.style.left = left + 'px';
    pickBox.style.top = top + 'px';
    pickBox.style.width = r.width + 'px';
    pickBox.style.height = r.height + 'px';
    pickContentBox.style.left = pl + 'px';
    pickContentBox.style.top = pt + 'px';
    pickContentBox.style.width = Math.max(0, r.width - pl - pr - 4) + 'px';
    pickContentBox.style.height = Math.max(0, r.height - pt - pb - 4) + 'px';

    const tag = el.tagName.toLowerCase();
    const idPart = el.id ? '#' + el.id : '';
    const clsPart = Array.from(el.classList || []).slice(0, 2).map(c => '.' + c).join('');
    const colorSwatch = `<span style="display:inline-block;width:8px;height:8px;border-radius:2px;background:${cs.color};border:1px solid rgba(255,255,255,0.45);vertical-align:middle;margin-right:4px"></span>`;
    pickTip.innerHTML = `<span style="color:#60a5fa;font-weight:600">${tag}${idPart}${clsPart}</span> <span style="color:#94a3b8">${Math.round(r.width)}×${Math.round(r.height)}</span> <span style="color:#cbd5e1">${colorSwatch}${cs.fontSize}</span>`;
    pickTip.style.display = 'flex';
    const tipTop = top > 30 ? top - 28 : Math.min(window.innerHeight - 28, top + r.height + 6);
    pickTip.style.left = Math.max(4, Math.min(window.innerWidth - 290, left)) + 'px';
    pickTip.style.top = Math.max(4, tipTop) + 'px';
  };

  const onPickClick = (ev) => {
    if (!pickActive) return;
    ev.preventDefault();
    ev.stopPropagation();
    ev.stopImmediatePropagation();
    const hit = lastHoverHit && lastHoverHit.el ? lastHoverHit : deepElementFromPoint(ev.clientX, ev.clientY);
    const info = inspectEl(hit.el, hit.offsetX, hit.offsetY);
    setPickMode(false);
    if (info) {
      showVisualOverlay(info.rect, `已拾取 <${info.tag}>`, '#3b82f6', false);
      post({ type: 'picked', element: info });
    }
  };

  const onPickKey = (ev) => {
    if (!pickActive) return;
    if (ev.key === 'Escape') {
      ev.preventDefault();
      ev.stopPropagation();
      setPickMode(false);
      post({ type: 'pick_exit' });
    }
  };

  const setPickMode = (enabled) => {
    pickActive = Boolean(enabled);
    if (pickActive) {
      ensurePickNodes();
      document.documentElement.style.cursor = 'crosshair';
      window.addEventListener('mousemove', onPickMove, true);
      window.addEventListener('click', onPickClick, true);
      window.addEventListener('mousedown', onPickBlock, true);
      window.addEventListener('keydown', onPickKey, true);
    } else {
      document.documentElement.style.cursor = '';
      hidePickNodes();
      window.removeEventListener('mousemove', onPickMove, true);
      window.removeEventListener('click', onPickClick, true);
      window.removeEventListener('mousedown', onPickBlock, true);
      window.removeEventListener('keydown', onPickKey, true);
    }
  };

  const onPickBlock = (ev) => {
    if (!pickActive) return;
    ev.preventDefault();
    ev.stopPropagation();
  };

  // 5. Visual Agent Manipulation Overlay (Smooth Gliding AI Cursor + Highlight Frame + Double Ripple + Action Pill)
  let visTimer = null;
  const showVisualOverlay = (rect, label, accent = '#7c3aed', withRipple = true) => {
    try {
      let host = document.getElementById('__astmora_agent_vis');
      if (!host) {
        host = document.createElement('div');
        host.id = '__astmora_agent_vis';
        Object.assign(host.style, {
          position: 'fixed', inset: '0', zIndex: '2147483645', pointerEvents: 'none', overflow: 'hidden',
        });
        document.documentElement.appendChild(host);
      }
      let layer = document.getElementById('__astmora_agent_layer');
      if (!layer) {
        layer = document.createElement('div');
        layer.id = '__astmora_agent_layer';
        host.appendChild(layer);
      }
      layer.innerHTML = '';

      const cx = rect ? rect.x + rect.width / 2 : window.innerWidth / 2;
      const cy = rect ? rect.y + rect.height / 2 : window.innerHeight / 2;

      if (accent === '#7c3aed' || accent === '#8b5cf6') {
        let cursor = document.getElementById('__astmora_ai_cursor');
        if (!cursor) {
          cursor = document.createElement('div');
          cursor.id = '__astmora_ai_cursor';
          cursor.innerHTML = '<svg width="22" height="22" viewBox="0 0 24 24" fill="none"><path d="M4 3L20 11L12.5 13.2L9.8 20.5L4 3Z" fill="rgb(124,58,237)" stroke="rgb(255,255,255)" stroke-width="1.8" stroke-linejoin="round"/></svg><span style="margin-left:4px;padding:1px 6px;border-radius:9999px;background:#7c3aed;color:#fff;font:600 10px/14px ui-sans-serif,system-ui,sans-serif;box-shadow:0 3px 10px rgba(124,58,237,0.45)">AI</span>';
          Object.assign(cursor.style, {
            position: 'fixed', left: '0', top: '0', display: 'flex', alignItems: 'center',
            transform: `translate3d(${Math.max(12, cx - 42)}px, ${Math.max(12, cy - 26)}px, 0)`,
            transition: 'transform 280ms cubic-bezier(0.22,1,0.36,1), opacity 240ms ease',
            willChange: 'transform', opacity: '1', filter: 'drop-shadow(0 3px 8px rgba(0,0,0,0.35))',
          });
          host.appendChild(cursor);
        }
        cursor.style.opacity = '1';
        requestAnimationFrame(() => {
          cursor.style.transform = `translate3d(${cx}px, ${cy}px, 0)`;
        });
      }

      if (rect && rect.width > 0 && rect.height > 0) {
        const box = document.createElement('div');
        Object.assign(box.style, {
          position: 'fixed', left: rect.x + 'px', top: rect.y + 'px',
          width: rect.width + 'px', height: rect.height + 'px',
          border: `2px solid ${accent}`, background: `${accent}22`,
          borderRadius: '5px', boxSizing: 'border-box',
          boxShadow: `0 0 0 3px ${accent}2e`, transition: 'opacity 250ms ease',
        });
        layer.appendChild(box);
      }

      if (withRipple) {
        for (const delay of [0, 120]) {
          const ring = document.createElement('div');
          Object.assign(ring.style, {
            position: 'fixed', left: (cx - 16) + 'px', top: (cy - 16) + 'px',
            width: '32px', height: '32px', borderRadius: '9999px',
            border: `2.5px solid ${accent}`, background: `${accent}28`,
            transform: 'scale(0.35)', opacity: '1',
            transition: 'transform 480ms cubic-bezier(0.2,0.8,0.2,1), opacity 480ms ease-out',
          });
          layer.appendChild(ring);
          setTimeout(() => {
            ring.style.transform = 'scale(2.1)';
            ring.style.opacity = '0';
          }, delay + 16);
        }
      }
      if (label) {
        const pill = document.createElement('div');
        pill.textContent = label;
        Object.assign(pill.style, {
          position: 'fixed',
          left: Math.max(8, Math.min(window.innerWidth - 220, (rect ? rect.x : cx))) + 'px',
          top: Math.max(8, (rect && rect.y > 32 ? rect.y - 28 : Math.min(window.innerHeight - 32, cy + 16))) + 'px',
          background: '#0f172a', color: '#f8fafc', fontSize: '11.5px', fontWeight: '500',
          padding: '3px 10px', borderRadius: '9999px', border: `1px solid ${accent}`,
          boxShadow: '0 6px 18px rgba(0,0,0,0.38)', whiteSpace: 'nowrap',
        });
        layer.appendChild(pill);
      }
      if (visTimer) clearTimeout(visTimer);
      visTimer = setTimeout(() => {
        if (layer) layer.innerHTML = '';
        const cursor = document.getElementById('__astmora_ai_cursor');
        if (cursor) cursor.style.opacity = '0';
      }, 2400);
    } catch (_) {}
  };

  // 6. Agent Action Executor inside Native WebView
  const buildSnapshot = () => {
    const nodes = Array.from(document.querySelectorAll('a[href], button, input, textarea, select, [role="button"], [role="link"], [onclick]'));
    const interactive = [];
    for (const el of nodes) {
      if (interactive.length >= 60) break;
      const r = el.getBoundingClientRect();
      if (r.width < 4 || r.height < 4) continue;
      if (r.bottom < 0 || r.top > window.innerHeight + 600) continue;
      const text = (el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.getAttribute('title') || '').trim().replace(/\s+/g, ' ').slice(0, 80);
      if (!text && !['INPUT', 'TEXTAREA', 'SELECT'].includes(el.tagName)) continue;
      interactive.push({
        tag: el.tagName.toLowerCase(),
        type: el.getAttribute('type') || undefined,
        text,
        href: el.getAttribute('href') || undefined,
        selector: buildSelector(el),
        x: Math.round(r.left + r.width / 2),
        y: Math.round(r.top + r.height / 2),
        w: Math.round(r.width),
        h: Math.round(r.height),
      });
    }
    const textExcerpt = (document.body ? document.body.innerText : '').trim().replace(/\s+/g, ' ').slice(0, 2000);
    return {
      url: location.href,
      title: document.title || '',
      scrollY: Math.round(window.scrollY),
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      interactive,
      textExcerpt,
    };
  };

  const resolveEl = (params) => {
    if (params && params.selector) {
      const el = querySelectorDeep(params.selector);
      if (el && typeof el.scrollIntoView === 'function') {
        el.scrollIntoView({ block: 'center', inline: 'center' });
      }
      return el;
    }
    if (params && typeof params.x === 'number' && typeof params.y === 'number') {
      return deepElementFromPoint(params.x, params.y).el;
    }
    return null;
  };

  const performAction = async (reqId, action, params = {}) => {
    try {
      let result = {};
      if (action === 'snapshot') {
        result = buildSnapshot();
      } else if (action === 'inspect') {
        const el = resolveEl(params);
        if (!el) throw new Error('未找到目标元素');
        const info = inspectEl(el);
        showVisualOverlay(info.rect, `Agent 观察 <${info.tag}>`, '#8b5cf6', false);
        result = { ok: true, element: info };
      } else if (action === 'click') {
        const el = resolveEl(params);
        if (!el) throw new Error('未找到可点击的目标元素');
        const r = el.getBoundingClientRect();
        const rect = { x: Math.round(r.left), y: Math.round(r.top), width: Math.round(r.width), height: Math.round(r.height) };
        const isRemote = params.remote === true;
        showVisualOverlay(rect, isRemote ? `远程点击 <${el.tagName.toLowerCase()}>` : `Agent 点击 <${el.tagName.toLowerCase()}>`, isRemote ? '#3b82f6' : '#8b5cf6', true);
        const cx = typeof params.x === 'number' ? params.x : (r.left + r.width / 2);
        const cy = typeof params.y === 'number' ? params.y : (r.top + r.height / 2);
        if (typeof el.focus === 'function') el.focus();
        el.dispatchEvent(new MouseEvent('mouseover', { bubbles: true, clientX: cx, clientY: cy }));
        el.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, clientX: cx, clientY: cy }));
        el.dispatchEvent(new MouseEvent('mouseup', { bubbles: true, clientX: cx, clientY: cy }));
        if (typeof el.click === 'function') el.click();
        result = { ok: true, x: Math.round(cx), y: Math.round(cy), tag: el.tagName.toLowerCase() };
      } else if (action === 'type') {
        const el = params.selector ? resolveEl(params) : document.activeElement;
        if (!el) throw new Error('未找到输入框元素');
        if (typeof el.focus === 'function') el.focus();
        const r = el.getBoundingClientRect();
        const rect = { x: Math.round(r.left), y: Math.round(r.top), width: Math.round(r.width), height: Math.round(r.height) };
        const text = String(params.text || '');
        const isRemote = params.remote === true;
        showVisualOverlay(rect, isRemote ? `远程输入「${text.slice(0, 16)}」` : `Agent 输入「${text.slice(0, 16)}」`, isRemote ? '#3b82f6' : '#8b5cf6', false);
        if ('value' in el) {
          const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
          const desc = Object.getOwnPropertyDescriptor(proto, 'value');
          const nextVal = params.clear ? text : (String(el.value || '') + text);
          if (desc && desc.set) desc.set.call(el, nextVal);
          else el.value = nextVal;
          el.dispatchEvent(new Event('input', { bubbles: true }));
          el.dispatchEvent(new Event('change', { bubbles: true }));
        } else if (el.isContentEditable) {
          if (params.clear) el.textContent = '';
          el.textContent = (el.textContent || '') + text;
          el.dispatchEvent(new Event('input', { bubbles: true }));
        }
        if (params.submit) {
          el.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, bubbles: true }));
          el.dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', code: 'Enter', keyCode: 13, bubbles: true }));
          if (el.form && typeof el.form.requestSubmit === 'function') el.form.requestSubmit();
          else if (el.form && typeof el.form.submit === 'function') el.form.submit();
        }
        result = { ok: true, typed_chars: text.length };
      } else if (action === 'key') {
        const raw = String(params.key || '');
        const keyMap = { enter: 'Enter', escape: 'Escape', tab: 'Tab', backspace: 'Backspace', up: 'ArrowUp', down: 'ArrowDown', left: 'ArrowLeft', right: 'ArrowRight' };
        const key = keyMap[raw.toLowerCase()] || raw;
        const target = document.activeElement || document.body;
        target.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }));
        target.dispatchEvent(new KeyboardEvent('keyup', { key, bubbles: true }));
        if (params.remote !== true) {
          showVisualOverlay(null, `Agent 按键 ${key}`, '#8b5cf6', false);
        }
        result = { ok: true, key };
      } else if (action === 'scroll') {
        const dx = Number(params.delta_x || 0);
        const dy = Number(params.delta_y ?? 420);
        const isRemote = params.remote === true;
        window.scrollBy({ left: dx, top: dy, behavior: isRemote ? 'auto' : 'smooth' });
        if (!isRemote) {
          showVisualOverlay(null, dy >= 0 ? 'Agent 向下滚动' : 'Agent 向上滚动', '#8b5cf6', false);
        }
        result = { ok: true, delta_x: dx, delta_y: dy };
      } else if (action === 'pick_selector') {
        const el = resolveEl(params);
        if (!el) throw new Error('未找到父级元素');
        const info = inspectEl(el);
        showVisualOverlay(info.rect, `已拾取 <${info.tag}>`, '#3b82f6', false);
        post({ type: 'picked', element: info });
        result = { ok: true, element: info };
      } else if (action === 'wait_for') {
        const sel = String(params.selector || '').trim();
        const txt = String(params.text || '').trim();
        const u = String(params.url_contains || '').trim();
        const timeoutMs = Math.max(200, Math.min(15000, Number(params.timeout_ms || 5000)));
        const deadline = Date.now() + timeoutMs;
        let matched = false;
        while (Date.now() <= deadline) {
          const urlOk = !u || location.href.includes(u);
          const txtOk = !txt || Boolean(document.body && document.body.innerText && document.body.innerText.includes(txt));
          let selOk = !sel;
          if (sel) {
            const el = querySelectorDeep(sel);
            if (el) {
              const b = el.getBoundingClientRect();
              selOk = b.width > 0 && b.height > 0;
            }
          }
          if (urlOk && txtOk && selOk) { matched = true; break; }
          await new Promise((r) => setTimeout(r, 150));
        }
        if (!matched) throw new Error(`wait_for timed out after ${timeoutMs}ms`);
        result = { ok: true, matched: true, url: location.href, title: document.title || '' };
      } else if (action === 'eval') {
        const val = await Promise.resolve((0, eval)(String(params.expression || 'null')));
        result = { ok: true, value: val === undefined ? null : val };
      } else {
        throw new Error('unsupported native action: ' + action);
      }
      post({ type: 'action_result', reqId, ok: true, result });
    } catch (err) {
      post({ type: 'action_result', reqId, ok: false, error: String(err && err.message ? err.message : err) });
    }
  };

  window.__astmoraPanel = { setPickMode, performAction, showVisualOverlay };
})();"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_addresses_are_http_without_credentials() {
        assert!(parse_site("https://www.baidu.com/").is_ok());
        assert!(parse_site("http://example.com/a?b=1").is_ok());
        assert!(parse_site("javascript:alert(1)").is_err());
        assert!(parse_site("https://user:pass@example.com/").is_err());
        assert!(parse_site("file:///etc/passwd").is_err());
        assert!(parse_site("http://").is_err());
        assert!(parse_site("https://").is_err());
        let mut long = String::from("https://example.com/");
        long.push_str(&"a".repeat(2000));
        assert!(parse_site(&long).is_err());
    }

    #[test]
    fn tab_labels_stay_narrow() {
        assert_eq!(tab_label("t1").unwrap(), "panel-t1");
        assert_eq!(tab_label("a12").unwrap(), "panel-a12");
        assert!(tab_label("main").is_err());
        assert!(tab_label("t").is_err());
        assert!(tab_label("a").is_err());
        assert!(tab_label("t123456789").is_err());
        assert!(tab_label("t1a").is_err());
        assert!(serde_json::from_str::<PanelAction>("\"launch_process\"").is_err());
    }

    #[test]
    fn scoped_tab_labels_isolate_agents_and_roundtrip() {
        assert_eq!(scoped_tab_label(None, "t1").unwrap(), "panel-t1");
        assert_eq!(
            scoped_tab_label(Some("intelligence-hub"), "t1").unwrap(),
            "panel-t1"
        );
        assert_eq!(
            scoped_tab_label(Some("proj-astmora"), "t1").unwrap(),
            "panel-proj-astmora__t1"
        );
        assert_eq!(
            scoped_tab_label(Some("product-experience-officer"), "t2").unwrap(),
            "panel-product-experience-officer__t2"
        );
        // Double underscores / traversal chars collapse so delimiter parsing stays unambiguous.
        let tricky = scoped_tab_label(Some("../evil__agent"), "t3").unwrap();
        assert_eq!(tricky, "panel-evil_agent__t3");
        assert_eq!(
            parse_scoped_label(&tricky),
            (Some("evil_agent".to_owned()), "t3".to_owned())
        );
        assert_eq!(parse_scoped_label("panel-t1"), (None, "t1".to_owned()));
    }

    #[test]
    fn bounds_stay_inside_the_window() {
        let fitted = fit_bounds(
            1000.0,
            800.0,
            PanelBounds {
                x: 40.0,
                y: 50.0,
                width: 900.0,
                height: 700.0,
                viewport_width: None,
                viewport_height: None,
            },
        )
        .unwrap();
        assert_eq!(
            (fitted.x, fitted.y, fitted.width, fitted.height),
            (40.0, 50.0, 900.0, 700.0)
        );
        let clamped = fit_bounds(
            1000.0,
            800.0,
            PanelBounds {
                x: -20.0,
                y: 900.0,
                width: 5000.0,
                height: 100.0,
                viewport_width: None,
                viewport_height: None,
            },
        )
        .unwrap();
        assert_eq!(clamped.x, 0.0);
        assert!(clamped.x + clamped.width <= 1000.0);
        assert!(clamped.y + clamped.height <= 800.0);
        assert_eq!(clamped.height, 100.0);
        assert!(
            fit_bounds(
                1000.0,
                800.0,
                PanelBounds {
                    x: 0.0,
                    y: 0.0,
                    width: 1.0,
                    height: 100.0,
                    viewport_width: None,
                    viewport_height: None,
                },
            )
            .is_none()
        );
        assert!(
            fit_bounds(
                1000.0,
                800.0,
                PanelBounds {
                    x: f64::NAN,
                    y: 0.0,
                    width: 100.0,
                    height: 100.0,
                    viewport_width: None,
                    viewport_height: None,
                },
            )
            .is_none()
        );
    }

    #[test]
    fn missing_view_is_never_reported_as_success() {
        // Tracked tab whose view vanished (readiness race / eviction) -> retryable.
        let racing = missing_view_error(PanelAction::Back, "panel-t1", true, WEBVIEW_READY_ATTEMPTS);
        assert_eq!(racing.code, PanelErrorCode::WebviewNotReady);
        assert_eq!(racing.action, "back");
        assert_eq!(racing.label, "panel-t1");
        assert_eq!(racing.attempts, WEBVIEW_READY_ATTEMPTS);

        // Neither view nor lifecycle record -> the tab is really gone.
        let gone = missing_view_error(PanelAction::Close, "panel-t2", false, WEBVIEW_READY_ATTEMPTS);
        assert_eq!(gone.code, PanelErrorCode::TabGone);
        assert_eq!(gone.action, "close");

        for error in [racing, gone] {
            let value = error.to_value();
            assert_eq!(value.get("ok"), Some(&Value::Bool(false)));
            let code = value.get("code").and_then(Value::as_str).unwrap_or_default();
            assert!(matches!(code, "webview_not_ready" | "tab_gone"));
            assert!(value
                .get("hint")
                .and_then(Value::as_str)
                .is_some_and(|hint| !hint.is_empty()));
            assert!(value.get("label").and_then(Value::as_str).is_some());
        }
    }

    #[test]
    fn panel_error_detail_and_action_names_are_stable() {
        let error = PanelError::new(
            PanelErrorCode::WebviewNotReady,
            PanelAction::Navigate,
            "panel-t3",
            "标签页视图重建失败，请重试",
        )
        .with_attempts(1)
        .with_detail("boom");
        let value = error.to_value();
        assert_eq!(value.get("ok"), Some(&Value::Bool(false)));
        assert_eq!(value.get("code").and_then(Value::as_str), Some("webview_not_ready"));
        assert_eq!(value.get("action").and_then(Value::as_str), Some("navigate"));
        assert_eq!(value.get("detail").and_then(Value::as_str), Some("boom"));
        assert_eq!(panel_action_name(PanelAction::PickStart), "pick_start");
        assert_eq!(panel_action_name(PanelAction::AgentAction), "agent_action");
    }

    #[test]
    fn tab_closed_reasons_and_event_payload_are_stable() {
        assert_eq!(TAB_CLOSED_EVENT, "panel-browser:tab_closed");
        let event = PanelTabClosedEvent {
            agent_id: Some("proj-astmora".to_owned()),
            tab_id: "t2".to_owned(),
            label: "panel-proj-astmora__t2".to_owned(),
            url: "https://example.com/".to_owned(),
            reason: PanelTabClosedReason::EvictedOverLimit,
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(
            value.get("agentId").and_then(Value::as_str),
            Some("proj-astmora")
        );
        assert_eq!(value.get("tabId").and_then(Value::as_str), Some("t2"));
        assert_eq!(
            value.get("label").and_then(Value::as_str),
            Some("panel-proj-astmora__t2")
        );
        assert_eq!(
            value.get("url").and_then(Value::as_str),
            Some("https://example.com/")
        );
        assert_eq!(
            value.get("reason").and_then(Value::as_str),
            Some("evicted_over_limit")
        );

        let unscoped = PanelTabClosedEvent {
            agent_id: None,
            tab_id: "t1".to_owned(),
            label: "panel-t1".to_owned(),
            url: String::new(),
            reason: PanelTabClosedReason::UserClose,
        };
        let value = serde_json::to_value(&unscoped).unwrap();
        assert!(value.get("agentId").is_none());
        assert_eq!(
            value.get("reason").and_then(Value::as_str),
            Some("user_close")
        );
        assert_eq!(
            serde_json::to_value(PanelTabClosedReason::IdleReclaim).unwrap(),
            json!("idle_reclaim")
        );
    }

    #[test]
    fn eviction_plan_enforces_the_cap_at_open_time_and_never_evicts_keep() {
        let base = Instant::now();
        let tab = |label: &str, age: u64| (label.to_owned(), base - Duration::from_secs(age));
        // Opening the 5th tab (cap 4): the pending view counts, the oldest tab hibernates.
        let alive = vec![
            tab("panel-t1", 400),
            tab("panel-t2", 300),
            tab("panel-t3", 200),
            tab("panel-t4", 100),
        ];
        assert_eq!(
            eviction_plan(alive.clone(), "panel-t5", 4, true),
            vec!["panel-t1".to_owned()]
        );
        // 4 alive, nothing pending: the cap is satisfied, nobody is evicted.
        assert!(eviction_plan(alive, "panel-t1", 4, false).is_empty());
        // The keep tab is never selected even when it is the oldest.
        let keep_oldest = vec![
            tab("panel-t1", 500),
            tab("panel-t2", 30),
            tab("panel-t3", 20),
            tab("panel-t4", 10),
        ];
        assert_eq!(
            eviction_plan(keep_oldest, "panel-t1", 4, true),
            vec!["panel-t2".to_owned()]
        );
        // Debug cap 2: opening the 3rd evicts exactly the oldest one.
        let two = vec![tab("panel-t1", 90), tab("panel-t2", 10)];
        assert_eq!(
            eviction_plan(two, "panel-t3", 2, true),
            vec!["panel-t1".to_owned()]
        );
        // Cap already exceeded with no pending view: evict down to the cap.
        let five = vec![
            tab("panel-t1", 500),
            tab("panel-t2", 400),
            tab("panel-t3", 300),
            tab("panel-t4", 200),
            tab("panel-t5", 100),
        ];
        assert_eq!(
            eviction_plan(five, "panel-t5", 4, false),
            vec!["panel-t1".to_owned()]
        );
    }

    #[test]
    fn expired_hidden_tabs_only_selects_ttl_elapsed_hidden_tabs() {
        let now = Instant::now();
        let mut map = HashMap::new();
        map.insert(
            "panel-t1".to_owned(),
            TabLifecycle {
                last_used: now,
                hidden_since: Some(now - Duration::from_secs(301)),
                last_margins: None,
                last_url: Some("https://a.example/".to_owned()),
            },
        );
        map.insert(
            "panel-t2".to_owned(),
            TabLifecycle {
                last_used: now,
                hidden_since: Some(now - Duration::from_secs(299)),
                last_margins: None,
                last_url: None,
            },
        );
        map.insert(
            "panel-t3".to_owned(),
            TabLifecycle {
                last_used: now,
                hidden_since: None,
                last_margins: None,
                last_url: None,
            },
        );
        let expired = expired_hidden_tabs(&map, now, Duration::from_secs(300));
        assert_eq!(expired, vec!["panel-t1".to_owned()]);
        // TTL 0 (debug harness): every hidden tab is reclaimable, active tabs never.
        let all_hidden = expired_hidden_tabs(&map, now, Duration::from_secs(0));
        assert!(all_hidden.contains(&"panel-t1".to_owned()));
        assert!(all_hidden.contains(&"panel-t2".to_owned()));
        assert!(!all_hidden.contains(&"panel-t3".to_owned()));
    }

    #[test]
    fn only_the_workbench_page_may_call() {
        assert!(workbench_caller(
            "main",
            &"http://localhost:3000/".parse().unwrap()
        ));
        assert!(workbench_caller(
            "main",
            &"http://localhost:3000/#/panel".parse().unwrap()
        ));
        assert!(workbench_caller(
            "main",
            &"http://localhost:3000/?agent=programmer&window="
                .parse()
                .unwrap()
        ));
        assert!(workbench_caller(
            "main",
            &"http://localhost:3000/?agent=mall-programmer&window=&file=agents%2Fmall-programmer%2Fsrc%2Fapp.mjs"
                .parse()
                .unwrap()
        ));
        assert!(workbench_caller(
            "main",
            &"http://localhost:3000/files?path=agents".parse().unwrap()
        ));
        assert!(!workbench_caller(
            "panel-t1",
            &"http://localhost:3000/".parse().unwrap()
        ));
        assert!(!workbench_caller(
            "main",
            &"https://www.baidu.com/".parse().unwrap()
        ));
        assert!(workbench_caller(
            "main",
            &"http://127.0.0.1:3000/board".parse().unwrap()
        ));
        assert!(workbench_caller(
            "main",
            &"http://127.0.0.1:3000/apps?group=grp-common".parse().unwrap()
        ));
        assert!(workbench_caller(
            "main",
            &"http://tauri.localhost/apps".parse().unwrap()
        ));
        assert!(workbench_caller(
            "main",
            &"http://tauri.localhost/".parse().unwrap()
        ));
        assert!(!workbench_caller(
            "main",
            &"http://evil.example:3000/".parse().unwrap()
        ));
        assert!(!workbench_caller(
            "main",
            &"http://localhost:3000/?next=https://evil.example"
                .parse()
                .unwrap()
        ));
    }
}
