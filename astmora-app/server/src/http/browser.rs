use std::{
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    body::{Body, Bytes},
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Extension, Path as AxumPath, Query, Request, State,
    },
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, Notify};

use crate::{
    browser::{
        BackendMode, BrowserLeaseMode, BrowserManager, ControlMode, PolicyMode, StreamEvent,
    },
    mesh::MeshPeerContext,
};

use super::{ApiError, AppState};

const MAX_STATIC_PREVIEW_BYTES: u64 = 32 * 1024 * 1024;
const MAX_PROXY_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const PREVIEW_PROXY_HOP_HEADER: &str = "x-astmora-preview-proxy";
const BROWSER_WS_PING_INTERVAL: Duration = Duration::from_secs(15);
const BROWSER_WS_SEND_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Default, Deserialize)]
pub struct AgentBrowserQuery {
    #[serde(default)]
    pub agent_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct BrowserStreamQuery {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub quality: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct OpenBrowserBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub new_tab: bool,
}

#[derive(Debug, Deserialize)]
pub struct NavigateBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    pub action: String,
    #[serde(default)]
    pub tab_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ResizeBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    pub width: u32,
    pub height: u32,
    #[serde(default = "default_dpr")]
    pub dpr: f64,
    #[serde(default)]
    pub mobile: bool,
    #[serde(default)]
    pub tab_id: Option<String>,
}

fn default_dpr() -> f64 {
    1.0
}

#[derive(Debug, Default, Deserialize)]
pub struct InspectBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub tab_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct LogsQuery {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub clear: bool,
}

#[derive(Debug, Deserialize)]
pub struct ControlBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    pub mode: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Deserialize)]
pub struct BackendBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    pub mode: String,
    #[serde(default)]
    pub cdp_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PolicyBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    pub mode: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct CaptureContextBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub include_screenshot: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct LeaseListQuery {
    #[serde(default)]
    pub source_profile: Option<String>,
    #[serde(default)]
    pub grantee_agent_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct GrantLeaseBody {
    pub grantee_agent_id: String,
    #[serde(default)]
    pub source_profile: Option<String>,
    #[serde(default)]
    pub target_tab_id: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
    #[serde(default)]
    pub require_high_risk_approval: Option<bool>,
    #[serde(default)]
    pub tab_title: Option<String>,
    #[serde(default)]
    pub tab_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ResolveApprovalBody {
    pub approved: bool,
}

/// `GET /api/browser/profiles`
pub async fn list_browser_profiles(Extension(browser): Extension<BrowserManager>) -> Json<Value> {
    Json(browser.list_profiles())
}

/// `GET /api/browser/state`
pub async fn get_browser_state(
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<AgentBrowserQuery>,
) -> Json<Value> {
    let browser = browser.for_agent(query.agent_id.as_deref());
    Json(browser.state_snapshot())
}

/// `POST /api/browser/open`
pub async fn open_browser_url(
    State(state): State<AppState>,
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<AgentBrowserQuery>,
    Json(body): Json<OpenBrowserBody>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(query.agent_id.as_deref().or(body.agent_id.as_deref()));
    let raw_path = body
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_url = body.url.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let local_candidate = raw_path.or_else(|| {
        raw_url.and_then(|u| {
            if let Some(stripped) = u.strip_prefix("file://") {
                Some(stripped)
            } else if u.starts_with('/') && !u.starts_with("/api/") {
                Some(u)
            } else {
                None
            }
        })
    });

    let target_url = if let Some(p_raw) = local_candidate {
        let resolved = resolve_allowed_preview_file(&state, p_raw)?;
        let abs_str = resolved.to_string_lossy().replace('\\', "/");
        let encoded = abs_str
            .trim_start_matches('/')
            .split('/')
            .map(encode_uri_segment)
            .collect::<Vec<_>>()
            .join("/");
        format!("{}/api/preview/fs/{encoded}", browser.server_origin())
    } else if let Some(u_raw) = raw_url {
        if u_raw.starts_with("/api/preview/") {
            browser.resolve_for_chromium(u_raw)
        } else {
            normalize_web_url(u_raw).ok_or_else(|| {
                ApiError::new(StatusCode::BAD_REQUEST, "invalid browser url or path")
            })?
        }
    } else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "missing `url` or `path`",
        ));
    };

    let (tab_id, final_url) = browser
        .open_url(&target_url, body.new_tab)
        .await
        .map_err(|e| {
            let status = if e.contains("未检测到本机 Chromium") {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::BAD_GATEWAY
            };
            ApiError::new(status, e)
        })?;

    Ok(Json(json!({
        "ok": true,
        "tab_id": tab_id,
        "url": final_url,
    })))
}

/// `POST /api/browser/tabs/{id}/activate`
pub async fn activate_browser_tab(
    Extension(browser): Extension<BrowserManager>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<AgentBrowserQuery>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(query.agent_id.as_deref());
    browser
        .activate_tab(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({ "ok": true, "tab_id": id })))
}

/// `DELETE /api/browser/tabs/{id}`
pub async fn close_browser_tab(
    Extension(browser): Extension<BrowserManager>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<AgentBrowserQuery>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(query.agent_id.as_deref());
    browser
        .close_tab(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "ok": true, "deleted": id })))
}

/// `POST /api/browser/navigate`
pub async fn navigate_browser(
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<AgentBrowserQuery>,
    Json(body): Json<NavigateBody>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(query.agent_id.as_deref().or(body.agent_id.as_deref()));
    browser
        .navigate(body.action.trim(), body.tab_id.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// `POST /api/browser/resize`
pub async fn resize_browser(
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<AgentBrowserQuery>,
    Json(body): Json<ResizeBody>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(query.agent_id.as_deref().or(body.agent_id.as_deref()));
    validate_viewport_resize(body.width, body.height, body.dpr)?;
    let vp = browser
        .resize(
            body.width,
            body.height,
            body.dpr,
            body.mobile,
            body.tab_id.as_deref(),
        )
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "ok": true, "viewport": vp })))
}

/// `POST /api/browser/inspect`
pub async fn inspect_browser_element(
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<AgentBrowserQuery>,
    Json(body): Json<InspectBody>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(query.agent_id.as_deref().or(body.agent_id.as_deref()));
    let selector = body
        .selector
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if selector.is_none() && (body.x.is_none() || body.y.is_none()) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "inspect requires `x` and `y` or `selector`",
        ));
    }
    let element = browser
        .inspect_element(body.x, body.y, selector, body.tab_id.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "ok": true, "element": element })))
}

/// `GET /api/browser/logs`
pub async fn get_browser_logs(
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<LogsQuery>,
) -> Json<Value> {
    let browser = browser.for_agent(query.agent_id.as_deref());
    Json(browser.get_logs(query.tab_id.as_deref(), query.clear))
}

/// `POST /api/browser/control`
pub async fn set_browser_control(
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<AgentBrowserQuery>,
    Json(body): Json<ControlBody>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(query.agent_id.as_deref().or(body.agent_id.as_deref()));
    let (mode, owner) = match body.mode.trim().to_ascii_lowercase().as_str() {
        "human" => (ControlMode::Human, "user"),
        // fb_996e7028b25c: `agent`/`hand_back_ai` is the USER-side lift of a browser takeover.
        "agent" | "hand_back_ai" => (ControlMode::Agent, ""),
        "human_requested" => (ControlMode::HumanRequested, "agent"),
        other => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("invalid control mode: {other}"),
            ));
        }
    };
    let control = browser.set_control_mode(mode, owner, body.reason.trim());
    Ok(Json(
        json!({ "ok": true, "agent_id": browser.agent_id(), "control": control }),
    ))
}

/// `POST /api/browser/backend`
pub async fn set_browser_backend(
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<AgentBrowserQuery>,
    Json(body): Json<BackendBody>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(query.agent_id.as_deref().or(body.agent_id.as_deref()));
    let mode = match body.mode.trim().to_ascii_lowercase().as_str() {
        "managed" => BackendMode::Managed,
        "external" => BackendMode::External,
        other => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("invalid backend mode: {other}"),
            ));
        }
    };
    let backend = browser
        .switch_backend(mode, body.cdp_url.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(
        json!({ "ok": true, "agent_id": browser.agent_id(), "backend": backend }),
    ))
}

/// `POST /api/browser/policy`
pub async fn set_browser_policy(
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<AgentBrowserQuery>,
    Json(body): Json<PolicyBody>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(query.agent_id.as_deref().or(body.agent_id.as_deref()));
    let Some(mode) = PolicyMode::parse(&body.mode) else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("invalid policy mode: {}", body.mode),
        ));
    };
    let saved = browser.set_policy_mode(mode);
    Ok(Json(
        json!({ "ok": true, "agent_id": browser.agent_id(), "policy": { "mode": saved } }),
    ))
}

/// `POST /api/browser/context`
pub async fn capture_browser_context(
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<AgentBrowserQuery>,
    Json(body): Json<CaptureContextBody>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(query.agent_id.as_deref().or(body.agent_id.as_deref()));
    let tab_id = body
        .tab_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let include_screenshot = body.include_screenshot.unwrap_or(true);
    let ctx = browser
        .capture_page_context(tab_id, include_screenshot)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(ctx))
}

/// `GET /api/browser/leases`
pub async fn list_browser_leases(
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<LeaseListQuery>,
) -> Json<Value> {
    let leases = browser.list_leases(
        query.source_profile.as_deref(),
        query.grantee_agent_id.as_deref(),
    );
    Json(json!({ "ok": true, "leases": leases }))
}

/// `POST /api/browser/leases`
pub async fn grant_browser_lease(
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<AgentBrowserQuery>,
    Json(body): Json<GrantLeaseBody>,
) -> Result<Json<Value>, ApiError> {
    let raw_mode = body.mode.as_deref().unwrap_or("read_only");
    let Some(mode) = BrowserLeaseMode::parse(raw_mode) else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("invalid lease mode: {raw_mode}"),
        ));
    };
    let source_profile = body.source_profile.as_deref().or(query.agent_id.as_deref());
    let lease = browser
        .grant_tab_lease(
            &body.grantee_agent_id,
            source_profile,
            body.target_tab_id,
            mode,
            body.ttl_secs.unwrap_or(600),
            body.require_high_risk_approval.unwrap_or(true),
            body.tab_title.unwrap_or_default(),
            body.tab_url.unwrap_or_default(),
        )
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "lease": lease })))
}

/// `DELETE /api/browser/leases/{id}`
pub async fn revoke_browser_lease(
    Extension(browser): Extension<BrowserManager>,
    AxumPath(id): AxumPath<String>,
) -> Json<Value> {
    let revoked = browser.revoke_lease(&id);
    Json(json!({
        "ok": true,
        "revoked": revoked.is_some(),
        "lease": revoked,
    }))
}

/// `POST /api/browser/approvals/{id}`
pub async fn resolve_browser_approval(
    Extension(browser): Extension<BrowserManager>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ResolveApprovalBody>,
) -> Result<Json<Value>, ApiError> {
    let event = browser
        .resolve_approval(&id, body.approved)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({ "ok": true, "action": event })))
}

/// 1-slot latest-frame-wins mailbox for WS binary screencast frames.
/// Slow/lagging network clients drop intermediate stale frames and always receive the newest frame.
#[derive(Clone, Default)]
struct LatestFrameMailbox {
    latest: Arc<Mutex<Option<Bytes>>>,
    notify: Arc<Notify>,
}

impl LatestFrameMailbox {
    fn store(&self, bytes: Bytes) {
        {
            let mut slot = self.latest.lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some(bytes);
        }
        self.notify.notify_one();
    }

    fn take(&self) -> Option<Bytes> {
        self.latest.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    async fn notified(&self) {
        self.notify.notified().await;
    }
}

/// `GET /api/browser/stream` (WebSocket)
/// Streams live JPEG/PNG screencast frames (binary, latest-frame-wins) + viewport/control/telemetry/resync metadata (JSON),
/// and forwards pointer/wheel/keyboard/resize input directly to Chromium CDP.
pub async fn browser_stream_ws(
    ws: WebSocketUpgrade,
    Extension(browser): Extension<BrowserManager>,
    mesh_peer: Option<Extension<MeshPeerContext>>,
    Query(query): Query<BrowserStreamQuery>,
) -> impl IntoResponse {
    let browser = browser.for_agent(query.agent_id.as_deref());
    let initial_format = query
        .format
        .or_else(|| mesh_peer.map(|_| "jpeg".to_owned()));
    let initial_quality = query.quality.or_else(|| {
        initial_format
            .as_deref()
            .filter(|f| f.eq_ignore_ascii_case("jpeg") || f.eq_ignore_ascii_case("jpg"))
            .map(|_| 78)
    });
    ws.on_upgrade(move |socket| {
        handle_browser_stream(socket, browser, initial_format, initial_quality)
    })
}

async fn handle_browser_stream(
    socket: WebSocket,
    browser: BrowserManager,
    initial_format: Option<String>,
    initial_quality: Option<u64>,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    // Control/metadata messages stay on an ordered bounded channel; binary video frames use a
    // zero-backlog 1-slot latest-frame mailbox so Wi-Fi/WAN backpressure never builds multi-frame lag.
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Message>(64);
    let mailbox = LatestFrameMailbox::default();
    let writer_closed = Arc::new(Notify::new());

    let writer_mailbox = mailbox.clone();
    let writer_browser = browser.clone();
    let writer_closed_tx = writer_closed.clone();
    let writer = tokio::spawn(async move {
        let mut ping_interval = tokio::time::interval(BROWSER_WS_PING_INTERVAL);
        ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ping_interval.tick().await;
        loop {
            let (next_msg, is_frame) = tokio::select! {
                biased;
                ctrl = ctrl_rx.recv() => {
                    match ctrl {
                        Some(m) => (m, false),
                        None => break,
                    }
                }
                _ = ping_interval.tick() => {
                    (Message::Ping(Bytes::new()), false)
                }
                _ = writer_mailbox.notified() => {
                    match writer_mailbox.take() {
                        Some(bytes) => (Message::Binary(bytes), true),
                        None => continue,
                    }
                }
            };
            let started = Instant::now();
            match tokio::time::timeout(BROWSER_WS_SEND_TIMEOUT, ws_tx.send(next_msg)).await {
                Ok(Ok(())) => {
                    if is_frame {
                        writer_browser
                            .note_stream_frame_sent(started.elapsed().as_millis() as u64);
                    }
                }
                Ok(Err(_)) | Err(_) => break,
            }
        }
        writer_closed_tx.notify_waiters();
    });

    browser.register_stream_subscriber();
    if initial_format.is_some() {
        browser.apply_client_stream_format(initial_format.as_deref(), initial_quality);
    }

    // Send initial snapshots immediately so canvas + badges hydrate in 0ms.
    let vp = browser.current_viewport();
    let _ = ctrl_tx
        .send(Message::Text(
            json!({
                "type": "viewport",
                "width": vp.width,
                "height": vp.height,
                "dpr": vp.dpr,
                "max_dpr": browser.max_screencast_dpr(),
                "target": vp.target,
            })
            .to_string()
            .into(),
        ))
        .await;
    let _ = ctrl_tx
        .send(Message::Text(
            json!({
                "type": "control",
                "control": browser.current_control(),
            })
            .to_string()
            .into(),
        ))
        .await;
    let _ = ctrl_tx
        .send(Message::Text(
            json!({
                "type": "telemetry",
                "telemetry": browser.current_telemetry(),
            })
            .to_string()
            .into(),
        ))
        .await;
    for ev in browser.pending_approvals_for_profile() {
        let _ = ctrl_tx
            .send(Message::Text(
                json!({ "type": "agent_action", "action": ev })
                    .to_string()
                    .into(),
            ))
            .await;
    }
    if let Some(frame) = browser.last_frame() {
        mailbox.store(frame);
    }

    let mut sub_rx = browser.subscribe_stream();
    if let Err(err) = browser.start_screencast_on_active().await {
        let _ = ctrl_tx
            .send(Message::Text(
                json!({ "type": "error", "message": err })
                    .to_string()
                    .into(),
            ))
            .await;
    }

    let fwd_ctrl = ctrl_tx.clone();
    let fwd_mailbox = mailbox.clone();
    let browser_for_fwd = browser.clone();
    let forwarder = tokio::spawn(async move {
        loop {
            match sub_rx.recv().await {
                Ok(StreamEvent::Frame(bytes)) => {
                    fwd_mailbox.store(bytes);
                }
                Ok(StreamEvent::Viewport(v)) => {
                    let txt = json!({
                        "type": "viewport",
                        "width": v.width,
                        "height": v.height,
                        "dpr": v.dpr,
                        "max_dpr": browser_for_fwd.max_screencast_dpr(),
                        "target": v.target,
                    })
                    .to_string();
                    if fwd_ctrl.send(Message::Text(txt.into())).await.is_err() {
                        break;
                    }
                }
                Ok(StreamEvent::Control(c)) => {
                    let txt = json!({ "type": "control", "control": c }).to_string();
                    if fwd_ctrl.send(Message::Text(txt.into())).await.is_err() {
                        break;
                    }
                }
                Ok(StreamEvent::Telemetry(t)) => {
                    let txt = json!({ "type": "telemetry", "telemetry": t }).to_string();
                    if fwd_ctrl.send(Message::Text(txt.into())).await.is_err() {
                        break;
                    }
                }
                Ok(StreamEvent::AgentAction(ev)) => {
                    let txt = json!({ "type": "agent_action", "action": ev }).to_string();
                    if fwd_ctrl.send(Message::Text(txt.into())).await.is_err() {
                        break;
                    }
                }
                Ok(StreamEvent::Resync) => {
                    if fwd_ctrl
                        .send(Message::Text(
                            json!({ "type": "resync" }).to_string().into(),
                        ))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(StreamEvent::AgentOpened { .. }) => {
                    if fwd_ctrl
                        .send(Message::Text(
                            json!({ "type": "resync" }).to_string().into(),
                        ))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(StreamEvent::Error(message)) => {
                    let txt = json!({ "type": "error", "message": message }).to_string();
                    if fwd_ctrl.send(Message::Text(txt.into())).await.is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    // Drop lagged frames cleanly; next newest frame will paint.
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    loop {
        let incoming = tokio::select! {
            _ = writer_closed.notified() => break,
            next = ws_rx.next() => match next {
                Some(Ok(msg)) => msg,
                Some(Err(_)) | None => break,
            },
        };
        match incoming {
            Message::Text(text) => {
                if let Ok(val) = serde_json::from_str::<Value>(text.as_str()) {
                    if let Err(err) = browser.dispatch_input(&val).await {
                        let _ = ctrl_tx
                            .send(Message::Text(
                                json!({ "type": "input_error", "message": err })
                                    .to_string()
                                    .into(),
                            ))
                            .await;
                    }
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    forwarder.abort();
    drop(ctrl_tx);
    let _ = writer.await;

    let remaining = browser.unregister_stream_subscriber();
    if remaining == 0 {
        browser.stop_screencast().await;
    }
}

/// `GET /api/browser/native-bridge` (WebSocket)
/// Bidirectional bridge connecting a Desktop Native WebView (`panel_browser.rs`) to `BrowserManager`
/// so Agent `browser_control` tools drive and visually highlight actions directly inside the user's
/// native WebView without launching headless Chromium.
pub async fn browser_native_bridge_ws(
    ws: WebSocketUpgrade,
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<AgentBrowserQuery>,
) -> impl IntoResponse {
    let browser = browser.for_agent(query.agent_id.as_deref());
    ws.on_upgrade(move |socket| handle_native_bridge(socket, browser))
}

async fn handle_native_bridge(socket: WebSocket, browser: BrowserManager) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let writer_closed = Arc::new(Notify::new());

    let writer_closed_tx = writer_closed.clone();
    let writer = tokio::spawn(async move {
        let mut ping_interval = tokio::time::interval(BROWSER_WS_PING_INTERVAL);
        ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ping_interval.tick().await;
        loop {
            let msg = tokio::select! {
                biased;
                text = out_rx.recv() => match text {
                    Some(t) => Message::Text(t.into()),
                    None => break,
                },
                _ = ping_interval.tick() => Message::Ping(Bytes::new()),
            };
            match tokio::time::timeout(BROWSER_WS_SEND_TIMEOUT, ws_tx.send(msg)).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) | Err(_) => break,
            }
        }
        writer_closed_tx.notify_waiters();
    });

    let bridge_id = browser.register_native_bridge(out_tx.clone());
    let _ = out_tx.send(
        json!({
            "type": "control",
            "control": browser.current_control(),
        })
        .to_string(),
    );
    let _ = out_tx.send(
        json!({
            "type": "policy",
            "policy": { "mode": browser.current_policy() },
        })
        .to_string(),
    );

    loop {
        let msg = tokio::select! {
            _ = writer_closed.notified() => break,
            next = ws_rx.next() => match next {
                Some(Ok(m)) => m,
                Some(Err(_)) | None => break,
            },
        };
        match msg {
            Message::Text(text) => {
                if let Ok(val) = serde_json::from_str::<Value>(text.as_str()) {
                    match val.get("type").and_then(Value::as_str).unwrap_or("") {
                        "state" => browser.update_native_bridge_state(bridge_id, val),
                        "viewport" => {
                            let w = val.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
                            let h = val.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
                            let dpr = val.get("dpr").and_then(Value::as_f64).unwrap_or(1.0);
                            let target = val
                                .get("target")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                            if w > 0 && h > 0 {
                                browser.update_native_bridge_viewport(bridge_id, w, h, dpr, target);
                            }
                        }
                        "result" => {
                            let req_id = val.get("req_id").and_then(Value::as_str).unwrap_or("");
                            let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
                            let result = val.get("result").cloned().unwrap_or_else(|| json!({}));
                            let error = val
                                .get("error")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                            browser
                                .resolve_native_bridge_result(bridge_id, req_id, ok, result, error);
                        }
                        _ => {}
                    }
                }
            }
            Message::Binary(bytes) => {
                browser.publish_native_bridge_frame(bridge_id, bytes);
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    browser.unregister_native_bridge(bridge_id);
    drop(out_tx);
    let _ = writer.await;
}

/// `GET /api/preview/fs/{*path}`
/// Safely serves static HTML/JS/CSS/image assets for local workspace & sibling projects
/// (consumed by managed Chromium as well as direct preview links).
pub async fn serve_preview_fs(
    State(state): State<AppState>,
    AxumPath(raw_path): AxumPath<String>,
) -> Result<Response, ApiError> {
    let decoded = percent_decode(&raw_path);
    if decoded.contains('\0') {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "preview path contains NUL byte",
        ));
    }
    let candidate = if decoded.starts_with('/') {
        decoded
    } else {
        format!("/{decoded}")
    };
    let resolved = resolve_allowed_preview_file(&state, &candidate)?;
    let file = tokio::fs::File::open(&resolved)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, format!("file not readable: {e}")))?;
    let meta = file
        .metadata()
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, format!("file not readable: {e}")))?;
    if !meta.is_file() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "preview target is not a regular file",
        ));
    }
    if meta.len() > MAX_STATIC_PREVIEW_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "preview asset exceeds 32MB limit",
        ));
    }

    let mime = guess_mime_type(&resolved);
    // Stream in 64 KiB chunks instead of buffering whole assets (up to 32 MiB) in RAM.
    let stream = tokio_util::io::ReaderStream::with_capacity(file, 64 * 1024);
    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    if let Ok(len) = HeaderValue::from_str(&meta.len().to_string()) {
        resp.headers_mut().insert(header::CONTENT_LENGTH, len);
    }
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, max-age=0"),
    );
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(resp)
}

/// `ANY /api/preview/proxy/{port}`
pub async fn proxy_localhost_root(
    AxumPath(port): AxumPath<u16>,
    req: Request,
) -> Result<Response, ApiError> {
    proxy_localhost_inner(port, String::new(), req).await
}

/// `ANY /api/preview/proxy/{port}/{*rest}`
pub async fn proxy_localhost_path(
    AxumPath((port, rest)): AxumPath<(u16, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    proxy_localhost_inner(port, rest, req).await
}

async fn proxy_localhost_inner(
    port: u16,
    rest: String,
    req: Request,
) -> Result<Response, ApiError> {
    if !crate::mesh::is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "localhost preview proxy is only available to direct local clients",
        ));
    }
    // Recursive self-proxy loop guard: a proxied upstream that points back at this endpoint must not recurse.
    if req.headers().contains_key(PREVIEW_PROXY_HOP_HEADER) {
        return Err(ApiError::new(
            StatusCode::LOOP_DETECTED,
            "preview proxy loop detected",
        ));
    }
    if port < 1024 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "localhost preview proxy only allows non-privileged ports (>= 1024)",
        ));
    }
    let env_daemon_port = std::env::var("ASTMORA_DAEMON_PORT")
        .ok()
        .and_then(|raw| raw.trim().parse::<u16>().ok());
    let live_daemon_port = req
        .extensions()
        .get::<crate::daemon::DaemonManager>()
        .map(crate::daemon::DaemonManager::loopback_port);
    if port == 18765
        || port == crate::mesh_network::local_daemon_port()
        || env_daemon_port == Some(port)
        || live_daemon_port == Some(port)
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "localhost preview proxy cannot target Astmora internal daemon ports",
        ));
    }
    if let Some(mesh) = req.extensions().get::<crate::mesh::MeshManager>().cloned() {
        if mesh.active_tunnel_ports().await.contains(&port) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "localhost preview proxy cannot target active Mesh tunnel ports",
            ));
        }
    }
    let query = req
        .uri()
        .query()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    if rest.chars().any(char::is_control) || query.chars().any(char::is_control) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "preview proxy path contains control characters",
        ));
    }
    let path_clean = rest.trim_start_matches('/');
    let upstream_url = format!("http://127.0.0.1:{port}/{path_clean}{query}");

    let method = reqwest::Method::from_bytes(req.method().as_str().as_bytes())
        .unwrap_or(reqwest::Method::GET);
    let content_type = req.headers().get(header::CONTENT_TYPE).cloned();
    let body_bytes = axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let mut builder = preview_proxy_client()
        .request(method, &upstream_url)
        .header(PREVIEW_PROXY_HOP_HEADER, "1");
    if let Some(ct) = content_type.and_then(|v| v.to_str().ok().map(ToOwned::to_owned)) {
        builder = builder.header(reqwest::header::CONTENT_TYPE, ct);
    }
    if !body_bytes.is_empty() {
        builder = builder.body(body_bytes.to_vec());
    }

    let upstream = builder.send().await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("无法连接本地端口 127.0.0.1:{port}（{e}）"),
        )
    })?;

    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::OK);
    let headers = upstream.headers().clone();
    let bytes = read_bounded_upstream_body(upstream, MAX_PROXY_RESPONSE_BYTES).await?;

    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = status;
    for (k, v) in headers.iter() {
        let lower = k.as_str().to_ascii_lowercase();
        if is_stripped_proxy_response_header(lower.as_str()) {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            header::HeaderName::from_bytes(k.as_str().as_bytes()),
            HeaderValue::from_bytes(v.as_bytes()),
        ) {
            // `append` preserves repeated headers (e.g. multiple `Link`/`X-*` values).
            resp.headers_mut().append(name, val);
        }
    }
    Ok(resp)
}

fn preview_proxy_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default()
    })
}

fn is_stripped_proxy_response_header(lower: &str) -> bool {
    matches!(
        lower,
        "x-frame-options"
            | "content-security-policy"
            | "transfer-encoding"
            | "content-length"
            | "content-encoding"
            | "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "upgrade"
            | "set-cookie"
    )
}

/// Reads an upstream body incrementally, aborting as soon as the accumulated size exceeds `cap`.
async fn read_bounded_upstream_body(
    upstream: reqwest::Response,
    cap: usize,
) -> Result<Vec<u8>, ApiError> {
    let declared = upstream
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|len| len > cap as u64) {
        return Err(upstream_too_large(cap));
    }

    let mut out: Vec<u8> = Vec::new();
    let mut stream = std::pin::pin!(upstream.bytes_stream());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                format!("upstream read failed: {e}"),
            )
        })?;
        if out.len().saturating_add(chunk.len()) > cap {
            return Err(upstream_too_large(cap));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn upstream_too_large(cap: usize) -> ApiError {
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        format!("upstream response exceeds {cap} bytes limit"),
    )
}

fn validate_viewport_resize(width: u32, height: u32, dpr: f64) -> Result<(), ApiError> {
    if !(1..=7680).contains(&width) || !(1..=4320).contains(&height) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "viewport width must be 1..=7680 and height 1..=4320",
        ));
    }
    if !dpr.is_finite() || !(0.25..=4.0).contains(&dpr) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "viewport dpr must be a finite number within 0.25..=4.0",
        ));
    }
    Ok(())
}

fn allowed_preview_roots(state: &AppState) -> Vec<PathBuf> {
    preview_roots(
        &state.workspace_root,
        state.runtime.security_policy().extra_writable_roots.clone(),
    )
}

fn preview_roots(workspace_root: &Path, extra_writable_roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let ws = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    roots.push(ws.clone());
    for ancestor in ws.ancestors().skip(1).take(3) {
        if ancestor
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| matches!(n, "projects" | "workspace"))
        {
            roots.push(ancestor.to_path_buf());
            break;
        }
    }
    for extra in extra_writable_roots {
        roots.push(extra.canonicalize().unwrap_or(extra));
    }
    roots
}

fn is_sensitive_preview_path(path: &Path, data_dir: &Path) -> bool {
    if path.starts_with(data_dir) {
        return true;
    }
    for comp in path.components() {
        if let Component::Normal(os) = comp {
            let s = os.to_string_lossy().to_ascii_lowercase();
            if matches!(
                s.as_str(),
                ".ssh"
                    | ".gnupg"
                    | ".aws"
                    | ".git"
                    | ".kube"
                    | ".config"
                    | ".data"
                    | ".trash"
                    | ".vault"
                    | ".astmora-dev"
            ) {
                return true;
            }
        }
    }
    if let Some(fname) = path.file_name().and_then(|s| s.to_str()) {
        let low = fname.to_ascii_lowercase();
        if low == ".env"
            || low.starts_with(".env.")
            || low.ends_with(".env")
            || low.ends_with(".db")
            || low.ends_with(".db-wal")
            || low.ends_with(".db-shm")
            || low.ends_with(".sqlite")
            || low.ends_with(".sqlite-wal")
            || low.ends_with(".sqlite-shm")
            || low.ends_with(".sqlite3")
            || low.ends_with(".pem")
            || low.ends_with(".key")
            || low.ends_with(".p12")
            || low.ends_with(".pfx")
            || low.ends_with(".jks")
            || low == ".npmrc"
            || low == ".netrc"
            || low == ".pypirc"
            || low.contains("id_rsa")
            || low.contains("id_ed25519")
            || low.contains("id_ecdsa")
            || low.contains("id_dsa")
            || low.contains("credentials")
        {
            return true;
        }
    }
    false
}

fn resolve_allowed_preview_file(state: &AppState, raw: &str) -> Result<PathBuf, ApiError> {
    let cleaned = raw.trim().replace('\\', "/");
    let mut path = if Path::new(&cleaned).is_absolute() {
        PathBuf::from(&cleaned)
    } else {
        state.workspace_root.join(&cleaned)
    };
    if path.is_dir() {
        let idx = path.join("index.html");
        if idx.exists() {
            path = idx;
        } else {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "directory does not contain index.html",
            ));
        }
    }
    let canon = path.canonicalize().map_err(|_| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            format!("preview file not found: {cleaned}"),
        )
    })?;
    let data_dir = state
        .runtime
        .agents()
        .paths()
        .data_dir()
        .canonicalize()
        .unwrap_or_else(|_| state.runtime.agents().paths().data_dir().to_path_buf());
    if is_sensitive_preview_path(&canon, &data_dir) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "preview access to sensitive files is blocked",
        ));
    }
    let roots = allowed_preview_roots(state);
    if !roots.iter().any(|r| canon.starts_with(r)) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "preview path is outside allowed project roots",
        ));
    }
    Ok(canon)
}

fn guess_mime_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs" | "cjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("wasm") => "application/wasm",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("mp4") => "video/mp4",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn normalize_web_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    for scheme in ["http://", "https://"] {
        let n = scheme.len();
        if trimmed.len() >= n && trimmed.as_bytes()[..n].eq_ignore_ascii_case(scheme.as_bytes()) {
            let rest = &trimmed[n..];
            let host = rest.split(['/', '?', '#']).next().unwrap_or("");
            if host.is_empty() {
                return None;
            }
            return Some(format!("{scheme}{rest}"));
        }
    }
    if trimmed.starts_with(':') {
        let port_part = trimmed[1..].split(['/', '?', '#']).next().unwrap_or("");
        if port_part.parse::<u16>().is_ok() {
            return Some(format!("http://127.0.0.1{trimmed}"));
        }
        return None;
    }
    // Strictly reject unsafe/non-HTTP schemes (e.g. `javascript:`, `data:`, `vbscript:`, `chrome:`).
    if let Some(colon) = trimmed.find(':') {
        let prefix = &trimmed[..colon];
        let is_scheme = !prefix.is_empty()
            && prefix.as_bytes()[0].is_ascii_alphabetic()
            && prefix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
        let after = &trimmed[colon + 1..];
        let is_host_port = after
            .split(['/', '?', '#'])
            .next()
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
        if is_scheme && !is_host_port {
            return None;
        }
    }
    if trimmed.starts_with("localhost")
        || trimmed.starts_with("127.0.0.1")
        || trimmed.starts_with("0.0.0.0")
    {
        return Some(format!("http://{trimmed}"));
    }
    Some(format!("https://{trimmed}"))
}

fn encode_uri_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn blocked(path: &str) -> bool {
        is_sensitive_preview_path(Path::new(path), Path::new("/nonexistent-astmora-data-dir"))
    }

    #[test]
    fn sensitive_preview_paths_cover_new_rules() {
        for p in [
            "/ws/.trash/item.txt",
            "/ws/.vault/secret.md",
            "/home/u/.astmora-dev/last_verified.json",
            "/ws/app.db-wal",
            "/ws/app.db-shm",
            "/ws/app.sqlite-wal",
            "/ws/app.sqlite-shm",
            "/ws/.npmrc",
            "/ws/.netrc",
            "/ws/.pypirc",
            "/ws/id_ecdsa",
            "/ws/id_dsa",
            "/ws/cert.p12",
            "/ws/cert.pfx",
            "/ws/keystore.jks",
        ] {
            assert!(blocked(p), "expected sensitive: {p}");
        }
        for p in [
            "/ws/index.html",
            "/ws/app.js",
            "/ws/style.css",
            "/ws/logo.png",
            "/ws/data.json",
        ] {
            assert!(!blocked(p), "expected allowed: {p}");
        }
    }

    #[test]
    fn allowed_preview_roots_excludes_host_tmp() {
        let ws = PathBuf::from("/tmp").join(format!("issue25-roots-{}", std::process::id()));
        std::fs::create_dir_all(&ws).unwrap();
        let ws_canon = ws.canonicalize().unwrap();
        let roots = preview_roots(&ws, Vec::new());
        let host_tmp = Path::new("/tmp").canonicalize().unwrap();
        assert!(
            !roots.iter().any(|r| r == &host_tmp),
            "host /tmp must not be an allowed preview root: {roots:?}"
        );
        assert_eq!(roots, vec![ws_canon]);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn stripped_proxy_response_headers() {
        for h in [
            "set-cookie",
            "x-frame-options",
            "content-security-policy",
            "transfer-encoding",
            "content-length",
            "content-encoding",
            "connection",
            "keep-alive",
            "proxy-authenticate",
            "proxy-authorization",
            "te",
            "trailer",
            "upgrade",
        ] {
            assert!(is_stripped_proxy_response_header(h), "{h} must be stripped");
        }
        for h in [
            "content-type",
            "x-multi",
            "cache-control",
            "etag",
            "location",
        ] {
            assert!(
                !is_stripped_proxy_response_header(h),
                "{h} must be preserved"
            );
        }
    }

    #[test]
    fn viewport_resize_validation() {
        assert!(validate_viewport_resize(1280, 800, 1.0).is_ok());
        assert!(validate_viewport_resize(1, 1, 0.25).is_ok());
        assert!(validate_viewport_resize(7680, 4320, 4.0).is_ok());
        for (w, h, d) in [
            (0u32, 800u32, 1.0f64),
            (1280, 0, 1.0),
            (7681, 800, 1.0),
            (1280, 4321, 1.0),
            (1280, 800, f64::NAN),
            (1280, 800, f64::INFINITY),
            (1280, 800, f64::NEG_INFINITY),
            (1280, 800, 0.1),
            (1280, 800, 5.0),
        ] {
            let err = validate_viewport_resize(w, h, d).unwrap_err();
            assert_eq!(err.status, StatusCode::BAD_REQUEST, "case {w}x{h}@{d}");
        }
    }

    #[test]
    fn normalize_web_url_scheme_and_host_rules() {
        assert_eq!(
            normalize_web_url("HTTP://example.com").as_deref(),
            Some("http://example.com")
        );
        assert_eq!(
            normalize_web_url("HTTPS://example.com/a?b=1").as_deref(),
            Some("https://example.com/a?b=1")
        );
        assert_eq!(
            normalize_web_url("http://127.0.0.1:5173/").as_deref(),
            Some("http://127.0.0.1:5173/")
        );
        assert_eq!(
            normalize_web_url("localhost:3000").as_deref(),
            Some("http://localhost:3000")
        );
        for bad in [
            "http://",
            "https://",
            "http:///path",
            "https://?q=1",
            "javascript:alert(1)",
            "data:text/html,<h1>x</h1>",
            "chrome://settings",
            "vbscript:msgbox(1)",
        ] {
            assert!(normalize_web_url(bad).is_none(), "expected reject: {bad}");
        }
    }

    fn mock_response(target: &str, saw_hop: bool) -> Vec<u8> {
        if target.starts_with("/big") {
            let body = vec![b'x'; 512];
            let mut out = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            out.extend_from_slice(&body);
            return out;
        }
        if target.starts_with("/chunked") {
            let mut out = b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n".to_vec();
            for _ in 0..4 {
                let chunk = vec![b'y'; 64];
                out.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
                out.extend_from_slice(&chunk);
                out.extend_from_slice(b"\r\n");
            }
            out.extend_from_slice(b"0\r\n\r\n");
            return out;
        }
        let body = b"ok";
        let mut out = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nx-multi: a\r\nx-multi: b\r\nset-cookie: sid=abc\r\nx-seen-hop: {}\r\nconnection: close\r\n\r\n",
            body.len(),
            if saw_hop { "1" } else { "0" }
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    async fn spawn_mock_upstream() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16 * 1024];
                    let mut filled = 0usize;
                    loop {
                        if filled == buf.len() {
                            return;
                        }
                        let Ok(n) = sock.read(&mut buf[filled..]).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        filled += n;
                        if buf[..filled].windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&buf[..filled]).to_ascii_lowercase();
                    let saw_hop = head.contains("x-astmora-preview-proxy: 1");
                    let target = head
                        .lines()
                        .next()
                        .unwrap_or("")
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .to_owned();
                    let resp = mock_response(&target, saw_hop);
                    let _ = sock.write_all(&resp).await;
                    let _ = sock.flush().await;
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn proxy_rejects_recursive_hop_header() {
        let port = spawn_mock_upstream().await;
        let req = Request::builder()
            .uri("/api/preview/proxy/x")
            .header(PREVIEW_PROXY_HOP_HEADER, "1")
            .body(Body::empty())
            .unwrap();
        let err = proxy_localhost_inner(port, String::new(), req)
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::LOOP_DETECTED);
    }

    #[tokio::test]
    async fn proxy_rejects_privileged_port() {
        let req = Request::builder()
            .uri("/api/preview/proxy/22")
            .body(Body::empty())
            .unwrap();
        let err = proxy_localhost_inner(22, String::new(), req)
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn proxy_strips_set_cookie_and_preserves_multi_value_headers() {
        let port = spawn_mock_upstream().await;
        let req = Request::builder()
            .uri("/api/preview/proxy/x?a=1")
            .body(Body::empty())
            .unwrap();
        let resp = match proxy_localhost_inner(port, "meta".to_owned(), req).await {
            Ok(resp) => resp,
            Err(e) => panic!("proxy failed: {} {}", e.status, e.message),
        };
        assert_eq!(resp.status(), StatusCode::OK);
        let headers = resp.headers();
        assert!(headers.get(header::SET_COOKIE).is_none());
        let multi: Vec<&str> = headers
            .get_all("x-multi")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        assert_eq!(multi, vec!["a", "b"]);
        assert_eq!(
            headers.get("x-seen-hop").and_then(|v| v.to_str().ok()),
            Some("1"),
            "outbound request must carry the hop marker"
        );
    }

    #[tokio::test]
    async fn bounded_upstream_body_rejects_declared_oversize() {
        let port = spawn_mock_upstream().await;
        let resp = preview_proxy_client()
            .get(format!("http://127.0.0.1:{port}/big"))
            .send()
            .await
            .unwrap();
        let err = read_bounded_upstream_body(resp, 64).await.unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn bounded_upstream_body_rejects_streamed_oversize() {
        let port = spawn_mock_upstream().await;
        let resp = preview_proxy_client()
            .get(format!("http://127.0.0.1:{port}/chunked"))
            .send()
            .await
            .unwrap();
        let err = read_bounded_upstream_body(resp, 64).await.unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn bounded_upstream_body_accepts_within_cap() {
        let port = spawn_mock_upstream().await;
        let resp = preview_proxy_client()
            .get(format!("http://127.0.0.1:{port}/big"))
            .send()
            .await
            .unwrap();
        let bytes = match read_bounded_upstream_body(resp, 1024).await {
            Ok(bytes) => bytes,
            Err(e) => panic!("bounded read failed: {} {}", e.status, e.message),
        };
        assert_eq!(bytes.len(), 512);
    }

    #[tokio::test]
    async fn latest_frame_mailbox_overwrites_stale_frames() {
        let mailbox = LatestFrameMailbox::default();
        mailbox.store(Bytes::from_static(b"frame-1"));
        mailbox.store(Bytes::from_static(b"frame-2"));
        mailbox.store(Bytes::from_static(b"frame-3"));

        mailbox.notified().await;
        assert_eq!(mailbox.take(), Some(Bytes::from_static(b"frame-3")));
        assert_eq!(mailbox.take(), None);
    }

    #[tokio::test]
    async fn proxy_rejects_non_local_and_internal_ports() {
        use axum::extract::ConnectInfo;
        use std::net::SocketAddr;

        // Mesh peer request must be rejected with 403.
        let mut req_mesh = Request::builder()
            .uri("/api/preview/proxy/5173")
            .body(Body::empty())
            .unwrap();
        req_mesh.extensions_mut().insert(crate::mesh::MeshPeerContext {
            remote_node_id: "peer-1".to_owned(),
            account_id: "acct".to_owned(),
            is_same_account: true,
            is_same_mesh_group: false,
            scopes: vec!["workbench".to_owned()],
        });
        let err = proxy_localhost_inner(5173, String::new(), req_mesh)
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);

        // Forwarded Web Access request must be rejected with 403.
        let mut req_web = Request::builder()
            .uri("/api/preview/proxy/5173")
            .body(Body::empty())
            .unwrap();
        req_web
            .extensions_mut()
            .insert(crate::mesh::ForwardedWebAccessRequest);
        let err = proxy_localhost_inner(5173, String::new(), req_web)
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);

        // Non-loopback LAN peer must be rejected with 403.
        let mut req_lan = Request::builder()
            .uri("/api/preview/proxy/5173")
            .body(Body::empty())
            .unwrap();
        req_lan
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([192, 168, 1, 50], 54321))));
        let err = proxy_localhost_inner(5173, String::new(), req_lan)
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);

        // Internal daemon ports (daemon listen port & 18765) must be rejected with 403 even locally.
        for blocked_port in [crate::mesh_network::local_daemon_port(), 18765u16] {
            let req_local = Request::builder()
                .uri(format!("/api/preview/proxy/{blocked_port}"))
                .body(Body::empty())
                .unwrap();
            let err = proxy_localhost_inner(blocked_port, String::new(), req_local)
                .await
                .unwrap_err();
            assert_eq!(
                err.status,
                StatusCode::FORBIDDEN,
                "port {blocked_port} must be blocked"
            );
        }
    }
}
