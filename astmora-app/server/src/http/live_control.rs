//! Astmora Live real-time control HTTP & WebSocket endpoints (`/api/live-control/*`).

use std::{
    collections::HashSet,
    convert::Infallible,
    sync::{Arc, RwLock},
    time::Duration,
};

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Extension, Path, Query, State,
    },
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse,
    },
    Json,
};
use futures::{stream::Stream, SinkExt, StreamExt};
use tokio_stream::wrappers::BroadcastStream;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, watch};

use astmora_core::{
    domain::{HotSession, SessionEngine, SessionEntry, SessionKind, SessionStatus},
    llm::MessageRole,
    runtime::{Runtime, TurnRequest},
};
use chrono::{DateTime, Timelike, Utc};

use crate::{
    bus::{AttentionBus, BusSignal, NewPetProactiveCue, VoiceCallUrgency},
    domain::{HUB_AGENT_ID, MAIN_SESSION_ID},
    devices::{
        control_tool::DeviceControlToolProvider,
        live_control::{
            execute_live_input, overlay_event_from_params, LiveConfirmBroker, LiveMetricsStore,
        },
        live_evolve::{
            distill_trajectory_to_macro, run_macro_with_self_heal, run_offline_live_benchmark,
        },
        live_motor::{
            run_motor_episode, run_motor_single_step, LocalMotorClient, MotorEpisodeRegistry,
            MotorRunOptions,
        },
        live_planner::{run_streaming_live_plan, LivePlannerEvent},
        live_realtime::run_realtime_bridge,
        live_smart::run_smart_live_command,
        live_text_screen::{
            LiveTextScreenEngine, TextScreenConfig, TextScreenEvent,
        },
        live_vision::{
            AppNotesStore, LiveFrameRing, LocalVisualGrounder, MaskRect, PointerLaneClient,
            PrivateModeConfig,
        },
        super_control::{
            cached_screen_dimensions, find_cached_mark_by_label, list_macro_records,
            run_control_observe,
        },
        takeover::{ControlMode, DeviceTakeoverArbiter, OverlayDrawEvent},
    },
    llm::ApiLlmClient,
    mesh::MeshManager,
};

use super::{ApiError, AppState};

#[derive(Debug, Default, Deserialize)]
pub struct LiveDeviceQuery {
    #[serde(default)]
    pub device_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SetModeBody {
    #[serde(default)]
    pub device_id: Option<String>,
    pub mode: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LiveCommandBody {
    #[serde(default)]
    pub device_id: Option<String>,
    pub text: String,
    #[serde(default)]
    pub display_id: Option<i32>,
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub pointer_x: Option<f64>,
    #[serde(default)]
    pub pointer_y: Option<f64>,
    #[serde(default)]
    pub allow_confirm: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ConfirmResolveBody {
    pub allow: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct EmergencyStopBody {
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PlanLiveBody {
    #[serde(default)]
    pub device_id: Option<String>,
    pub instruction: String,
    #[serde(default)]
    pub display_id: Option<i32>,
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub allow_confirm: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct RealtimeWsQuery {
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub vendor: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub display_id: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct PrivateModeBody {
    #[serde(default)]
    pub device_id: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub app_name: Option<String>,
    #[serde(default)]
    pub mask_rect: Option<MaskRect>,
}

#[derive(Debug, Deserialize)]
pub struct AppNoteBody {
    pub app_name: String,
    pub note: String,
}

#[derive(Debug, Deserialize)]
pub struct DistillMacroBody {
    #[serde(default)]
    pub device_id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub auto_parameterize: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct RunMacroHealBody {
    #[serde(default)]
    pub device_id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub vars: Option<Map<String, Value>>,
    #[serde(default)]
    pub display_id: Option<i32>,
    #[serde(default)]
    pub persist_healed: Option<bool>,
}

fn map_live_err(err: String) -> ApiError {
    let status = if err.contains("guide_mode_active")
        || err.contains("human_takeover_active")
        || err.contains("引导模式")
        || err.contains("后台模式")
    {
        StatusCode::CONFLICT
    } else {
        StatusCode::BAD_REQUEST
    };
    ApiError::new(status, err)
}

fn escape_dsl_str(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

fn macro_step_to_dsl(step: &Value) -> Result<String, String> {
    let op = step
        .get("op")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let target = step
        .get("target")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let x = step.get("x").and_then(Value::as_i64);
    let y = step.get("y").and_then(Value::as_i64);
    let text = step.get("text").and_then(Value::as_str);
    let key = step.get("key").and_then(Value::as_str);
    let url = step.get("url").and_then(Value::as_str);

    match op.as_str() {
        "open_url" | "open" => {
            let tgt = url
                .or(target)
                .or(text)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "宏步骤 `open_url` 缺少 URL".to_owned())?;
            Ok(format!("open \"{}\"", escape_dsl_str(tgt)))
        }
        "click" | "press" | "tap" | "left_click" => {
            if let (Some(cx), Some(cy)) = (x, y) {
                Ok(format!("click {cx} {cy}"))
            } else if let Some(tgt) = target {
                if tgt.starts_with('#') {
                    Ok(format!("press {tgt}"))
                } else {
                    Ok(format!("point_click \"{}\"", escape_dsl_str(tgt)))
                }
            } else {
                Err("宏点击步骤缺少坐标或目标标签".to_owned())
            }
        }
        "double_click" | "double" => {
            if let (Some(cx), Some(cy)) = (x, y) {
                Ok(format!("double {cx} {cy}"))
            } else {
                Err("宏双击步骤缺少坐标".to_owned())
            }
        }
        "right_click" => {
            if let (Some(cx), Some(cy)) = (x, y) {
                Ok(format!("click {cx} {cy} right"))
            } else {
                Err("宏右键步骤缺少坐标".to_owned())
            }
        }
        "type" | "input" => {
            let txt = text.ok_or_else(|| "宏输入步骤缺少 text".to_owned())?;
            let escaped = escape_dsl_str(txt);
            if let (Some(cx), Some(cy)) = (x, y) {
                Ok(format!("click {cx} {cy}\ntype \"{escaped}\""))
            } else {
                Ok(format!("type \"{escaped}\""))
            }
        }
        "key" | "hotkey" => {
            let k = key
                .or(target)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "宏按键步骤缺少 key".to_owned())?;
            Ok(format!("key {k}"))
        }
        "focus" => {
            let tgt = target
                .filter(|t| t.starts_with('#'))
                .ok_or_else(|| "宏 focus 步骤需要 `#N` 语义目标".to_owned())?;
            Ok(format!("focus {tgt}"))
        }
        "scroll" => {
            let cx = x.unwrap_or(500);
            let cy = y.unwrap_or(500);
            let dx = step.get("dx").and_then(Value::as_i64).unwrap_or(0);
            let dy = step.get("dy").and_then(Value::as_i64).unwrap_or(-240);
            Ok(format!("scroll {cx} {cy} {dx} {dy}"))
        }
        "wait" => {
            let ms = step.get("ms").and_then(Value::as_u64).unwrap_or(250);
            Ok(format!("wait {ms}"))
        }
        other => Err(format!("不支持的宏步骤类型 `{other}`")),
    }
}

pub(crate) async fn resolve_device_aliases(
    requested: Option<&str>,
    devices: &crate::devices::DeviceHub,
    mesh: Option<&MeshManager>,
) -> (String, Vec<String>) {
    let raw = requested.map(str::trim).filter(|s| !s.is_empty());
    let provider = DeviceControlToolProvider::new(devices.clone(), mesh.cloned());
    if let Some(entry) = provider.resolve_device_identity(raw).await {
        let mut aliases = Vec::new();
        for cand in [
            entry.id.as_str(),
            entry.node_id.as_str(),
            entry.name.as_str(),
            raw.unwrap_or(""),
        ] {
            let trimmed = cand.trim();
            if !trimmed.is_empty() && !aliases.iter().any(|x| x == trimmed) {
                aliases.push(trimmed.to_owned());
            }
        }
        if entry.is_local {
            for local_alias in ["local", "self"] {
                if !aliases.iter().any(|x| x == local_alias) {
                    aliases.push(local_alias.to_owned());
                }
            }
        }
        return (entry.id, aliases);
    }

    let local_node_id = match mesh {
        Some(m) => {
            let (nid, _) = m.local_device_identity().await;
            nid.trim().to_owned()
        }
        None => String::new(),
    };

    let is_local_req = match raw {
        None => true,
        Some(id) => {
            id.eq_ignore_ascii_case("local")
                || id.eq_ignore_ascii_case("self")
                || (!local_node_id.is_empty() && id == local_node_id)
        }
    };

    if is_local_req {
        let primary = if !local_node_id.is_empty() {
            local_node_id
        } else {
            "local".to_owned()
        };
        let mut aliases = vec![primary.clone()];
        if primary != "local" {
            aliases.push("local".to_owned());
        }
        return (primary, aliases);
    }

    let id = raw.unwrap_or("local").to_owned();
    (id.clone(), vec![id])
}

fn collect_active_overlays(aliases: &[String]) -> Vec<OverlayDrawEvent> {
    let arbiter = DeviceTakeoverArbiter::global();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for alias in aliases {
        for ov in arbiter.active_overlays(alias) {
            if seen.insert(ov.id.clone()) {
                out.push(ov);
            }
        }
    }
    out
}

fn collect_pending_confirms(aliases: &[String]) -> Vec<crate::devices::live_control::ConfirmRequest> {
    LiveConfirmBroker::global()
        .list_pending(None)
        .into_iter()
        .filter(|req| aliases.iter().any(|a| a == &req.device_id))
        .collect()
}

fn matches_live_aliases(
    aliases: &[String],
    dynamic_aliases: &RwLock<HashSet<String>>,
    device_id: &str,
) -> bool {
    aliases.iter().any(|a| a == device_id)
        || dynamic_aliases
            .read()
            .ok()
            .is_some_and(|set| set.contains(device_id))
}

async fn release_local_inputs_best_effort(aliases: &[String]) {
    if aliases.iter().any(|a| a == "local") || aliases.len() == 1 {
        let _ = astmora_control::execute_local_action(
            "desktop.control",
            &json!({ "mode": "release_inputs" }),
            false,
        )
        .await;
    }
}

/// `GET /api/live-control/state`
pub async fn get_state(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Query(query): Query<LiveDeviceQuery>,
) -> Json<Value> {
    let (primary, aliases) = resolve_device_aliases(
        query.device_id.as_deref(),
        &state.devices,
        mesh.as_ref().map(|e| &e.0),
    )
    .await;
    let snap = DeviceTakeoverArbiter::global().snapshot(&primary);
    let active_overlays = collect_active_overlays(&aliases);
    let pending_confirms = collect_pending_confirms(&aliases);
    let metrics = LiveMetricsStore::global().summary_for_aliases(&aliases);
    let private_mode = LiveFrameRing::global().get_private_mode(&primary);

    Json(json!({
        "ok": true,
        "device_id": primary,
        "controlState": snap.to_control_state_json(),
        "activeOverlays": active_overlays,
        "pendingConfirms": pending_confirms,
        "metrics": metrics,
        "privateMode": private_mode,
    }))
}

/// `POST /api/live-control/mode`
pub async fn set_mode(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Json(body): Json<SetModeBody>,
) -> Result<Json<Value>, ApiError> {
    let parsed = ControlMode::parse(&body.mode).ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!(
                "不支持的控制模式 `{}`（可选：dry_run / background / drive / guide）",
                body.mode
            ),
        )
    })?;
    let (primary, aliases) = resolve_device_aliases(
        body.device_id.as_deref(),
        &state.devices,
        mesh.as_ref().map(|e| &e.0),
    )
    .await;
    let arbiter = DeviceTakeoverArbiter::global();
    let mut primary_snap = arbiter.snapshot(&primary);
    for alias in &aliases {
        let s = arbiter.set_control_mode(alias, parsed);
        if alias == &primary {
            primary_snap = s;
        }
    }
    if let Some(reason) = body.reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if parsed == ControlMode::Guide {
            for alias in &aliases {
                let s = arbiter.set_human_takeover(alias, Some(reason.to_owned()));
                if alias == &primary {
                    primary_snap = s;
                }
            }
        }
    }
    Ok(Json(json!({
        "ok": true,
        "device_id": primary,
        "controlState": primary_snap.to_control_state_json(),
    })))
}

/// `POST /api/live-control/command`
pub async fn execute_command(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Json(body): Json<LiveCommandBody>,
) -> Result<Json<Value>, ApiError> {
    if body.text.trim().is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "指令内容不能为空"));
    }
    let mesh_opt = mesh.as_ref().map(|e| e.0.clone());
    let (primary, _) = resolve_device_aliases(
        body.device_id.as_deref(),
        &state.devices,
        mesh_opt.as_ref(),
    )
    .await;
    let display_id = body.display_id.unwrap_or(0);
    let allow_confirm = body.allow_confirm.unwrap_or(true);
    let pointer = match (body.pointer_x, body.pointer_y) {
        (Some(px), Some(py)) if px.is_finite() && py.is_finite() => Some((px, py)),
        _ => None,
    };
    let provider = Arc::new(DeviceControlToolProvider::with_bus(
        state.devices.clone(),
        mesh_opt,
        Some(state.bus.clone()),
    ));
    let (_cancel_tx, cancel_rx) = watch::channel(false);

    let result = run_smart_live_command(
        state.llm.api().clone(),
        state.runtime.clone(),
        provider,
        &primary,
        &body.text,
        display_id,
        body.display,
        pointer,
        allow_confirm,
        cancel_rx,
        None,
        |_| {},
    )
    .await
    .map_err(map_live_err)?;

    let effective_device_id = result
        .get("target_device_id")
        .and_then(Value::as_str)
        .unwrap_or(&primary)
        .to_owned();

    Ok(Json(json!({
        "ok": true,
        "device_id": effective_device_id,
        "result": result,
    })))
}

/// `POST /api/live-control/plan`
pub async fn plan_live(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Json(body): Json<PlanLiveBody>,
) -> Result<Json<Value>, ApiError> {
    if body.instruction.trim().is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "规划目标不能为空"));
    }
    let mesh_opt = mesh.as_ref().map(|e| e.0.clone());
    let (primary, _) = resolve_device_aliases(
        body.device_id.as_deref(),
        &state.devices,
        mesh_opt.as_ref(),
    )
    .await;
    let display_id = body.display_id.unwrap_or(0);
    let plan_display = body
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let allow_confirm = body.allow_confirm.unwrap_or(true);
    let provider = Arc::new(DeviceControlToolProvider::with_bus(
        state.devices.clone(),
        mesh_opt,
        Some(state.bus.clone()),
    ));
    let is_phone = provider.is_phone_device_id(&primary).await;
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let primary_c = primary.clone();

    let result = run_streaming_live_plan(
        state.llm.api().clone(),
        body.model.filter(|m| !m.trim().is_empty()),
        &primary,
        is_phone,
        display_id,
        &body.instruction,
        allow_confirm,
        cancel_rx,
        None,
        move |act, mut params| {
            let p = provider.clone();
            let d = primary_c.clone();
            let disp = plan_display.clone();
            async move {
                if !is_phone
                    && (act.starts_with("desktop.")
                        || act == "input.action"
                        || act == "clipboard.get"
                        || act == "clipboard.set"
                        || act == "control.live_dsl"
                        || act == "browser.cdp"
                        || act == "screen.capture")
                {
                    if let Some(ref disp_name) = disp {
                        if let Some(obj) = params.as_object_mut() {
                            if !obj.contains_key("display") {
                                obj.insert("display".to_owned(), Value::String(disp_name.clone()));
                            }
                        }
                    }
                }
                p.invoke_rpc_for_device_id(&d, &act, params, None).await
            }
        },
    )
    .await
    .map_err(map_live_err)?;

    Ok(Json(json!({
        "ok": true,
        "device_id": primary,
        "result": result,
    })))
}

/// `GET /api/live-control/realtime/ws`
pub async fn realtime_ws(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Query(query): Query<RealtimeWsQuery>,
) -> impl IntoResponse {
    let mesh_opt = mesh.map(|Extension(m)| m);
    let (primary, _) = resolve_device_aliases(
        query.device_id.as_deref(),
        &state.devices,
        mesh_opt.as_ref(),
    )
    .await;
    let provider = DeviceControlToolProvider::new(state.devices.clone(), mesh_opt.clone());
    let is_phone = provider.is_phone_device_id(&primary).await;
    let display_id = query.display_id.unwrap_or(0);
    let vendor_hint = query.vendor;
    let model_hint = query.model;
    ws.on_upgrade(move |socket| {
        run_realtime_bridge(
            socket,
            state.devices.clone(),
            mesh_opt,
            state.runtime.clone(),
            state.llm.api().clone(),
            primary,
            is_phone,
            display_id,
            vendor_hint,
            model_hint,
        )
    })
}

/// `GET /api/live-control/private-mode`
pub async fn get_private_mode(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Query(query): Query<LiveDeviceQuery>,
) -> Json<Value> {
    let (primary, _) = resolve_device_aliases(
        query.device_id.as_deref(),
        &state.devices,
        mesh.as_ref().map(|e| &e.0),
    )
    .await;
    let cfg = LiveFrameRing::global().get_private_mode(&primary);
    Json(json!({
        "ok": true,
        "device_id": primary,
        "privateMode": cfg,
    }))
}

/// `POST /api/live-control/private-mode`
pub async fn set_private_mode(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Json(body): Json<PrivateModeBody>,
) -> Json<Value> {
    let (primary, aliases) = resolve_device_aliases(
        body.device_id.as_deref(),
        &state.devices,
        mesh.as_ref().map(|e| &e.0),
    )
    .await;
    let cfg = PrivateModeConfig {
        enabled: body.enabled,
        app_name: body.app_name.filter(|s| !s.trim().is_empty()),
        mask_rect: body.mask_rect,
    };
    for alias in &aliases {
        LiveFrameRing::global().set_private_mode(alias, cfg.clone());
    }
    Json(json!({
        "ok": true,
        "device_id": primary,
        "privateMode": cfg,
    }))
}

/// `GET /api/live-control/app-notes`
pub async fn list_app_notes() -> Json<Value> {
    Json(json!({
        "ok": true,
        "notes": AppNotesStore::global().list(),
    }))
}

/// `POST /api/live-control/app-notes`
pub async fn add_app_note(Json(body): Json<AppNoteBody>) -> Result<Json<Value>, ApiError> {
    let items = AppNotesStore::global()
        .add_note(&body.app_name, &body.note)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "app_name": body.app_name.trim(),
        "items": items,
        "notes": AppNotesStore::global().list(),
    })))
}

/// `DELETE /api/live-control/app-notes/{app}`
pub async fn delete_app_notes(Path(app): Path<String>) -> Result<Json<Value>, ApiError> {
    let removed = AppNotesStore::global()
        .remove_app(&app)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "app_name": app.trim(),
        "removed": removed,
        "notes": AppNotesStore::global().list(),
    })))
}

/// `GET /api/live-control/macros`
pub async fn list_macros() -> Json<Value> {
    Json(json!({
        "ok": true,
        "macros": list_macro_records(),
    }))
}

/// `POST /api/live-control/macros/distill`
pub async fn distill_macro(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Json(body): Json<DistillMacroBody>,
) -> Result<Json<Value>, ApiError> {
    let (primary, _) = resolve_device_aliases(
        body.device_id.as_deref(),
        &state.devices,
        mesh.as_ref().map(|e| &e.0),
    )
    .await;
    let out = distill_trajectory_to_macro(
        &primary,
        &body.name,
        body.description.as_deref().unwrap_or(""),
        body.auto_parameterize.unwrap_or(true),
    )
    .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(out))
}

/// `POST /api/live-control/macros/run-heal`
pub async fn run_macro_heal(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Json(body): Json<RunMacroHealBody>,
) -> Result<Json<Value>, ApiError> {
    let mesh_opt = mesh.as_ref().map(|e| e.0.clone());
    let (primary, _) = resolve_device_aliases(
        body.device_id.as_deref(),
        &state.devices,
        mesh_opt.as_ref(),
    )
    .await;
    let display_id = body.display_id.unwrap_or(0);
    let provider = Arc::new(DeviceControlToolProvider::with_bus(
        state.devices.clone(),
        mesh_opt,
        Some(state.bus.clone()),
    ));
    let is_phone = provider.is_phone_device_id(&primary).await;
    let vars = body.vars.unwrap_or_default();
    let persist_healed = body.persist_healed.unwrap_or(true);

    let report = run_macro_with_self_heal(
        &body.name,
        &vars,
        persist_healed,
        {
            let provider = provider.clone();
            let primary = primary.clone();
            move |_idx, step| {
                let provider = provider.clone();
                let primary = primary.clone();
                async move {
                    let dsl = macro_step_to_dsl(&step)?;
                    execute_live_input(&primary, is_phone, display_id, &dsl, None, true, {
                        let provider = provider.clone();
                        let primary = primary.clone();
                        move |act, params| {
                            let provider = provider.clone();
                            let primary = primary.clone();
                            async move {
                                provider
                                    .invoke_rpc_for_device_id(&primary, &act, params, None)
                                    .await
                            }
                        }
                    })
                    .await
                }
            }
        },
        {
            let provider = provider.clone();
            let primary = primary.clone();
            move |_idx, mut step, _reason| {
                let provider = provider.clone();
                let primary = primary.clone();
                async move {
                    let Some(target) = step
                        .get("target")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                    else {
                        return Ok(None);
                    };

                    let p_ref = &provider;
                    let d_ref = &primary;
                    let _ = run_control_observe(
                        &primary,
                        is_phone,
                        &json!({ "display_id": display_id, "som": true }),
                        move |act, params| async move {
                            p_ref
                                .invoke_rpc_for_device_id(d_ref, &act, params, None)
                                .await
                        },
                    )
                    .await;

                    if let Some(mark) = find_cached_mark_by_label(&primary, display_id, &target) {
                        step["x"] = json!(mark.cx);
                        step["y"] = json!(mark.cy);
                        return Ok(Some(step));
                    }

                    if let Some(frame) = LiveFrameRing::global().latest_fresh_frame(
                        &primary,
                        display_id,
                        std::time::Duration::from_secs(5),
                    ) {
                        let (sw, sh) = cached_screen_dimensions(&primary, display_id)
                            .unwrap_or((frame.width, frame.height));
                        if let Some(client) = PointerLaneClient::from_env() {
                            if let Ok(hit) = client.locate(&target, &frame.jpeg_b64, sw, sh).await {
                                step["x"] = json!(hit.x.round() as i64);
                                step["y"] = json!(hit.y.round() as i64);
                                return Ok(Some(step));
                            }
                        }
                        let grounder = LocalVisualGrounder::from_env();
                        if grounder.is_available().await {
                            if let Ok(hit) = grounder
                                .locate_bytes(&target, &frame.jpeg_bytes, sw, sh, true)
                                .await
                            {
                                step["x"] = json!(hit.x.round() as i64);
                                step["y"] = json!(hit.y.round() as i64);
                                return Ok(Some(step));
                            }
                        }
                    }

                    Ok(None)
                }
            }
        },
    )
    .await
    .map_err(map_live_err)?;

    Ok(Json(report))
}

/// `POST /api/live-control/bench`
pub async fn run_benchmark() -> Json<Value> {
    Json(run_offline_live_benchmark().await)
}

/// `POST /api/live-control/draw`
pub async fn draw_overlay(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Json(mut body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let requested = body
        .get("device_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let (primary, _) = resolve_device_aliases(
        requested.as_deref(),
        &state.devices,
        mesh.as_ref().map(|e| &e.0),
    )
    .await;
    let dry_run = body
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if let Some(obj) = body.as_object_mut() {
        obj.remove("device_id");
    }
    let ev = overlay_event_from_params(&primary, &body, dry_run)
        .map_err(|err| ApiError::new(StatusCode::BAD_REQUEST, err))?;
    DeviceTakeoverArbiter::global().emit_overlay(ev.clone());
    Ok(Json(json!({
        "ok": true,
        "device_id": primary,
        "overlay": ev,
    })))
}

/// `POST /api/live-control/confirm/{confirm_id}`
pub async fn resolve_confirm(
    Path(confirm_id): Path<String>,
    Json(body): Json<ConfirmResolveBody>,
) -> Result<Json<Value>, ApiError> {
    let reason = body.reason.unwrap_or_default();
    let req = LiveConfirmBroker::global()
        .resolve(&confirm_id, body.allow, &reason)
        .map_err(|err| ApiError::new(StatusCode::NOT_FOUND, err))?;
    Ok(Json(json!({
        "ok": true,
        "confirm_id": req.confirm_id,
        "approved": body.allow,
        "device_id": req.device_id,
    })))
}

/// `POST /api/live-control/emergency-stop`
pub async fn emergency_stop(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    body: Option<Json<EmergencyStopBody>>,
) -> Json<Value> {
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let reason = req.reason;
    let mesh_opt = mesh.as_ref().map(|e| e.0.clone());

    let (remote_release_id, cancelled, stopped, aliases_for_release) = if req
        .device_id
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
    {
        let (primary, aliases) = resolve_device_aliases(
            req.device_id.as_deref(),
            &state.devices,
            mesh_opt.as_ref(),
        )
        .await;
        let mut cancelled = 0usize;
        let mut stopped = Vec::new();
        for alias in &aliases {
            let _ = MotorEpisodeRegistry::global().stop_device(alias);
            cancelled += LiveConfirmBroker::global().cancel_all(Some(alias), "用户触发紧急停止");
            stopped.extend(DeviceTakeoverArbiter::global().emergency_stop(Some(alias), reason.clone()));
        }
        let remote_id = (!aliases.iter().any(|a| a == "local")).then_some(primary);
        (remote_id, cancelled, stopped, aliases)
    } else {
        let _ = MotorEpisodeRegistry::global().stop_all();
        let cancelled = LiveConfirmBroker::global().cancel_all(None, "用户触发全局紧急停止");
        let stopped = DeviceTakeoverArbiter::global().emergency_stop(None, reason);
        (None, cancelled, stopped, vec!["local".to_owned()])
    };

    release_local_inputs_best_effort(&aliases_for_release).await;
    if let Some(target_id) = remote_release_id {
        let devices_c = state.devices.clone();
        let mesh_c = mesh_opt;
        tokio::spawn(async move {
            let provider = DeviceControlToolProvider::new(devices_c, mesh_c);
            if !provider.is_phone_device_id(&target_id).await {
                let _ = provider
                    .invoke_rpc_for_device_id(
                        &target_id,
                        "desktop.control",
                        json!({ "mode": "release_inputs" }),
                        Some(3_000),
                    )
                    .await;
            }
        });
    }

    Json(json!({
        "ok": true,
        "cancelled_confirms": cancelled,
        "stopped": stopped.iter().map(|s| json!({
            "device_id": s.device_id,
            "controlState": s.to_control_state_json(),
        })).collect::<Vec<_>>(),
    }))
}

#[derive(Debug, Deserialize)]
pub struct MotorStepBody {
    #[serde(default)]
    pub device_id: Option<String>,
    pub objective: String,
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub display_id: Option<i32>,
    #[serde(default)]
    pub action_only: Option<bool>,
    #[serde(default)]
    pub execute: Option<bool>,
    #[serde(default)]
    pub draw_cursor: Option<bool>,
    #[serde(default)]
    pub fovea_zoom: Option<bool>,
    #[serde(default)]
    pub pointer_x: Option<f64>,
    #[serde(default)]
    pub pointer_y: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub struct MotorRunBody {
    #[serde(default)]
    pub device_id: Option<String>,
    pub objective: String,
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub display_id: Option<i32>,
    #[serde(default)]
    pub max_steps: Option<usize>,
    #[serde(default)]
    pub max_seconds: Option<u64>,
    #[serde(default)]
    pub action_only: Option<bool>,
    #[serde(default)]
    pub slice_ms: Option<u64>,
    #[serde(default)]
    pub draw_cursor: Option<bool>,
    #[serde(default)]
    pub fovea_zoom: Option<bool>,
    #[serde(default)]
    pub pointer_x: Option<f64>,
    #[serde(default)]
    pub pointer_y: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct MotorStopBody {
    #[serde(default)]
    pub device_id: Option<String>,
}

/// `GET /api/live-control/motor/status`
pub async fn get_motor_status() -> Json<Value> {
    let client = LocalMotorClient::from_env();
    let health = client.health().await;
    let active = MotorEpisodeRegistry::global().list_active();
    Json(json!({
        "ok": true,
        "health": health,
        "config": client.config(),
        "active_episodes": active,
    }))
}

/// `POST /api/live-control/motor/step`
pub async fn step_motor(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Json(body): Json<MotorStepBody>,
) -> Result<Json<Value>, ApiError> {
    let mesh_opt = mesh.as_ref().map(|e| e.0.clone());
    let (primary, _) = resolve_device_aliases(
        body.device_id.as_deref(),
        &state.devices,
        mesh_opt.as_ref(),
    )
    .await;
    let provider = DeviceControlToolProvider::with_bus(
        state.devices.clone(),
        mesh_opt,
        Some(state.bus.clone()),
    );
    let opts = MotorRunOptions {
        objective: body.objective,
        hint: body.hint,
        display: body.display,
        display_id: body.display_id.unwrap_or(0),
        max_steps: 1,
        max_seconds: 15,
        action_only: body.action_only.unwrap_or(false),
        slice_ms: 33,
        draw_cursor: body.draw_cursor.unwrap_or(false),
        fovea_zoom: body.fovea_zoom.unwrap_or(true),
        pointer_x: body.pointer_x,
        pointer_y: body.pointer_y,
    };
    let client = LocalMotorClient::from_env();
    let res = run_motor_single_step(
        &client,
        &primary,
        &opts,
        body.execute.unwrap_or(false),
        |act, params| {
            let p = &provider;
            let d = &primary;
            async move { p.invoke_rpc_for_device_id(d, &act, params, None).await }
        },
    )
    .await
    .map_err(map_live_err)?;
    Ok(Json(res))
}

/// `POST /api/live-control/motor/run`
pub async fn run_motor(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Json(body): Json<MotorRunBody>,
) -> Result<Json<Value>, ApiError> {
    let mesh_opt = mesh.as_ref().map(|e| e.0.clone());
    let (primary, _) = resolve_device_aliases(
        body.device_id.as_deref(),
        &state.devices,
        mesh_opt.as_ref(),
    )
    .await;
    let provider = DeviceControlToolProvider::with_bus(
        state.devices.clone(),
        mesh_opt,
        Some(state.bus.clone()),
    );
    let opts = MotorRunOptions {
        objective: body.objective,
        hint: body.hint,
        display: body.display,
        display_id: body.display_id.unwrap_or(0),
        max_steps: body.max_steps.unwrap_or(30),
        max_seconds: body.max_seconds.unwrap_or(25),
        action_only: body.action_only.unwrap_or(false),
        slice_ms: body.slice_ms.unwrap_or(33),
        draw_cursor: body.draw_cursor.unwrap_or(false),
        fovea_zoom: body.fovea_zoom.unwrap_or(true),
        pointer_x: body.pointer_x,
        pointer_y: body.pointer_y,
    };
    let client = LocalMotorClient::from_env();
    let report = run_motor_episode(&client, &primary, opts, None, |act, params| {
        let p = &provider;
        let d = &primary;
        async move { p.invoke_rpc_for_device_id(d, &act, params, None).await }
    })
    .await
    .map_err(map_live_err)?;
    Ok(Json(serde_json::to_value(report).unwrap_or_else(|_| json!({ "ok": true }))))
}

/// `POST /api/live-control/motor/stop`
pub async fn stop_motor(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    body: Option<Json<MotorStopBody>>,
) -> Json<Value> {
    let req = body.map(|Json(b)| b).unwrap_or_default();
    if req
        .device_id
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
    {
        let (primary, aliases) = resolve_device_aliases(
            req.device_id.as_deref(),
            &state.devices,
            mesh.as_ref().map(|e| &e.0),
        )
        .await;
        let mut stopped = false;
        for alias in &aliases {
            if MotorEpisodeRegistry::global().stop_device(alias) {
                stopped = true;
            }
        }
        Json(json!({
            "ok": true,
            "device_id": primary,
            "stopped": stopped,
        }))
    } else {
        let count = MotorEpisodeRegistry::global().stop_all();
        Json(json!({
            "ok": true,
            "stopped_count": count,
        }))
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct TextScreenHistoryQuery {
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub q: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct TextScreenStartBody {
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub interval_ms: Option<u64>,
    #[serde(default)]
    pub min_diff_percent: Option<f32>,
    #[serde(default)]
    pub max_edge: Option<u32>,
    #[serde(default)]
    pub quality: Option<u8>,
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub display_id: Option<i32>,
    #[serde(default)]
    pub stale_refresh_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct TextScreenStopBody {
    #[serde(default)]
    pub device_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct TextScreenScanBody {
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub display_id: Option<i32>,
    #[serde(default)]
    pub max_edge: Option<u32>,
    #[serde(default)]
    pub quality: Option<u8>,
    #[serde(default)]
    pub force: Option<bool>,
}

/// `GET /api/live-control/text-screen/status`
pub async fn get_text_screen_status(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Query(query): Query<LiveDeviceQuery>,
) -> Json<Value> {
    let (primary, _aliases) = resolve_device_aliases(
        query.device_id.as_deref(),
        &state.devices,
        mesh.as_ref().map(|e| &e.0),
    )
    .await;
    let status = LiveTextScreenEngine::global().status(&primary);
    Json(json!({
        "ok": true,
        "device_id": primary,
        "status": status,
    }))
}

/// `POST /api/live-control/text-screen/start`
pub async fn start_text_screen(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Json(body): Json<TextScreenStartBody>,
) -> Json<Value> {
    let mesh_opt = mesh.map(|Extension(m)| m);
    let (primary, _aliases) =
        resolve_device_aliases(body.device_id.as_deref(), &state.devices, mesh_opt.as_ref()).await;
    let mut cfg = TextScreenConfig::default();
    if let Some(v) = body.interval_ms {
        cfg.interval_ms = v;
    }
    if let Some(v) = body.min_diff_percent {
        cfg.min_diff_percent = v;
    }
    if let Some(v) = body.max_edge {
        cfg.max_edge = v;
    }
    if let Some(v) = body.quality {
        cfg.quality = v;
    }
    if let Some(v) = body.display {
        cfg.display = Some(v);
    }
    if let Some(v) = body.display_id {
        cfg.display_id = v;
    }
    if let Some(v) = body.stale_refresh_secs {
        cfg.stale_refresh_secs = v;
    }
    let provider = DeviceControlToolProvider::new(state.devices.clone(), mesh_opt);
    let llm: Arc<dyn crate::llm::LlmClient> = state.llm.api().clone();
    let status = LiveTextScreenEngine::global().start_scanner(&primary, provider, llm, cfg);
    Json(json!({
        "ok": true,
        "device_id": primary,
        "status": status,
    }))
}

/// `POST /api/live-control/text-screen/stop`
pub async fn stop_text_screen(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    body: Option<Json<TextScreenStopBody>>,
) -> Json<Value> {
    let requested = body.as_ref().and_then(|b| b.device_id.as_deref());
    let (primary, _aliases) =
        resolve_device_aliases(requested, &state.devices, mesh.as_ref().map(|e| &e.0)).await;
    let status = LiveTextScreenEngine::global().stop_scanner(&primary);
    Json(json!({
        "ok": true,
        "device_id": primary,
        "status": status,
    }))
}

/// `POST /api/live-control/text-screen/scan`
pub async fn scan_text_screen_now(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    body: Option<Json<TextScreenScanBody>>,
) -> Result<Json<Value>, ApiError> {
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let mesh_opt = mesh.map(|Extension(m)| m);
    let (primary, _aliases) =
        resolve_device_aliases(req.device_id.as_deref(), &state.devices, mesh_opt.as_ref()).await;
    let provider = DeviceControlToolProvider::new(state.devices.clone(), mesh_opt);
    let llm: Arc<dyn crate::llm::LlmClient> = state.llm.api().clone();
    let engine = LiveTextScreenEngine::global();
    let prev_status = engine.status(&primary);
    let display = req.display.or(prev_status.display);
    let display_id = req.display_id.unwrap_or(prev_status.display_id);
    let max_edge = req.max_edge.unwrap_or(prev_status.max_edge);
    let quality = req.quality.unwrap_or(78);
    let force = req.force.unwrap_or(true);

    let snapshot = engine
        .scan_once(
            &primary,
            &provider,
            &llm,
            display.as_deref(),
            display_id,
            max_edge,
            quality,
            force,
        )
        .await
        .map_err(|err| ApiError::new(StatusCode::BAD_GATEWAY, err))?;
    let status = engine.status(&primary);
    Ok(Json(json!({
        "ok": true,
        "device_id": primary,
        "skipped": snapshot.is_none(),
        "snapshot": snapshot,
        "status": status,
    })))
}

/// `GET /api/live-control/text-screen/history`
pub async fn get_text_screen_history(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Query(query): Query<TextScreenHistoryQuery>,
) -> Json<Value> {
    let (primary, _aliases) = resolve_device_aliases(
        query.device_id.as_deref(),
        &state.devices,
        mesh.as_ref().map(|e| &e.0),
    )
    .await;
    let items = LiveTextScreenEngine::global().history(
        &primary,
        query.limit.unwrap_or(20),
        query.q.as_deref(),
    );
    Json(json!({
        "ok": true,
        "device_id": primary,
        "count": items.len(),
        "items": items,
    }))
}

/// `GET /api/live-control/text-screen/stream`
pub async fn stream_text_screen(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Query(query): Query<LiveDeviceQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let (primary, aliases) = resolve_device_aliases(
        query.device_id.as_deref(),
        &state.devices,
        mesh.as_ref().map(|e| &e.0),
    )
    .await;
    let engine = LiveTextScreenEngine::global();
    let rx = engine.subscribe();
    let init_status = engine.status(&primary);
    let init_latest = init_status.latest.clone();

    let mut initial_events: Vec<Result<Event, Infallible>> = Vec::with_capacity(2);
    if let Ok(data) = serde_json::to_string(&TextScreenEvent::Status {
        device_id: primary.clone(),
        status: init_status,
    }) {
        initial_events.push(Ok(Event::default().event("status").data(data)));
    }
    if let Some(snap) = init_latest {
        if let Ok(data) = serde_json::to_string(&TextScreenEvent::Snapshot {
            device_id: primary.clone(),
            snapshot: snap,
        }) {
            initial_events.push(Ok(Event::default().event("snapshot").data(data)));
        }
    }

    let initial_stream = futures::stream::iter(initial_events);
    let live_stream = BroadcastStream::new(rx).filter_map(move |item| {
        let aliases = aliases.clone();
        async move {
            let ev = item.ok()?;
            let ev_dev = match &ev {
                TextScreenEvent::Snapshot { device_id, .. } => device_id,
                TextScreenEvent::Status { device_id, .. } => device_id,
                TextScreenEvent::Error { device_id, .. } => device_id,
            };
            let matches = aliases.iter().any(|a| a == ev_dev);
            if !matches {
                return None;
            }
            let event_name = match &ev {
                TextScreenEvent::Snapshot { .. } => "snapshot",
                TextScreenEvent::Status { .. } => "status",
                TextScreenEvent::Error { .. } => "error",
            };
            let data = serde_json::to_string(&ev).ok()?;
            Some(Ok::<Event, Infallible>(
                Event::default().event(event_name).data(data),
            ))
        }
    });

    let stream = initial_stream.chain(live_stream);
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}

#[derive(Debug, Default, Deserialize)]
pub struct ProactiveTriggerBody {
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub trigger: Option<String>,
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub active_window: Option<String>,
    #[serde(default)]
    pub include_screen: Option<bool>,
    #[serde(default)]
    pub speak_on_pet: Option<bool>,
    /// Legacy alias for `speak_on_pet`. Proactive pet triggers never initiate a global `voice_call`.
    #[serde(default)]
    pub initiate_call: Option<bool>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

fn time_period_label_zh(hour: u32) -> &'static str {
    match hour {
        0..=5 => "凌晨",
        6..=8 => "早上",
        9..=11 => "上午",
        12..=13 => "中午",
        14..=17 => "下午",
        18..=21 => "晚上",
        _ => "深夜",
    }
}

fn sanitize_proactive_opening_line(raw: &str, max_chars: usize) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for c in raw.trim().chars() {
        match c {
            '*' | '#' | '~' | '`' => {}
            '\n' | '\r' | '\t' => cleaned.push(' '),
            other => cleaned.push(other),
        }
    }
    let trimmed = cleaned
        .trim()
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '「' | '」'));
    let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (idx, ch) in collapsed.chars().enumerate() {
        if idx >= max_chars {
            break;
        }
        out.push(ch);
    }
    out.trim().to_owned()
}

fn fallback_proactive_opening_line(
    trigger: &str,
    hour: u32,
    active_window: Option<&str>,
    context: Option<&str>,
) -> String {
    if let Some(ctx) = context.map(str::trim).filter(|s| !s.is_empty()) {
        let short = sanitize_proactive_opening_line(ctx, 26);
        if !short.is_empty() {
            return format!("关于「{short}」，要我帮你继续处理一下吗？");
        }
    }
    if let Some(win) = active_window.map(str::trim).filter(|s| !s.is_empty()) {
        let short = sanitize_proactive_opening_line(win, 22);
        if !short.is_empty() {
            return format!("看你在忙「{short}」，有什么需要我顺手帮查或操作一下的吗？");
        }
    }
    match trigger {
        "task_followup" => "刚才那步处理完了，接下来要我继续做什么？".to_owned(),
        "manual" => {
            if hour <= 5 || hour >= 23 {
                "这么晚还在忙呀，现在有什么活可以分给我帮你跑吗？".to_owned()
            } else {
                "我在呢，现在手头忙什么，需要我帮你查点资料还是操作电脑？".to_owned()
            }
        }
        _ => {
            if hour <= 5 || hour >= 23 {
                "已经挺晚了，还在忙吗？有收尾的活可以丢给我先跑着。".to_owned()
            } else if (12..=13).contains(&hour) {
                "中午好，歇一会儿了吗？下午有啥安排可以先跟我说一声。".to_owned()
            } else {
                "忙了一阵了，进展还顺利吗？有需要查资料或后台跑的可以直接说。".to_owned()
            }
        }
    }
}

async fn detect_local_focused_window_hint() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let sock = std::env::var("NIRI_SOCKET").ok().filter(|s| !s.trim().is_empty()).or_else(|| {
            let run_dir = std::env::var("XDG_RUNTIME_DIR")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "/run/user/1000".to_owned());
            std::fs::read_dir(&run_dir).ok().and_then(|rd| {
                rd.filter_map(Result::ok)
                    .map(|e| e.path())
                    .find(|p| {
                        p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with("niri.") && n.ends_with(".sock"))
                    })
                    .map(|p| p.to_string_lossy().into_owned())
            })
        })?;

        let mut cmd = tokio::process::Command::new("niri");
        cmd.args(["msg", "-j", "focused-window"])
            .env("NIRI_SOCKET", &sock);
        let out = tokio::time::timeout(Duration::from_millis(900), cmd.output())
            .await
            .ok()?
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let val: Value = serde_json::from_slice(&out.stdout).ok()?;
        let app_id = val
            .get("app_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let title = val
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if title.is_empty() && app_id.is_empty() {
            return None;
        }
        let hint = if !title.is_empty() && !app_id.is_empty() {
            format!("{app_id} - {title}")
        } else if !title.is_empty() {
            title.to_owned()
        } else {
            app_id.to_owned()
        };
        Some(sanitize_proactive_opening_line(&hint, 48))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn is_system_injected_user_entry(content: &str) -> bool {
    let trimmed = content.trim_start();
    [
        "[Scheduled ",
        "[定时任务]",
        "[事件 ·",
        "[Background Fork Completed]",
        "[Delegation Completed]",
        "[System ",
        "[系统",
    ]
    .iter()
    .any(|prefix| trimmed.starts_with(prefix))
}

fn inspect_main_session_for_idle_checkin(
    entries: &[SessionEntry],
    now: DateTime<Utc>,
) -> (Option<i64>, usize) {
    let mut trailing_unanswered_asst = 0usize;
    for entry in entries.iter().rev() {
        if entry.role == MessageRole::User {
            // System-injected triggers (`[Scheduled Wake]`, `[事件 · ...]`, `[Background Fork
            // Completed]`) are NOT human replies and must never reset the unanswered backoff.
            if entry.tool_call_id.is_none()
                && !entry.content.trim().is_empty()
                && !is_system_injected_user_entry(&entry.content)
            {
                break;
            }
            continue;
        }
        if entry.role == MessageRole::Assistant && !entry.content.trim().is_empty() {
            trailing_unanswered_asst += 1;
        }
    }
    let last_human_age_secs = entries
        .iter()
        .rev()
        .find(|e| {
            e.role == MessageRole::User
                && e.tool_call_id.is_none()
                && !e.content.trim().is_empty()
                && !is_system_injected_user_entry(&e.content)
        })
        .map(|e| (now - e.created_at).num_seconds().max(0));
    (last_human_age_secs, trailing_unanswered_asst)
}

fn should_skip_idle_checkin(
    hour: u32,
    minute: u32,
    last_human_user_age_secs: Option<i64>,
    trailing_unanswered_assistant_count: usize,
) -> Option<&'static str> {
    let in_quiet_hours = (hour == 23 && minute >= 30) || hour < 7 || (hour == 7 && minute < 30);
    if in_quiet_hours && last_human_user_age_secs.is_none_or(|age| age > 25 * 60) {
        return Some("quiet_hours");
    }
    if trailing_unanswered_assistant_count >= 2 {
        return Some("unanswered_proactive_backoff");
    }
    None
}

/// `POST /api/live-control/proactive-trigger`
/// Generates a short, context-aware spoken opening line and optionally emits a desktop-pet-only
/// `PetProactive` cue over `/api/live-control/ws` (never a cross-device `voice_call` that rings phones).
pub async fn trigger_proactive_dialogue(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Json(body): Json<ProactiveTriggerBody>,
) -> Json<Value> {
    let (primary, aliases) = resolve_device_aliases(
        body.device_id.as_deref(),
        &state.devices,
        mesh.as_ref().map(|e| &e.0),
    )
    .await;
    let trigger = body
        .trigger
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("manual")
        .to_ascii_lowercase();
    let private_mode = LiveFrameRing::global().get_private_mode(&primary);
    let include_screen = body.include_screen.unwrap_or(true) && !private_mode.enabled;
    let is_local = aliases.iter().any(|a| a == "local");

    let active_window = if include_screen {
        body.active_window
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| sanitize_proactive_opening_line(s, 48))
            .or(if is_local {
                detect_local_focused_window_hint().await
            } else {
                None
            })
    } else {
        None
    };

    let screen_digest = if include_screen {
        LiveTextScreenEngine::global()
            .status(&primary)
            .latest
            .and_then(|snap| {
                let s = sanitize_proactive_opening_line(&snap.summary, 60);
                (!s.is_empty()).then_some(s)
            })
    } else {
        None
    };

    let memory_md = crate::autonomy::companion::read_companion_memory(&state.workspace_root);
    let tz = crate::autonomy::companion::resolve_owner_tz_offset(Some(&memory_md));
    let now_local = Utc::now().with_timezone(&tz);
    let hour = now_local.hour();
    let minute = now_local.minute();
    let period = time_period_label_zh(hour);
    let time_str = now_local.format("%H:%M").to_string();

    // Passive `idle_checkin` guardrails: enforce owner quiet hours (23:30~07:30 unless actively
    // chatting within 25 min) and unanswered-proactive backoff BEFORE burning an LLM call.
    if trigger == "idle_checkin" {
        if let Ok(main_sess) = state
            .runtime
            .sessions()
            .load_or_create_main(HUB_AGENT_ID)
            .await
        {
            let (last_human_age_secs, trailing_unanswered_asst) =
                inspect_main_session_for_idle_checkin(&main_sess.entries, Utc::now());
            if let Some(reason) = should_skip_idle_checkin(
                hour,
                minute,
                last_human_age_secs,
                trailing_unanswered_asst,
            ) {
                return Json(json!({
                    "ok": true,
                    "skipped": true,
                    "reason": reason,
                    "device_id": primary,
                    "trigger": trigger,
                    "call": null,
                }));
            }
        }
    }

    let hub_display_name = state
        .runtime
        .agents()
        .get(HUB_AGENT_ID)
        .map(|a| a.display_name().to_owned())
        .unwrap_or_else(|_| "智能中枢".to_owned());

    let mut ctx_parts = vec![format!("当前时间：{period} {time_str}")];
    if let Some(ref w) = active_window {
        ctx_parts.push(format!("用户当前前台窗口：{w}"));
    }
    if let Some(ref d) = screen_digest {
        ctx_parts.push(format!("最近屏幕摘要：{d}"));
    }
    if let Some(extra) = body.context.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        ctx_parts.push(format!(
            "补充事件：{}",
            sanitize_proactive_opening_line(extra, 120)
        ));
    }
    let context_summary = ctx_parts.join("；");

    let memory_excerpt: String = memory_md.trim().chars().take(1200).collect();
    let memory_section = if memory_excerpt.is_empty() {
        String::new()
    } else {
        format!("\n陪伴记忆摘要（COMPANION_MEMORY.md）：\n{memory_excerpt}\n")
    };

    let compose_prompt = format!(
        "你现在要以「{hub_display_name}」的身份，通过桌宠语音向用户主动说一句自然的开场白，引导对方接话聊天或交代任务。\n\
         触发类型：{trigger}\n\
         现场线索：{context_summary}{memory_section}\n\
         要求：\n\
         1. 必须简短、口语化、自然接地气（1~2句，严格不超过48个汉字），像身边靠谱伙伴自然搭话。\n\
         2. 如果知道用户当前窗口、时间点或记忆偏好，轻轻带一句即可，末尾顺带一个轻松开放的小问题方便对方接话。\n\
         3. 严禁卖萌、严禁“老板~”“主人”“嘿嘿”等肉麻称呼、严禁长篇汇报、严禁 Markdown 或括号动作描写。\n\
         4. **不要调用任何工具**，直接输出要说的话本身，不要加任何前缀或引号。"
    );

    let llm_line = {
        let temp_sid = format!(
            "bg-pet-proactive-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        let now = Utc::now();
        let bg_session = HotSession {
            id: temp_sid.clone(),
            agent_id: HUB_AGENT_ID.to_owned(),
            kind: SessionKind::Background,
            engine: SessionEngine::Api,
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.to_owned()),
            goal: Some("pet proactive opener compose".to_owned()),
            cwd: None,
            capability: Some("companion_compose".to_owned()),
            background: true,
            keep_open: false,
            status: SessionStatus::Active,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: Vec::new(),
            created_at: now,
            updated_at: now,
        };
        if state.runtime.sessions().create(&bg_session).await.is_ok() {
            let req = TurnRequest {
                agent_id: HUB_AGENT_ID.to_owned(),
                session_id: temp_sid.clone(),
                message: compose_prompt,
                images: Vec::new(),
                model_override: std::env::var("ASTMORA_COMPANION_MODEL")
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty()),
            };
            let turn_res =
                tokio::time::timeout(Duration::from_secs(12), state.runtime.run_turn(req, None))
                    .await;
            if turn_res.is_err() {
                state.runtime.stop(HUB_AGENT_ID, &temp_sid);
            }
            let _ = state
                .runtime
                .clear_window_attention(HUB_AGENT_ID, &temp_sid, None);
            let _ = state
                .runtime
                .sessions()
                .close_and_remove(HUB_AGENT_ID, &temp_sid)
                .await;
            turn_res
                .ok()
                .and_then(|res| res.ok())
                .map(|out| sanitize_proactive_opening_line(&out.content, 64))
                .filter(|s| s.chars().count() >= 4)
        } else {
            None
        }
    };

    // For passive `idle_checkin`, never spam canned fallback templates into `main` when LLM
    // composition failed (e.g. quota exhaustion / transient timeout).
    if trigger == "idle_checkin" && llm_line.is_none() {
        return Json(json!({
            "ok": true,
            "skipped": true,
            "reason": "compose_unavailable",
            "device_id": primary,
            "trigger": trigger,
            "call": null,
        }));
    }

    let opening_line = llm_line.unwrap_or_else(|| {
        fallback_proactive_opening_line(
            &trigger,
            hour,
            active_window.as_deref(),
            body.context.as_deref(),
        )
    });

    // Deliver into `intelligence-hub/main` so Shaniu remembers what she just said.
    // For passive `idle_checkin`, skip interrupting if the user is actively chatting in `main`.
    if trigger == "idle_checkin" {
        if let Ok(None) = state
            .runtime
            .deliver_proactive_assistant_message_if_idle(
                HUB_AGENT_ID,
                MAIN_SESSION_ID,
                &opening_line,
            )
            .await
        {
            return Json(json!({
                "ok": true,
                "skipped": true,
                "reason": "hub_main_active",
                "device_id": primary,
                "trigger": trigger,
                "call": null,
            }));
        }
    } else {
        let _ = state
            .runtime
            .deliver_proactive_assistant_message(HUB_AGENT_ID, MAIN_SESSION_ID, &opening_line)
            .await;
    }

    let speak_on_pet = body.speak_on_pet.or(body.initiate_call).unwrap_or(true);
    let pet_proactive = if speak_on_pet {
        Some(state.bus.emit_pet_proactive(NewPetProactiveCue {
            agent_id: HUB_AGENT_ID.to_owned(),
            agent_name: hub_display_name,
            session_id: MAIN_SESSION_ID.to_owned(),
            reason: format!("主动对话 ({trigger})"),
            opening_line: opening_line.clone(),
            urgency: VoiceCallUrgency::Normal,
        }))
    } else {
        None
    };

    Json(json!({
        "ok": true,
        "device_id": primary,
        "agent_id": HUB_AGENT_ID,
        "trigger": trigger,
        "opening_line": opening_line,
        "context_hint": context_summary,
        "private_mode_respected": private_mode.enabled,
        "pet_proactive": pet_proactive,
        "call": null,
    }))
}

/// `GET /api/live-control/metrics`
pub async fn get_metrics(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Query(query): Query<LiveDeviceQuery>,
) -> Json<Value> {
    let (primary, aliases) = resolve_device_aliases(
        query.device_id.as_deref(),
        &state.devices,
        mesh.as_ref().map(|e| &e.0),
    )
    .await;
    let summary = LiveMetricsStore::global().summary_for_aliases(&aliases);
    Json(json!({
        "ok": true,
        "device_id": primary,
        "metrics": summary,
    }))
}

/// `GET /api/live-control/ws`
pub async fn live_ws(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Query(query): Query<LiveDeviceQuery>,
) -> impl IntoResponse {
    let mesh_opt = mesh.map(|Extension(m)| m);
    let requested = query.device_id;
    let devices = state.devices.clone();
    let llm = state.llm.api().clone();
    let runtime = state.runtime.clone();
    let bus = state.bus.clone();
    let initial_robot_profile = crate::http::audio::read_robot_profile_json(&state);
    ws.on_upgrade(move |socket| {
        handle_live_ws(
            socket,
            devices,
            llm,
            runtime,
            mesh_opt,
            Some(bus),
            requested,
            initial_robot_profile,
        )
    })
}

fn build_ws_init_payload(
    primary: &str,
    aliases: &[String],
    external_voice_busy: bool,
    robot_profile: &Value,
) -> Value {
    let init_snap = DeviceTakeoverArbiter::global().snapshot(primary);
    json!({
        "type": "init",
        "device_id": primary,
        "controlState": init_snap.to_control_state_json(),
        "activeOverlays": collect_active_overlays(aliases),
        "pendingConfirms": collect_pending_confirms(aliases),
        "metrics": LiveMetricsStore::global().summary_for_aliases(aliases),
        "privateMode": LiveFrameRing::global().get_private_mode(primary),
        "externalVoiceBusy": external_voice_busy,
        "robotProfile": robot_profile,
    })
}

#[allow(clippy::too_many_arguments)]
async fn handle_live_ws(
    socket: WebSocket,
    devices: crate::devices::DeviceHub,
    llm: Arc<ApiLlmClient>,
    runtime: Runtime,
    mesh: Option<MeshManager>,
    bus: Option<AttentionBus>,
    requested_device_id: Option<String>,
    initial_robot_profile: Value,
) {
    let (mut primary, mut aliases) =
        resolve_device_aliases(requested_device_id.as_deref(), &devices, mesh.as_ref()).await;
    let dynamic_aliases: Arc<RwLock<HashSet<String>>> = Arc::new(RwLock::new(HashSet::new()));
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
    let mut active_cmd_cancel: Option<watch::Sender<bool>> = None;

    let writer_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    let arbiter = DeviceTakeoverArbiter::global();
    let confirm_broker = LiveConfirmBroker::global();

    let initial_ext_voice = bus
        .as_ref()
        .is_some_and(AttentionBus::has_active_external_voice_session);
    let _ = out_tx.send(Message::Text(
        build_ws_init_payload(&primary, &aliases, initial_ext_voice, &initial_robot_profile)
            .to_string()
            .into(),
    ));

    let mut takeover_rx = arbiter.subscribe();
    let mut gesture_rx = arbiter.subscribe_gestures();
    let mut overlay_rx = arbiter.subscribe_overlays();
    let mut confirm_req_rx = confirm_broker.subscribe_requests();
    let mut confirm_res_rx = confirm_broker.subscribe_resolutions();
    let mut bus_rx = bus.as_ref().map(AttentionBus::subscribe);

    loop {
        tokio::select! {
            biased;
            bus_ev = async {
                match bus_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                match bus_ev {
                    Ok(BusSignal::VoiceCall { event, call }) => {
                        let _ = out_tx.send(Message::Text(
                            json!({
                                "type": "voice_call",
                                "event": event,
                                "call": call,
                            })
                            .to_string()
                            .into(),
                        ));
                    }
                    Ok(BusSignal::PetProactive { cue }) => {
                        let _ = out_tx.send(Message::Text(
                            json!({
                                "type": "pet_proactive",
                                "cue": cue,
                            })
                            .to_string()
                            .into(),
                        ));
                    }
                    Ok(BusSignal::ExternalVoiceState { active }) => {
                        let _ = out_tx.send(Message::Text(
                            json!({
                                "type": "external_voice_state",
                                "active": active,
                            })
                            .to_string()
                            .into(),
                        ));
                    }
                    Ok(BusSignal::RobotProfileUpdated { payload }) => {
                        let _ = out_tx.send(Message::Text(
                            json!({
                                "type": "robot_profile",
                                "profile": payload,
                            })
                            .to_string()
                            .into(),
                        ));
                    }
                    Ok(BusSignal::NoticePublished { notice }) => {
                        if !matches!(notice.attention_level, crate::bus::AttentionLevel::L0) {
                            let _ = out_tx.send(Message::Text(
                                json!({
                                    "type": "notice",
                                    "notice": notice,
                                })
                                .to_string()
                                .into(),
                            ));
                        }
                    }
                    Ok(BusSignal::Choice { event, id, choice, .. }) if event == "created" => {
                        let _ = out_tx.send(Message::Text(
                            json!({
                                "type": "notice",
                                "notice": {
                                    "id": id,
                                    "level": "warning",
                                    "attention_level": "L3",
                                    "category": "decision",
                                    "title": format!("待决策：{}", choice.title),
                                    "detail": choice.prompt.unwrap_or_default(),
                                    "agent_id": choice.agent_id,
                                    "agent_name": choice.agent_name.unwrap_or_default(),
                                    "session_id": choice.session_id,
                                },
                            })
                            .to_string()
                            .into(),
                        ));
                    }
                    Ok(BusSignal::ApprovalEscalated { approval, .. }) => {
                        let title = approval
                            .get("summary")
                            .or_else(|| approval.get("tool"))
                            .and_then(Value::as_str)
                            .unwrap_or("有高危操作等待审批");
                        let _ = out_tx.send(Message::Text(
                            json!({
                                "type": "notice",
                                "notice": {
                                    "id": approval.get("id").and_then(Value::as_str).unwrap_or("approval"),
                                    "level": "warning",
                                    "attention_level": "L3",
                                    "category": "approval",
                                    "title": format!("待审批：{title}"),
                                    "detail": "点击查看并确认",
                                },
                            })
                            .to_string()
                            .into(),
                        ));
                    }
                    _ => {}
                }
            }
            msg = takeover_rx.recv() => {
                if let Ok(snap) = msg {
                    if matches_live_aliases(&aliases, &dynamic_aliases, &snap.device_id) {
                        if snap.human_takeover {
                            if let Some(prev) = active_cmd_cancel.take() {
                                let _ = prev.send(true);
                            }
                        }
                        let _ = out_tx.send(Message::Text(json!({
                            "type": "takeover_changed",
                            "device_id": snap.device_id,
                            "controlState": snap.to_control_state_json(),
                        }).to_string().into()));
                    }
                }
            }
            msg = gesture_rx.recv() => {
                if let Ok(gesture) = msg {
                    if matches_live_aliases(&aliases, &dynamic_aliases, &gesture.device_id) {
                        let _ = out_tx.send(Message::Text(json!({
                            "type": "ai_gesture",
                            "gesture": gesture,
                        }).to_string().into()));
                    }
                }
            }
            msg = overlay_rx.recv() => {
                if let Ok(overlay) = msg {
                    if matches_live_aliases(&aliases, &dynamic_aliases, &overlay.device_id) {
                        let _ = out_tx.send(Message::Text(json!({
                            "type": "overlay_draw",
                            "overlay": overlay,
                        }).to_string().into()));
                    }
                }
            }
            msg = confirm_req_rx.recv() => {
                if let Ok(req) = msg {
                    if matches_live_aliases(&aliases, &dynamic_aliases, &req.device_id) {
                        let _ = out_tx.send(Message::Text(json!({
                            "type": "confirm_request",
                            "confirm": req,
                        }).to_string().into()));
                    }
                }
            }
            msg = confirm_res_rx.recv() => {
                if let Ok(res) = msg {
                    if matches_live_aliases(&aliases, &dynamic_aliases, &res.device_id) {
                        let _ = out_tx.send(Message::Text(json!({
                            "type": "confirm_resolved",
                            "resolution": res,
                        }).to_string().into()));
                    }
                }
            }
            ws_msg = ws_rx.next() => {
                match ws_msg {
                    Some(Ok(Message::Text(raw))) => {
                        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
                            continue;
                        };
                        let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
                        match kind {
                            "ping" => {
                                let _ = out_tx.send(Message::Text(json!({ "type": "pong" }).to_string().into()));
                            }
                            "switch_device" => {
                                let next_req = val
                                    .get("device_id")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty());
                                let (new_primary, new_aliases) =
                                    resolve_device_aliases(next_req, &devices, mesh.as_ref()).await;
                                primary = new_primary;
                                aliases = new_aliases;
                                if let Ok(mut set) = dynamic_aliases.write() {
                                    set.clear();
                                }
                                let ext_voice = bus
                                    .as_ref()
                                    .is_some_and(AttentionBus::has_active_external_voice_session);
                                let _ = out_tx.send(Message::Text(
                                    build_ws_init_payload(&primary, &aliases, ext_voice, &initial_robot_profile)
                                        .to_string()
                                        .into(),
                                ));
                            }
                            "set_mode" => {
                                let raw_mode = val.get("mode").and_then(Value::as_str).unwrap_or("");
                                if let Some(mode) = ControlMode::parse(raw_mode) {
                                    for alias in &aliases {
                                        let _ = arbiter.set_control_mode(alias, mode);
                                    }
                                }
                            }
                            "human_input" => {
                                if let Some(prev) = active_cmd_cancel.take() {
                                    let _ = prev.send(true);
                                }
                                for alias in &aliases {
                                    let _ = arbiter.set_human_takeover(alias, Some("用户物理接管".to_owned()));
                                }
                            }
                            "resume_agent" => {
                                for alias in &aliases {
                                    let _ = arbiter.resume_agent(alias);
                                }
                            }
                            "emergency_stop" => {
                                if let Some(prev) = active_cmd_cancel.take() {
                                    let _ = prev.send(true);
                                }
                                let reason = val.get("reason").and_then(Value::as_str).map(str::to_owned);
                                for alias in &aliases {
                                    confirm_broker.cancel_all(Some(alias), "WS 急停触发");
                                    let _ = arbiter.emergency_stop(Some(alias), reason.clone());
                                }
                                if let Ok(set) = dynamic_aliases.read() {
                                    for extra in set.iter() {
                                        confirm_broker.cancel_all(Some(extra), "WS 急停触发");
                                        let _ = arbiter.emergency_stop(Some(extra), reason.clone());
                                    }
                                }
                                let aliases_clone = aliases.clone();
                                let devices_c = devices.clone();
                                let mesh_c = mesh.clone();
                                let bus_c = bus.clone();
                                let primary_c = primary.clone();
                                tokio::spawn(async move {
                                    release_local_inputs_best_effort(&aliases_clone).await;
                                    if !aliases_clone.iter().any(|a| a == "local") {
                                        let provider = DeviceControlToolProvider::with_bus(
                                            devices_c,
                                            mesh_c,
                                            bus_c,
                                        );
                                        if !provider.is_phone_device_id(&primary_c).await {
                                            let _ = provider
                                                .invoke_rpc_for_device_id(
                                                    &primary_c,
                                                    "desktop.control",
                                                    json!({ "mode": "release_inputs" }),
                                                    Some(3_000),
                                                )
                                                .await;
                                        }
                                    }
                                });
                            }
                            "cancel_plan" => {
                                if let Some(prev) = active_cmd_cancel.take() {
                                    let _ = prev.send(true);
                                }
                            }
                            "confirm_response" => {
                                let cid = val.get("confirm_id").and_then(Value::as_str).unwrap_or("");
                                let allow = val.get("allow").and_then(Value::as_bool).unwrap_or(false);
                                let reason = val.get("reason").and_then(Value::as_str).unwrap_or("");
                                let _ = confirm_broker.resolve(cid, allow, reason);
                            }
                            "draw" => {
                                let dry_run = val.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
                                if let Ok(ev) = overlay_event_from_params(&primary, &val, dry_run) {
                                    arbiter.emit_overlay(ev);
                                }
                            }
                            "command" => {
                                let text = val.get("text").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                                if text.is_empty() {
                                    continue;
                                }
                                let display_id = val.get("display_id").and_then(Value::as_i64).unwrap_or(0) as i32;
                                let display = val
                                    .get("display")
                                    .and_then(Value::as_str)
                                    .map(|s| s.trim().to_owned())
                                    .filter(|s| !s.is_empty());
                                let pointer = match (
                                    val.get("pointer_x").and_then(Value::as_f64),
                                    val.get("pointer_y").and_then(Value::as_f64),
                                ) {
                                    (Some(px), Some(py)) if px.is_finite() && py.is_finite() => {
                                        Some((px, py))
                                    }
                                    _ => None,
                                };
                                let req_id = val.get("request_id").and_then(Value::as_str).map(str::to_owned);
                                let devices_c = devices.clone();
                                let llm_c = llm.clone();
                                let runtime_c = runtime.clone();
                                let mesh_c = mesh.clone();
                                let bus_c = bus.clone();
                                let primary_c = primary.clone();
                                let aliases_c = aliases.clone();
                                let dyn_c = Arc::clone(&dynamic_aliases);
                                let out_c = out_tx.clone();
                                // Cancel any previous in-flight command so stale rounds never
                                // collide with or talk over the user's new instruction.
                                if let Some(prev) = active_cmd_cancel.take() {
                                    let _ = prev.send(true);
                                }
                                let (cmd_cancel_tx, cancel_rx) = watch::channel(false);
                                active_cmd_cancel = Some(cmd_cancel_tx);
                                // Spawn so blocking Confirm Pill wait or streaming plan never stalls WS reader loop.
                                tokio::spawn(async move {
                                    let provider = Arc::new(DeviceControlToolProvider::with_bus(
                                        devices_c,
                                        mesh_c,
                                        bus_c,
                                    ));
                                    let (ev_tx, mut ev_rx) =
                                        mpsc::unbounded_channel::<LivePlannerEvent>();
                                    let out_ev = out_c.clone();
                                    let req_ev = req_id.clone();
                                    let fwd = tokio::spawn(async move {
                                        while let Some(ev) = ev_rx.recv().await {
                                            let _ = out_ev.send(Message::Text(
                                                json!({
                                                    "type": "planner_event",
                                                    "request_id": req_ev,
                                                    "event": ev,
                                                })
                                                .to_string()
                                                .into(),
                                            ));
                                        }
                                    });

                                    let res = run_smart_live_command(
                                        llm_c,
                                        runtime_c,
                                        provider,
                                        &primary_c,
                                        &text,
                                        display_id,
                                        display,
                                        pointer,
                                        true,
                                        cancel_rx,
                                        Some(ev_tx),
                                        |resolved| {
                                            if let Ok(mut set) = dyn_c.write() {
                                                set.insert(resolved.id.clone());
                                                if !resolved.node_id.trim().is_empty() {
                                                    set.insert(resolved.node_id.clone());
                                                }
                                                if !resolved.name.trim().is_empty() {
                                                    set.insert(resolved.name.clone());
                                                }
                                            }
                                        },
                                    )
                                    .await;
                                    let _ = fwd.await;

                                    let metrics = LiveMetricsStore::global().summary_for_aliases(&aliases_c);
                                    let reply = match res {
                                        Ok(data) => {
                                            let eff_id = data
                                                .get("target_device_id")
                                                .and_then(Value::as_str)
                                                .unwrap_or(&primary_c)
                                                .to_owned();
                                            json!({
                                                "type": "command_result",
                                                "request_id": req_id,
                                                "device_id": eff_id,
                                                "ok": true,
                                                "result": data,
                                                "metrics": metrics,
                                            })
                                        }
                                        Err(err) => json!({
                                            "type": "command_result",
                                            "request_id": req_id,
                                            "device_id": primary_c,
                                            "ok": false,
                                            "error": err,
                                            "metrics": metrics,
                                        }),
                                    };
                                    let _ = out_c.send(Message::Text(reply.to_string().into()));
                                });
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }

    writer_task.abort();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use async_trait::async_trait;
    use axum::{
        body::Body,
        http::{Method, Request},
        routing::{delete, get, post},
        Router,
    };
    use tower::ServiceExt;

    use crate::{
        bus::AttentionBus,
        capability::CapabilityRegistry,
        config::ConfigStore,
        devices::DeviceHub,
        domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
        llm::{AcpRuntime, CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError, LlmHub, LlmStore},
        memory::MemoryStore,
        runtime::{CompactPolicy, Runtime},
    };

    struct DummyLlm;

    #[async_trait]
    impl LlmClient for DummyLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Ok(CompletionResponse {
                id: "dummy".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "done \"ok\"".into(),
                ..Default::default()
            })
        }
    }

    fn test_live_router() -> (Router, DeviceHub, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let llm = LlmHub::new(
            Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
            AcpRuntime::default(),
        );
        let runtime = Runtime::with_custom_client(
            Arc::new(DummyLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        );
        let devices = DeviceHub::in_memory().expect("device hub");
        let config = ConfigStore::in_memory().expect("config store");
        let mesh = MeshManager::new(config.clone(), dir.path().join("mesh-home"));
        let state = AppState {
            llm,
            runtime,
            workspace_root: dir.path().to_path_buf(),
            bus: AttentionBus::in_memory().unwrap(),
            devices: devices.clone(),
            shared_db: Arc::new(std::sync::Mutex::new(
                rusqlite::Connection::open_in_memory().unwrap(),
            )),
            config,
        };
        let app = Router::new()
            .route("/api/live-control/state", get(get_state))
            .route("/api/live-control/mode", post(set_mode))
            .route("/api/live-control/command", post(execute_command))
            .route("/api/live-control/plan", post(plan_live))
            .route("/api/live-control/draw", post(draw_overlay))
            .route("/api/live-control/confirm/{confirm_id}", post(resolve_confirm))
            .route("/api/live-control/emergency-stop", post(emergency_stop))
            .route("/api/live-control/metrics", get(get_metrics))
            .route(
                "/api/live-control/private-mode",
                get(get_private_mode).post(set_private_mode),
            )
            .route(
                "/api/live-control/app-notes",
                get(list_app_notes).post(add_app_note),
            )
            .route("/api/live-control/app-notes/{app}", delete(delete_app_notes))
            .route("/api/live-control/macros", get(list_macros))
            .route("/api/live-control/macros/distill", post(distill_macro))
            .route("/api/live-control/macros/run-heal", post(run_macro_heal))
            .route("/api/live-control/bench", post(run_benchmark))
            .route("/api/live-control/motor/status", get(get_motor_status))
            .route("/api/live-control/motor/step", post(step_motor))
            .route("/api/live-control/motor/run", post(run_motor))
            .route("/api/live-control/motor/stop", post(stop_motor))
            .route(
                "/api/live-control/proactive-trigger",
                post(trigger_proactive_dialogue),
            )
            .layer(Extension(mesh))
            .with_state(state);
        (app, devices, dir)
    }

    #[tokio::test]
    async fn live_control_state_mode_draw_and_emergency_stop_roundtrip() {
        let (app, _devices, _dir) = test_live_router();

        let state_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/live-control/state?device_id=http-test-dev-1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(state_resp.status(), StatusCode::OK);

        let mode_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/live-control/mode")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "device_id": "http-test-dev-1", "mode": "guide" }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mode_resp.status(), StatusCode::OK);
        let mode_val: Value = serde_json::from_slice(
            &axum::body::to_bytes(mode_resp.into_body(), 16 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(mode_val["controlState"]["control_mode"], "guide");

        let draw_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/live-control/draw")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "device_id": "http-test-dev-1",
                            "kind": "circle",
                            "x": 320,
                            "y": 240,
                            "radius": 36,
                            "label": "设置按钮"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(draw_resp.status(), StatusCode::OK);
        let draw_val: Value = serde_json::from_slice(
            &axum::body::to_bytes(draw_resp.into_body(), 16 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(draw_val["overlay"]["kind"], "circle");
        assert_eq!(draw_val["overlay"]["label"], "设置按钮");

        let stop_resp = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/live-control/emergency-stop")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "device_id": "http-test-dev-1", "reason": "test stop" })
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stop_resp.status(), StatusCode::OK);
        let stop_val: Value = serde_json::from_slice(
            &axum::body::to_bytes(stop_resp.into_body(), 16 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(stop_val["ok"], true);
        assert_eq!(stop_val["stopped"][0]["controlState"]["human_takeover"], true);
    }

    #[tokio::test]
    async fn live_control_command_enforces_guide_and_dry_run_and_records_metrics() {
        let (app, devices, _dir) = test_live_router();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let _guard = devices
            .register_connection_with_caps(
                "android-live-http-test",
                "mobile",
                Some("android"),
                Some("Live Test Phone"),
                Some("127.0.0.1"),
                crate::devices::DeviceCapabilities {
                    control: true,
                    os: Some("android".into()),
                    interactive: true,
                    visible: true,
                    ..Default::default()
                },
                tx,
            )
            .unwrap();

        // 1. Guide mode blocks mutating instant command
        let _ = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/live-control/mode")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "device_id": "android-live-http-test", "mode": "guide" })
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        let blocked_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/live-control/command")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "device_id": "android-live-http-test",
                            "text": "scroll down"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(blocked_resp.status(), StatusCode::CONFLICT);
        assert!(rx.try_recv().is_err());

        // 2. DryRun mode previews instant command without sending device_command
        let _ = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/live-control/mode")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "device_id": "android-live-http-test", "mode": "dry_run" })
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        let preview_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/live-control/command")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "device_id": "android-live-http-test",
                            "text": "向下滚"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(preview_resp.status(), StatusCode::OK);
        let preview_val: Value = serde_json::from_slice(
            &axum::body::to_bytes(preview_resp.into_body(), 16 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(preview_val["result"]["source"], "instant");
        assert_eq!(preview_val["result"]["steps"][0]["dry_run"], true);
        assert!(rx.try_recv().is_err());

        // 3. Metrics recorded
        let metrics_resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/live-control/metrics?device_id=android-live-http-test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(metrics_resp.status(), StatusCode::OK);
        let metrics_val: Value = serde_json::from_slice(
            &axum::body::to_bytes(metrics_resp.into_body(), 16 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(metrics_val["metrics"]["count"].as_u64().unwrap_or(0) >= 2);
    }

    #[tokio::test]
    async fn live_control_private_mode_app_notes_macros_and_bench_endpoints_work() {
        let (app, _devices, _dir) = test_live_router();

        // 1. Private mode roundtrip
        let pm_set = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/live-control/private-mode")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "device_id": "http-test-pm-dev",
                            "enabled": true,
                            "app_name": "WeChat",
                            "mask_rect": { "x": 10, "y": 20, "width": 300, "height": 400 }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(pm_set.status(), StatusCode::OK);

        let pm_get = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/live-control/private-mode?device_id=http-test-pm-dev")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(pm_get.status(), StatusCode::OK);
        let pm_val: Value = serde_json::from_slice(
            &axum::body::to_bytes(pm_get.into_body(), 16 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(pm_val["privateMode"]["enabled"], true);
        assert_eq!(pm_val["privateMode"]["app_name"], "WeChat");

        // 2. App notes add -> list -> delete cleanup
        let note_app = "__LiveHttpTestApp__";
        let note_add = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/live-control/app-notes")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "app_name": note_app, "note": "Prefer Enter to submit" })
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(note_add.status(), StatusCode::OK);

        let note_list = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/live-control/app-notes")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(note_list.status(), StatusCode::OK);
        let note_list_val: Value = serde_json::from_slice(
            &axum::body::to_bytes(note_list.into_body(), 16 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            note_list_val["notes"][note_app][0],
            "Prefer Enter to submit"
        );

        let note_del = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(format!("/api/live-control/app-notes/{note_app}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(note_del.status(), StatusCode::OK);

        // 3. Macros list & offline Six-Clocks benchmark
        let macros_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/live-control/macros")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(macros_resp.status(), StatusCode::OK);

        let bench_resp = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/live-control/bench")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bench_resp.status(), StatusCode::OK);
        let bench_val: Value = serde_json::from_slice(
            &axum::body::to_bytes(bench_resp.into_body(), 32 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(bench_val["ok"], true);
        assert_eq!(bench_val["summary"]["passed_runs"], 50);
    }

    #[tokio::test]
    async fn resolves_device_name_to_canonical_id_and_ignores_voice_filler() {
        let (app, devices, dir) = test_live_router();
        let (tx, _rx) = mpsc::unbounded_channel::<String>();
        let _guard = devices
            .register_connection_with_caps(
                "android-alias-test",
                "mobile",
                Some("android"),
                Some("Alias Test Phone"),
                Some("127.0.0.1"),
                crate::devices::DeviceCapabilities {
                    control: true,
                    os: Some("android".into()),
                    interactive: true,
                    visible: true,
                    ..Default::default()
                },
                tx,
            )
            .unwrap();

        let cfg = ConfigStore::in_memory().unwrap();
        let mesh = MeshManager::new(cfg, dir.path().join("mesh-alias"));
        let (primary, aliases) =
            resolve_device_aliases(Some("Alias Test Phone"), &devices, Some(&mesh)).await;
        assert_eq!(primary, "android-alias-test");
        assert!(aliases.iter().any(|a| a == "Alias Test Phone"));

        let filler_resp = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/live-control/command")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "device_id": "Alias Test Phone",
                            "text": "有有有，没事"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(filler_resp.status(), StatusCode::OK);
        let filler_val: Value = serde_json::from_slice(
            &axum::body::to_bytes(filler_resp.into_body(), 16 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(filler_val["device_id"], "android-alias-test");
        assert_eq!(filler_val["result"]["source"], "ignored");
        assert_eq!(filler_val["result"]["target_is_phone"], true);
    }

    #[test]
    fn live_command_and_plan_bodies_accept_virtual_display() {
        let cmd: LiveCommandBody = serde_json::from_value(json!({
            "device_id": "workstation",
            "text": "打开百度",
            "display": "@virtual"
        }))
        .unwrap();
        assert_eq!(cmd.display.as_deref(), Some("@virtual"));

        let plan: PlanLiveBody = serde_json::from_value(json!({
            "instruction": "打开计算器",
            "display": "@virtual"
        }))
        .unwrap();
        assert_eq!(plan.display.as_deref(), Some("@virtual"));
    }

    #[tokio::test]
    async fn motor_status_and_stop_endpoints_respond_cleanly() {
        let (app, _devices, _dir) = test_live_router();
        let stop_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/live-control/motor/stop")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "device_id": "http-motor-dev" }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stop_resp.status(), StatusCode::OK);
        let stop_val: Value = serde_json::from_slice(
            &axum::body::to_bytes(stop_resp.into_body(), 16 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(stop_val["ok"], true);
        assert_eq!(stop_val["stopped"], false);
    }

    #[test]
    fn sanitizes_and_falls_back_proactive_opening_lines_cleanly() {
        assert_eq!(
            sanitize_proactive_opening_line("  「**在忙代码吗？**\n要不要歇一下」  ", 20),
            "在忙代码吗？ 要不要歇一下"
        );
        let fallback = fallback_proactive_opening_line(
            "idle_checkin",
            1,
            Some("VS Code - main.rs"),
            None,
        );
        assert!(fallback.contains("VS Code - main.rs"));
        assert!(!fallback.contains("老板~"));

        let late_fallback = fallback_proactive_opening_line("idle_checkin", 1, None, None);
        assert!(late_fallback.contains("晚"));
    }

    #[test]
    fn idle_checkin_respects_quiet_hours_and_unanswered_backoff() {
        // Overnight quiet hours (23:30..07:30) skip idle_checkin unless the owner spoke recently.
        assert_eq!(should_skip_idle_checkin(0, 33, Some(3600), 0), Some("quiet_hours"));
        assert_eq!(should_skip_idle_checkin(3, 35, None, 0), Some("quiet_hours"));
        assert_eq!(should_skip_idle_checkin(7, 24, Some(7200), 0), Some("quiet_hours"));
        assert_eq!(should_skip_idle_checkin(23, 45, Some(2000), 0), Some("quiet_hours"));
        // Active conversation within 25 min overrides quiet hours if not already spamming.
        assert_eq!(should_skip_idle_checkin(0, 33, Some(600), 1), None);
        // Daytime (07:30..23:29) allows idle_checkin while trailing unanswered replies < 2.
        assert_eq!(should_skip_idle_checkin(7, 30, Some(3600), 1), None);
        assert_eq!(should_skip_idle_checkin(15, 10, Some(3600), 0), None);
        // >= 2 consecutive unanswered assistant messages pauses further idle check-ins.
        assert_eq!(
            should_skip_idle_checkin(15, 10, Some(3600), 2),
            Some("unanswered_proactive_backoff")
        );

        // System-injected `[Scheduled Wake]` entries must NOT reset unanswered assistant count.
        let now = Utc::now();
        let mk_entry = |seq: i64, role: MessageRole, content: &str| SessionEntry {
            seq,
            role,
            content: content.into(),
            thinking: None,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: now - chrono::Duration::minutes(10),
        };
        let entries = vec![
            mk_entry(1, MessageRole::User, "你好"),
            mk_entry(2, MessageRole::Assistant, "你好老板"),
            mk_entry(3, MessageRole::User, "[Scheduled Wake · id=sched_1] 巡检"),
            mk_entry(4, MessageRole::Assistant, "看你在忙，需要搭手吗？"),
        ];
        let (age, unanswered) = inspect_main_session_for_idle_checkin(&entries, now);
        assert!(age.is_some());
        assert_eq!(unanswered, 2);
    }

    #[tokio::test]
    async fn proactive_trigger_composes_via_intelligence_hub_and_delivers_to_main() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let mut hub = agents.get(HUB_AGENT_ID).unwrap();
        hub.name = "傻妞".to_owned();
        agents.save(&hub).unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let llm = LlmHub::new(
            Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
            AcpRuntime::default(),
        );

        struct ShaniuProactiveLlm;
        #[async_trait]
        impl LlmClient for ShaniuProactiveLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                Ok(CompletionResponse {
                    id: "shaniu-proactive".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "代码写累了吧，要不要歇会儿聊聊进展？".into(),
                    ..Default::default()
                })
            }
        }

        let runtime = Runtime::with_custom_client(
            Arc::new(ShaniuProactiveLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions.clone(),
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        );
        let devices = DeviceHub::in_memory().expect("device hub");
        let config = ConfigStore::in_memory().expect("config store");
        let mesh = MeshManager::new(config.clone(), dir.path().join("mesh-proactive"));
        let bus = AttentionBus::in_memory().unwrap();
        let mut bus_rx = bus.subscribe();
        let state = AppState {
            llm,
            runtime,
            workspace_root: dir.path().to_path_buf(),
            bus: bus.clone(),
            devices,
            shared_db: Arc::new(std::sync::Mutex::new(
                rusqlite::Connection::open_in_memory().unwrap(),
            )),
            config,
        };
        let app = Router::new()
            .route(
                "/api/live-control/proactive-trigger",
                post(trigger_proactive_dialogue),
            )
            .layer(Extension(mesh))
            .with_state(state);

        let resp = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/live-control/proactive-trigger")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "device_id": "local",
                            "trigger": "manual",
                            "include_screen": false,
                            "initiate_call": true
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let val: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 16 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(val["ok"], true);
        assert_eq!(val["agent_id"], HUB_AGENT_ID);
        assert_eq!(
            val["opening_line"],
            "代码写累了吧，要不要歇会儿聊聊进展？"
        );
        assert!(
            val["call"].is_null(),
            "proactive-trigger must never initiate a cross-device voice_call"
        );
        assert!(
            bus.voice_calls().list_active().is_empty(),
            "VoiceCallBroker must remain empty after proactive-trigger"
        );
        assert_eq!(val["pet_proactive"]["agent_id"], HUB_AGENT_ID);
        assert_eq!(val["pet_proactive"]["agent_name"], "傻妞");
        assert_eq!(
            val["pet_proactive"]["opening_line"],
            "代码写累了吧，要不要歇会儿聊聊进展？"
        );

        let mut saw_pet_proactive = false;
        while let Ok(sig) = bus_rx.try_recv() {
            match sig {
                BusSignal::VoiceCall { .. } => {
                    panic!("proactive-trigger must never broadcast BusSignal::VoiceCall");
                }
                BusSignal::PetProactive { cue } => {
                    assert_eq!(cue.agent_id, HUB_AGENT_ID);
                    assert_eq!(cue.opening_line, "代码写累了吧，要不要歇会儿聊聊进展？");
                    saw_pet_proactive = true;
                }
                _ => {}
            }
        }
        assert!(saw_pet_proactive, "expected BusSignal::PetProactive signal");

        // Verify the proactive opening was persisted directly into `intelligence-hub/main`.
        let main = sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
        assert!(
            main.entries
                .iter()
                .any(|e| e.content.contains("代码写累了吧，要不要歇会儿聊聊进展？")),
            "expected Shaniu proactive opening in intelligence-hub/main"
        );
    }

    #[tokio::test]
    async fn proactive_trigger_pushes_pet_proactive_to_pet_ws_and_never_voice_call_to_phone_ws() {
        use crate::{
            browser::BrowserManager,
            bus::{NewVoiceCall, VoiceCallKind},
            http::ws::{ws_handler, RunReplayHub},
        };
        use tokio::net::TcpListener;
        use tokio_tungstenite::tungstenite::Message as TMsg;

        let dir = tempfile::tempdir().expect("tempdir");
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let mut hub = agents.get(HUB_AGENT_ID).unwrap();
        hub.name = "傻妞".to_owned();
        agents.save(&hub).unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let llm = LlmHub::new(
            Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
            AcpRuntime::default(),
        );

        struct PaseoProactiveLlm;
        #[async_trait]
        impl LlmClient for PaseoProactiveLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                Ok(CompletionResponse {
                    id: "paseo-proactive".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "下午好，看你在琢磨 Paseo 呢，要不要我帮你查查它底细？".into(),
                    ..Default::default()
                })
            }
        }

        let runtime = Runtime::with_custom_client(
            Arc::new(PaseoProactiveLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        );
        let devices = DeviceHub::in_memory().expect("device hub");
        let config = ConfigStore::in_memory().expect("config store");
        let mesh = MeshManager::new(config.clone(), dir.path().join("mesh-ws-e2e"));
        let bus = AttentionBus::in_memory().unwrap();
        let browser = BrowserManager::new(dir.path().join(".data"));
        let replay_hub = RunReplayHub::new(runtime.clone());
        let state = AppState {
            llm,
            runtime,
            workspace_root: dir.path().to_path_buf(),
            bus: bus.clone(),
            devices,
            shared_db: Arc::new(std::sync::Mutex::new(
                rusqlite::Connection::open_in_memory().unwrap(),
            )),
            config,
        };

        let app = Router::new()
            .route("/ws", get(ws_handler))
            .route("/api/live-control/ws", get(live_ws))
            .route(
                "/api/live-control/proactive-trigger",
                post(trigger_proactive_dialogue),
            )
            .layer(Extension(browser))
            .layer(Extension(replay_hub))
            .layer(Extension(mesh))
            .with_state(state);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // 1. Connect simulated Android phone to `/ws` and desktop pet to `/api/live-control/ws`.
        let (mut phone_ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect phone /ws");
        let (mut pet_ws, _) = tokio_tungstenite::connect_async(format!(
            "ws://{addr}/api/live-control/ws?device_id=local"
        ))
        .await
        .expect("connect pet /api/live-control/ws");

        // Drain initial `init` frame on desktop pet WS.
        let init_msg = tokio::time::timeout(Duration::from_secs(3), pet_ws.next())
            .await
            .expect("pet init timeout")
            .expect("pet init stream")
            .expect("pet init ok");
        let init_json: Value = serde_json::from_str(&init_msg.into_text().unwrap()).unwrap();
        assert_eq!(init_json["type"], "init");

        // 2. Fire proactive trigger (even with legacy `initiate_call: true`).
        let http = reqwest::Client::new();
        let resp = http
            .post(format!("http://{addr}/api/live-control/proactive-trigger"))
            .json(&json!({
                "device_id": "local",
                "trigger": "manual",
                "include_screen": false,
                "initiate_call": true
            }))
            .send()
            .await
            .expect("post proactive-trigger");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        let body: Value = resp.json().await.unwrap();
        assert!(body["call"].is_null());
        assert_eq!(
            body["pet_proactive"]["opening_line"],
            "下午好，看你在琢磨 Paseo 呢，要不要我帮你查查它底细？"
        );

        // 3. Desktop pet WS MUST receive `pet_proactive` (for bubble + TTS), NOT `voice_call`.
        let pet_frame = tokio::time::timeout(Duration::from_secs(3), pet_ws.next())
            .await
            .expect("pet_proactive frame timeout")
            .expect("pet stream open")
            .expect("pet frame ok");
        let pet_json: Value = serde_json::from_str(&pet_frame.into_text().unwrap()).unwrap();
        assert_eq!(pet_json["type"], "pet_proactive");
        assert_eq!(
            pet_json["cue"]["opening_line"],
            "下午好，看你在琢磨 Paseo 呢，要不要我帮你查查它底细？"
        );

        // 4. Phone `/ws` MUST NOT receive any `voice_call` frame for proactive triggers.
        let drain_deadline = tokio::time::Instant::now() + Duration::from_millis(300);
        while let Ok(Some(Ok(msg))) =
            tokio::time::timeout_at(drain_deadline, phone_ws.next()).await
        {
            if let TMsg::Text(txt) = msg {
                let v: Value = serde_json::from_str(txt.as_str()).unwrap_or_default();
                assert_ne!(
                    v["type"], "voice_call",
                    "phone /ws must never receive voice_call from proactive-trigger: {v}"
                );
            }
        }

        // 5. Control check: genuine `initiate_voice_call` (e.g. `call_user` tool) STILL reaches phone `/ws`.
        let _real_call = bus.initiate_voice_call(NewVoiceCall {
            kind: VoiceCallKind::Hub,
            agent_id: HUB_AGENT_ID.to_owned(),
            agent_name: "傻妞".to_owned(),
            session_id: MAIN_SESSION_ID.to_owned(),
            reason: "紧急告警来电测试".to_owned(),
            opening_line: "老板，服务器有个紧急告警需要马上确认。".to_owned(),
            urgency: VoiceCallUrgency::Urgent,
            timeout_secs: 30,
            group_id: None,
            group_name: None,
            room_id: None,
            participant_count: None,
        });
        let mut saw_real_voice_call = false;
        let call_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while let Ok(Some(Ok(msg))) =
            tokio::time::timeout_at(call_deadline, phone_ws.next()).await
        {
            if let TMsg::Text(txt) = msg {
                let v: Value = serde_json::from_str(txt.as_str()).unwrap_or_default();
                if v["type"] == "voice_call" && v["event"] == "ringing" {
                    assert_eq!(v["call"]["reason"], "紧急告警来电测试");
                    saw_real_voice_call = true;
                    break;
                }
            }
        }
        assert!(
            saw_real_voice_call,
            "genuine initiate_voice_call must still push voice_call ringing to phone /ws"
        );

        server_task.abort();
    }
}
