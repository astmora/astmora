//! HTTP & WebSocket endpoints for the MoraLink Core External Plugin (`/api/moralink/*`).

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    body::Bytes,
    extract::{
        ws::{rejection::WebSocketUpgradeRejection, Message, WebSocket, WebSocketUpgrade},
        Extension, Path, Query,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine as _;
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch, Mutex, Notify};

use crate::moralink::{
    is_cli_missing_error, parse_moralink_asset_id, MoraLinkAsset, MoraLinkBridge,
    MORALINK_CLI_MISSING_MSG,
};

use super::ApiError;

const DEFAULT_MAX_EDGE: u32 = 1280;
const DEFAULT_QUALITY: u8 = 72;
const DEFAULT_FPS: u8 = 5;

fn map_moralink_err(err: String) -> ApiError {
    if is_cli_missing_error(&err) {
        ApiError::new(StatusCode::NOT_IMPLEMENTED, MORALINK_CLI_MISSING_MSG)
    } else {
        ApiError::new(StatusCode::BAD_GATEWAY, err)
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct RefreshQuery {
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateMoraLinkConfigBody {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub server_url: Option<String>,
    #[serde(default)]
    pub access_key: Option<String>,
    #[serde(default)]
    pub releases_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct InvokeMoraLinkActionBody {
    pub action: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub ai: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

pub async fn get_status(Extension(moralink): Extension<MoraLinkBridge>) -> Json<Value> {
    let st = moralink.status().await;
    Json(serde_json::to_value(st).unwrap_or_else(|_| json!({ "enabled": false })))
}

pub async fn update_config(
    Extension(moralink): Extension<MoraLinkBridge>,
    Json(body): Json<UpdateMoraLinkConfigBody>,
) -> Result<Json<Value>, ApiError> {
    if !moralink.is_cli_available() && body.enabled != Some(false) {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            MORALINK_CLI_MISSING_MSG,
        ));
    }
    if let Some(server_url) = body
        .server_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        moralink
            .save_credential(
                server_url,
                body.access_key.as_deref(),
                body.releases_url.as_deref(),
            )
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    }
    if let Some(enabled) = body.enabled {
        moralink
            .set_enabled(enabled)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    }
    let st = moralink.status().await;
    Ok(Json(json!({
        "ok": true,
        "status": st,
    })))
}

pub async fn list_assets(
    Extension(moralink): Extension<MoraLinkBridge>,
    Query(query): Query<RefreshQuery>,
) -> Result<Json<Value>, ApiError> {
    if !moralink.is_cli_available() {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            MORALINK_CLI_MISSING_MSG,
        ));
    }
    if !moralink.is_enabled() {
        return Ok(Json(json!({
            "enabled": false,
            "assets": [],
        })));
    }
    let assets = moralink
        .list_assets(query.refresh)
        .await
        .map_err(map_moralink_err)?;
    Ok(Json(json!({
        "enabled": true,
        "assets": assets,
    })))
}

pub async fn invoke_asset(
    Extension(moralink): Extension<MoraLinkBridge>,
    Path(raw_id): Path<String>,
    Json(body): Json<InvokeMoraLinkActionBody>,
) -> Result<Json<Value>, ApiError> {
    let asset_id = parse_moralink_asset_id(&raw_id).unwrap_or(&raw_id);
    let timeout = Duration::from_millis(body.timeout_ms.unwrap_or(25_000).clamp(1_000, 120_000));
    let params = if body.params.is_null() {
        json!({})
    } else {
        body.params
    };
    match moralink
        .invoke_action(asset_id, &body.action, params, body.ai, timeout)
        .await
    {
        Ok(result) => Ok(Json(json!({
            "ok": true,
            "asset_id": asset_id,
            "action": body.action,
            "result": result,
        }))),
        Err(err) => Err(map_moralink_err(err)),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct ScreenStreamQuery {
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub display_id: Option<u32>,
    #[serde(default)]
    pub max_edge: Option<u32>,
    #[serde(default)]
    pub quality: Option<u8>,
    #[serde(default)]
    pub fps: Option<u8>,
}

#[derive(Clone, Debug)]
struct ScreenStreamConfig {
    display: Option<String>,
    display_id: Option<u32>,
    max_edge: u32,
    quality: u8,
    fps: u8,
    force_frame: bool,
}

impl ScreenStreamConfig {
    fn from_query(q: &ScreenStreamQuery) -> Self {
        Self {
            display: normalize_display_opt(q.display.as_deref()),
            display_id: q.display_id,
            max_edge: q.max_edge.unwrap_or(DEFAULT_MAX_EDGE).clamp(320, 2560),
            quality: q.quality.unwrap_or(DEFAULT_QUALITY).clamp(30, 95),
            fps: q.fps.unwrap_or(DEFAULT_FPS).clamp(1, 15),
            force_frame: true,
        }
    }
}

fn normalize_display_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(ToOwned::to_owned)
}

/// Extracts raw JPEG/PNG bytes from a MoraLink `screen.capture` result payload.
pub fn extract_screen_frame_bytes(result: &Value) -> Option<Vec<u8>> {
    let raw = result
        .get("image_b64")
        .or_else(|| result.get("imageBase64"))
        .and_then(Value::as_str)?
        .trim();
    if raw.is_empty() {
        return None;
    }
    let b64 = if let Some(rest) = raw.strip_prefix("data:image/") {
        rest.split_once(";base64,").map(|(_, b)| b).unwrap_or(raw)
    } else {
        raw
    };
    let decoded = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

/// Computes a fast fingerprint of encoded frame bytes to skip duplicate unchanged frames.
pub fn frame_fingerprint(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.len().hash(&mut hasher);
    if bytes.len() <= 64 * 1024 {
        bytes.hash(&mut hasher);
    } else {
        let mid = bytes.len() / 2;
        bytes[..16 * 1024].hash(&mut hasher);
        bytes[mid.saturating_sub(8 * 1024)..(mid + 8 * 1024).min(bytes.len())].hash(&mut hasher);
        bytes[bytes.len() - 16 * 1024..].hash(&mut hasher);
    }
    hasher.finish()
}

/// Builds `screen.capture` invocation parameters for desktop or Android devices.
pub fn build_capture_params(
    is_phone: bool,
    display: Option<&str>,
    display_id: Option<u32>,
    max_edge: u32,
    quality: u8,
) -> Value {
    let clamped_edge = max_edge.clamp(320, 2560);
    let clamped_quality = quality.clamp(30, 95);
    let mut map = serde_json::Map::new();
    map.insert("max_long_edge".to_owned(), json!(clamped_edge));
    map.insert("quality".to_owned(), json!(clamped_quality));
    if is_phone {
        if let Some(did) = display_id {
            map.insert("displayId".to_owned(), json!(did));
        }
    } else if let Some(d) = normalize_display_opt(display) {
        map.insert("display".to_owned(), json!(d));
    }
    Value::Object(map)
}

/// Normalizes a frontend interactive input payload into a MoraLink action name and parameters.
pub fn build_input_action(
    is_phone: bool,
    payload: &Value,
    display: Option<&str>,
    display_id: Option<u32>,
) -> (&'static str, Value) {
    let mut map = payload.as_object().cloned().unwrap_or_default();
    if is_phone {
        let has_op = map
            .get("operation")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if !has_op {
            if let Some(kind) = map
                .get("kind")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
            {
                let mapped = match kind.as_str() {
                    "tap" => Some("tap"),
                    "swipe" => Some("swipe"),
                    "scroll" => Some("scroll"),
                    "key" => Some("key"),
                    "text" | "type" => Some("type"),
                    "click" => Some("click"),
                    _ => None,
                };
                if let Some(op) = mapped {
                    map.insert("operation".to_owned(), json!(op));
                }
            }
        }
        if let Some(did) = display_id {
            if !map.contains_key("displayId") && !map.contains_key("display_id") {
                map.insert("displayId".to_owned(), json!(did));
            }
        }
        ("ui.action", Value::Object(map))
    } else {
        if let Some(d) = normalize_display_opt(display) {
            if !map.contains_key("display") {
                map.insert("display".to_owned(), json!(d));
            }
        }
        ("input.action", Value::Object(map))
    }
}

fn pick_u32(val: &Value, keys: &[&str]) -> Option<u32> {
    keys.iter()
        .find_map(|k| val.get(*k).and_then(Value::as_u64))
        .map(|n| n as u32)
}

fn send_json_frame(out_tx: &mpsc::Sender<Message>, payload: Value) {
    let _ = out_tx.try_send(Message::Text(payload.to_string().into()));
}

/// `GET /api/moralink/assets/{id}/screen/stream` (WebSocket)
/// Streams live screen JPEG/PNG frames (binary) + device metadata/control/virtual sessions (JSON)
/// and dispatches human input/takeover commands back over MoraLink (`ai: false`).
pub async fn screen_stream_ws(
    Extension(moralink): Extension<MoraLinkBridge>,
    Path(raw_id): Path<String>,
    Query(query): Query<ScreenStreamQuery>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    if !moralink.is_cli_available() {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            MORALINK_CLI_MISSING_MSG,
        ));
    }
    if !moralink.is_enabled() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "MoraLink 插件尚未开启",
        ));
    }
    let asset_id = parse_moralink_asset_id(&raw_id)
        .unwrap_or(&raw_id)
        .to_owned();
    let asset = moralink
        .get_asset(&asset_id)
        .await
        .map_err(map_moralink_err)?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                format!("未找到 MoraLink 设备 `{asset_id}`"),
            )
        })?;
    if !asset.has_action("screen.capture") {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!(
                "设备 `{}` 不支持屏幕流采集（缺少 screen.capture）",
                asset.display_name()
            ),
        ));
    }
    let ws = ws.map_err(|err| {
        ApiError::new(
            StatusCode::UPGRADE_REQUIRED,
            format!("WebSocket upgrade required: {err}"),
        )
    })?;
    Ok(ws
        .on_upgrade(move |socket| handle_screen_stream(socket, moralink, asset, query))
        .into_response())
}

async fn push_desktop_status(
    moralink: &MoraLinkBridge,
    asset_id: &str,
    out_tx: &mpsc::Sender<Message>,
    last_control_json: &mut String,
    cached_displays: &Arc<Mutex<Option<Value>>>,
) {
    if let Ok(res) = moralink
        .invoke_action(
            asset_id,
            "desktop.status",
            json!({}),
            false,
            Duration::from_secs(6),
        )
        .await
    {
        if let Some(displays) = res.get("displays").cloned() {
            *cached_displays.lock().await = Some(displays);
        }
        let displays_val = cached_displays.lock().await.clone();
        let ctrl_val = res.get("controlState").cloned().unwrap_or(Value::Null);
        let msg = json!({
            "type": "control",
            "controlState": ctrl_val,
            "displays": displays_val,
        });
        let key = msg.to_string();
        if key != *last_control_json {
            *last_control_json = key;
            send_json_frame(out_tx, msg);
        }
    }
}

async fn push_android_virtual_sessions(
    moralink: &MoraLinkBridge,
    asset_id: &str,
    out_tx: &mpsc::Sender<Message>,
    last_sessions_json: &mut String,
) {
    if let Ok(res) = moralink
        .invoke_action(
            asset_id,
            "virtual.list",
            json!({}),
            false,
            Duration::from_secs(6),
        )
        .await
    {
        let sessions = res.get("sessions").cloned().unwrap_or_else(|| json!([]));
        let count = res
            .get("count")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| sessions.as_array().map_or(0, |a| a.len() as u64));
        let msg = json!({
            "type": "virtual_sessions",
            "sessions": sessions,
            "count": count,
        });
        let key = msg.to_string();
        if key != *last_sessions_json {
            *last_sessions_json = key;
            send_json_frame(out_tx, msg);
        }
    }
}

async fn handle_screen_stream(
    socket: WebSocket,
    moralink: MoraLinkBridge,
    asset: MoraLinkAsset,
    query: ScreenStreamQuery,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Message>(8);

    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    let is_phone = asset.is_phone_or_tablet();
    let asset_id = asset.id.clone();
    let asset_name = asset.display_name();
    let asset_kind = asset.kind.clone();
    let asset_platform = asset.normalized_os().to_owned();
    let supports_desktop_status = !is_phone && asset.has_action("desktop.status");
    let supports_virtual_list = is_phone && asset.has_action("virtual.list");

    let cfg = Arc::new(Mutex::new(ScreenStreamConfig::from_query(&query)));
    let wake = Arc::new(Notify::new());
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let cached_displays: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));

    // Send initial lightweight identity frame before the first capture completes.
    send_json_frame(
        &out_tx,
        json!({
            "type": "meta",
            "assetId": asset_id,
            "name": asset_name,
            "kind": asset_kind,
            "platform": asset_platform,
        }),
    );

    let cap_cfg = Arc::clone(&cfg);
    let cap_wake = Arc::clone(&wake);
    let cap_tx = out_tx.clone();
    let cap_ml = moralink.clone();
    let cap_displays = Arc::clone(&cached_displays);
    let cap_asset_id = asset_id.clone();
    let cap_asset_name = asset_name.clone();
    let cap_asset_kind = asset_kind.clone();
    let cap_asset_platform = asset_platform.clone();

    let capture_task = tokio::spawn(async move {
        let mut last_meta_json = String::new();
        let mut last_control_json = String::new();
        let mut last_sessions_json = String::new();
        let mut last_fp: Option<u64> = None;
        let mut idle_streak: u32 = 0;
        let mut last_error: Option<(String, Instant)> = None;
        let mut last_aux_refresh = Instant::now() - Duration::from_secs(10);

        if supports_desktop_status {
            push_desktop_status(
                &cap_ml,
                &cap_asset_id,
                &cap_tx,
                &mut last_control_json,
                &cap_displays,
            )
            .await;
            last_aux_refresh = Instant::now();
        } else if supports_virtual_list {
            push_android_virtual_sessions(&cap_ml, &cap_asset_id, &cap_tx, &mut last_sessions_json)
                .await;
            last_aux_refresh = Instant::now();
        }

        loop {
            if *stop_rx.borrow() {
                break;
            }
            let snapshot = {
                let mut guard = cap_cfg.lock().await;
                let s = guard.clone();
                guard.force_frame = false;
                s
            };
            let interval_ms = (1000 / u64::from(snapshot.fps.clamp(1, 15))).max(65);
            let params = build_capture_params(
                is_phone,
                snapshot.display.as_deref(),
                snapshot.display_id,
                snapshot.max_edge,
                snapshot.quality,
            );

            if snapshot.force_frame || last_aux_refresh.elapsed() >= Duration::from_secs(4) {
                if supports_desktop_status {
                    push_desktop_status(
                        &cap_ml,
                        &cap_asset_id,
                        &cap_tx,
                        &mut last_control_json,
                        &cap_displays,
                    )
                    .await;
                } else if supports_virtual_list {
                    push_android_virtual_sessions(
                        &cap_ml,
                        &cap_asset_id,
                        &cap_tx,
                        &mut last_sessions_json,
                    )
                    .await;
                }
                last_aux_refresh = Instant::now();
            }

            let delay = match cap_ml
                .invoke_action(
                    &cap_asset_id,
                    "screen.capture",
                    params,
                    false,
                    Duration::from_secs(8),
                )
                .await
            {
                Ok(res) => {
                    last_error = None;
                    let screen_w = pick_u32(&res, &["screen_width", "screenWidth", "width"]);
                    let screen_h = pick_u32(&res, &["screen_height", "screenHeight", "height"]);
                    let image_w = pick_u32(&res, &["imageWidth", "width"]);
                    let image_h = pick_u32(&res, &["imageHeight", "height"]);
                    let active_display = res.get("display").cloned().unwrap_or(Value::Null);
                    let active_display_id = res
                        .get("displayId")
                        .or_else(|| res.get("display_id"))
                        .and_then(Value::as_u64);
                    let source = res
                        .get("source")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();

                    let meta_msg = json!({
                        "type": "meta",
                        "assetId": cap_asset_id,
                        "name": cap_asset_name,
                        "kind": cap_asset_kind,
                        "platform": cap_asset_platform,
                        "screenWidth": screen_w,
                        "screenHeight": screen_h,
                        "imageWidth": image_w,
                        "imageHeight": image_h,
                        "display": active_display,
                        "displayId": active_display_id,
                        "source": source,
                    });
                    let meta_key = meta_msg.to_string();
                    if meta_key != last_meta_json {
                        last_meta_json = meta_key;
                        send_json_frame(&cap_tx, meta_msg);
                    }

                    if let Some(ctrl_val) = res.get("controlState").cloned() {
                        let displays_val = cap_displays.lock().await.clone();
                        let ctrl_msg = json!({
                            "type": "control",
                            "controlState": ctrl_val,
                            "displays": displays_val,
                        });
                        let ctrl_key = ctrl_msg.to_string();
                        if ctrl_key != last_control_json {
                            last_control_json = ctrl_key;
                            send_json_frame(&cap_tx, ctrl_msg);
                        }
                    }

                    if let Some(bytes) = extract_screen_frame_bytes(&res) {
                        let fp = frame_fingerprint(&bytes);
                        if snapshot.force_frame || last_fp != Some(fp) {
                            last_fp = Some(fp);
                            idle_streak = 0;
                            match cap_tx.try_send(Message::Binary(Bytes::from(bytes))) {
                                Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                                Err(mpsc::error::TrySendError::Closed(_)) => break,
                            }
                        } else {
                            idle_streak = idle_streak.saturating_add(1);
                        }
                    }
                    let effective_ms = if idle_streak >= 10 {
                        interval_ms.max(650)
                    } else {
                        interval_ms
                    };
                    Duration::from_millis(effective_ms)
                }
                Err(err) => {
                    let should_emit = match &last_error {
                        Some((prev, at)) => prev != &err || at.elapsed() >= Duration::from_secs(10),
                        None => true,
                    };
                    if should_emit {
                        last_error = Some((err.clone(), Instant::now()));
                        send_json_frame(
                            &cap_tx,
                            json!({
                                "type": "error",
                                "message": err,
                            }),
                        );
                    }
                    Duration::from_millis(2500)
                }
            };

            tokio::select! {
                _ = tokio::time::sleep(delay) => {},
                _ = cap_wake.notified() => {},
                _ = stop_rx.changed() => break,
            }
        }
    });

    while let Some(incoming) = ws_rx.next().await {
        let Ok(msg) = incoming else {
            break;
        };
        match msg {
            Message::Text(text) => {
                let Ok(val) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                match val.get("type").and_then(Value::as_str).unwrap_or("") {
                    "config" => {
                        let mut guard = cfg.lock().await;
                        if val.get("display").is_some() {
                            guard.display =
                                normalize_display_opt(val.get("display").and_then(Value::as_str));
                        }
                        if let Some(did) = val.get("display_id").and_then(Value::as_u64) {
                            guard.display_id = Some(did as u32);
                        }
                        if let Some(me) = val.get("max_edge").and_then(Value::as_u64) {
                            guard.max_edge = (me as u32).clamp(320, 2560);
                        }
                        if let Some(q) = val.get("quality").and_then(Value::as_u64) {
                            guard.quality = (q as u8).clamp(30, 95);
                        }
                        if let Some(fps) = val.get("fps").and_then(Value::as_u64) {
                            guard.fps = (fps as u8).clamp(1, 15);
                        }
                        guard.force_frame = true;
                        drop(guard);
                        wake.notify_one();
                    }
                    "refresh" => {
                        {
                            let mut guard = cfg.lock().await;
                            guard.force_frame = true;
                        }
                        wake.notify_one();
                    }
                    "input" => {
                        let payload = val.get("payload").cloned().unwrap_or_else(|| json!({}));
                        let (cur_display, cur_display_id) = {
                            let guard = cfg.lock().await;
                            (guard.display.clone(), guard.display_id)
                        };
                        let (action_name, params) = build_input_action(
                            is_phone,
                            &payload,
                            cur_display.as_deref(),
                            cur_display_id,
                        );
                        let ml = moralink.clone();
                        let aid = asset_id.clone();
                        let tx = out_tx.clone();
                        let wake_clone = Arc::clone(&wake);
                        let cfg_clone = Arc::clone(&cfg);
                        tokio::spawn(async move {
                            if let Err(err) = ml
                                .invoke_action(
                                    &aid,
                                    action_name,
                                    params,
                                    false,
                                    Duration::from_secs(6),
                                )
                                .await
                            {
                                send_json_frame(
                                    &tx,
                                    json!({
                                        "type": "input_error",
                                        "message": err,
                                    }),
                                );
                            } else {
                                tokio::time::sleep(Duration::from_millis(80)).await;
                                {
                                    let mut guard = cfg_clone.lock().await;
                                    guard.force_frame = true;
                                }
                                wake_clone.notify_one();
                            }
                        });
                    }
                    "control" if !is_phone => {
                        let mode = val
                            .get("mode")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_owned();
                        if !matches!(
                            mode.as_str(),
                            "human_takeover" | "resume_agent" | "release_inputs" | "select_display"
                        ) {
                            continue;
                        }
                        let mut params = serde_json::Map::new();
                        params.insert("mode".to_owned(), json!(mode));
                        if let Some(d) =
                            normalize_display_opt(val.get("display").and_then(Value::as_str))
                        {
                            params.insert("display".to_owned(), json!(d));
                        }
                        if let Some(reason) = val
                            .get("reason")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            params.insert("reason".to_owned(), json!(reason));
                        }
                        let ml = moralink.clone();
                        let aid = asset_id.clone();
                        let tx = out_tx.clone();
                        let wake_clone = Arc::clone(&wake);
                        let cfg_clone = Arc::clone(&cfg);
                        let displays_clone = Arc::clone(&cached_displays);
                        tokio::spawn(async move {
                            if let Err(err) = ml
                                .invoke_action(
                                    &aid,
                                    "desktop.control",
                                    Value::Object(params),
                                    false,
                                    Duration::from_secs(6),
                                )
                                .await
                            {
                                send_json_frame(
                                    &tx,
                                    json!({
                                        "type": "input_error",
                                        "message": err,
                                    }),
                                );
                                return;
                            }
                            let mut unused_key = String::new();
                            push_desktop_status(&ml, &aid, &tx, &mut unused_key, &displays_clone)
                                .await;
                            {
                                let mut guard = cfg_clone.lock().await;
                                guard.force_frame = true;
                            }
                            wake_clone.notify_one();
                        });
                    }
                    _ => {}
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    let _ = stop_tx.send(true);
    capture_task.abort();
    drop(out_tx);
    let _ = writer.await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_screen_frame_bytes_handles_both_keys_and_data_url() {
        let raw = vec![0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);

        assert_eq!(
            extract_screen_frame_bytes(&json!({ "image_b64": b64 })).unwrap(),
            raw
        );
        assert_eq!(
            extract_screen_frame_bytes(&json!({ "imageBase64": b64 })).unwrap(),
            raw
        );
        assert_eq!(
            extract_screen_frame_bytes(&json!({
                "image_b64": format!("data:image/jpeg;base64,{b64}")
            }))
            .unwrap(),
            raw
        );
        assert!(extract_screen_frame_bytes(&json!({ "image_b64": "" })).is_none());
        assert!(extract_screen_frame_bytes(&json!({ "image_b64": "!!!invalid!!!" })).is_none());
        assert!(extract_screen_frame_bytes(&json!({})).is_none());
    }

    #[test]
    fn build_capture_params_scopes_desktop_and_phone_correctly() {
        let win_primary = build_capture_params(false, Some("\\\\.\\DISPLAY1"), None, 1280, 72);
        assert_eq!(win_primary["max_long_edge"], 1280);
        assert_eq!(win_primary["quality"], 72);
        assert_eq!(win_primary["display"], "\\\\.\\DISPLAY1");
        assert!(win_primary.get("displayId").is_none());

        let win_virtual = build_capture_params(false, Some("@virtual"), None, 9999, 10);
        assert_eq!(win_virtual["max_long_edge"], 2560);
        assert_eq!(win_virtual["quality"], 30);
        assert_eq!(win_virtual["display"], "@virtual");

        let win_auto = build_capture_params(false, Some("auto"), None, 100, 99);
        assert_eq!(win_auto["max_long_edge"], 320);
        assert_eq!(win_auto["quality"], 95);
        assert!(win_auto.get("display").is_none());

        let phone_main = build_capture_params(true, None, Some(0), 1080, 75);
        assert_eq!(phone_main["displayId"], 0);
        assert!(phone_main.get("display").is_none());

        let phone_virtual = build_capture_params(true, Some("ignored"), Some(7), 1080, 75);
        assert_eq!(phone_virtual["displayId"], 7);
        assert!(phone_virtual.get("display").is_none());
    }

    #[test]
    fn build_input_action_normalizes_desktop_and_phone_payloads() {
        let (act_d, params_d) = build_input_action(
            false,
            &json!({ "kind": "mouse", "action": "click", "x": 120, "y": 240 }),
            Some("@virtual"),
            None,
        );
        assert_eq!(act_d, "input.action");
        assert_eq!(params_d["display"], "@virtual");
        assert_eq!(params_d["x"], 120);

        let (act_p, params_p) = build_input_action(
            true,
            &json!({ "kind": "tap", "x": 540, "y": 960 }),
            None,
            Some(3),
        );
        assert_eq!(act_p, "ui.action");
        assert_eq!(params_p["operation"], "tap");
        assert_eq!(params_p["displayId"], 3);

        let (act_p_keep, params_p_keep) = build_input_action(
            true,
            &json!({ "operation": "key", "key": "back", "displayId": 0 }),
            None,
            Some(5),
        );
        assert_eq!(act_p_keep, "ui.action");
        assert_eq!(params_p_keep["operation"], "key");
        assert_eq!(params_p_keep["displayId"], 0);
    }

    #[test]
    fn frame_fingerprint_distinguishes_changed_frames() {
        let a = vec![1u8, 2, 3, 4, 5];
        let b = vec![1u8, 2, 3, 4, 6];
        assert_eq!(frame_fingerprint(&a), frame_fingerprint(&a));
        assert_ne!(frame_fingerprint(&a), frame_fingerprint(&b));
    }
}
