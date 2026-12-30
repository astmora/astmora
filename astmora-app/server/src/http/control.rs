//! Native cross-device remote control & hardware H.264 streaming endpoints (`/api/control/*`).
//!
//! Powered directly by `astmora-control` + `astmora-mesh` (`/astmora/control/1`).

use std::{
    collections::{hash_map::DefaultHasher, HashMap, HashSet, VecDeque},
    convert::Infallible,
    hash::{Hash, Hasher},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex as StdMutex, OnceLock,
    },
    time::{Duration, Instant},
};

use astmora_control::{
    recv_raw_stream_packet, send_stream_command, ControlRpcRequest, ControlStreamStart,
    RawControlStreamPacket, VIDEO_FLAG_KEYFRAME, WS_BIN_AUDIO_MAGIC, WS_BIN_H264_MAGIC,
};
use axum::{
    body::Bytes,
    extract::{
        ws::{rejection::WebSocketUpgradeRejection, Message, WebSocket, WebSocketUpgrade},
        Extension, FromRequestParts, Path, Query, Request, State,
    },
    http::StatusCode,
    response::{
        sse::{Event as SseEvent, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use base64::Engine as _;
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, watch, Mutex, Notify},
};

use astmora_mesh::{
    alpn::PeerAuthInfo,
    proto::{ControlInviteKind, PeerRelation},
};
use crate::{
    bus::AttentionBus,
    devices::{
        takeover::{
            build_ai_gesture_event, AiGestureEvent, DeviceTakeoverArbiter, DeviceTakeoverSnapshot,
        },
        DeviceHub,
    },
    mesh::{
        is_local_or_same_account_mesh_or_trusted_web, is_local_or_trusted_web_request,
        is_true_local_request, ControlConsentCheck, ControlConsentError, MeshManager,
        MeshPeerContext,
    },
};

use super::ApiError;

const WS_PING_INTERVAL: Duration = Duration::from_secs(15);
const WS_SEND_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Default, Deserialize)]
pub struct RefreshDevicesQuery {
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Deserialize)]
pub struct InvokeControlBody {
    pub action: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub ai: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ControlStreamQuery {
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub display_id: Option<i32>,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default)]
    pub bitrate_kbps: Option<u32>,
    #[serde(default)]
    pub max_edge: Option<u32>,
    #[serde(default)]
    pub quality: Option<u8>,
    #[serde(default)]
    pub audio: Option<bool>,
    #[serde(default)]
    pub hide_cursor: Option<bool>,
    #[serde(default)]
    pub lossless_refine: Option<bool>,
    #[serde(default)]
    pub target_width: Option<u16>,
    #[serde(default)]
    pub target_height: Option<u16>,
    #[serde(default)]
    pub target_scale_percent: Option<u16>,
}

fn default_desktop_actions() -> Vec<Value> {
    [
        "device.info",
        "desktop.status",
        "desktop.control",
        "display.virtual.status",
        "display.virtual.apply",
        "display.virtual.install",
        "display.virtual.uninstall",
        "desktop.windows",
        "desktop.window.shuttle",
        "virtual.ensure",
        "browser.cdp",
        "screen.capture",
        "input.action",
        "desktop.ui",
        "desktop.ui_action",
        "clipboard.get",
        "clipboard.set",
    ]
    .into_iter()
    .map(|name| json!({ "name": name }))
    .collect()
}

fn default_phone_actions() -> Vec<Value> {
    [
        "device.info",
        "device.status",
        "shell.boost",
        "screen.capture",
        "ui.capture",
        "ui.snapshot",
        "ui.tree",
        "ui.screen",
        "ocr.text",
        "ui.action",
        "ui.steps",
        "android.apps",
        "list_apps",
        "virtual.ensure",
        "virtual.open",
        "virtual.list",
        "virtual.show",
        "virtual.close",
        "virtual.resize",
        "virtual.mute",
        "app.open",
        "url.open",
        "clipboard.get",
        "clipboard.set",
        "volume.set",
        "brightness.set",
        "torch.set",
        "alarm.set",
        "timer.set",
        "reminder.set",
        "notification.post",
    ]
    .into_iter()
    .map(|name| json!({ "name": name }))
    .collect()
}

fn normalize_os(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "windows" | "win32" | "win" => "windows".to_owned(),
        "linux" => "linux".to_owned(),
        "macos" | "darwin" | "osx" => "macos".to_owned(),
        "android" => "android".to_owned(),
        "harmonyos" | "ohos" => "harmonyos".to_owned(),
        other => other.to_owned(),
    }
}

fn is_mobile_os(os: &str) -> bool {
    matches!(os, "android" | "harmonyos")
}

/// `GET /api/control/devices`
/// Lists the local host, authorized `astmora-mesh` peers capable of native remote control,
/// and online Android/mobile devices connected over `/ws` with native `control: true`.
pub async fn list_devices(
    State(devices_hub): State<DeviceHub>,
    Extension(mesh): Extension<MeshManager>,
    Query(query): Query<RefreshDevicesQuery>,
) -> Json<Value> {
    let (self_node_id, self_name) = mesh.local_device_identity().await;
    let local_os = normalize_os(astmora_control::host_platform());
    let local_id = if self_node_id.is_empty() {
        "local".to_owned()
    } else {
        self_node_id.clone()
    };
    let local_label = if self_name.trim().is_empty() {
        "本机桌面".to_owned()
    } else {
        self_name.clone()
    };
    let local_h264 = matches!(local_os.as_str(), "windows" | "linux" | "macos" | "android");

    let mut seen_ids: HashSet<String> = HashSet::new();
    seen_ids.insert(local_id.clone());

    let mut devices: Vec<Value> = vec![json!({
        "id": local_id,
        "node_id": local_id,
        "source": "control",
        "kind": if is_mobile_os(&local_os) { "phone" } else { "desktop" },
        "name": local_label,
        "alias": local_label,
        "host_platform": local_os,
        "arch": std::env::consts::ARCH,
        "is_local": true,
        "online": true,
        "h264_supported": local_h264,
        "relation": "self",
        "requires_approval": false,
        "auth_mode": "zero_auth",
        "actions": if is_mobile_os(&local_os) {
            default_phone_actions()
        } else {
            default_desktop_actions()
        },
    })];

    let remote_nodes = mesh.control_nodes(query.refresh).await;
    for node in remote_nodes {
        let os = normalize_os(&node.os);
        let has_control_flag = node
            .capabilities
            .extra
            .get("control_v1")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        // Only advertise peers that explicitly run the `/astmora/control/1` protocol (`control_v1`).
        if !has_control_flag {
            continue;
        }
        if !seen_ids.insert(node.node_id.clone()) {
            continue;
        }
        let mobile = is_mobile_os(&os);
        let h264_supported =
            matches!(os.as_str(), "windows" | "linux" | "macos" | "android")
                || (!mobile && has_control_flag);
        let label = if node.name.trim().is_empty() {
            node.node_id.chars().take(12).collect::<String>()
        } else {
            node.name.clone()
        };
        let relation_str = match node.relation {
            PeerRelation::SelfAccount => "self",
            PeerRelation::MeshGroup => "mesh_group",
            PeerRelation::GroupPeer => "group_peer",
            PeerRelation::PeerGrant => "peer",
        };
        let requires_approval =
            !matches!(node.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup);
        devices.push(json!({
            "id": node.node_id,
            "node_id": node.node_id,
            "source": "control",
            "kind": if mobile { "phone" } else { "desktop" },
            "name": label,
            "alias": label,
            "host_platform": os,
            "arch": node.arch,
            "is_local": false,
            "online": node.online,
            "h264_supported": h264_supported,
            "relation": relation_str,
            "requires_approval": requires_approval,
            "auth_mode": if requires_approval { "confirm_required" } else { "zero_auth" },
            "actions": if mobile {
                default_phone_actions()
            } else {
                default_desktop_actions()
            },
        }));
    }

    // Native Android / mobile devices connected via AstmoraBridgeService `/ws` (`control: true`).
    // If the same phone is also advertised over Mesh (`mesh_node_id`), prefer the richer `/ws`
    // bridge entry (which includes AccessibilityService + ML Kit OCR + virtual display control)
    // and remove the duplicate Mesh entry.
    for mob in devices_hub.online_control_mobile_devices() {
        if let Some(ref mesh_nid) = mob.mesh_node_id {
            if !mesh_nid.trim().is_empty() {
                devices.retain(|d| {
                    d.get("id").and_then(Value::as_str) != Some(mesh_nid.as_str())
                });
                seen_ids.remove(mesh_nid);
            }
        }
        if !seen_ids.insert(mob.id.clone()) {
            continue;
        }
        let os = mob
            .os
            .as_deref()
            .map(normalize_os)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "android".to_owned());
        let label = if mob.name.trim().is_empty() {
            mob.id.clone()
        } else {
            mob.name.clone()
        };
        devices.push(json!({
            "id": mob.id,
            "node_id": mob.mesh_node_id.unwrap_or_else(|| mob.id.clone()),
            "source": "control",
            "kind": "phone",
            "name": label,
            "alias": label,
            "host_platform": os,
            "arch": "aarch64",
            "is_local": false,
            "online": mob.online,
            "h264_supported": true,
            "relation": "self",
            "requires_approval": false,
            "auth_mode": "zero_auth",
            "transport": "ws_bridge",
            "actions": default_phone_actions(),
        }));
    }

    Json(json!({
        "enabled": true,
        "self_node_id": self_node_id,
        "devices": devices,
    }))
}

/// `GET /api/control/trusted-peers`
/// Lists cross-group peers that the local owner has approved for persistent or session remote control.
pub async fn list_trusted_peers(
    Extension(mesh): Extension<MeshManager>,
    mesh_peer: Option<Extension<MeshPeerContext>>,
) -> Result<Json<Value>, ApiError> {
    if let Some(Extension(ctx)) = mesh_peer {
        if !ctx.is_trusted_mesh() {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "跨组外部节点无权查看或管理受信任远控设备列表",
            ));
        }
    }
    Ok(Json(json!({
        "trusted_peers": mesh.list_trusted_control_peers(),
        "session_allowed_node_ids": mesh.list_session_control_peers(),
    })))
}

/// `DELETE /api/control/trusted-peers/{node_id}`
/// Revokes persistent / session remote control trust for a cross-group peer and disconnects it.
pub async fn revoke_trusted_peer(
    Extension(mesh): Extension<MeshManager>,
    mesh_peer: Option<Extension<MeshPeerContext>>,
    Path(node_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if let Some(Extension(ctx)) = mesh_peer {
        if !ctx.is_trusted_mesh() {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "跨组外部节点无权修改受信任远控设备列表",
            ));
        }
    }
    let removed = mesh.revoke_trusted_control_peer(&node_id).await;
    Ok(Json(json!({
        "ok": true,
        "node_id": node_id,
        "removed": removed,
    })))
}

fn peer_ctx_to_auth_info(ctx: &MeshPeerContext) -> PeerAuthInfo {
    PeerAuthInfo {
        remote_node_id: ctx.remote_node_id.clone(),
        account_id: ctx.account_id.clone(),
        is_same_account: ctx.is_same_account,
        is_same_mesh_group: ctx.is_same_mesh_group,
        is_control_ticket_pending: false,
        is_group_voice_pending: false,
        is_hubnet_pending: false,
        scopes: ctx.scopes.clone(),
    }
}

fn extract_display_id_hint(params: &Value) -> i32 {
    params
        .get("display_id")
        .or_else(|| params.get("displayId"))
        .and_then(Value::as_i64)
        .map(|v| (v as i32).max(0))
        .unwrap_or(0)
}

#[allow(clippy::too_many_arguments)]
fn emit_control_bus_event(
    bus: Option<&AttentionBus>,
    has_desktop_client: bool,
    event: &str,
    device_id: &str,
    name: &str,
    kind: &str,
    platform: &str,
    display: Option<&str>,
    display_id: i32,
    action: &str,
    snap: &DeviceTakeoverSnapshot,
    gesture: Option<&AiGestureEvent>,
) {
    if let Some(bus) = bus {
        let mut payload = json!({
            "event": event,
            "device_id": device_id,
            "name": name,
            "kind": kind,
            "platform": platform,
            "is_phone": kind == "phone" || is_mobile_os(platform),
            "display": display.unwrap_or("auto"),
            "display_id": display_id.max(0),
            "action": action,
            "has_desktop_client": has_desktop_client,
            "controlState": snap.to_control_state_json(),
        });
        if let Some(g) = gesture {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert(
                    "gesture".to_owned(),
                    serde_json::to_value(g).unwrap_or(Value::Null),
                );
            }
        }
        bus.emit_device_control(payload);
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_arbiter_control_command(
    device_id: &str,
    also_local: bool,
    params: &Value,
    bus: Option<&AttentionBus>,
    has_desktop_client: bool,
    name: &str,
    kind: &str,
    platform: &str,
    user_channel_browser: Option<&crate::browser::BrowserManager>,
) -> Value {
    let mode = params
        .get("mode")
        .or_else(|| params.get("action"))
        .and_then(Value::as_str)
        .unwrap_or("status")
        .trim()
        .to_ascii_lowercase();
    let arbiter = DeviceTakeoverArbiter::global();
    let snap = match mode.as_str() {
        "human_takeover" | "takeover" | "pause_agent" => {
            let reason = params
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if also_local {
                let _ = arbiter.set_human_takeover("local", reason.clone());
            }
            let s = arbiter.set_human_takeover(device_id, reason);
            emit_control_bus_event(
                bus,
                has_desktop_client,
                "takeover_changed",
                device_id,
                name,
                kind,
                platform,
                None,
                s.last_ai_display_id,
                "human_takeover",
                &s,
                None,
            );
            s
        }
        "resume_agent" | "release_takeover" | "hand_to_agent" => {
            if also_local {
                let _ = arbiter.resume_agent("local");
            }
            let s = arbiter.resume_agent(device_id);
            // fb_996e7028b25c: symmetric browser demotion on the USER channel only.
            if let Some(mgr) = user_channel_browser {
                let _ = mgr.hand_back_to_agent_by_user("用户交还控制权（设备通道联动）");
            }
            emit_control_bus_event(
                bus,
                has_desktop_client,
                "takeover_changed",
                device_id,
                name,
                kind,
                platform,
                None,
                s.last_ai_display_id,
                "resume_agent",
                &s,
                None,
            );
            s
        }
        _ => arbiter.snapshot(device_id),
    };
    json!({
        "ok": true,
        "mode": mode,
        "controlState": snap.to_control_state_json(),
    })
}

#[derive(Debug, Default, Deserialize)]
pub struct OpenRdpTunnelBody {
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub bind_lan: bool,
}

/// `POST /api/control/devices/{id}/rdp-tunnel`
/// Opens an encrypted Astmora Mesh P2P TCP tunnel to a Windows peer's native RDP service (3389)
/// so native RDP clients (`xfreerdp3` / `sdl-freerdp3` / `mstsc`) can connect with 4:4:4 ClearType
/// sharpness and 0ms local cursor over Mesh without port forwarding or third-party VPNs.
pub async fn open_rdp_tunnel(
    Path(device_id): Path<String>,
    mesh: Option<Extension<MeshManager>>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机客户端建立 RDP 隧道",
        ));
    }
    let raw_id = device_id.trim().to_owned();
    if raw_id.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "缺少目标设备 ID"));
    }
    let Some(Extension(mesh)) = mesh else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Astmora Mesh 未启用，无法建立 RDP 隧道",
        ));
    };
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败：{e}")))?;
    let body: OpenRdpTunnelBody = if bytes.is_empty() {
        OpenRdpTunnelBody::default()
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("无效的 JSON：{e}")))?
    };
    let remote_host = body
        .host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1");
    let remote_port = body.port.filter(|&p| p > 0).unwrap_or(3389);

    if mesh.is_local_control_target(&raw_id) {
        return Ok(Json(json!({
            "ok": true,
            "device_id": raw_id,
            "port": remote_port,
            "remote_port": remote_port,
            "local_target": true,
        })));
    }

    let local_port = mesh
        .open_ephemeral_tcp_forward_with_bind(&raw_id, remote_host, remote_port, body.bind_lan)
        .await
        .map_err(|err| ApiError::new(StatusCode::BAD_GATEWAY, err))?;

    Ok(Json(json!({
        "ok": true,
        "device_id": raw_id,
        "port": local_port,
        "remote_port": remote_port,
        "local_target": false,
    })))
}

/// `POST /api/control/devices/{id}/invoke`
/// Executes a single native `astmora-control` RPC locally, over `/astmora/control/1`,
/// or over the connected Android `/ws` control bridge.
pub async fn invoke_device(
    State(devices_hub): State<DeviceHub>,
    Extension(mesh): Extension<MeshManager>,
    bus: Option<Extension<AttentionBus>>,
    mesh_peer: Option<Extension<MeshPeerContext>>,
    browser: Option<Extension<crate::browser::BrowserManager>>,
    Path(raw_id): Path<String>,
    Json(body): Json<InvokeControlBody>,
) -> Result<Json<Value>, ApiError> {
    let action = body.action.trim().to_owned();
    if action.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "action 不能为空"));
    }

    // If a cross-group Mesh peer calls `/api/control/devices/*/invoke` over `/astmora/workbench/1`,
    // enforce the exact same click-to-confirm authorization gate as `/astmora/control/1`.
    if let Some(Extension(ctx)) = mesh_peer {
        if !ctx.is_trusted_mesh() {
            let auth = peer_ctx_to_auth_info(&ctx);
            let (peer_name, relation_label) = mesh.resolve_peer_display_info(&ctx.remote_node_id);
            let req_desc = format!("执行远控指令（{action}）");
            match mesh
                .control_consent()
                .check_or_request(&auth, &peer_name, relation_label, &req_desc, false)
            {
                ControlConsentCheck::Immediate(_) => {}
                ControlConsentCheck::Denied(err) => {
                    return Err(ApiError::new(StatusCode::FORBIDDEN, err.message()));
                }
                ControlConsentCheck::Pending(waiter) => {
                    if let Err(err) = waiter.wait().await {
                        return Err(ApiError::new(StatusCode::FORBIDDEN, err.message()));
                    }
                }
            }
        }
    }

    let default_timeout_ms = if mesh.peer_requires_control_approval(&raw_id) {
        70_000
    } else {
        25_000
    };
    let timeout = Duration::from_millis(
        body.timeout_ms
            .unwrap_or(default_timeout_ms)
            .clamp(1_000, 120_000),
    );
    let params = if body.params.is_null() {
        json!({})
    } else {
        body.params
    };

    let bus_ref = bus.as_ref().map(|Extension(b)| b);
    let has_desktop_client = devices_hub.has_online_desktop_client();
    let is_mobile_bridge = devices_hub.device_has_control(&raw_id);
    let is_local_control = mesh.is_local_control_target(&raw_id);
    let also_local = is_local_control && raw_id != "local";
    let (dev_name, dev_kind, dev_platform) = if is_mobile_bridge {
        (
            devices_hub
                .device_name(&raw_id)
                .unwrap_or_else(|| raw_id.clone()),
            "phone".to_owned(),
            "android".to_owned(),
        )
    } else if is_local_control {
        let (_sid, sname) = mesh.local_device_identity().await;
        let os = normalize_os(astmora_control::host_platform());
        (
            if sname.trim().is_empty() {
                "本机桌面".to_owned()
            } else {
                sname
            },
            if is_mobile_os(&os) { "phone" } else { "desktop" }.to_owned(),
            os,
        )
    } else {
        let cached = mesh.cached_node(&raw_id);
        let os = cached
            .as_ref()
            .map(|n| normalize_os(&n.os))
            .unwrap_or_else(|| "desktop".to_owned());
        let name = cached
            .as_ref()
            .map(|n| n.name.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| raw_id.chars().take(12).collect());
        (
            name,
            if is_mobile_os(&os) { "phone" } else { "desktop" }.to_owned(),
            os,
        )
    };

    // Unified takeover arbitration for phone & desktop (`device.control` or `desktop.control`).
    let user_browser = if body.ai {
        None
    } else {
        browser.as_ref().map(|Extension(b)| b)
    };
    if action == "device.control" || (action == "desktop.control" && is_mobile_bridge) {
        let res = handle_arbiter_control_command(
            &raw_id,
            also_local,
            &params,
            bus_ref,
            has_desktop_client,
            &dev_name,
            &dev_kind,
            &dev_platform,
            user_browser,
        );
        return Ok(Json(json!({
            "ok": true,
            "device_id": raw_id,
            "action": action,
            "result": res,
        })));
    }
    if action == "desktop.control" {
        let _ = handle_arbiter_control_command(
            &raw_id,
            also_local,
            &params,
            bus_ref,
            has_desktop_client,
            &dev_name,
            &dev_kind,
            &dev_platform,
            user_browser,
        );
    }

    // Enforce human-takeover lock and notify desktop floating windows on AI control activity.
    if body.ai {
        if let Err(msg) = DeviceTakeoverArbiter::global().check_ai_action_allowed(&raw_id, &action)
        {
            return Err(ApiError::new(StatusCode::CONFLICT, msg));
        }
        let did = extract_display_id_hint(&params);
        let disp = params.get("display").and_then(Value::as_str);
        let snap = DeviceTakeoverArbiter::global().record_ai_activity(&raw_id, &action, did);
        let gesture = build_ai_gesture_event(&raw_id, did, &action, &params);
        if let Some(ref g) = gesture {
            DeviceTakeoverArbiter::global().emit_gesture(g.clone());
        }
        if action != "device.info" && action != "virtual.close" {
            emit_control_bus_event(
                bus_ref,
                has_desktop_client,
                "ai_activity",
                &raw_id,
                &dev_name,
                &dev_kind,
                &dev_platform,
                disp,
                did,
                &action,
                &snap,
                gesture.as_ref(),
            );
        }
    }

    // Super-Control high-efficiency composite actions (`control.observe` / `control.act` /
    // `control.batch` / `control.macro`): Set-of-Mark grounding, post-action diff verification,
    // atomic multi-step batching, and parameterized macros.
    if crate::devices::super_control::is_super_control_action(&action) {
        let is_phone = dev_kind == "phone";
        let raw_id_ref = raw_id.as_str();
        let dev_name_ref = dev_name.as_str();
        let dev_kind_ref = dev_kind.as_str();
        let dev_platform_ref = dev_platform.as_str();
        let mesh_ref = &mesh;
        let devices_ref = &devices_hub;
        let is_ai = body.ai;

        let invoke_raw = |sub_action: String, sub_params: Value| async move {
            if is_ai {
                let sub_did = extract_display_id_hint(&sub_params);
                let sub_disp = sub_params.get("display").and_then(Value::as_str);
                if let Some(g) = build_ai_gesture_event(raw_id_ref, sub_did, &sub_action, &sub_params)
                {
                    DeviceTakeoverArbiter::global().emit_gesture(g.clone());
                    let snap = DeviceTakeoverArbiter::global().record_ai_activity(
                        raw_id_ref,
                        &sub_action,
                        sub_did,
                    );
                    emit_control_bus_event(
                        bus_ref,
                        has_desktop_client,
                        "ai_activity",
                        raw_id_ref,
                        dev_name_ref,
                        dev_kind_ref,
                        dev_platform_ref,
                        sub_disp,
                        sub_did,
                        &sub_action,
                        &snap,
                        Some(&g),
                    );
                }
            }
            if is_mobile_bridge {
                devices_ref
                    .call_control_command(raw_id_ref, &sub_action, sub_params, timeout)
                    .await
            } else {
                let req = ControlRpcRequest {
                    action: sub_action.clone(),
                    params: sub_params.clone(),
                    ai: is_ai,
                };
                let resp = mesh_ref.invoke_control_rpc(raw_id_ref, req, timeout).await?;
                if resp.ok {
                    Ok(resp.result)
                } else {
                    let err_msg = resp
                        .error
                        .unwrap_or_else(|| format!("执行 {sub_action} 失败"));
                    let fallback = if err_msg.contains("暂不支持") {
                        match sub_action.as_str() {
                            "ui.screen" => Some("screen.capture"),
                            "ui.action" => Some("input.action"),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let Some(fb) = fallback {
                        let fb_req = ControlRpcRequest {
                            action: fb.to_owned(),
                            params: sub_params,
                            ai: is_ai,
                        };
                        let fb_resp = mesh_ref
                            .invoke_control_rpc(raw_id_ref, fb_req, timeout)
                            .await?;
                        if fb_resp.ok {
                            return Ok(fb_resp.result);
                        }
                    }
                    Err(err_msg)
                }
            }
        };

        let super_res = match action.as_str() {
            "control.observe" => {
                crate::devices::super_control::run_control_observe(
                    raw_id_ref, is_phone, &params, invoke_raw,
                )
                .await
            }
            "control.act" => {
                crate::devices::super_control::run_control_act(
                    raw_id_ref, is_phone, &params, invoke_raw,
                )
                .await
            }
            "control.batch" => {
                crate::devices::super_control::run_control_batch(
                    raw_id_ref, is_phone, &params, is_ai, invoke_raw,
                )
                .await
            }
            "control.macro" => {
                crate::devices::super_control::run_control_macro(
                    raw_id_ref, is_phone, &params, is_ai, invoke_raw,
                )
                .await
            }
            _ => Err(format!("未知 super-control 动作: {action}")),
        };
        let res = super_res.map_err(|err| {
            let status = if err.contains("human_takeover_active") {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_GATEWAY
            };
            ApiError::new(status, err)
        })?;
        return Ok(Json(json!({
            "ok": true,
            "device_id": raw_id,
            "action": action,
            "result": res,
        })));
    }

    if is_mobile_bridge {
        let mut res = devices_hub
            .call_control_command(&raw_id, &action, params, timeout)
            .await
            .map_err(|err| ApiError::new(StatusCode::BAD_GATEWAY, err))?;
        if body.ai && matches!(action.as_str(), "virtual.open" | "headless.run") {
            let new_did = extract_display_id_hint(&res);
            if new_did > 0 {
                let snap =
                    DeviceTakeoverArbiter::global().record_ai_activity(&raw_id, &action, new_did);
                emit_control_bus_event(
                    bus_ref,
                    has_desktop_client,
                    "ai_activity",
                    &raw_id,
                    &dev_name,
                    &dev_kind,
                    &dev_platform,
                    None,
                    new_did,
                    &action,
                    &snap,
                    None,
                );
            }
        }
        if matches!(action.as_str(), "device.status" | "device.info") {
            if let Some(obj) = res.as_object_mut() {
                obj.insert(
                    "controlState".to_owned(),
                    DeviceTakeoverArbiter::global()
                        .snapshot(&raw_id)
                        .to_control_state_json(),
                );
            }
        }
        return Ok(Json(json!({
            "ok": true,
            "device_id": raw_id,
            "action": action,
            "result": res,
        })));
    }

    let req = ControlRpcRequest {
        action: action.clone(),
        params,
        ai: body.ai,
    };
    let resp = mesh
        .invoke_control_rpc(&raw_id, req, timeout)
        .await
        .map_err(|err| ApiError::new(StatusCode::BAD_GATEWAY, err))?;
    if !resp.ok {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            resp.error.unwrap_or_else(|| format!("执行 {action} 失败")),
        ));
    }
    if action == "virtual.ensure"
        && resp.result.get("active").and_then(Value::as_bool) == Some(true)
    {
        DeviceTakeoverArbiter::global().set_virtual_screen_active(&raw_id, true);
        if also_local {
            DeviceTakeoverArbiter::global().set_virtual_screen_active("local", true);
        }
        if body.ai {
            let vdisp = resp.result.get("display").and_then(Value::as_str);
            let vdid = extract_display_id_hint(&resp.result);
            let snap = DeviceTakeoverArbiter::global().record_ai_activity(&raw_id, &action, vdid);
            emit_control_bus_event(
                bus_ref,
                has_desktop_client,
                "ai_activity",
                &raw_id,
                &dev_name,
                &dev_kind,
                &dev_platform,
                vdisp,
                vdid,
                &action,
                &snap,
                None,
            );
        }
    } else if action == "display.virtual.apply"
        && resp
            .result
            .get("virtualDisplay")
            .and_then(|v| v.get("active"))
            .and_then(Value::as_bool)
            == Some(false)
    {
        DeviceTakeoverArbiter::global().set_virtual_screen_active(&raw_id, false);
        if also_local {
            DeviceTakeoverArbiter::global().set_virtual_screen_active("local", false);
        }
    }
    Ok(Json(json!({
        "ok": true,
        "device_id": raw_id,
        "action": action,
        "result": resp.result,
    })))
}

fn normalize_display_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(ToOwned::to_owned)
}

fn build_stream_start(q: &ControlStreamQuery) -> ControlStreamStart {
    let codec = q
        .codec
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| s == "h264" || s == "jpeg")
        .unwrap_or_else(|| "h264".to_owned());
    let fps = q.fps.unwrap_or(60).clamp(1, 120);
    let bitrate_bps = q
        .bitrate_kbps
        .map(|kb| kb.clamp(500, 60_000) * 1000)
        .unwrap_or(8_000_000);
    let max_edge = q.max_edge.unwrap_or(3840).clamp(480, 3840);
    let quality = q.quality.unwrap_or(78).clamp(30, 95);

    let target_width = q.target_width.filter(|&w| (640..=4096).contains(&w));
    let target_height = q.target_height.filter(|&h| (480..=2160).contains(&h));
    let target_scale_percent = q
        .target_scale_percent
        .filter(|&s| (100..=350).contains(&s));

    ControlStreamStart {
        display: normalize_display_opt(q.display.as_deref()),
        display_id: q.display_id,
        codec,
        fps,
        bitrate_bps,
        max_edge,
        quality,
        target_width,
        target_height,
        target_scale_percent,
        audio: q.audio.unwrap_or(false),
        hide_cursor: q.hide_cursor.unwrap_or(false),
        pacing_ack: true,
        lossless_refine: q.lossless_refine.unwrap_or(false),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WsQueueTrySendError {
    Full,
    Closed,
}

struct FrameQueueState<T> {
    queue: VecDeque<T>,
    aux_queue: VecDeque<T>,
    closed: bool,
}

struct FrameQueueShared<T> {
    state: StdMutex<FrameQueueState<T>>,
    notify: Notify,
}

struct FrameQueueTxInner<T>(Arc<FrameQueueShared<T>>);

impl<T> Drop for FrameQueueTxInner<T> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.0.state.lock() {
            guard.closed = true;
        }
        self.0.notify.notify_waiters();
    }
}

#[derive(Clone)]
struct FrameQueueTx<T> {
    inner: Arc<FrameQueueTxInner<T>>,
    max_delta_depth: usize,
}

impl<T> FrameQueueTx<T> {
    fn send_idr(&self, item: T) -> Result<(), ()> {
        let mut guard = self
            .inner
            .0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return Err(());
        }
        guard.queue.clear();
        guard.queue.push_back(item);
        drop(guard);
        self.inner.0.notify.notify_waiters();
        Ok(())
    }

    fn try_send_delta(&self, item: T) -> Result<(), WsQueueTrySendError> {
        let mut guard = self
            .inner
            .0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return Err(WsQueueTrySendError::Closed);
        }
        if guard.queue.len() >= self.max_delta_depth {
            return Err(WsQueueTrySendError::Full);
        }
        guard.queue.push_back(item);
        drop(guard);
        self.inner.0.notify.notify_waiters();
        Ok(())
    }

    fn send_latest(&self, item: T) -> Result<(), ()> {
        self.send_idr(item)
    }

    /// Best-effort side queue for asynchronous lossless refine tiles: never delays H.264 frames
    /// and never collides with the 2-slot H.264 delta cap during active 60fps playback.
    fn try_send_aux(&self, item: T) -> Result<(), WsQueueTrySendError> {
        let mut guard = self
            .inner
            .0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return Err(WsQueueTrySendError::Closed);
        }
        if guard.aux_queue.len() >= 16 {
            guard.aux_queue.pop_front();
        }
        guard.aux_queue.push_back(item);
        drop(guard);
        self.inner.0.notify.notify_waiters();
        Ok(())
    }
}

struct FrameQueueRx<T> {
    shared: Arc<FrameQueueShared<T>>,
}

impl<T> Drop for FrameQueueRx<T> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.shared.state.lock() {
            guard.closed = true;
        }
        self.shared.notify.notify_waiters();
    }
}

impl<T> FrameQueueRx<T> {
    async fn recv(&mut self) -> Option<T> {
        loop {
            let notified = self.shared.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(item) = guard.queue.pop_front() {
                    return Some(item);
                }
                if let Some(item) = guard.aux_queue.pop_front() {
                    return Some(item);
                }
                if guard.closed {
                    return None;
                }
            }
            notified.await;
        }
    }
}

fn frame_queue_channel<T>(max_delta_depth: usize) -> (FrameQueueTx<T>, FrameQueueRx<T>) {
    let cap = max_delta_depth.max(1);
    let shared = Arc::new(FrameQueueShared {
        state: StdMutex::new(FrameQueueState {
            queue: VecDeque::with_capacity(cap),
            aux_queue: VecDeque::with_capacity(16),
            closed: false,
        }),
        notify: Notify::new(),
    });
    let tx = FrameQueueTx {
        inner: Arc::new(FrameQueueTxInner(Arc::clone(&shared))),
        max_delta_depth: cap,
    };
    let rx = FrameQueueRx { shared };
    (tx, rx)
}

fn is_ws_h264_keyframe(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == WS_BIN_H264_MAGIC && (bytes[1] & VIDEO_FLAG_KEYFRAME) != 0
}

fn is_ws_audio_packet(bytes: &[u8]) -> bool {
    bytes.len() > 16 && bytes[0] == WS_BIN_AUDIO_MAGIC
}

fn extract_ws_h264_pts_us(bytes: &[u8]) -> Option<u64> {
    if bytes.len() < 14 || bytes[0] != WS_BIN_H264_MAGIC {
        return None;
    }
    let pts = u64::from_be_bytes([
        bytes[6], bytes[7], bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13],
    ]);
    if pts > 0 { Some(pts) } else { None }
}

fn format_mesh_transport_event(conn: &astmora_mesh::Connection) -> Value {
    let (path_kind, rtt_opt) = astmora_mesh::observe_connection_path(conn);
    let path_str = match path_kind {
        astmora_mesh::PathKind::Direct(_) => "direct",
        astmora_mesh::PathKind::Relay(_) | astmora_mesh::PathKind::Unknown => "relay",
    };
    let mut ev = json!({
        "type": "transport",
        "path": path_str,
    });
    if let Some(rtt) = rtt_opt {
        ev["rtt_ms"] = json!(rtt);
    }
    ev
}

#[derive(Clone, Debug)]
struct DeviceStreamLabel {
    id: String,
    name: String,
    kind: String,
    platform: String,
}

/// `GET /api/control/devices/{id}/screen/stream` (WebSocket)
/// Streams live hardware H.264 Annex-B (binary `0x02...`) or JPEG/PNG frames + metadata/control
/// events and relays interactive mouse/keyboard/touch/virtual-display commands over `/astmora/control/1`
/// or the native Android `/ws` control bridge.
pub async fn screen_stream_ws(
    State(devices_hub): State<DeviceHub>,
    Extension(mesh): Extension<MeshManager>,
    bus: Option<Extension<AttentionBus>>,
    daemon_opt: Option<Extension<crate::daemon::DaemonManager>>,
    mesh_peer: Option<Extension<MeshPeerContext>>,
    Path(raw_id): Path<String>,
    Query(query): Query<ControlStreamQuery>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let ws = ws.map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let bus_opt = bus.map(|Extension(b)| b);
    let lan_http_origins = daemon_opt
        .map(|Extension(d)| d.lan_http_origins())
        .unwrap_or_default();
    let viewer_via_mesh = mesh_peer.is_some();
    let incoming_cross_group_peer = mesh_peer.and_then(|Extension(ctx)| {
        if ctx.is_trusted_mesh() {
            None
        } else {
            Some(ctx)
        }
    });
    let is_mobile_bridge = devices_hub.device_has_control(&raw_id);
    let is_local = !is_mobile_bridge && mesh.is_local_control_target(&raw_id);
    let start = build_stream_start(&query);

    let label = if is_mobile_bridge {
        let name = devices_hub
            .device_name(&raw_id)
            .unwrap_or_else(|| raw_id.clone());
        DeviceStreamLabel {
            id: raw_id.clone(),
            name,
            kind: "phone".to_owned(),
            platform: "android".to_owned(),
        }
    } else if is_local {
        let (self_id, self_name) = mesh.local_device_identity().await;
        let os = normalize_os(astmora_control::host_platform());
        DeviceStreamLabel {
            id: if self_id.is_empty() {
                "local".to_owned()
            } else {
                self_id
            },
            name: if self_name.trim().is_empty() {
                "本机桌面".to_owned()
            } else {
                self_name
            },
            kind: if is_mobile_os(&os) {
                "phone".to_owned()
            } else {
                "desktop".to_owned()
            },
            platform: os,
        }
    } else {
        let cached = mesh.cached_node(&raw_id);
        let os = cached
            .as_ref()
            .map(|n| normalize_os(&n.os))
            .unwrap_or_else(|| "desktop".to_owned());
        let name = cached
            .as_ref()
            .map(|n| n.name.clone())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| raw_id.chars().take(12).collect());
        DeviceStreamLabel {
            id: raw_id.clone(),
            name,
            kind: if is_mobile_os(&os) {
                "phone".to_owned()
            } else {
                "desktop".to_owned()
            },
            platform: os,
        }
    };

    Ok(ws
        .on_upgrade(move |mut socket| async move {
            // If a cross-group Mesh peer opened this WebSocket over `/astmora/workbench/1`,
            // enforce interactive click-to-confirm before streaming local or bridged phone screen.
            let _ws_consent_lease = if let Some(ctx) = incoming_cross_group_peer {
                let auth = peer_ctx_to_auth_info(&ctx);
                let (peer_name, relation_label) =
                    mesh.resolve_peer_display_info(&ctx.remote_node_id);
                let req_desc = format!("实时查看并控制「{}」屏幕", label.name);
                match mesh
                    .control_consent()
                    .check_or_request(&auth, &peer_name, relation_label, &req_desc, true)
                {
                    ControlConsentCheck::Immediate(guard) => guard,
                    ControlConsentCheck::Denied(err) => {
                        send_ws_consent_error(socket, &err).await;
                        return;
                    }
                    ControlConsentCheck::Pending(waiter) => {
                        let pending_ev = json!({
                            "type": "approval_pending",
                            "approval_id": waiter.approval_id(),
                            "message": "已向对方发送跨组远程控制请求，等待对方点击确认授权…",
                        });
                        if socket
                            .send(Message::Text(pending_ev.to_string().into()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                        let mut waiter_fut = Box::pin(waiter.wait());
                        let decision = loop {
                            tokio::select! {
                                biased;
                                res = &mut waiter_fut => break Some(res),
                                incoming = socket.recv() => {
                                    match incoming {
                                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                                            // Caller disconnected -> drop waiter to auto-cancel popup.
                                            break None;
                                        }
                                        Some(Ok(Message::Ping(p))) => {
                                            let _ = socket.send(Message::Pong(p)).await;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        };
                        let Some(decision) = decision else {
                            return;
                        };
                        match decision {
                            Ok(guard) => {
                                let granted_ev = json!({
                                    "type": "approval_granted",
                                    "message": "对方已确认远程控制授权，正在建立画面…",
                                });
                                let _ = socket
                                    .send(Message::Text(granted_ev.to_string().into()))
                                    .await;
                                guard
                            }
                            Err(err) => {
                                send_ws_consent_error(socket, &err).await;
                                return;
                            }
                        }
                    }
                }
            } else {
                None
            };

            if is_mobile_bridge {
                bridge_ws_and_mobile_device(
                    socket,
                    devices_hub,
                    raw_id,
                    label,
                    query,
                    bus_opt,
                    lan_http_origins,
                    viewer_via_mesh,
                )
                .await;
            } else if is_local {
                let req_disp = query.display.as_deref().map(str::trim);
                let has_hw_virtual_display = astmora_control::active_virtual_display_rect()
                    .is_some_and(|(name, ..)| {
                        !astmora_control::isolated_x11::is_isolated_display_alias(Some(&name))
                            && !astmora_control::isolated_win::is_isolated_win_alias(Some(&name))
                    });
                let explicit_virtual_req = req_disp.is_some_and(|d| {
                    d.eq_ignore_ascii_case("@virtual") || d.eq_ignore_ascii_case("virtual")
                });
                let want_isolated_desktop =
                    !astmora_control::isolated_x11::is_main_screen_alias(req_disp)
                        && ((cfg!(target_os = "linux")
                            && (astmora_control::isolated_x11::is_isolated_display_alias(req_disp)
                                || (explicit_virtual_req
                                    && !has_hw_virtual_display
                                    && (astmora_control::isolated_x11::is_active()
                                        || astmora_control::isolated_x11::is_background_isolated_preferred()))))
                            || (cfg!(windows)
                                && (astmora_control::isolated_x11::is_isolated_display_alias(req_disp)
                                    || astmora_control::isolated_win::is_isolated_win_alias(req_disp)
                                    || (explicit_virtual_req && !has_hw_virtual_display))));
                if want_isolated_desktop {
                    bridge_ws_and_isolated_desktop(
                        socket,
                        label,
                        query,
                        bus_opt,
                        Some(devices_hub),
                    )
                    .await;
                    return;
                }
                let (client_io, server_io) = tokio::io::duplex(512 * 1024);
                let (c_read, c_write) = tokio::io::split(client_io);
                let (s_read, s_write) = tokio::io::split(server_io);
                let host_task = tokio::spawn(astmora_control::handle_control_stream(s_write, s_read));
                match astmora_control::open_remote_control_stream(c_write, c_read, &start).await {
                    Ok(stream) => {
                        let (send, recv) = stream.into_split();
                        bridge_ws_and_control_stream(
                            socket,
                            send,
                            recv,
                            label,
                            bus_opt,
                            Some(devices_hub),
                            None,
                            true,
                        )
                        .await;
                    }
                    Err(err) => {
                        send_ws_fatal_error(socket, format!("打开本机屏幕流失败：{err}")).await;
                    }
                }
                host_task.abort();
            } else {
                match mesh.open_control_stream_with_conn(&raw_id, start).await {
                    Ok((stream, conn)) => {
                        let (send, recv) = stream.into_split();
                        bridge_ws_and_control_stream(
                            socket,
                            send,
                            recv,
                            label,
                            bus_opt,
                            Some(devices_hub),
                            Some(conn),
                            false,
                        )
                        .await;
                    }
                    Err(err) => {
                        send_ws_fatal_error(socket, err).await;
                    }
                }
            }
        })
        .into_response())
}

async fn send_ws_consent_error(mut socket: WebSocket, err: &ControlConsentError) {
    let payload = json!({
        "type": "error",
        "code": err.code(),
        "fatal": true,
        "message": err.message(),
    });
    let _ = socket.send(Message::Text(payload.to_string().into())).await;
    let _ = socket.close().await;
}

async fn send_ws_fatal_error(mut socket: WebSocket, message: String) {
    let payload = json!({
        "type": "error",
        "message": message,
    });
    let _ = socket.send(Message::Text(payload.to_string().into())).await;
    let _ = socket.close().await;
}

/// Streams the local zero-mouse-hijack isolated virtual desktop (`ISO-X11` on Linux / `ISO-WIN` on
/// Windows) over the standard `VirtualScreenStage` WebSocket protocol (JPEG binary frames +
/// isolated zero-hijack input + live `DeviceTakeoverArbiter` sync).
async fn bridge_ws_and_isolated_desktop(
    socket: WebSocket,
    label: DeviceStreamLabel,
    query: ControlStreamQuery,
    bus: Option<AttentionBus>,
    devices: Option<DeviceHub>,
) {
    let target_w = query.target_width;
    let target_h = query.target_height;
    let (disp_name, init_w, init_h) = match tokio::task::spawn_blocking(move || {
        #[cfg(windows)]
        {
            astmora_control::isolated_win::ensure_started(target_w, target_h)
        }
        #[cfg(not(windows))]
        {
            astmora_control::isolated_x11::ensure_started(target_w, target_h)
        }
    })
    .await
    {
        Ok(Ok(info)) => info,
        Ok(Err(err)) => {
            send_ws_fatal_error(socket, format!("启动隔离虚拟桌面失败：{err}")).await;
            return;
        }
        Err(err) => {
            send_ws_fatal_error(socket, format!("启动隔离虚拟桌面任务异常：{err}")).await;
            return;
        }
    };
    let source_tag = if cfg!(windows) {
        "isolated_win"
    } else {
        "isolated_x11"
    };
    tracing::info!(
        device_id = %label.id,
        display = %disp_name,
        width = init_w,
        height = init_h,
        source = source_tag,
        "connected small-window stream to isolated virtual desktop"
    );

    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Message>(24);
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let wake = Arc::new(tokio::sync::Notify::new());

    let init_fps = query.fps.unwrap_or(12).clamp(1, 20);
    let init_quality = query.quality.unwrap_or(76).clamp(35, 92);
    let cfg = Arc::new(tokio::sync::Mutex::new((init_fps, init_quality, true)));

    let writer_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
        let _ = ws_tx.close().await;
    });

    let _ = out_tx
        .send(Message::Text(
            json!({
                "type": "transport",
                "path": "local",
                "rtt_ms": 0,
            })
            .to_string()
            .into(),
        ))
        .await;

    let _ = out_tx
        .send(Message::Text(
            json!({
                "type": "meta",
                "assetId": label.id,
                "name": label.name,
                "kind": label.kind,
                "platform": label.platform,
                "codec": "jpeg",
                "screenWidth": init_w,
                "screenHeight": init_h,
                "imageWidth": init_w,
                "imageHeight": init_h,
                "display": disp_name,
                "displayId": 0,
                "source": source_tag,
            })
            .to_string()
            .into(),
        ))
        .await;

    let displays = astmora_control::desktop::list_local_displays().await;
    let init_snap = DeviceTakeoverArbiter::global().snapshot(&label.id);
    let _ = out_tx
        .send(Message::Text(
            json!({
                "type": "control",
                "controlState": init_snap.to_control_state_json(),
                "displays": displays,
            })
            .to_string()
            .into(),
        ))
        .await;

    let mut takeover_rx = DeviceTakeoverArbiter::global().subscribe();
    let mut gesture_rx = DeviceTakeoverArbiter::global().subscribe_gestures();

    // Capture loop: ~15ms JPEG snapshots with fingerprint deduplication + adaptive idle pacing.
    let cap_cfg = Arc::clone(&cfg);
    let cap_wake = Arc::clone(&wake);
    let cap_tx = out_tx.clone();
    let mut cap_stop = stop_rx.clone();
    let capture_task = tokio::spawn(async move {
        let mut last_fp: Option<u64> = None;
        let mut idle_streak: u32 = 0;

        loop {
            if *cap_stop.borrow() || cap_tx.is_closed() {
                break;
            }
            let (fps, quality, force) = {
                let mut g = cap_cfg.lock().await;
                let snap = *g;
                g.2 = false;
                snap
            };
            let base_ms = (1000 / u64::from(fps.clamp(1, 20))).max(50);

            let next_delay_ms = {
                #[cfg(windows)]
                let cap_res = astmora_control::isolated_win::capture_jpeg(1600, quality as u8)
                    .await
                    .map(|(bytes, w, h, _, _)| (bytes, w, h));
                #[cfg(not(windows))]
                let cap_res = astmora_control::isolated_x11::capture_jpeg(quality as u8).await;
                match cap_res {
                Ok((bytes, _, _)) => {
                    let fp = mobile_frame_fingerprint(&bytes);
                    if force || last_fp != Some(fp) {
                        last_fp = Some(fp);
                        idle_streak = 0;
                        match cap_tx.try_send(Message::Binary(Bytes::from(bytes))) {
                            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                            Err(mpsc::error::TrySendError::Closed(_)) => break,
                        }
                        base_ms
                    } else {
                        idle_streak = idle_streak.saturating_add(1);
                        if idle_streak >= 10 {
                            450
                        } else {
                            (base_ms * 2).min(260)
                        }
                    }
                }
                Err(_) => 500,
            }
            };

            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(next_delay_ms)) => {}
                _ = cap_wake.notified() => {}
                _ = cap_stop.changed() => break,
            }
        }
    });

    loop {
        tokio::select! {
            biased;
            Ok(snap) = takeover_rx.recv() => {
                if snap.device_id == label.id || snap.device_id == "local" {
                    let _ = out_tx.try_send(Message::Text(
                        json!({
                            "type": "control",
                            "controlState": snap.to_control_state_json(),
                        })
                        .to_string()
                        .into(),
                    ));
                }
            }
            Ok(gesture) = gesture_rx.recv() => {
                if gesture.device_id == label.id || gesture.device_id == "local" {
                    let _ = out_tx.try_send(Message::Text(
                        json!({
                            "type": "ai_gesture",
                            "gesture": gesture,
                        })
                        .to_string()
                        .into(),
                    ));
                    wake.notify_one();
                }
            }
            ws_msg = ws_rx.next() => {
                match ws_msg {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(cmd) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        let msg_type = cmd.get("type").and_then(Value::as_str).unwrap_or("");
                        match msg_type {
                            "frame_ack" | "ping" => {}
                            "refresh" | "keyframe" => {
                                cfg.lock().await.2 = true;
                                wake.notify_one();
                            }
                            "config" | "set_fps" => {
                                let mut g = cfg.lock().await;
                                if let Some(f) = cmd.get("fps").and_then(Value::as_u64) {
                                    g.0 = f.clamp(1, 20) as _;
                                }
                                if let Some(q) = cmd.get("quality").and_then(Value::as_u64) {
                                    g.1 = q.clamp(35, 92) as _;
                                }
                                g.2 = true;
                                wake.notify_one();
                            }
                            "control" => {
                                let has_desktop = devices
                                    .as_ref()
                                    .is_some_and(DeviceHub::has_online_desktop_client);
                                let res = handle_arbiter_control_command(
                                    &label.id,
                                    label.id != "local",
                                    &cmd,
                                    bus.as_ref(),
                                    has_desktop,
                                    &label.name,
                                    &label.kind,
                                    &label.platform,
                                    None,
                                );
                                let _ = out_tx.try_send(Message::Text(
                                    json!({
                                        "type": "control",
                                        "controlState": res.get("controlState").cloned().unwrap_or(Value::Null),
                                    })
                                    .to_string()
                                    .into(),
                                ));
                                wake.notify_one();
                            }
                            "input" => {
                                let passive_hover = is_passive_desktop_hover_input(&cmd);
                                if !passive_hover {
                                    if let Some(auto_snap) =
                                        DeviceTakeoverArbiter::global().on_human_input(&label.id)
                                    {
                                        if label.id != "local" {
                                            let _ = DeviceTakeoverArbiter::global().on_human_input("local");
                                        }
                                        let has_desktop = devices
                                            .as_ref()
                                            .is_some_and(DeviceHub::has_online_desktop_client);
                                        emit_control_bus_event(
                                            bus.as_ref(),
                                            has_desktop,
                                            "takeover_changed",
                                            &label.id,
                                            &label.name,
                                            &label.kind,
                                            &label.platform,
                                            Some(disp_name.as_str()),
                                            0,
                                            "human_takeover",
                                            &auto_snap,
                                            None,
                                        );
                                    }
                                    let payload = cmd.get("payload").cloned().unwrap_or(cmd);
                                    let wake_c = Arc::clone(&wake);
                                    tokio::spawn(async move {
                                        #[cfg(windows)]
                                        let _ = astmora_control::isolated_win::dispatch_input(&payload).await;
                                        #[cfg(not(windows))]
                                        let _ = astmora_control::isolated_x11::dispatch_input(&payload).await;
                                        wake_c.notify_one();
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Ping(p))) => {
                        let _ = out_tx.try_send(Message::Pong(p));
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
            }
        }
    }

    let _ = stop_tx.send(true);
    wake.notify_one();
    capture_task.abort();
    drop(out_tx);
    writer_task.abort();
}

#[allow(clippy::too_many_arguments)]
async fn bridge_ws_and_control_stream<W, R>(
    socket: WebSocket,
    mut ctrl_send: W,
    mut ctrl_recv: R,
    label: DeviceStreamLabel,
    bus: Option<AttentionBus>,
    devices: Option<DeviceHub>,
    mesh_conn: Option<astmora_mesh::Connection>,
    is_local: bool,
) where
    W: AsyncWrite + Unpin + Send + 'static,
    R: AsyncRead + Unpin + Send + 'static,
{
    let (mut ws_tx, mut ws_rx) = socket.split();
    // Bounded 4-slot IDR-flushing video queue + coalesced hover-move + receiver ACK feedback so
    // normal Wi-Fi / QUIC bursts never drop P-frames while interactive clicks stay zero-backlog.
    let (text_tx, mut text_rx) = mpsc::channel::<Message>(32);
    let (audio_tx, mut audio_rx) = mpsc::channel::<Message>(24);
    let (video_tx, mut video_rx) = frame_queue_channel::<(Message, Option<u64>)>(4);
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<Value>(64);
    let latest_hover_move: Arc<StdMutex<Option<Value>>> = Arc::new(StdMutex::new(None));
    let hover_notify = Arc::new(tokio::sync::Notify::new());

    let latest_ack_pts = Arc::new(AtomicU64::new(0));
    let ack_notify = Arc::new(Notify::new());
    let (writer_closed_tx, mut writer_closed_rx) = tokio::sync::oneshot::channel::<()>();
    let (cmd_closed_tx, mut cmd_closed_rx) = tokio::sync::oneshot::channel::<()>();
    let (ctrl_closed_tx, mut ctrl_closed_rx) = tokio::sync::oneshot::channel::<()>();

    let writer_task = {
        let latest_ack_pts = Arc::clone(&latest_ack_pts);
        let ack_notify = Arc::clone(&ack_notify);
        tokio::spawn(async move {
            let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
            ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ping_ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    maybe_text = text_rx.recv() => {
                        let Some(msg) = maybe_text else { break };
                        match tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(msg)).await {
                            Ok(Ok(())) => {}
                            Ok(Err(_)) | Err(_) => break,
                        }
                    }
                    maybe_audio = audio_rx.recv() => {
                        let Some(msg) = maybe_audio else { break };
                        match tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(msg)).await {
                            Ok(Ok(())) => {}
                            Ok(Err(_)) | Err(_) => break,
                        }
                    }
                    maybe_video = video_rx.recv() => {
                        let Some((msg, maybe_pts)) = maybe_video else { break };
                        match tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(msg)).await {
                            Ok(Ok(())) => {
                                if let Some(pts_us) = maybe_pts {
                                    if pts_us > 0 {
                                        latest_ack_pts.store(pts_us, Ordering::Release);
                                        ack_notify.notify_one();
                                    }
                                }
                            }
                            Ok(Err(_)) | Err(_) => break,
                        }
                    }
                    _ = ping_ticker.tick() => {
                        match tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(Message::Ping(Vec::new().into()))).await {
                            Ok(Ok(())) => {}
                            Ok(Err(_)) | Err(_) => break,
                        }
                    }
                }
            }
            let _ = writer_closed_tx.send(());
        })
    };

    // Dedicated writer task owns `ctrl_send` exclusively: discrete commands > coalesced hover move > ACKs.
    let cmd_writer_task = {
        let latest_ack_pts = Arc::clone(&latest_ack_pts);
        let ack_notify = Arc::clone(&ack_notify);
        let latest_hover_move = Arc::clone(&latest_hover_move);
        let hover_notify = Arc::clone(&hover_notify);
        tokio::spawn(async move {
            let mut last_acked_pts = 0u64;
            loop {
                tokio::select! {
                    biased;
                    maybe_cmd = cmd_rx.recv() => {
                        let Some(cmd) = maybe_cmd else { break };
                        if send_stream_command(&mut ctrl_send, &cmd).await.is_err() {
                            break;
                        }
                    }
                    _ = hover_notify.notified() => {
                        let mv = latest_hover_move.lock().ok().and_then(|mut slot| slot.take());
                        if let Some(cmd) = mv {
                            if send_stream_command(&mut ctrl_send, &cmd).await.is_err() {
                                break;
                            }
                        }
                    }
                    _ = ack_notify.notified() => {
                        // `biased;` already drains `cmd_rx` and `hover_notify` ahead of ACKs;
                        // never discard a pending ACK permit when a command races in, otherwise
                        // a peer's `FramePacingTracker` can starve and stop emitting frames.
                        let pts = latest_ack_pts.load(Ordering::Acquire);
                        if pts > last_acked_pts {
                            last_acked_pts = pts;
                            if send_stream_command(
                                &mut ctrl_send,
                                &json!({ "type": "ack", "pts_us": pts }),
                            )
                            .await
                            .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            }
            let _ = cmd_closed_tx.send(());
        })
    };

    // Dedicated reader task owns `ctrl_recv` exclusively so `recv_raw_stream_packet` (which calls
    // non-cancel-safe `read_exact`) is NEVER cancelled mid-frame by browser WebSocket traffic.
    let ctrl_reader_task = {
        let text_tx = text_tx.clone();
        let audio_tx = audio_tx.clone();
        let video_tx = video_tx.clone();
        let cmd_tx = cmd_tx.clone();
        let label = label.clone();
        tokio::spawn(async move {
            let mut need_keyframe_recovery = false;
            let mut last_recovery_kf_at = Instant::now() - Duration::from_secs(5);
            let mut active_display_id: i32 = 0;
            let mut last_ring_ingest_at = Instant::now() - Duration::from_secs(5);
            let ring_ingest_busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
            while let Ok(pkt) = recv_raw_stream_packet(&mut ctrl_recv).await {
                match pkt {
                    RawControlStreamPacket::Meta(meta) => {
                        active_display_id = meta.display_id.unwrap_or(0);
                        let meta_msg = json!({
                            "type": "meta",
                            "assetId": label.id,
                            "name": label.name,
                            "kind": label.kind,
                            "platform": label.platform,
                            "codec": meta.codec,
                            "screenWidth": meta.screen_width,
                            "screenHeight": meta.screen_height,
                            "imageWidth": meta.width,
                            "imageHeight": meta.height,
                            "display": meta.display,
                            "displayId": meta.display_id,
                            "source": meta.backend,
                            "cursorHidden": meta.cursor_hidden,
                        });
                        if text_tx
                            .send(Message::Text(meta_msg.to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        if !meta.control_state.is_null() || !meta.displays.is_null() {
                            let ctrl_msg = json!({
                                "type": "control",
                                "controlState": meta.control_state,
                                "displays": meta.displays,
                            });
                            let _ = text_tx.try_send(Message::Text(ctrl_msg.to_string().into()));
                        }
                    }
                    RawControlStreamPacket::VideoRaw {
                        keyframe,
                        pts_us,
                        ws_packet,
                    } => {
                        // If a previous P-frame was dropped due to WS backpressure, drop further
                        // P-frames until the requested IDR arrives so WebCodecs/MSE never glitches,
                        // and re-request a keyframe periodically so a cooldown-swallowed request
                        // can never wedge the stream permanently.
                        if need_keyframe_recovery && !keyframe {
                            if last_recovery_kf_at.elapsed() >= Duration::from_millis(450) {
                                last_recovery_kf_at = Instant::now();
                                let _ = cmd_tx.try_send(json!({ "type": "keyframe" }));
                            }
                            continue;
                        }
                        let msg = Message::Binary(ws_packet.into());
                        if keyframe {
                            if video_tx.send_idr((msg, Some(pts_us))).is_err() {
                                break;
                            }
                            need_keyframe_recovery = false;
                        } else {
                            match video_tx.try_send_delta((msg, Some(pts_us))) {
                                Ok(()) => {}
                                Err(WsQueueTrySendError::Full) => {
                                    need_keyframe_recovery = true;
                                    if last_recovery_kf_at.elapsed() >= Duration::from_millis(450) {
                                        last_recovery_kf_at = Instant::now();
                                        let _ = cmd_tx.try_send(json!({ "type": "keyframe" }));
                                    }
                                }
                                Err(WsQueueTrySendError::Closed) => break,
                            }
                        }
                    }
                    RawControlStreamPacket::RefineRaw(ws_packet) => {
                        // Forward lossless RGB 4:4:4 refinement frames/tiles via the dedicated
                        // lower-priority side queue so bursts of settled tile patches never
                        // collide with the 2-slot H.264 delta queue or add latency to 60fps video.
                        let _ = video_tx.try_send_aux((Message::Binary(ws_packet.into()), None));
                    }
                    RawControlStreamPacket::Image(img) => {
                        let ring_dev = if is_local {
                            "local".to_owned()
                        } else {
                            label.id.clone()
                        };
                        let min_gap = if crate::devices::live_vision::LiveFrameRing::global()
                            .is_in_action_burst(&ring_dev, active_display_id)
                        {
                            Duration::from_millis(120)
                        } else {
                            Duration::from_millis(350)
                        };
                        if last_ring_ingest_at.elapsed() >= min_gap
                            && !ring_ingest_busy.swap(true, Ordering::AcqRel)
                        {
                            last_ring_ingest_at = Instant::now();
                            let bytes_copy = img.data.clone();
                            let disp_id = active_display_id;
                            let busy_flag = Arc::clone(&ring_ingest_busy);
                            tokio::task::spawn_blocking(move || {
                                let _ = crate::devices::live_vision::LiveFrameRing::global()
                                    .ingest_frame_bytes(
                                        &ring_dev,
                                        disp_id,
                                        &bytes_copy,
                                        0.8,
                                        None,
                                        None,
                                        1280,
                                        78,
                                    );
                                busy_flag.store(false, Ordering::Release);
                            });
                        }
                        if video_tx.send_latest((Message::Binary(img.data.into()), None)).is_err() {
                            break;
                        }
                    }
                    RawControlStreamPacket::AudioRaw(ws_packet) => {
                        match audio_tx.try_send(Message::Binary(ws_packet.into())) {
                            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                            Err(mpsc::error::TrySendError::Closed(_)) => break,
                        }
                    }
                    RawControlStreamPacket::Event(ev) => {
                        if text_tx
                            .send(Message::Text(ev.to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
            let _ = ctrl_closed_tx.send(());
        })
    };

    if is_local {
        let _ = text_tx.try_send(Message::Text(
            json!({
                "type": "transport",
                "path": "local",
                "rtt_ms": 0,
            })
            .to_string()
            .into(),
        ));
    } else if let Some(ref conn) = mesh_conn {
        let ev = format_mesh_transport_event(conn);
        let _ = text_tx.try_send(Message::Text(ev.to_string().into()));
    }
    let mut transport_ticker = tokio::time::interval(Duration::from_secs(2));
    transport_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    transport_ticker.tick().await;

    // Push initial unified takeover state so Mesh phones & remote desktops immediately render
    // the live Human/Agent takeover pill and stay synced with DeviceTakeoverArbiter.
    let init_snap = DeviceTakeoverArbiter::global().snapshot(&label.id);
    let _ = text_tx.try_send(Message::Text(
        json!({
            "type": "control",
            "controlState": init_snap.to_control_state_json(),
        })
        .to_string()
        .into(),
    ));
    let mut takeover_rx = DeviceTakeoverArbiter::global().subscribe();
    let mut gesture_rx = DeviceTakeoverArbiter::global().subscribe_gestures();

    // Main loop only awaits cancel-safe WebSocket stream & task completion signals.
    loop {
        tokio::select! {
            biased;
            _ = &mut writer_closed_rx => break,
            _ = &mut cmd_closed_rx => break,
            _ = &mut ctrl_closed_rx => break,
            _ = transport_ticker.tick(), if mesh_conn.is_some() => {
                if let Some(ref conn) = mesh_conn {
                    let ev = format_mesh_transport_event(conn);
                    let _ = text_tx.try_send(Message::Text(ev.to_string().into()));
                }
            }
            Ok(snap) = takeover_rx.recv() => {
                if snap.device_id == label.id {
                    let _ = text_tx.try_send(Message::Text(
                        json!({
                            "type": "control",
                            "controlState": snap.to_control_state_json(),
                        })
                        .to_string()
                        .into(),
                    ));
                }
            }
            Ok(gesture) = gesture_rx.recv() => {
                if gesture.device_id == label.id {
                    let _ = text_tx.try_send(Message::Text(
                        json!({
                            "type": "ai_gesture",
                            "gesture": gesture,
                        })
                        .to_string()
                        .into(),
                    ));
                }
            }
            ws_msg = ws_rx.next() => {
                match ws_msg {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(mut cmd) = serde_json::from_str::<Value>(&text) {
                            let msg_type = cmd.get("type").and_then(Value::as_str).unwrap_or("");
                            // `frame_ack` is only for ws_bridge mobile uplinks; control-stream
                            // peers already receive coalesced `ack` from `writer_task` via
                            // `latest_ack_pts`. Forwarding `frame_ack` into `cmd_tx` would only
                            // waste QUIC frames and contend with discrete input/ACK commands.
                            if msg_type == "frame_ack" {
                                continue;
                            }
                            if msg_type == "control" {
                                let has_desktop = devices
                                    .as_ref()
                                    .is_some_and(DeviceHub::has_online_desktop_client);
                                let res = handle_arbiter_control_command(
                                    &label.id,
                                    is_local && label.id != "local",
                                    &cmd,
                                    bus.as_ref(),
                                    has_desktop,
                                    &label.name,
                                    &label.kind,
                                    &label.platform,
                                    None,
                                );
                                let _ = text_tx.try_send(Message::Text(
                                    json!({
                                        "type": "control",
                                        "controlState": res.get("controlState").cloned().unwrap_or(Value::Null),
                                    })
                                    .to_string()
                                    .into(),
                                ));
                                if label.kind == "phone" {
                                    continue;
                                }
                            } else if msg_type == "input" {
                                let passive_hover = is_passive_desktop_hover_input(&cmd);
                                if !passive_hover {
                                    if let Some(auto_snap) =
                                        DeviceTakeoverArbiter::global().on_human_input(&label.id)
                                    {
                                        let has_desktop = devices
                                            .as_ref()
                                            .is_some_and(DeviceHub::has_online_desktop_client);
                                        emit_control_bus_event(
                                            bus.as_ref(),
                                            has_desktop,
                                            "takeover_changed",
                                            &label.id,
                                            &label.name,
                                            &label.kind,
                                            &label.platform,
                                            None,
                                            auto_snap.last_ai_display_id,
                                            "human_takeover",
                                            &auto_snap,
                                            None,
                                        );
                                        let _ = text_tx.try_send(Message::Text(
                                            json!({
                                                "type": "control",
                                                "controlState": auto_snap.to_control_state_json(),
                                            })
                                            .to_string()
                                            .into(),
                                        ));
                                    }
                                } else if DeviceTakeoverArbiter::global()
                                    .is_ai_recently_active(&label.id)
                                {
                                    // Passive hover over the live viewer while AI is actively
                                    // driving should neither trigger human takeover nor yank the
                                    // AI's pointer; any click, scroll, or keypress still takes
                                    // over instantaneously.
                                    continue;
                                }
                            } else if msg_type == "config" {
                                if let Some(kbps) = cmd.get("bitrate_kbps").and_then(Value::as_u64) {
                                    if let Some(obj) = cmd.as_object_mut() {
                                        obj.insert("bitrate_bps".to_owned(), json!(kbps.clamp(500, 60_000) * 1000));
                                    }
                                }
                            }
                            let is_input_msg =
                                cmd.get("type").and_then(Value::as_str) == Some("input");
                            let is_hover_move = is_input_msg
                                && cmd
                                    .get("payload")
                                    .is_some_and(|p| {
                                        p.get("kind")
                                            .and_then(Value::as_str)
                                            .unwrap_or("mouse")
                                            .eq_ignore_ascii_case("mouse")
                                            && p.get("action")
                                                .and_then(Value::as_str)
                                                .is_some_and(|a| a.eq_ignore_ascii_case("move"))
                                    });
                            if is_hover_move {
                                if let Ok(mut slot) = latest_hover_move.lock() {
                                    *slot = Some(cmd);
                                }
                                hover_notify.notify_one();
                            } else {
                                if is_input_msg {
                                    if let Ok(mut slot) = latest_hover_move.lock() {
                                        *slot = None;
                                    }
                                }
                                if cmd_tx.try_send(cmd).is_err() && cmd_tx.is_closed() {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(Message::Binary(_))) => {}
                }
            }
        }
    }

    drop(cmd_tx);
    drop(text_tx);
    drop(audio_tx);
    drop(video_tx);
    ctrl_reader_task.abort();
    cmd_writer_task.abort();
    let _ = writer_task.await;
}

fn is_passive_desktop_hover_input(cmd: &Value) -> bool {
    if cmd.get("type").and_then(Value::as_str) != Some("input") {
        return false;
    }
    cmd.get("payload").is_some_and(|p| {
        let is_mouse = p
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("mouse")
            .eq_ignore_ascii_case("mouse");
        let is_move = p
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(|a| a.eq_ignore_ascii_case("move"));
        let buttons_held = p.get("buttons").and_then(Value::as_u64).unwrap_or(0) > 0;
        is_mouse && is_move && !buttons_held
    })
}

#[derive(Clone, Debug)]
struct MobileStreamConfig {
    display_id: i32,
    max_edge: u32,
    quality: u8,
    fps: u32,
    force_frame: bool,
}

impl MobileStreamConfig {
    fn from_query(q: &ControlStreamQuery) -> Self {
        Self {
            display_id: q.display_id.unwrap_or(0).max(0),
            max_edge: q.max_edge.unwrap_or(1080).clamp(320, 2400),
            quality: q.quality.unwrap_or(72).clamp(30, 95),
            fps: q.fps.unwrap_or(6).clamp(1, 15),
            force_frame: true,
        }
    }
}

fn mobile_frame_fingerprint(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.len().hash(&mut h);
    if bytes.len() <= 2048 {
        bytes.hash(&mut h);
    } else {
        let step = (bytes.len() / 256).max(1);
        let mut idx = 0usize;
        while idx < bytes.len() {
            bytes[idx].hash(&mut h);
            idx += step;
        }
        bytes[bytes.len() - 1].hash(&mut h);
    }
    h.finish()
}

fn extract_mobile_frame_bytes(res: &Value) -> Option<Vec<u8>> {
    let raw = res
        .get("image_b64")
        .or_else(|| res.get("imageBase64"))
        .and_then(Value::as_str)?
        .trim();
    if raw.is_empty() {
        return None;
    }
    let clean = raw
        .split_once("base64,")
        .map(|(_, b64)| b64)
        .unwrap_or(raw);
    base64::engine::general_purpose::STANDARD.decode(clean).ok()
}

fn pick_u32_field(val: &Value, keys: &[&str]) -> u32 {
    for k in keys {
        if let Some(v) = val.get(*k).and_then(Value::as_u64) {
            if v > 0 {
                return v as u32;
            }
        }
    }
    0
}

fn normalize_mobile_input_params(payload: &Value, display_id: i32) -> Value {
    let mut map = payload.as_object().cloned().unwrap_or_default();
    if !map.contains_key("displayId") && !map.contains_key("display_id") {
        map.insert("displayId".to_owned(), json!(display_id));
    }
    let op = map
        .get("operation")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    // Frontend swipe sends x/y/x2/y2; ensure x1/y1 are also populated for compatibility.
    if op == "swipe" {
        if !map.contains_key("x1") {
            if let Some(x) = map.get("x").cloned() {
                map.insert("x1".to_owned(), x);
            }
        }
        if !map.contains_key("y1") {
            if let Some(y) = map.get("y").cloned() {
                map.insert("y1".to_owned(), y);
            }
        }
    }
    Value::Object(map)
}

/// Normalizes mobile input frames specifically for the JPEG `/ws` bridge fallback (`ui.action`),
/// where raw `ShellInputInjector` pointer primitives (`touch_down`/`touch_move`/`wheel`) are not
/// handled by `ControlAccessibilityEngine`. Returns `None` for intermediate frames that should be
/// skipped.
fn normalize_mobile_jpeg_ui_action_params(payload: &Value, display_id: i32) -> Option<Value> {
    let mut normalized = normalize_mobile_input_params(payload, display_id);
    let obj = normalized.as_object_mut()?;
    let op = obj
        .get("operation")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match op.as_str() {
        "touch_down" | "touch_move" | "touch_cancel" | "pinch" => return None,
        "touch_up" => {
            obj.insert("operation".to_owned(), json!("tap"));
        }
        "wheel" => {
            let dy = obj.get("dy").and_then(Value::as_i64).unwrap_or(-1);
            obj.insert("operation".to_owned(), json!("scroll"));
            obj.insert(
                "direction".to_owned(),
                json!(if dy < 0 { "down" } else { "up" }),
            );
        }
        _ => {}
    }
    Some(normalized)
}

async fn push_mobile_virtual_sessions(
    devices: &DeviceHub,
    device_id: &str,
    out_tx: &mpsc::Sender<Message>,
    last_sessions_json: &mut String,
) {
    if let Ok(res) = devices
        .call_control_command(device_id, "virtual.list", json!({}), Duration::from_secs(4))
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
            let _ = out_tx.try_send(Message::Text(msg.to_string().into()));
        }
    }
}

struct MobileUplinkHandle {
    video_rx: FrameQueueRx<Bytes>,
    audio_rx: mpsc::Receiver<Bytes>,
    meta_rx: mpsc::Receiver<Value>,
    cmd_tx: mpsc::Sender<String>,
    via_mesh: bool,
}

fn mobile_uplink_slots(
) -> &'static StdMutex<HashMap<String, tokio::sync::oneshot::Sender<MobileUplinkHandle>>> {
    static SLOTS: OnceLock<
        StdMutex<HashMap<String, tokio::sync::oneshot::Sender<MobileUplinkHandle>>>,
    > = OnceLock::new();
    SLOTS.get_or_init(|| StdMutex::new(HashMap::new()))
}

/// `GET /api/control/mobile-uplink/{stream_id}` (WebSocket)
/// Dedicated binary reverse stream opened on demand by an Android phone's `MobileStreamUplink`
/// to push raw `0x02` hardware H.264 frames directly from `AstmoraShellHostMain` or
/// `ControlMediaProjectionService` without blocking or Base64-encoding over `/ws`.
pub async fn mobile_uplink_ws(
    Path(stream_id): Path<String>,
    mesh_peer: Option<Extension<MeshPeerContext>>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let ws = ws.map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let uplink_via_mesh = mesh_peer.is_some();
    let ready_tx = {
        let mut map = mobile_uplink_slots()
            .lock()
            .expect("mobile uplink slots poisoned");
        map.remove(&stream_id)
    };
    let Some(ready_tx) = ready_tx else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "mobile stream slot not found or expired",
        ));
    };
    tracing::info!(
        stream_id = %stream_id,
        via_mesh = uplink_via_mesh,
        "mobile H.264 uplink connected"
    );

    Ok(ws
        .on_upgrade(move |socket| async move {
            let (mut ws_tx, mut ws_rx) = socket.split();
            // Depth-4 IDR-flushing uplink queue absorbs normal 2–3 frame Wi-Fi/QUIC bursts without
            // falsely dropping P-frames or triggering IDR storms, while IDR still flushes stale
            // frames immediately. Audio (`0x03`) uses an isolated channel so 50Hz PCM never collides
            // with video.
            let (video_tx, video_rx) = frame_queue_channel::<Bytes>(4);
            let (audio_tx, audio_rx) = mpsc::channel::<Bytes>(24);
            let (meta_tx, meta_rx) = mpsc::channel::<Value>(32);
            let (cmd_tx, mut cmd_rx) = mpsc::channel::<String>(64);
            if ready_tx
                .send(MobileUplinkHandle {
                    video_rx,
                    audio_rx,
                    meta_rx,
                    cmd_tx,
                    via_mesh: uplink_via_mesh,
                })
                .is_err()
            {
                return;
            }

            let (writer_closed_tx, mut writer_closed_rx) = tokio::sync::oneshot::channel::<()>();
            let (internal_cmd_tx, mut internal_cmd_rx) = mpsc::channel::<String>(8);

            let writer_task = tokio::spawn(async move {
                let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
                ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                ping_ticker.tick().await;
                loop {
                    tokio::select! {
                        biased;
                        maybe_int = internal_cmd_rx.recv() => {
                            let Some(txt) = maybe_int else { break };
                            if tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(Message::Text(txt.into()))).await.is_err() {
                                break;
                            }
                        }
                        maybe_cmd = cmd_rx.recv() => {
                            let Some(txt) = maybe_cmd else { break };
                            if tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(Message::Text(txt.into()))).await.is_err() {
                                break;
                            }
                        }
                        _ = ping_ticker.tick() => {
                            if tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(Message::Ping(Vec::new().into()))).await.is_err() {
                                break;
                            }
                        }
                    }
                }
                let _ = writer_closed_tx.send(());
            });

            let mut need_keyframe_recovery = false;
            let mut last_kf_req = Instant::now() - Duration::from_secs(5);
            loop {
                tokio::select! {
                    biased;
                    _ = &mut writer_closed_rx => break,
                    maybe_msg = ws_rx.next() => {
                        match maybe_msg {
                            Some(Ok(Message::Binary(bytes))) => {
                                if is_ws_audio_packet(&bytes) {
                                    if audio_tx.try_send(bytes).is_err() && audio_tx.is_closed() {
                                        break;
                                    }
                                    continue;
                                }
                                let is_idr = is_ws_h264_keyframe(&bytes);
                                if need_keyframe_recovery && !is_idr {
                                    continue;
                                }
                                if is_idr {
                                    if video_tx.send_idr(bytes).is_err() {
                                        break;
                                    }
                                    need_keyframe_recovery = false;
                                } else {
                                    match video_tx.try_send_delta(bytes) {
                                        Ok(()) => {}
                                        Err(WsQueueTrySendError::Full) => {
                                            need_keyframe_recovery = true;
                                            if last_kf_req.elapsed() >= Duration::from_millis(400) {
                                                last_kf_req = Instant::now();
                                                let _ = internal_cmd_tx.try_send(json!({"type":"keyframe"}).to_string());
                                            }
                                        }
                                        Err(WsQueueTrySendError::Closed) => break,
                                    }
                                }
                            }
                            Some(Ok(Message::Text(text))) => {
                                if let Ok(val) = serde_json::from_str::<Value>(text.as_str()) {
                                    if meta_tx.try_send(val).is_err() && meta_tx.is_closed() {
                                        break;
                                    }
                                }
                            }
                            Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        }
                    }
                }
            }

            drop(internal_cmd_tx);
            drop(audio_tx);
            drop(video_tx);
            drop(meta_tx);
            let _ = writer_task.await;
        })
        .into_response())
}

enum MobileH264OpenOutcome {
    Opened(String, MobileUplinkHandle),
    NeedsProjection,
    FallbackJpeg,
}

async fn try_open_mobile_h264_uplink(
    devices: &DeviceHub,
    device_id: &str,
    query: &ControlStreamQuery,
    lan_http_origins: &[String],
) -> MobileH264OpenOutcome {
    let stream_id = uuid::Uuid::new_v4().to_string();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<MobileUplinkHandle>();
    {
        let mut map = mobile_uplink_slots()
            .lock()
            .expect("mobile uplink slots poisoned");
        map.insert(stream_id.clone(), ready_tx);
    }

    let fps = query.fps.unwrap_or(60).clamp(15, 120);
    let bitrate_bps = query
        .bitrate_kbps
        .map(|kb| kb.clamp(1000, 32_000) * 1000)
        .unwrap_or(12_000_000);
    let max_edge = query.max_edge.unwrap_or(2160).clamp(720, 3200);
    let display_id = query.display_id.unwrap_or(0).max(0);
    let audio_enabled = query.audio.unwrap_or(false);
    tracing::info!(
        device_id = %device_id,
        stream_id = %stream_id,
        fps,
        bitrate_kbps = bitrate_bps / 1000,
        max_edge,
        display_id,
        audio = audio_enabled,
        lan_candidates = lan_http_origins.len(),
        "requesting mobile H.264 uplink"
    );
    let lan_uplink_urls: Vec<String> = lan_http_origins
        .iter()
        .filter_map(|origin| {
            let trimmed = origin.trim().trim_end_matches('/');
            if let Some(rest) = trimmed.strip_prefix("http://") {
                Some(format!("ws://{rest}/api/control/mobile-uplink/{stream_id}"))
            } else if let Some(rest) = trimmed.strip_prefix("https://") {
                Some(format!("wss://{rest}/api/control/mobile-uplink/{stream_id}"))
            } else {
                None
            }
        })
        .collect();

    let start_res = devices
        .call_control_command(
            device_id,
            "screen.stream.start",
            json!({
                "streamId": stream_id,
                "fps": fps,
                "bitrateBps": bitrate_bps,
                "maxEdge": max_edge,
                "displayId": display_id,
                "audio": audio_enabled,
                "lanUplinkUrls": lan_uplink_urls,
            }),
            Duration::from_secs(3),
        )
        .await;

    let mut needs_projection = false;
    let started = match start_res {
        Ok(val) => {
            let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
            if !ok {
                let err_str = val.get("error").and_then(Value::as_str).unwrap_or("");
                if display_id == 0 && err_str.contains("shell_host_unavailable") {
                    needs_projection = true;
                }
                false
            } else if display_id > 0 {
                // Ensure the remote APK actually honored displayId rather than ignoring it and
                // mirroring Display 0 on an older client build.
                let confirmed = val
                    .get("displayId")
                    .or_else(|| val.get("display_id"))
                    .and_then(Value::as_i64)
                    == Some(i64::from(display_id));
                if !confirmed {
                    let dev_clone = devices.clone();
                    let dev_id = device_id.to_owned();
                    let sid = stream_id.clone();
                    tokio::spawn(async move {
                        let _ = dev_clone
                            .call_control_command(
                                &dev_id,
                                "screen.stream.stop",
                                json!({ "streamId": sid }),
                                Duration::from_secs(2),
                            )
                            .await;
                    });
                }
                confirmed
            } else {
                true
            }
        }
        Err(err) => {
            if display_id == 0 && err.contains("shell_host_unavailable") {
                needs_projection = true;
            }
            false
        }
    };
    if !started {
        let mut map = mobile_uplink_slots()
            .lock()
            .expect("mobile uplink slots poisoned");
        map.remove(&stream_id);
        return if needs_projection {
            MobileH264OpenOutcome::NeedsProjection
        } else {
            MobileH264OpenOutcome::FallbackJpeg
        };
    }

    match tokio::time::timeout(Duration::from_secs(3), ready_rx).await {
        Ok(Ok(handle)) => MobileH264OpenOutcome::Opened(stream_id, handle),
        _ => {
            let mut map = mobile_uplink_slots()
                .lock()
                .expect("mobile uplink slots poisoned");
            map.remove(&stream_id);
            let dev_clone = devices.clone();
            let dev_id = device_id.to_owned();
            let sid = stream_id.clone();
            tokio::spawn(async move {
                let _ = dev_clone
                    .call_control_command(
                        &dev_id,
                        "screen.stream.stop",
                        json!({ "streamId": sid }),
                        Duration::from_secs(2),
                    )
                    .await;
            });
            MobileH264OpenOutcome::FallbackJpeg
        }
    }
}

enum MobileProjectionWaitExit {
    Closed,
    Ready,
}

async fn wait_for_mobile_projection_ready(
    mut ws_tx: futures::stream::SplitSink<WebSocket, Message>,
    mut ws_rx: futures::stream::SplitStream<WebSocket>,
    devices: DeviceHub,
    device_id: String,
    label: DeviceStreamLabel,
    auto_prompt: bool,
) -> Option<(
    MobileProjectionWaitExit,
    futures::stream::SplitSink<WebSocket, Message>,
    futures::stream::SplitStream<WebSocket>,
)> {
    let (out_tx, mut out_rx) = mpsc::channel::<Message>(16);
    let (writer_closed_tx, mut writer_closed_rx) = tokio::sync::oneshot::channel::<()>();

    let writer_task = tokio::spawn(async move {
        let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
        ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ping_ticker.tick().await;
        loop {
            tokio::select! {
                maybe_msg = out_rx.recv() => {
                    let Some(msg) = maybe_msg else { break };
                    if tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(msg)).await.is_err() {
                        break;
                    }
                }
                _ = ping_ticker.tick() => {
                    if tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(Message::Ping(Vec::new().into()))).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = writer_closed_tx.send(());
        ws_tx
    });

    let mut prompt_sent = false;
    let mut launched_direct = false;
    let mut prompt_message = String::new();
    let mut apk_outdated = false;
    let mut accessibility_connected = true;
    let mut last_error = String::new();

    match devices
        .call_control_command(
            &device_id,
            "screen.projection.status",
            json!({}),
            Duration::from_secs(3),
        )
        .await
    {
        Ok(st) => {
            if st.get("projectionActive").and_then(Value::as_bool) == Some(true)
                || st.get("shellPrivileged").and_then(Value::as_bool) == Some(true)
            {
                drop(out_tx);
                let ws_tx = writer_task.await.ok()?;
                return Some((MobileProjectionWaitExit::Ready, ws_tx, ws_rx));
            }
            accessibility_connected = st
                .get("accessibilityConnected")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            last_error = st
                .get("lastProjectionError")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
        }
        Err(err) => {
            if err.contains("不支持的控制命令") {
                apk_outdated = true;
                last_error = "请先将手机端 Astmora 升级至最新版本（>= 1.0.20261218.2），即可免 Root 开启 60fps 流畅远控".to_owned();
            }
        }
    }

    if auto_prompt && !apk_outdated {
        if let Ok(req_res) = devices
            .call_control_command(
                &device_id,
                "screen.projection.request",
                json!({}),
                Duration::from_secs(4),
            )
            .await
        {
            if req_res.get("projectionActive").and_then(Value::as_bool) == Some(true)
                || req_res.get("shellPrivileged").and_then(Value::as_bool) == Some(true)
            {
                drop(out_tx);
                let ws_tx = writer_task.await.ok()?;
                return Some((MobileProjectionWaitExit::Ready, ws_tx, ws_rx));
            }
            prompt_sent = req_res
                .get("promptRequested")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            launched_direct = req_res
                .get("launchedDirect")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if let Some(msg) = req_res.get("message").and_then(Value::as_str) {
                prompt_message = msg.to_owned();
            }
            last_error.clear();
        }
    }

    let build_status_msg = |prompt_sent: bool,
                            launched_direct: bool,
                            prompt_message: &str,
                            apk_outdated: bool,
                            accessibility_connected: bool,
                            last_error: &str| {
        let default_msg = if apk_outdated {
            "手机端版本过旧，请先更新手机 Astmora 后再启用免 Root 60fps 流畅投屏"
        } else if prompt_sent {
            if !prompt_message.is_empty() {
                prompt_message
            } else {
                "已在手机发起屏幕投屏授权，请在手机上点击「立即开始」"
            }
        } else {
            "免 Root / 免 Shizuku 手机需在手机点一次「立即开始」授权屏幕投屏，以启用 60fps 硬件 H.264 流畅远控"
        };
        json!({
            "type": "projection_required",
            "assetId": label.id,
            "deviceName": label.name,
            "promptSent": prompt_sent,
            "launchedDirect": launched_direct,
            "apkOutdated": apk_outdated,
            "accessibilityConnected": accessibility_connected,
            "lastError": last_error,
            "message": default_msg,
        })
        .to_string()
    };

    let mut last_sent_payload = build_status_msg(
        prompt_sent,
        launched_direct,
        &prompt_message,
        apk_outdated,
        accessibility_connected,
        &last_error,
    );
    let _ = out_tx.send(Message::Text(last_sent_payload.clone().into())).await;

    let mut poll_ticker = tokio::time::interval(Duration::from_millis(750));
    poll_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    poll_ticker.tick().await;

    let exit;
    loop {
        tokio::select! {
            biased;
            _ = &mut writer_closed_rx => {
                exit = MobileProjectionWaitExit::Closed;
                break;
            }
            _ = poll_ticker.tick() => {
                if apk_outdated {
                    continue;
                }
                match devices
                    .call_control_command(
                        &device_id,
                        "screen.projection.status",
                        json!({}),
                        Duration::from_secs(3),
                    )
                    .await
                {
                    Ok(st) => {
                        if st.get("projectionActive").and_then(Value::as_bool) == Some(true)
                            || st.get("shellPrivileged").and_then(Value::as_bool) == Some(true)
                        {
                            let _ = out_tx.try_send(Message::Text(
                                json!({
                                    "type": "projection_ready",
                                    "message": "已获得手机投屏授权，正在建立 60fps H.264 画面…",
                                })
                                .to_string()
                                .into(),
                            ));
                            exit = MobileProjectionWaitExit::Ready;
                            break;
                        }
                        let next_a11y = st
                            .get("accessibilityConnected")
                            .and_then(Value::as_bool)
                            .unwrap_or(accessibility_connected);
                        let next_err = st
                            .get("lastProjectionError")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        if !next_err.is_empty() && next_err != last_error {
                            prompt_sent = false;
                        }
                        accessibility_connected = next_a11y;
                        last_error = next_err;
                        let next_payload = build_status_msg(
                            prompt_sent,
                            launched_direct,
                            &prompt_message,
                            apk_outdated,
                            accessibility_connected,
                            &last_error,
                        );
                        if next_payload != last_sent_payload {
                            last_sent_payload = next_payload.clone();
                            let _ = out_tx.try_send(Message::Text(next_payload.into()));
                        }
                    }
                    Err(err) => {
                        if err.contains("offline") || err.contains("closed") {
                            let _ = out_tx.try_send(Message::Text(
                                json!({
                                    "type": "error",
                                    "message": "手机控制连接已断开，请确认手机在线后重试",
                                })
                                .to_string()
                                .into(),
                            ));
                            exit = MobileProjectionWaitExit::Closed;
                            break;
                        }
                    }
                }
            }
            ws_msg = ws_rx.next() => {
                match ws_msg {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(val) = serde_json::from_str::<Value>(text.as_str()) else {
                            continue;
                        };
                        match val.get("type").and_then(Value::as_str).unwrap_or("") {
                            "ping" => {
                                let pong = if let Some(t) = val.get("t") {
                                    json!({ "type": "pong", "t": t })
                                } else {
                                    json!({ "type": "pong" })
                                };
                                let _ = out_tx.try_send(Message::Text(pong.to_string().into()));
                            }
                            "request_projection" | "refresh" => {
                                if apk_outdated {
                                    continue;
                                }
                                match devices
                                    .call_control_command(
                                        &device_id,
                                        "screen.projection.request",
                                        json!({}),
                                        Duration::from_secs(4),
                                    )
                                    .await
                                {
                                    Ok(req_res) => {
                                        if req_res.get("projectionActive").and_then(Value::as_bool) == Some(true)
                                            || req_res.get("shellPrivileged").and_then(Value::as_bool) == Some(true)
                                        {
                                            let _ = out_tx.try_send(Message::Text(
                                                json!({
                                                    "type": "projection_ready",
                                                    "message": "已获得手机投屏授权，正在建立 60fps H.264 画面…",
                                                })
                                                .to_string()
                                                .into(),
                                            ));
                                            exit = MobileProjectionWaitExit::Ready;
                                            break;
                                        }
                                        prompt_sent = true;
                                        launched_direct = req_res
                                            .get("launchedDirect")
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false);
                                        prompt_message = req_res
                                            .get("message")
                                            .and_then(Value::as_str)
                                            .unwrap_or("已在手机发起投屏授权，请在手机点击「立即开始」")
                                            .to_owned();
                                        last_error.clear();
                                    }
                                    Err(err) => {
                                        prompt_sent = false;
                                        last_error = err;
                                    }
                                }
                                let next_payload = build_status_msg(
                                    prompt_sent,
                                    launched_direct,
                                    &prompt_message,
                                    apk_outdated,
                                    accessibility_connected,
                                    &last_error,
                                );
                                last_sent_payload = next_payload.clone();
                                let _ = out_tx.try_send(Message::Text(next_payload.into()));
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                        exit = MobileProjectionWaitExit::Closed;
                        break;
                    }
                    Some(Ok(Message::Binary(_))) => {}
                }
            }
        }
    }

    drop(out_tx);
    let ws_tx = writer_task.await.ok()?;
    Some((exit, ws_tx, ws_rx))
}

enum MobileH264Exit {
    Closed,
    SwitchDisplay(ControlStreamQuery),
    SwitchToJpeg {
        query: ControlStreamQuery,
        user_forced: bool,
    },
}

enum MobileJpegExit {
    Closed,
    UpgradeToH264(ControlStreamQuery),
}

async fn run_mobile_h264_relay(
    mut ws_tx: futures::stream::SplitSink<WebSocket, Message>,
    mut ws_rx: futures::stream::SplitStream<WebSocket>,
    stream_id: String,
    mut handle: MobileUplinkHandle,
    devices: DeviceHub,
    device_id: String,
    label: DeviceStreamLabel,
    mut query: ControlStreamQuery,
    bus: Option<AttentionBus>,
    viewer_via_mesh: bool,
) -> Option<(
    MobileH264Exit,
    futures::stream::SplitSink<WebSocket, Message>,
    futures::stream::SplitStream<WebSocket>,
)> {
    let (text_tx, mut text_rx) = mpsc::channel::<Message>(32);
    let (audio_tx, mut audio_rx) = mpsc::channel::<Message>(24);
    // Depth-4 IDR-flushing downlink queue absorbs Wi-Fi/QUIC packet coalescing bursts cleanly
    // without tripping keyframe recovery while keeping worst-case server buffering <=66ms @60fps.
    let (video_tx, mut video_rx) = frame_queue_channel::<(Message, Option<u64>)>(4);
    let (writer_closed_tx, mut writer_closed_rx) = tokio::sync::oneshot::channel::<()>();
    let latest_touch_move: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
    let touch_move_notify = Arc::new(Notify::new());
    let viewer_ack_active = Arc::new(AtomicBool::new(false));
    let latest_ack_pts = Arc::new(AtomicU64::new(0));
    let ack_notify = Arc::new(Notify::new());
    let writer_task = {
        let viewer_ack_active = Arc::clone(&viewer_ack_active);
        let latest_ack_pts = Arc::clone(&latest_ack_pts);
        let ack_notify = Arc::clone(&ack_notify);
        tokio::spawn(async move {
            let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
            ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ping_ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    maybe_text = text_rx.recv() => {
                        let Some(msg) = maybe_text else { break };
                        if tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(msg)).await.is_err() {
                            break;
                        }
                    }
                    maybe_audio = audio_rx.recv() => {
                        let Some(msg) = maybe_audio else { break };
                        if tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(msg)).await.is_err() {
                            break;
                        }
                    }
                    maybe_video = video_rx.recv() => {
                        let Some((msg, maybe_pts)) = maybe_video else { break };
                        if tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(msg)).await.is_err() {
                            break;
                        }
                        // Fallback ACK pacing for older viewers that don't emit explicit `frame_ack`.
                        if let Some(pts_us) = maybe_pts {
                            if pts_us > 0 && !viewer_ack_active.load(Ordering::Acquire) {
                                latest_ack_pts.store(pts_us, Ordering::Release);
                                ack_notify.notify_one();
                            }
                        }
                    }
                    _ = ping_ticker.tick() => {
                        if tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(Message::Ping(Vec::new().into()))).await.is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = writer_closed_tx.send(());
            ws_tx
        })
    };

    let mut last_sessions_json = String::new();
    push_mobile_virtual_sessions(&devices, &device_id, &text_tx, &mut last_sessions_json).await;
    let init_snap = DeviceTakeoverArbiter::global().snapshot(&device_id);
    let _ = text_tx.try_send(Message::Text(
        json!({
            "type": "control",
            "controlState": init_snap.to_control_state_json(),
        })
        .to_string()
        .into(),
    ));
    let mut takeover_rx = DeviceTakeoverArbiter::global().subscribe();
    let mut gesture_rx = DeviceTakeoverArbiter::global().subscribe_gestures();
    let mut sessions_ticker = tokio::time::interval(Duration::from_secs(5));
    sessions_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    sessions_ticker.tick().await;

    let active_did = query.display_id.unwrap_or(0).max(0);
    let exit;
    let mut need_relay_idr = false;
    let mut last_relay_kf_req = Instant::now() - Duration::from_secs(5);
    let mut last_sent_ack_pts = 0u64;
    let mut phone_supports_pong = false;
    let mut pending_ping: Option<(Option<Value>, Instant)> = None;
    let mut ping_fallback_tick = tokio::time::interval(Duration::from_millis(120));
    ping_fallback_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_fallback_tick.tick().await;
    let transport_path = if viewer_via_mesh || handle.via_mesh {
        "direct"
    } else {
        "local"
    };
    let _ = text_tx.try_send(Message::Text(
        json!({ "type": "transport", "path": transport_path })
            .to_string()
            .into(),
    ));
    if query.audio.unwrap_or(false) {
        let _ = handle
            .cmd_tx
            .try_send(json!({ "type": "audio", "enabled": true }).to_string());
    }

    loop {
        tokio::select! {
            biased;
            _ = &mut writer_closed_rx => {
                exit = MobileH264Exit::Closed;
                break;
            }
            Ok(snap) = takeover_rx.recv() => {
                if snap.device_id == device_id {
                    let _ = text_tx.try_send(Message::Text(
                        json!({
                            "type": "control",
                            "controlState": snap.to_control_state_json(),
                        })
                        .to_string()
                        .into(),
                    ));
                }
            }
            Ok(gesture) = gesture_rx.recv() => {
                if gesture.device_id == device_id && gesture.display_id == active_did {
                    let _ = text_tx.try_send(Message::Text(
                        json!({
                            "type": "ai_gesture",
                            "gesture": gesture,
                        })
                        .to_string()
                        .into(),
                    ));
                }
            }
            maybe_meta = handle.meta_rx.recv() => {
                let Some(val) = maybe_meta else {
                    // Phone uplink closed unexpectedly: keep original H.264 query intact so a
                    // reconnect on display 0 or later H.264 upgrade never gets stuck at 960px/15fps.
                    exit = MobileH264Exit::SwitchToJpeg {
                        query,
                        user_forced: false,
                    };
                    break;
                };
                if val.get("type").and_then(Value::as_str) == Some("pong") {
                    phone_supports_pong = true;
                    pending_ping = None;
                    let _ = text_tx.try_send(Message::Text(val.to_string().into()));
                    continue;
                }
                if val.get("type").and_then(Value::as_str) == Some("input_error")
                    || val.get("type").and_then(Value::as_str) == Some("notice")
                {
                    let _ = text_tx.try_send(Message::Text(val.to_string().into()));
                    continue;
                }
                if val.get("type").and_then(Value::as_str) == Some("error") {
                    let err_msg = val
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("Android H.264 硬件串流启动失败");
                    tracing::warn!(device_id = %device_id, error = %err_msg, "mobile H.264 uplink reported error; falling back to JPEG");
                    let notice_msg = if active_did > 0 {
                        format!("手机 H.264 硬件串流不可用，已回退兼容模式：{err_msg}")
                    } else {
                        format!("手机 H.264 投屏已中断：{err_msg}")
                    };
                    let _ = text_tx.try_send(Message::Text(
                        json!({
                            "type": "notice",
                            "message": notice_msg,
                        })
                        .to_string()
                        .into(),
                    ));
                    exit = MobileH264Exit::SwitchToJpeg {
                        query,
                        user_forced: false,
                    };
                    break;
                }
                let meta_w = val.get("width").and_then(Value::as_u64).unwrap_or(0);
                let meta_h = val.get("height").and_then(Value::as_u64).unwrap_or(0);
                let meta_fps = val.get("fps").and_then(Value::as_u64).unwrap_or(0);
                let meta_bps = val.get("bitrateBps").and_then(Value::as_u64).unwrap_or(0);
                let meta_backend = val.get("backend").and_then(Value::as_str).unwrap_or("");
                let meta_tier = val.get("tuningTier").and_then(Value::as_str).unwrap_or("");
                tracing::info!(
                    device_id = %device_id,
                    stream_id = %stream_id,
                    width = meta_w,
                    height = meta_h,
                    fps = meta_fps,
                    bitrate_bps = meta_bps,
                    backend = meta_backend,
                    tuning_tier = meta_tier,
                    "mobile H.264 stream meta"
                );
                let reported_did = val
                    .get("displayId")
                    .or_else(|| val.get("display_id"))
                    .and_then(Value::as_i64)
                    .map(|v| (v as i32).max(0))
                    .unwrap_or(active_did);
                let reported_source = val
                    .get("source")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let mut enriched = val.as_object().cloned().unwrap_or_default();
                enriched.insert("type".to_owned(), json!("meta"));
                enriched.insert("assetId".to_owned(), json!(label.id));
                enriched.insert("name".to_owned(), json!(label.name));
                enriched.insert("kind".to_owned(), json!(label.kind));
                enriched.insert("platform".to_owned(), json!(label.platform));
                enriched.insert("codec".to_owned(), json!("h264"));
                enriched.insert("displayId".to_owned(), json!(reported_did));
                enriched.insert(
                    "source".to_owned(),
                    json!(if reported_did > 0 {
                        "android_virtual_h264"
                    } else {
                        reported_source.unwrap_or("android_h264")
                    }),
                );
                if let Some(w) = enriched.get("width").cloned() {
                    enriched.entry("imageWidth".to_owned()).or_insert(w);
                }
                if let Some(h) = enriched.get("height").cloned() {
                    enriched.entry("imageHeight".to_owned()).or_insert(h);
                }
                let _ = text_tx.try_send(Message::Text(Value::Object(enriched).to_string().into()));
            }
            maybe_audio = handle.audio_rx.recv() => {
                if let Some(bytes) = maybe_audio {
                    if audio_tx.try_send(Message::Binary(bytes)).is_err() && audio_tx.is_closed() {
                        exit = MobileH264Exit::Closed;
                        break;
                    }
                }
            }
            maybe_video = handle.video_rx.recv() => {
                let Some(bytes) = maybe_video else {
                    exit = MobileH264Exit::SwitchToJpeg {
                        query,
                        user_forced: false,
                    };
                    break;
                };
                let is_idr = is_ws_h264_keyframe(&bytes);
                if need_relay_idr && !is_idr {
                    continue;
                }
                let pts_us = extract_ws_h264_pts_us(&bytes);
                let msg = Message::Binary(bytes);
                if is_idr {
                    if video_tx.send_idr((msg, pts_us)).is_err() {
                        exit = MobileH264Exit::Closed;
                        break;
                    }
                    need_relay_idr = false;
                } else {
                    match video_tx.try_send_delta((msg, pts_us)) {
                        Ok(()) => {}
                        Err(WsQueueTrySendError::Full) => {
                            need_relay_idr = true;
                            if last_relay_kf_req.elapsed() >= Duration::from_millis(400) {
                                last_relay_kf_req = Instant::now();
                                let _ = handle.cmd_tx.try_send(json!({"type":"keyframe"}).to_string());
                            }
                        }
                        Err(WsQueueTrySendError::Closed) => {
                            exit = MobileH264Exit::Closed;
                            break;
                        }
                    }
                }
            }
            _ = ack_notify.notified() => {
                let pts = latest_ack_pts.load(Ordering::Acquire);
                if pts > 0 && pts != last_sent_ack_pts {
                    last_sent_ack_pts = pts;
                    let _ = handle.cmd_tx.try_send(
                        json!({ "type": "ack", "pts_us": pts }).to_string(),
                    );
                }
            }
            _ = touch_move_notify.notified() => {
                let mv = latest_touch_move.lock().ok().and_then(|mut s| s.take());
                if let Some(txt) = mv {
                    let _ = handle.cmd_tx.try_send(txt);
                }
            }
            _ = ping_fallback_tick.tick() => {
                if !phone_supports_pong {
                    if let Some((_, sent_at)) = pending_ping.as_ref() {
                        if sent_at.elapsed() >= Duration::from_millis(350) {
                            if let Some((t_opt, _)) = pending_ping.take() {
                                let pong = if let Some(t) = t_opt {
                                    json!({ "type": "pong", "t": t })
                                } else {
                                    json!({ "type": "pong" })
                                };
                                let _ = text_tx.try_send(Message::Text(pong.to_string().into()));
                            }
                        }
                    }
                }
            }
            _ = sessions_ticker.tick() => {
                push_mobile_virtual_sessions(&devices, &device_id, &text_tx, &mut last_sessions_json).await;
            }
            ws_msg = ws_rx.next() => {
                match ws_msg {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(val) = serde_json::from_str::<Value>(text.as_str()) else {
                            continue;
                        };
                        match val.get("type").and_then(Value::as_str).unwrap_or("") {
                            "frame_ack" | "ack" => {
                                let pts = val
                                    .get("pts_us")
                                    .or_else(|| val.get("pts"))
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0);
                                if pts > 0 {
                                    viewer_ack_active.store(true, Ordering::Release);
                                    latest_ack_pts.store(pts, Ordering::Release);
                                    ack_notify.notify_one();
                                }
                            }
                            "ping" => {
                                let t_opt = val.get("t").cloned();
                                let ping_msg = if let Some(ref t) = t_opt {
                                    json!({ "type": "ping", "t": t })
                                } else {
                                    json!({ "type": "ping" })
                                };
                                let forwarded = handle.cmd_tx.try_send(ping_msg.to_string()).is_ok();
                                if forwarded {
                                    pending_ping = Some((t_opt, Instant::now()));
                                } else {
                                    let pong = if let Some(t) = t_opt {
                                        json!({ "type": "pong", "t": t })
                                    } else {
                                        json!({ "type": "pong" })
                                    };
                                    let _ = text_tx.try_send(Message::Text(pong.to_string().into()));
                                }
                            }
                            "keyframe" | "refresh" => {
                                let _ = handle.cmd_tx.try_send(json!({"type":"keyframe"}).to_string());
                            }
                            "config" => {
                                let req_did = val
                                    .get("display_id")
                                    .or_else(|| val.get("displayId"))
                                    .and_then(Value::as_i64)
                                    .map(|v| (v as i32).max(0));
                                let req_codec = val
                                    .get("codec")
                                    .and_then(Value::as_str)
                                    .map(|s| s.trim().to_ascii_lowercase());
                                if req_codec.as_deref() == Some("jpeg") {
                                    if let Some(d) = req_did {
                                        query.display_id = Some(d);
                                    }
                                    query.codec = Some("jpeg".to_owned());
                                    exit = MobileH264Exit::SwitchToJpeg {
                                        query,
                                        user_forced: true,
                                    };
                                    break;
                                }
                                if let Some(d) = req_did {
                                    if d != active_did {
                                        query.display_id = Some(d);
                                        exit = MobileH264Exit::SwitchDisplay(query);
                                        break;
                                    }
                                }
                                let mut fwd = val.as_object().cloned().unwrap_or_default();
                                if let Some(kbps) = fwd.get("bitrate_kbps").and_then(Value::as_u64) {
                                    let clamped = kbps.clamp(500, 32_000) as u32;
                                    query.bitrate_kbps = Some(clamped);
                                    fwd.insert(
                                        "bitrate_bps".to_owned(),
                                        json!(u64::from(clamped) * 1000),
                                    );
                                }
                                if let Some(fps) = fwd.get("fps").and_then(Value::as_u64) {
                                    query.fps = Some(fps.clamp(15, 120) as u32);
                                }
                                if let Some(edge) = fwd
                                    .get("max_edge")
                                    .or_else(|| fwd.get("maxEdge"))
                                    .and_then(Value::as_u64)
                                {
                                    query.max_edge = Some(edge.clamp(720, 3200) as u32);
                                }
                                let _ = handle.cmd_tx.try_send(Value::Object(fwd).to_string());
                            }
                            "control" => {
                                let res = handle_arbiter_control_command(
                                    &device_id,
                                    false,
                                    &val,
                                    bus.as_ref(),
                                    devices.has_online_desktop_client(),
                                    &label.name,
                                    &label.kind,
                                    &label.platform,
                                    None,
                                );
                                let _ = text_tx.try_send(Message::Text(
                                    json!({
                                        "type": "control",
                                        "controlState": res.get("controlState").cloned().unwrap_or(Value::Null),
                                    })
                                    .to_string()
                                    .into(),
                                ));
                            }
                            "input" => {
                                if let Some(auto_snap) =
                                    DeviceTakeoverArbiter::global().on_human_input(&device_id)
                                {
                                    emit_control_bus_event(
                                        bus.as_ref(),
                                        devices.has_online_desktop_client(),
                                        "takeover_changed",
                                        &device_id,
                                        &label.name,
                                        &label.kind,
                                        &label.platform,
                                        None,
                                        active_did,
                                        "human_takeover",
                                        &auto_snap,
                                        None,
                                    );
                                    let _ = text_tx.try_send(Message::Text(
                                        json!({
                                            "type": "control",
                                            "controlState": auto_snap.to_control_state_json(),
                                        })
                                        .to_string()
                                        .into(),
                                    ));
                                }
                                let payload = val.get("payload").cloned().unwrap_or_else(|| json!({}));
                                let params = normalize_mobile_input_params(&payload, active_did);
                                let op = params
                                    .get("operation")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                let serialized = json!({
                                    "type": "input",
                                    "payload": params,
                                })
                                .to_string();
                                if op.eq_ignore_ascii_case("touch_move") {
                                    if let Ok(mut slot) = latest_touch_move.lock() {
                                        *slot = Some(serialized);
                                    }
                                    touch_move_notify.notify_one();
                                } else {
                                    if let Ok(mut slot) = latest_touch_move.lock() {
                                        *slot = None;
                                    }
                                    let _ = handle.cmd_tx.try_send(serialized);
                                }
                            }
                            "audio" => {
                                let enabled = val
                                    .get("enabled")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                query.audio = Some(enabled);
                                let _ = handle.cmd_tx.try_send(
                                    json!({
                                        "type": "audio",
                                        "enabled": enabled,
                                    })
                                    .to_string(),
                                );
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                        exit = MobileH264Exit::Closed;
                        break;
                    }
                    Some(Ok(Message::Binary(_))) => {}
                }
            }
        }
    }

    let _ = handle.cmd_tx.try_send(json!({"type":"stop"}).to_string());
    drop(handle);
    let dev_clone = devices.clone();
    let dev_id_clone = device_id.clone();
    tokio::spawn(async move {
        let _ = dev_clone
            .call_control_command(
                &dev_id_clone,
                "screen.stream.stop",
                json!({ "streamId": stream_id }),
                Duration::from_secs(2),
            )
            .await;
    });

    drop(text_tx);
    drop(audio_tx);
    drop(video_tx);
    let ws_tx = writer_task.await.ok()?;
    Some((exit, ws_tx, ws_rx))
}

async fn run_mobile_jpeg_relay(
    mut ws_tx: futures::stream::SplitSink<WebSocket, Message>,
    mut ws_rx: futures::stream::SplitStream<WebSocket>,
    devices: DeviceHub,
    device_id: String,
    label: DeviceStreamLabel,
    query: ControlStreamQuery,
    bus: Option<AttentionBus>,
    allow_auto_h264_upgrade: bool,
    last_h264_fallback_at: Instant,
) -> Option<(
    MobileJpegExit,
    futures::stream::SplitSink<WebSocket, Message>,
    futures::stream::SplitStream<WebSocket>,
)> {
    let (out_tx, mut out_rx) = mpsc::channel::<Message>(10);
    let (writer_closed_tx, mut writer_closed_rx) = tokio::sync::oneshot::channel::<()>();

    let writer_task = tokio::spawn(async move {
        let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
        ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ping_ticker.tick().await;
        loop {
            tokio::select! {
                maybe_msg = out_rx.recv() => {
                    let Some(msg) = maybe_msg else { break };
                    match tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(msg)).await {
                        Ok(Ok(())) => {}
                        Ok(Err(_)) | Err(_) => break,
                    }
                }
                _ = ping_ticker.tick() => {
                    match tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(Message::Ping(Vec::new().into()))).await {
                        Ok(Ok(())) => {}
                        Ok(Err(_)) | Err(_) => break,
                    }
                }
            }
        }
        let _ = writer_closed_tx.send(());
        ws_tx
    });

    let cfg = Arc::new(Mutex::new(MobileStreamConfig::from_query(&query)));
    let wake = Arc::new(Notify::new());
    let (stop_tx, stop_rx) = watch::channel(false);
    let (upgrade_tx, mut upgrade_rx) = tokio::sync::oneshot::channel::<i32>();
    let upgrade_tx = Arc::new(StdMutex::new(Some(upgrade_tx)));

    let init_did = { cfg.lock().await.display_id };
    let _ = out_tx
        .send(Message::Text(
            json!({
                "type": "meta",
                "assetId": label.id,
                "name": label.name,
                "kind": label.kind,
                "platform": label.platform,
                "codec": "jpeg",
                "displayId": init_did,
                "source": "ws_bridge",
            })
            .to_string()
            .into(),
        ))
        .await;
    let init_snap = DeviceTakeoverArbiter::global().snapshot(&device_id);
    let _ = out_tx
        .send(Message::Text(
            json!({
                "type": "control",
                "controlState": init_snap.to_control_state_json(),
            })
            .to_string()
            .into(),
        ))
        .await;
    let mut takeover_rx = DeviceTakeoverArbiter::global().subscribe();
    let mut gesture_rx = DeviceTakeoverArbiter::global().subscribe_gestures();

    let cap_cfg = Arc::clone(&cfg);
    let cap_wake = Arc::clone(&wake);
    let cap_tx = out_tx.clone();
    let cap_devices = devices.clone();
    let cap_dev_id = device_id.clone();
    let cap_label = label.clone();
    let cap_upgrade_tx = Arc::clone(&upgrade_tx);
    let mut cap_stop_rx = stop_rx.clone();

    let capture_task = tokio::spawn(async move {
        let mut last_meta_json = String::new();
        let mut last_sessions_json = String::new();
        let mut last_fp: Option<u64> = None;
        let mut idle_streak: u32 = 0;
        let mut had_any_frame = false;
        let mut consecutive_errors: u32 = 0;
        let mut last_error: Option<(String, Instant)> = None;
        let mut last_secure_notice: Option<Instant> = None;
        let mut accessibility_paced = false;

        push_mobile_virtual_sessions(&cap_devices, &cap_dev_id, &cap_tx, &mut last_sessions_json)
            .await;
        let mut last_aux_refresh = Instant::now();

        loop {
            if *cap_stop_rx.borrow() || cap_tx.is_closed() {
                break;
            }
            let snapshot = {
                let mut guard = cap_cfg.lock().await;
                let s = guard.clone();
                guard.force_frame = false;
                s
            };
            let base_interval_ms = (1000 / u64::from(snapshot.fps.clamp(1, 15))).max(65);

            if snapshot.force_frame || last_aux_refresh.elapsed() >= Duration::from_secs(3) {
                push_mobile_virtual_sessions(
                    &cap_devices,
                    &cap_dev_id,
                    &cap_tx,
                    &mut last_sessions_json,
                )
                .await;
                last_aux_refresh = Instant::now();
            }

            let cap_params = json!({
                "displayId": snapshot.display_id,
                "maxLongEdge": snapshot.max_edge,
                "quality": snapshot.quality,
                "streamPoll": true,
                "allowCached": !snapshot.force_frame,
            });
            let delay = match cap_devices
                .call_control_command(
                    &cap_dev_id,
                    "screen.capture",
                    cap_params,
                    Duration::from_secs(8),
                )
                .await
            {
                Ok(res) => {
                    consecutive_errors = 0;
                    last_error = None;
                    let screen_w = pick_u32_field(&res, &["screenWidth", "screen_width", "width"]);
                    let screen_h =
                        pick_u32_field(&res, &["screenHeight", "screen_height", "height"]);
                    let image_w = pick_u32_field(&res, &["imageWidth", "width"]);
                    let image_h = pick_u32_field(&res, &["imageHeight", "height"]);
                    let active_did = res
                        .get("displayId")
                        .or_else(|| res.get("display_id"))
                        .and_then(Value::as_i64)
                        .unwrap_or(i64::from(snapshot.display_id));
                    let capture_source = res
                        .get("captureSource")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let min_interval_ms = res
                        .get("minIntervalMs")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let shell_privileged = res
                        .get("shellPrivileged")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let projection_active = res
                        .get("projectionActive")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let h264_ready = res
                        .get("h264Ready")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);

                    let is_a11y = capture_source.eq_ignore_ascii_case("accessibility")
                        || min_interval_ms >= 900;
                    if is_a11y {
                        accessibility_paced = true;
                    } else if capture_source.eq_ignore_ascii_case("shell") {
                        accessibility_paced = false;
                    }

                    if allow_auto_h264_upgrade
                        && active_did == 0
                        && h264_ready
                        && last_h264_fallback_at.elapsed() >= Duration::from_secs(3)
                    {
                        let _ = cap_tx.try_send(Message::Text(
                            json!({
                                "type": "notice",
                                "message": "手机流畅投屏已就绪，正在自动切换 H.264…",
                            })
                            .to_string()
                            .into(),
                        ));
                        if let Ok(mut slot) = cap_upgrade_tx.lock() {
                            if let Some(tx) = slot.take() {
                                let _ = tx.send(snapshot.display_id);
                            }
                        }
                        break;
                    }

                    let meta_source = if active_did > 0 {
                        "android_virtual"
                    } else if is_a11y {
                        "android_a11y"
                    } else {
                        "android_main"
                    };
                    let meta_msg = json!({
                        "type": "meta",
                        "assetId": cap_label.id,
                        "name": cap_label.name,
                        "kind": cap_label.kind,
                        "platform": cap_label.platform,
                        "codec": "jpeg",
                        "screenWidth": screen_w,
                        "screenHeight": screen_h,
                        "imageWidth": image_w,
                        "imageHeight": image_h,
                        "display": Value::Null,
                        "displayId": active_did,
                        "source": meta_source,
                        "shellPrivileged": shell_privileged,
                        "projectionActive": projection_active,
                        "projectionAvailable": !shell_privileged && active_did == 0,
                    });
                    let meta_key = meta_msg.to_string();
                    if meta_key != last_meta_json {
                        last_meta_json = meta_key;
                        let _ = cap_tx.try_send(Message::Text(meta_msg.to_string().into()));
                    }

                    if let Some(bytes) = extract_mobile_frame_bytes(&res) {
                        had_any_frame = true;
                        let fp = mobile_frame_fingerprint(&bytes);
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

                    let effective_ms = if is_a11y || accessibility_paced {
                        let floor = min_interval_ms.max(1050);
                        if idle_streak >= 10 {
                            floor.max(1400)
                        } else {
                            floor
                        }
                    } else if idle_streak >= 10 {
                        base_interval_ms.max(600)
                    } else {
                        base_interval_ms
                    };
                    Duration::from_millis(effective_ms)
                }
                Err(err) => {
                    consecutive_errors = consecutive_errors.saturating_add(1);
                    let is_secure_page = err.contains("screen_capture_secure");
                    let is_rate_limited = err.contains("screen_capture_rate_limited");
                    let is_actionable_perm = err.contains("accessibility_disabled")
                        || err.contains("accessibility_no_screenshot_permission")
                        || err.contains("android_sdk_too_old");

                    if is_secure_page && had_any_frame {
                        let should_notice = match last_secure_notice {
                            Some(at) => at.elapsed() >= Duration::from_secs(15),
                            None => true,
                        };
                        if should_notice {
                            last_secure_notice = Some(Instant::now());
                            let _ = cap_tx.try_send(Message::Text(
                                json!({
                                    "type": "notice",
                                    "message": "当前页面受系统隐私保护（FLAG_SECURE），无障碍画面已暂停",
                                })
                                .to_string()
                                .into(),
                            ));
                        }
                        Duration::from_millis(1400)
                    } else if is_rate_limited {
                        accessibility_paced = true;
                        Duration::from_millis(1150)
                    } else if !is_actionable_perm && had_any_frame && consecutive_errors < 3 {
                        if err.contains("screen_capture_failed") {
                            accessibility_paced = true;
                        }
                        Duration::from_millis(if accessibility_paced { 1200 } else { 700 })
                    } else {
                        let should_emit = match &last_error {
                            Some((prev, at)) => {
                                prev != &err || at.elapsed() >= Duration::from_secs(10)
                            }
                            None => true,
                        };
                        if should_emit {
                            last_error = Some((err.clone(), Instant::now()));
                            let _ = cap_tx.try_send(Message::Text(
                                json!({ "type": "error", "message": err })
                                    .to_string()
                                    .into(),
                            ));
                        }
                        Duration::from_millis(2000)
                    }
                }
            };

            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = cap_wake.notified() => {}
                _ = cap_stop_rx.changed() => break,
            }
        }
    });

    let exit;
    loop {
        tokio::select! {
            biased;
            _ = &mut writer_closed_rx => {
                exit = MobileJpegExit::Closed;
                break;
            }
            Ok(upgrade_did) = &mut upgrade_rx => {
                let mut next_q = query.clone();
                next_q.codec = Some("h264".to_owned());
                next_q.display_id = Some(upgrade_did.max(0));
                next_q.fps = None;
                next_q.max_edge = None;
                exit = MobileJpegExit::UpgradeToH264(next_q);
                break;
            }
            Ok(snap) = takeover_rx.recv() => {
                if snap.device_id == device_id {
                    let _ = out_tx.try_send(Message::Text(
                        json!({
                            "type": "control",
                            "controlState": snap.to_control_state_json(),
                        })
                        .to_string()
                        .into(),
                    ));
                }
            }
            Ok(gesture) = gesture_rx.recv() => {
                let cur_did = { cfg.lock().await.display_id };
                if gesture.device_id == device_id && gesture.display_id == cur_did {
                    let _ = out_tx.try_send(Message::Text(
                        json!({
                            "type": "ai_gesture",
                            "gesture": gesture,
                        })
                        .to_string()
                        .into(),
                    ));
                }
            }
            ws_msg = ws_rx.next() => {
                match ws_msg {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(val) = serde_json::from_str::<Value>(text.as_str()) else {
                            continue;
                        };
                        match val.get("type").and_then(Value::as_str).unwrap_or("") {
                            "config" => {
                                let req_codec = val
                                    .get("codec")
                                    .and_then(Value::as_str)
                                    .map(|s| s.trim().to_ascii_lowercase());
                                if req_codec.as_deref() == Some("h264") {
                                    let cur_did = { cfg.lock().await.display_id };
                                    let next_did = val
                                        .get("display_id")
                                        .or_else(|| val.get("displayId"))
                                        .and_then(Value::as_i64)
                                        .map(|v| (v as i32).max(0))
                                        .unwrap_or(cur_did);
                                    let mut next_q = query.clone();
                                    next_q.codec = Some("h264".to_owned());
                                    next_q.display_id = Some(next_did);
                                    next_q.fps = None;
                                    next_q.max_edge = None;
                                    exit = MobileJpegExit::UpgradeToH264(next_q);
                                    break;
                                }
                                let mut guard = cfg.lock().await;
                                if let Some(did) = val.get("display_id").or_else(|| val.get("displayId")).and_then(Value::as_i64) {
                                    guard.display_id = (did as i32).max(0);
                                }
                                if let Some(me) = val.get("max_edge").and_then(Value::as_u64) {
                                    guard.max_edge = (me as u32).clamp(320, 2400);
                                }
                                if let Some(q) = val.get("quality").and_then(Value::as_u64) {
                                    guard.quality = (q as u8).clamp(30, 95);
                                }
                                if let Some(fps) = val.get("fps").and_then(Value::as_u64) {
                                    guard.fps = (fps as u32).clamp(1, 15);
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
                            "control" => {
                                let res = handle_arbiter_control_command(
                                    &device_id,
                                    false,
                                    &val,
                                    bus.as_ref(),
                                    devices.has_online_desktop_client(),
                                    &label.name,
                                    &label.kind,
                                    &label.platform,
                                    None,
                                );
                                let _ = out_tx.try_send(Message::Text(
                                    json!({
                                        "type": "control",
                                        "controlState": res.get("controlState").cloned().unwrap_or(Value::Null),
                                    })
                                    .to_string()
                                    .into(),
                                ));
                            }
                            "input" => {
                                let payload = val.get("payload").cloned().unwrap_or_else(|| json!({}));
                                let cur_did = { cfg.lock().await.display_id };
                                if let Some(auto_snap) =
                                    DeviceTakeoverArbiter::global().on_human_input(&device_id)
                                {
                                    emit_control_bus_event(
                                        bus.as_ref(),
                                        devices.has_online_desktop_client(),
                                        "takeover_changed",
                                        &device_id,
                                        &label.name,
                                        &label.kind,
                                        &label.platform,
                                        None,
                                        cur_did,
                                        "human_takeover",
                                        &auto_snap,
                                        None,
                                    );
                                    let _ = out_tx.try_send(Message::Text(
                                        json!({
                                            "type": "control",
                                            "controlState": auto_snap.to_control_state_json(),
                                        })
                                        .to_string()
                                        .into(),
                                    ));
                                }
                                let Some(mut params) =
                                    normalize_mobile_jpeg_ui_action_params(&payload, cur_did)
                                else {
                                    continue;
                                };
                                if let Some(obj) = params.as_object_mut() {
                                    obj.insert("humanDirect".to_owned(), json!(true));
                                }
                                let dev_hub = devices.clone();
                                let dev_id = device_id.clone();
                                let tx = out_tx.clone();
                                let wake_clone = Arc::clone(&wake);
                                let cfg_clone = Arc::clone(&cfg);
                                tokio::spawn(async move {
                                    if let Err(err) = dev_hub
                                        .call_control_command(
                                            &dev_id,
                                            "ui.action",
                                            params,
                                            Duration::from_secs(6),
                                        )
                                        .await
                                    {
                                        let _ = tx.try_send(Message::Text(
                                            json!({
                                                "type": "input_error",
                                                "message": err,
                                            })
                                            .to_string()
                                            .into(),
                                        ));
                                    } else {
                                        tokio::time::sleep(Duration::from_millis(180)).await;
                                        {
                                            let mut guard = cfg_clone.lock().await;
                                            guard.force_frame = true;
                                        }
                                        wake_clone.notify_one();
                                    }
                                });
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                        exit = MobileJpegExit::Closed;
                        break;
                    }
                    Some(Ok(Message::Binary(_))) => {}
                }
            }
        }
    }

    let _ = stop_tx.send(true);
    capture_task.abort();
    drop(out_tx);
    let ws_tx = writer_task.await.ok()?;
    Some((exit, ws_tx, ws_rx))
}

fn make_mobile_jpeg_fallback_query(base: &ControlStreamQuery) -> ControlStreamQuery {
    let mut jpeg = base.clone();
    jpeg.codec = Some("jpeg".to_owned());
    jpeg.max_edge = Some(jpeg.max_edge.unwrap_or(960).min(960));
    jpeg.quality = Some(jpeg.quality.unwrap_or(65).min(68));
    jpeg.fps = Some(jpeg.fps.unwrap_or(15).min(15));
    jpeg
}

fn restore_mobile_h264_query(
    h264_base: &ControlStreamQuery,
    display_id: Option<i32>,
) -> ControlStreamQuery {
    let mut restored = h264_base.clone();
    restored.codec = Some("h264".to_owned());
    if let Some(d) = display_id {
        restored.display_id = Some(d);
    }
    restored
}

async fn bridge_ws_and_mobile_device(
    socket: WebSocket,
    devices: DeviceHub,
    device_id: String,
    label: DeviceStreamLabel,
    mut query: ControlStreamQuery,
    bus: Option<AttentionBus>,
    lan_http_origins: Vec<String>,
    viewer_via_mesh: bool,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut user_forced_jpeg = query
        .codec
        .as_deref()
        .is_some_and(|c| c.eq_ignore_ascii_case("jpeg"));
    // Keep the viewer's full H.264 stream settings separate from JPEG fallback clamps (960px/15fps)
    // so transient uplink reconnects or JPEG->H.264 upgrades never downgrade H.264 resolution/FPS.
    let mut h264_query = query.clone();
    let mut last_h264_fallback_at = Instant::now() - Duration::from_secs(10);
    let mut auto_prompt_projection = true;

    loop {
        let want_h264 = !user_forced_jpeg
            && !query
                .codec
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case("jpeg"));
        if want_h264 {
            match try_open_mobile_h264_uplink(&devices, &device_id, &query, &lan_http_origins).await {
                MobileH264OpenOutcome::Opened(stream_id, handle) => {
                    let Some((exit, returned_tx, returned_rx)) = run_mobile_h264_relay(
                        ws_tx,
                        ws_rx,
                        stream_id,
                        handle,
                        devices.clone(),
                        device_id.clone(),
                        label.clone(),
                        query.clone(),
                        bus.clone(),
                        viewer_via_mesh,
                    )
                    .await
                    else {
                        return;
                    };
                    ws_tx = returned_tx;
                    ws_rx = returned_rx;
                    match exit {
                        MobileH264Exit::Closed => return,
                        MobileH264Exit::SwitchDisplay(next_q) => {
                            h264_query = next_q.clone();
                            query = next_q;
                            continue;
                        }
                        MobileH264Exit::SwitchToJpeg {
                            query: next_q,
                            user_forced,
                        } => {
                            h264_query = next_q.clone();
                            if !user_forced && next_q.display_id.unwrap_or(0) == 0 {
                                // Stream stopped (e.g. user revoked MediaProjection on phone or
                                // transient uplink drop): re-check H.264 with full H.264 settings
                                // after a brief backoff so reconnects never downgrade to 960px/15fps
                                // or tight-loop when two viewers switch.
                                query = h264_query.clone();
                                query.codec = None;
                                auto_prompt_projection = false;
                                tokio::time::sleep(Duration::from_millis(250)).await;
                                continue;
                            }
                            query = next_q;
                            user_forced_jpeg = user_forced;
                            last_h264_fallback_at = Instant::now();
                        }
                    }
                }
                MobileH264OpenOutcome::NeedsProjection => {
                    let Some((wait_exit, returned_tx, returned_rx)) =
                        wait_for_mobile_projection_ready(
                            ws_tx,
                            ws_rx,
                            devices.clone(),
                            device_id.clone(),
                            label.clone(),
                            auto_prompt_projection,
                        )
                        .await
                    else {
                        return;
                    };
                    ws_tx = returned_tx;
                    ws_rx = returned_rx;
                    auto_prompt_projection = false;
                    match wait_exit {
                        MobileProjectionWaitExit::Closed => return,
                        MobileProjectionWaitExit::Ready => {
                            query = restore_mobile_h264_query(&h264_query, query.display_id);
                            continue;
                        }
                    }
                }
                MobileH264OpenOutcome::FallbackJpeg => {
                    last_h264_fallback_at = Instant::now();
                }
            }
        }

        let jpeg_query = make_mobile_jpeg_fallback_query(&query);
        let Some((jpeg_exit, returned_tx, returned_rx)) = run_mobile_jpeg_relay(
            ws_tx,
            ws_rx,
            devices.clone(),
            device_id.clone(),
            label.clone(),
            jpeg_query,
            bus.clone(),
            !user_forced_jpeg,
            last_h264_fallback_at,
        )
        .await
        else {
            return;
        };
        ws_tx = returned_tx;
        ws_rx = returned_rx;
        match jpeg_exit {
            MobileJpegExit::Closed => return,
            MobileJpegExit::UpgradeToH264(next_q) => {
                user_forced_jpeg = false;
                query = restore_mobile_h264_query(&h264_query, next_q.display_id);
                continue;
            }
        }
    }
}

// ============================================================================
// Standalone Invite-Code Remote Control Endpoints (Zero Mesh Discovery)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct RefreshControlInviteBody {
    pub kind: ControlInviteKind,
}

#[derive(Debug, Deserialize)]
pub struct UpdateControlInviteBody {
    pub kind: ControlInviteKind,
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct ConnectControlByCodeBody {
    pub code: String,
}

/// `GET /api/control/invites`
/// Returns the host's standalone remote control invites (`one_time` and `permanent`),
/// locally unsealed with this device's Ed25519 secret key.
pub async fn get_control_invites(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话查看或管理本机远控邀请码",
        ));
    }
    let resp = mesh
        .get_control_invites()
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(
        serde_json::to_value(resp).unwrap_or_else(|_| json!({})),
    ))
}

/// `POST /api/control/invites/refresh`
/// Creates or manually refreshes either the `one_time` or `permanent` standalone remote control
/// invite code. Manually refreshing `permanent` immediately revokes older active sessions.
pub async fn refresh_control_invite(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话刷新本机远控邀请码",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: RefreshControlInviteBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let inv = mesh
        .refresh_control_invite(body.kind)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(
        serde_json::to_value(inv).unwrap_or_else(|_| json!({})),
    ))
}

/// `PATCH /api/control/invites`
/// Enables or disables a standalone remote control invite (`permanent` or `one_time`).
pub async fn update_control_invite(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话启停本机远控邀请码",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: UpdateControlInviteBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let inv = mesh
        .set_control_invite_enabled(body.kind, body.enabled)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(
        serde_json::to_value(inv).unwrap_or_else(|_| json!({})),
    ))
}

/// `GET /api/control/events` (SSE)
/// Real-time push stream for local UI: delivers one-time invite auto-rotation, inbound/outbound
/// control session connect/revoke events, and Mesh group updates.
pub async fn control_events_sse(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Response, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机客户端、同账号接入端或可信 Web 会话订阅远控事件流",
        ));
    }
    let rx = mesh.subscribe_control_events();
    let stream = futures::stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(val) => {
                    let event_type = val
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("control_event");
                    let ev = SseEvent::default()
                        .event(event_type)
                        .data(val.to_string());
                    return Some((Ok::<SseEvent, Infallible>(ev), rx));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(20)))
        .into_response())
}

/// `POST /api/control/connect-code`
/// Redeems a standalone remote control invite code (`RC1-...` or `RCP-...`) and creates an
/// ephemeral in-memory session without adding the target host to Mesh discovery.
pub async fn connect_control_by_code(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话使用远控邀请码连接主机",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: ConnectControlByCodeBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let code = body.code.trim();
    if code.is_empty() || code.len() > 128 {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "请输入有效的远控邀请码"));
    }
    let session = mesh
        .connect_control_by_code(code)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    Ok(Json(json!({
        "ok": true,
        "session": session,
    })))
}

/// `GET /api/control/sessions`
/// Lists active inbound and outbound standalone remote control sessions.
pub async fn list_control_sessions(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端、同账号接入端或可信 Web 会话查看远控会话列表",
        ));
    }
    let (inbound, outbound, hub_sessions) = mesh
        .list_control_sessions()
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(json!({
        "inbound": inbound,
        "outbound": outbound,
        "hub_sessions": hub_sessions,
    })))
}

/// `DELETE /api/control/sessions/{session_id}`
/// Disconnects and revokes a standalone remote control session (from either host or controller).
pub async fn close_control_session(
    Extension(mesh): Extension<MeshManager>,
    Path(session_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话断开远控会话",
        ));
    }
    let clean = session_id.trim();
    if clean.is_empty() || clean.len() > 128 {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "无效的 session_id"));
    }
    mesh.close_control_session(clean)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(json!({ "ok": true, "session_id": clean })))
}

/// `POST /api/control/sessions/{session_id}/invoke`
/// Executes an `astmora-control` RPC action over a standalone invite-code session.
pub async fn invoke_control_session(
    Extension(mesh): Extension<MeshManager>,
    Path(session_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机客户端或可信 Web 会话调用远控会话指令",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: InvokeControlBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let action = body.action.trim().to_owned();
    if action.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "action 不能为空"));
    }
    let timeout = Duration::from_millis(body.timeout_ms.unwrap_or(25_000).clamp(1_000, 120_000));
    let params = if body.params.is_null() {
        json!({})
    } else {
        body.params
    };
    let rpc = ControlRpcRequest {
        action: action.clone(),
        params,
        ai: body.ai,
    };
    let resp = mesh
        .invoke_control_rpc_by_session(&session_id, rpc, timeout)
        .await
        .map_err(|err| ApiError::new(StatusCode::BAD_GATEWAY, err))?;
    if !resp.ok {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            resp.error.unwrap_or_else(|| format!("执行 {action} 失败")),
        ));
    }
    Ok(Json(json!({
        "ok": true,
        "session_id": session_id,
        "action": action,
        "result": resp.result,
    })))
}

/// `GET /api/control/sessions/{session_id}/screen/stream` (WebSocket)
/// Streams live hardware H.264/JPEG frames and interactive inputs over a standalone invite-code
/// remote control session (`ALPN_CONTROL` with signed ticket auth, zero Mesh discovery).
pub async fn control_session_stream_ws(
    Extension(mesh): Extension<MeshManager>,
    Path(session_id): Path<String>,
    Query(query): Query<ControlStreamQuery>,
    req: Request,
) -> Result<Response, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机客户端打开远控邀请码画面流",
        ));
    }
    let (mut parts, _) = req.into_parts();
    let ws = WebSocketUpgrade::from_request_parts(&mut parts, &())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let session = mesh
        .get_outbound_control_session_view(&session_id)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "远控会话不存在或已断开，请重新输入邀请码",
            )
        })?;
    let start = build_stream_start(&query);
    let os = normalize_os(&session.host_os);
    let label = DeviceStreamLabel {
        id: session.session_id.clone(),
        name: if session.host_name.trim().is_empty() {
            session.host_node_id.chars().take(12).collect()
        } else {
            session.host_name.clone()
        },
        kind: if is_mobile_os(&os) {
            "phone".to_owned()
        } else {
            "desktop".to_owned()
        },
        platform: os,
    };

    Ok(ws
        .on_upgrade(move |socket| async move {
            match mesh.open_control_stream_by_session_with_conn(&session_id, start).await {
                Ok((stream, conn)) => {
                    let (send, recv) = stream.into_split();
                    bridge_ws_and_control_stream(
                        socket,
                        send,
                        recv,
                        label,
                        None,
                        None,
                        Some(conn),
                        false,
                    )
                    .await;
                }
                Err(err) => {
                    send_ws_fatal_error(socket, err).await;
                }
            }
        })
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::DeviceCapabilities;
    use axum::{
        body::Body,
        http::{Method, Request},
        routing::{get, post},
        Router,
    };
    use tower::ServiceExt;

    fn test_control_router() -> (Router, DeviceHub, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = crate::config::ConfigStore::in_memory().expect("config store");
        let mesh = MeshManager::new(store, dir.path().join("mesh-home"));
        let devices = DeviceHub::in_memory().expect("device hub");
        let app = Router::new()
            .route("/api/control/devices", get(list_devices))
            .route("/api/control/devices/{id}/invoke", post(invoke_device))
            .layer(Extension(mesh))
            .with_state(devices.clone());
        (app, devices, dir)
    }

    #[tokio::test]
    async fn control_devices_lists_local_host() {
        let (app, _devices, _dir) = test_control_router();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/control/devices")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let val: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(val["enabled"], true);
        let devices = val["devices"].as_array().expect("devices array");
        assert!(!devices.is_empty());
        assert_eq!(devices[0]["source"], "control");
        assert_eq!(devices[0]["is_local"], true);
        assert_eq!(devices[0]["online"], true);
    }

    #[tokio::test]
    async fn control_invoke_local_device_info_and_takeover_roundtrip() {
        let (app, _devices, _dir) = test_control_router();
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/control/devices/local/invoke")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "action": "device.info", "params": {} }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let val: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(val["ok"], true);
        assert!(val["result"]["platform"].as_str().is_some());
    }

    #[tokio::test]
    async fn control_lists_and_invokes_connected_android_control_bridge() {
        let (app, devices, _dir) = test_control_router();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let _guard = devices
            .register_connection_with_caps(
                "android-test-phone",
                "mobile",
                Some("android"),
                Some("Xiaomi 2206122SC"),
                Some("10.123.45.11"),
                DeviceCapabilities {
                    control: true,
                    interactive: true,
                    ..Default::default()
                },
                tx,
            )
            .unwrap();

        let list_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/control/devices")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(list_resp.status(), StatusCode::OK);
        let list_bytes = axum::body::to_bytes(list_resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let list_val: Value = serde_json::from_slice(&list_bytes).unwrap();
        let devs = list_val["devices"].as_array().unwrap();
        let phone = devs
            .iter()
            .find(|d| d["id"] == "android-test-phone")
            .expect("android phone listed");
        assert_eq!(phone["kind"], "phone");
        assert_eq!(phone["host_platform"], "android");
        assert_eq!(phone["source"], "control");
        assert_eq!(phone["h264_supported"], true);
        assert_eq!(phone["transport"], "ws_bridge");

        // Mock the Android bridge responding to `device.status` over /ws.
        let hub_reply = devices.clone();
        tokio::spawn(async move {
            let raw = rx.recv().await.expect("device_command frame");
            let frame: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(frame["type"], "device_command");
            assert_eq!(frame["command"], "device.status");
            let req_id = frame["requestId"].as_str().unwrap();
            hub_reply.resolve_command_result(
                req_id,
                true,
                json!({
                    "ok": true,
                    "model": "2206122SC",
                    "shellPrivileged": true,
                    "accessibilityConnected": true
                }),
            );
        });

        let inv_resp = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/control/devices/android-test-phone/invoke")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "action": "device.status", "params": {} }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(inv_resp.status(), StatusCode::OK);
        let inv_bytes = axum::body::to_bytes(inv_resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let inv_val: Value = serde_json::from_slice(&inv_bytes).unwrap();
        assert_eq!(inv_val["ok"], true);
        assert_eq!(inv_val["result"]["model"], "2206122SC");
        assert_eq!(inv_val["result"]["shellPrivileged"], true);
    }

    #[tokio::test]
    async fn ws_frame_queue_flushes_stale_deltas_on_idr_and_detects_h264_keyframes() {
        let idr_pkt = vec![WS_BIN_H264_MAGIC, VIDEO_FLAG_KEYFRAME, 0, 1, 0, 1];
        let delta_pkt = vec![WS_BIN_H264_MAGIC, 0, 0, 1, 0, 1];
        let jpeg_pkt = vec![0xFF, 0xD8, 0xFF, 0xE0];
        assert!(is_ws_h264_keyframe(&idr_pkt));
        assert!(!is_ws_h264_keyframe(&delta_pkt));
        assert!(!is_ws_h264_keyframe(&jpeg_pkt));

        let (tx, mut rx) = frame_queue_channel::<Bytes>(2);
        assert!(tx.try_send_delta(Bytes::from_static(b"p1")).is_ok());
        assert!(tx.try_send_delta(Bytes::from_static(b"p2")).is_ok());
        assert_eq!(
            tx.try_send_delta(Bytes::from_static(b"p3")),
            Err(WsQueueTrySendError::Full)
        );
        // IDR flushes stale deltas cleanly.
        assert!(tx.send_idr(Bytes::from_static(b"idr")).is_ok());
        assert_eq!(rx.recv().await.as_deref(), Some(b"idr".as_slice()));

        drop(rx);
        assert_eq!(
            tx.try_send_delta(Bytes::from_static(b"p4")),
            Err(WsQueueTrySendError::Closed)
        );
    }

    #[tokio::test]
    async fn rdp_tunnel_and_session_stream_reject_non_local_callers() {
        use axum::extract::ConnectInfo;
        use std::net::SocketAddr;

        let dir = tempfile::tempdir().expect("tempdir");
        let store = crate::config::ConfigStore::in_memory().expect("config store");
        let mesh = MeshManager::new(store, dir.path().join("mesh-home"));
        let app = Router::new()
            .route("/api/control/devices/{id}/rdp-tunnel", post(open_rdp_tunnel))
            .route(
                "/api/control/sessions/{session_id}/screen/stream",
                get(control_session_stream_ws),
            )
            .layer(Extension(mesh));

        for (label, add_ext) in [
            (
                "mesh_peer",
                Box::new(|ext: &mut axum::http::Extensions| {
                    ext.insert(MeshPeerContext {
                        remote_node_id: "peer-1".to_owned(),
                        account_id: "acct".to_owned(),
                        is_same_account: true,
                        is_same_mesh_group: false,
                        scopes: vec!["workbench".to_owned()],
                    });
                }) as Box<dyn Fn(&mut axum::http::Extensions)>,
            ),
            (
                "forwarded_web",
                Box::new(|ext: &mut axum::http::Extensions| {
                    ext.insert(crate::mesh::ForwardedWebAccessRequest);
                }),
            ),
            (
                "lan_peer",
                Box::new(|ext: &mut axum::http::Extensions| {
                    ext.insert(ConnectInfo(SocketAddr::from(([192, 168, 1, 77], 54321))));
                }),
            ),
        ] {
            let mut rdp_req = Request::builder()
                .method(Method::POST)
                .uri("/api/control/devices/local/rdp-tunnel")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"port":3389}"#))
                .unwrap();
            add_ext(rdp_req.extensions_mut());
            let rdp_resp = app.clone().oneshot(rdp_req).await.unwrap();
            assert_eq!(
                rdp_resp.status(),
                StatusCode::FORBIDDEN,
                "rdp-tunnel must reject {label}"
            );

            let mut ws_req = Request::builder()
                .method(Method::GET)
                .uri("/api/control/sessions/sess-1/screen/stream")
                .body(Body::empty())
                .unwrap();
            add_ext(ws_req.extensions_mut());
            let ws_resp = app.clone().oneshot(ws_req).await.unwrap();
            assert_eq!(
                ws_resp.status(),
                StatusCode::FORBIDDEN,
                "control_session_stream_ws must reject {label}"
            );
        }

        // True local request to `local` target still succeeds on rdp-tunnel.
        let mut local_req = Request::builder()
            .method(Method::POST)
            .uri("/api/control/devices/local/rdp-tunnel")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"port":3389}"#))
            .unwrap();
        local_req
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 54321))));
        let local_resp = app.oneshot(local_req).await.unwrap();
        assert_eq!(local_resp.status(), StatusCode::OK);
    }

    #[test]
    fn extract_ws_h264_pts_us_reads_be64_header() {
        let mut pkt = vec![0u8; 18];
        pkt[0] = WS_BIN_H264_MAGIC;
        pkt[1] = VIDEO_FLAG_KEYFRAME;
        let expected = 1_234_567_890_123u64;
        pkt[6..14].copy_from_slice(&expected.to_be_bytes());
        assert_eq!(extract_ws_h264_pts_us(&pkt), Some(expected));
        assert_eq!(extract_ws_h264_pts_us(&pkt[..13]), None);
        pkt[0] = 0x03;
        assert_eq!(extract_ws_h264_pts_us(&pkt), None);
        assert!(is_ws_audio_packet(&pkt));
        assert!(!is_ws_h264_keyframe(&pkt));
    }

    #[test]
    fn mobile_h264_query_never_inherits_jpeg_960_15fps_clamp() {
        let orig = ControlStreamQuery {
            display: None,
            display_id: Some(0),
            codec: Some("h264".to_owned()),
            fps: Some(90),
            bitrate_kbps: Some(20_000),
            max_edge: Some(3200),
            quality: Some(82),
            audio: Some(true),
            hide_cursor: None,
            target_width: None,
            target_height: None,
            target_scale_percent: None,
            lossless_refine: None,
        };
        let jpeg = make_mobile_jpeg_fallback_query(&orig);
        assert_eq!(jpeg.codec.as_deref(), Some("jpeg"));
        assert_eq!(jpeg.max_edge, Some(960));
        assert_eq!(jpeg.fps, Some(15));
        assert_eq!(jpeg.quality, Some(68));

        let restored = restore_mobile_h264_query(&orig, Some(0));
        assert_eq!(restored.codec.as_deref(), Some("h264"));
        assert_eq!(restored.max_edge, Some(3200));
        assert_eq!(restored.fps, Some(90));
        assert_eq!(restored.bitrate_kbps, Some(20_000));
        assert_eq!(restored.audio, Some(true));
    }
}
