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
#[cfg(target_os = "linux")]
const SCRIPT_HANDLER_NAME: &str = "__astmora_panel";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PanelNavigatedEvent {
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
    tab_id: String,
    #[serde(rename = "type")]
    kind: String,
    payload: Value,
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

    fn update_margins(&self, label: &str, margins: (i32, i32, i32, i32)) -> bool {
        if let Ok(mut map) = self.lifecycle.lock() {
            let entry = map.entry(label.to_owned()).or_insert(TabLifecycle {
                last_used: Instant::now(),
                hidden_since: None,
                last_margins: None,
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

    fn evict_excess_hidden(&self, app: &AppHandle, keep_label: &str) {
        let alive: Vec<String> = app
            .webviews()
            .into_keys()
            .filter(|label| label.starts_with(PREFIX))
            .collect();
        if alive.len() <= MAX_ALIVE_WEBVIEWS {
            return;
        }
        let mut candidates: Vec<(String, Instant)> = {
            let map = self.lifecycle.lock().ok();
            alive
                .into_iter()
                .filter(|label| label != keep_label)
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
        candidates.sort_by_key(|(_, ts)| *ts);
        let to_close = candidates.len().saturating_sub(MAX_ALIVE_WEBVIEWS.saturating_sub(1));
        for (label, _) in candidates.into_iter().take(to_close) {
            if let Some(view) = app.get_webview(&label) {
                let _ = view.close();
            }
            self.remove_tab(&label);
        }
    }

    fn sweep_idle_hidden(&self, app: &AppHandle) {
        let now = Instant::now();
        let expired: Vec<String> = {
            let Ok(map) = self.lifecycle.lock() else {
                return;
            };
            map.iter()
                .filter_map(|(label, meta)| {
                    meta.hidden_since
                        .filter(|since| now.duration_since(*since) >= HIDDEN_IDLE_TTL)
                        .map(|_| label.clone())
                })
                .collect()
        };
        for label in expired {
            if let Some(view) = app.get_webview(&label) {
                let _ = view.close();
            }
            self.remove_tab(&label);
        }
    }
}

/// Spawns a low-frequency background task that reclaims hidden child WebViews idle for >5 min.
/// Frontend tab metadata (URL/title) stays intact and transparently restores on tab re-selection.
pub fn start_idle_reaper(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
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
    if !matches!(url.port(), Some(3000) | Some(3012)) {
        return false;
    }
    host == "localhost"
        || host == "127.0.0.1"
        || host.starts_with("10.")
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
fn attach_native_bridge(app: &AppHandle, view: &Webview, tab_id: &str) {
    use webkit2gtk::{LoadEvent, SettingsExt, UserContentManagerExt, WebViewExt};

    let app_handle = app.clone();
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
        let t_title = tab_owned.clone();
        wv.connect_title_notify(move |web| {
            let url = web.uri().map(|u| u.to_string()).unwrap_or_default();
            let title = web.title().map(|t| t.to_string()).filter(|t| !t.is_empty());
            if !url.is_empty() {
                let _ = h_title.emit_to(
                    "main",
                    "panel-browser:navigated",
                    PanelNavigatedEvent {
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
        let t_uri = tab_owned.clone();
        wv.connect_uri_notify(move |web| {
            let url = web.uri().map(|u| u.to_string()).unwrap_or_default();
            let title = web.title().map(|t| t.to_string()).filter(|t| !t.is_empty());
            if !url.is_empty() {
                let _ = h_uri.emit_to(
                    "main",
                    "panel-browser:navigated",
                    PanelNavigatedEvent {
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
        let t_prog = tab_owned.clone();
        wv.connect_estimated_load_progress_notify(move |web| {
            let progress = web.estimated_load_progress().clamp(0.0, 1.0);
            let loading = progress < 0.999;
            let _ = h_prog.emit_to(
                "main",
                "panel-browser:load",
                PanelLoadEvent {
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
                    tab_id: tab.clone(),
                    kind,
                    payload: parsed,
                },
            );
        });
    });
}

#[cfg(not(target_os = "linux"))]
fn attach_native_bridge(_app: &AppHandle, _view: &Webview, _tab_id: &str) {}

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
    let tab_id = label.strip_prefix(PREFIX).unwrap_or(label).to_string();
    let app_for_nav = app.clone();
    let tab_for_nav = tab_id.clone();
    let app_for_load = app.clone();
    let tab_for_load = tab_id.clone();
    let app_handle = app.clone();
    let tab_for_new = tab_id.clone();
    let builder = WebviewBuilder::new(label, WebviewUrl::External(url))
        .initialization_script(NATIVE_BRIDGE_JS)
        .on_navigation(move |next| {
            if !public_site(next) {
                return false;
            }
            let _ = app_for_nav.emit_to(
                "main",
                "panel-browser:navigated",
                PanelNavigatedEvent {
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
                let tab_emit = tab_for_new.clone();
                let url_str = next.to_string();
                let _ = app_handle.run_on_main_thread(move || {
                    let _ = handle.emit_to(
                        "main",
                        "panel-browser:new_tab",
                        PanelNavigatedEvent {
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
    let view = main
        .add_child(
            builder,
            LogicalPosition::new(bounds.x, bounds.y),
            LogicalSize::new(bounds.width, bounds.height),
        )
        .map_err(|error| error.to_string())?;
    attach_native_bridge(app, &view, &tab_id);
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
            let label = tab_label(tab_id.as_deref().unwrap_or(""))?;
            if let Some(view) = app.get_webview(&label) {
                view.close().map_err(|error| error.to_string())?;
            }
            state.remove_tab(&label);
            Ok(json!({ "ok": true }))
        }
        PanelAction::Place => {
            place(&app, tab_id.as_deref().unwrap_or(""), bounds)?;
            Ok(json!({ "ok": true }))
        }
        PanelAction::Show => {
            let label = tab_label(tab_id.as_deref().unwrap_or(""))?;
            let target = parse_site(url.as_deref().unwrap_or(""))?;
            let raw = bounds.ok_or("位置无效")?;
            let Some(main) = app.get_window("main") else {
                return Err("没有主窗口".into());
            };
            let (bounds, win_size) = fitted(&main, raw)?;
            if let Some(view) = app.get_webview(&label) {
                apply_bounds(&app, &main, &view, bounds, win_size, true)?;
                set_webview_muted(&view, false);
                view.show().map_err(|error| error.to_string())?;
                let _ = view.set_focus();
                state.mark_active(&label);
            } else {
                open_site(&app, &main, &state, &label, target, bounds, win_size)?;
            }
            hide_others(&app, &state, &label);
            Ok(json!({ "ok": true }))
        }
        PanelAction::Navigate => {
            let label = tab_label(tab_id.as_deref().unwrap_or(""))?;
            let target = parse_site(url.as_deref().unwrap_or(""))?;
            let raw = bounds.ok_or("位置无效")?;
            let Some(main) = app.get_window("main") else {
                return Err("没有主窗口".into());
            };
            let (bounds, win_size) = fitted(&main, raw)?;
            if let Some(view) = app.get_webview(&label) {
                view.navigate(target).map_err(|error| error.to_string())?;
                apply_bounds(&app, &main, &view, bounds, win_size, true)?;
                set_webview_muted(&view, false);
                view.show().map_err(|error| error.to_string())?;
                let _ = view.set_focus();
                state.mark_active(&label);
            } else {
                open_site(&app, &main, &state, &label, target, bounds, win_size)?;
            }
            hide_others(&app, &state, &label);
            Ok(json!({ "ok": true }))
        }
        PanelAction::Reload | PanelAction::Stop | PanelAction::Back | PanelAction::Forward => {
            let label = tab_label(tab_id.as_deref().unwrap_or(""))?;
            if let Some(view) = app.get_webview(&label) {
                native_nav_cmd(&view, action)?;
            }
            Ok(json!({ "ok": true }))
        }
        PanelAction::Zoom => {
            let label = tab_label(tab_id.as_deref().unwrap_or(""))?;
            let scale = zoom.unwrap_or(1.0).clamp(0.5, 2.5);
            if let Some(view) = app.get_webview(&label) {
                view.set_zoom(scale).map_err(|error| error.to_string())?;
            }
            Ok(json!({ "ok": true, "zoom": scale }))
        }
        PanelAction::PickStart | PanelAction::PickStop => {
            let label = tab_label(tab_id.as_deref().unwrap_or(""))?;
            let enabled = matches!(action, PanelAction::PickStart);
            if let Some(view) = app.get_webview(&label) {
                let js = format!(
                    "window.__astmoraPanel && window.__astmoraPanel.setPickMode({enabled});"
                );
                view.eval(&js).map_err(|error| error.to_string())?;
                if enabled {
                    let _ = view.set_focus();
                }
            }
            Ok(json!({ "ok": true }))
        }
        PanelAction::Snapshot => {
            let label = tab_label(tab_id.as_deref().unwrap_or(""))?;
            let Some(view) = app.get_webview(&label) else {
                return Err("当前没有打开的原生浏览器视图".into());
            };
            capture_native_snapshot(&view).await
        }
        PanelAction::AgentAction => {
            let label = tab_label(tab_id.as_deref().unwrap_or(""))?;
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

fn place(app: &AppHandle, tab_id: &str, bounds: Option<PanelBounds>) -> Result<(), String> {
    let label = tab_label(tab_id)?;
    let raw = bounds.ok_or("位置无效")?;
    let Some(main) = app.get_window("main") else {
        return Err("没有主窗口".into());
    };
    let (bounds, win_size) = fitted(&main, raw)?;
    if let Some(view) = app.get_webview(&label) {
        apply_bounds(app, &main, &view, bounds, win_size, false)?;
    }
    Ok(())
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
  for (const level of ['error', 'warn', 'log', 'info']) {
    const orig = console[level];
    if (typeof orig !== 'function') continue;
    console[level] = function(...args) {
      try {
        post({
          type: 'console',
          entry: {
            ts_ms: Date.now(),
            level: level === 'warn' ? 'warning' : level,
            text: args.map(fmtArg).join(' ').slice(0, 800),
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
