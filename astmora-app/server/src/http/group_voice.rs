use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Extension, Path, Query,
    },
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    group_voice::{
        is_screen_video_frame, pcm16_le_bytes_to_samples, GroupVoiceManager, LocalClientOutMsg,
        GROUP_VOICE_FRAME_MS, GROUP_VOICE_SAMPLE_RATE, SCREEN_CODEC_H264,
    },
    mesh::MeshPeerContext,
};

fn require_group_voice_client(
    mesh_peer: Option<&Extension<MeshPeerContext>>,
) -> Result<(), (StatusCode, Json<Value>)> {
    if let Some(Extension(peer)) = mesh_peer {
        if !peer.is_trusted_mesh() {
            return Err((
                StatusCode::FORBIDDEN,
                Json(json!({
                    "ok": false,
                    "error": "仅允许本机或同组网设备访问群语音接口",
                })),
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Default, Deserialize)]
pub struct StartGroupVoiceBody {
    #[serde(default)]
    pub invited_account_ids: Vec<String>,
    #[serde(default)]
    pub invited_node_ids: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct InviteGroupVoiceBody {
    #[serde(default)]
    pub invited_account_ids: Vec<String>,
    #[serde(default)]
    pub invited_node_ids: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct GroupVoiceWsQuery {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub muted: Option<bool>,
}

/// `GET /api/groups/voice/active` — List all currently active group voice rooms.
pub async fn list_active_rooms(
    mesh_peer: Option<Extension<MeshPeerContext>>,
    Extension(group_voice): Extension<GroupVoiceManager>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_group_voice_client(mesh_peer.as_ref())?;
    let rooms = group_voice.list_active_rooms().await;
    Ok(Json(json!({
        "ok": true,
        "rooms": rooms,
    })))
}

/// `GET /api/groups/{id}/voice/room` — Get the active voice room snapshot for a group.
pub async fn get_group_voice_room(
    mesh_peer: Option<Extension<MeshPeerContext>>,
    Path(group_id): Path<String>,
    Extension(group_voice): Extension<GroupVoiceManager>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_group_voice_client(mesh_peer.as_ref())?;
    let room = group_voice.get_room(&group_id).await;
    Ok(Json(json!({
        "ok": true,
        "active": room.is_some(),
        "room": room,
    })))
}

/// `POST /api/groups/{id}/voice/start` — Start (or join) a WeChat-style P2P group voice room.
pub async fn start_group_voice(
    mesh_peer: Option<Extension<MeshPeerContext>>,
    Path(group_id): Path<String>,
    Extension(group_voice): Extension<GroupVoiceManager>,
    body: Option<Json<StartGroupVoiceBody>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_group_voice_client(mesh_peer.as_ref())?;
    let (invited_accounts, invited_nodes) = body
        .map(|Json(b)| (b.invited_account_ids, b.invited_node_ids))
        .unwrap_or_default();
    let room = group_voice
        .start_call(&group_id, invited_accounts, invited_nodes)
        .await
        .map_err(|err| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err })),
            )
        })?;
    Ok(Json(json!({
        "ok": true,
        "room": room,
    })))
}

/// `POST /api/groups/{id}/voice/invite` — Invite additional members to an active voice room.
pub async fn invite_group_voice(
    mesh_peer: Option<Extension<MeshPeerContext>>,
    Path(group_id): Path<String>,
    Extension(group_voice): Extension<GroupVoiceManager>,
    Json(body): Json<InviteGroupVoiceBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_group_voice_client(mesh_peer.as_ref())?;
    let room = group_voice
        .invite_members(&group_id, body.invited_account_ids, body.invited_node_ids)
        .await
        .map_err(|err| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err })),
            )
        })?;
    Ok(Json(json!({
        "ok": true,
        "room": room,
    })))
}

/// `POST /api/groups/{id}/voice/decline` — Decline an incoming group voice invitation.
pub async fn decline_group_voice(
    mesh_peer: Option<Extension<MeshPeerContext>>,
    Path(group_id): Path<String>,
    Extension(group_voice): Extension<GroupVoiceManager>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_group_voice_client(mesh_peer.as_ref())?;
    group_voice.decline_call(&group_id).await.map_err(|err| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
    })?;
    Ok(Json(json!({ "ok": true })))
}

/// `POST /api/groups/{id}/voice/leave` — Leave the active group voice room on this server.
pub async fn leave_group_voice(
    mesh_peer: Option<Extension<MeshPeerContext>>,
    Path(group_id): Path<String>,
    Extension(group_voice): Extension<GroupVoiceManager>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_group_voice_client(mesh_peer.as_ref())?;
    group_voice.leave_all_local(&group_id).await;
    Ok(Json(json!({ "ok": true })))
}

/// `GET /api/groups/{id}/voice/ws` — Bidirectional 16kHz PCM16 audio + room state WebSocket.
pub async fn group_voice_ws_handler(
    mesh_peer: Option<Extension<MeshPeerContext>>,
    ws: WebSocketUpgrade,
    Path(group_id): Path<String>,
    Query(query): Query<GroupVoiceWsQuery>,
    Extension(group_voice): Extension<GroupVoiceManager>,
) -> impl IntoResponse {
    if let Err(err) = require_group_voice_client(mesh_peer.as_ref()) {
        return err.into_response();
    }
    ws.on_upgrade(move |socket| handle_group_voice_socket(socket, group_id, query, group_voice))
        .into_response()
}

async fn handle_group_voice_socket(
    socket: WebSocket,
    group_id: String,
    query: GroupVoiceWsQuery,
    group_voice: GroupVoiceManager,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();

    let (handle, initial_snap) = match group_voice
        .join_local_client(&group_id, query.label, query.muted.unwrap_or(false))
        .await
    {
        Ok(res) => res,
        Err(err) => {
            let _ = ws_tx
                .send(Message::Text(
                    json!({ "type": "error", "error": err }).to_string().into(),
                ))
                .await;
            let _ = ws_tx.close().await;
            return;
        }
    };

    let client_id = handle.client_id.clone();
    let mut out_rx = handle.rx;

    // Send initial session metadata + current room snapshot immediately.
    let init_frame = json!({
        "type": "ready",
        "client_id": client_id,
        "sample_rate": GROUP_VOICE_SAMPLE_RATE,
        "frame_ms": GROUP_VOICE_FRAME_MS,
        "room": initial_snap,
    });
    if ws_tx
        .send(Message::Text(init_frame.to_string().into()))
        .await
        .is_err()
    {
        group_voice.leave_local_client(&group_id, &client_id).await;
        return;
    }

    // Spawn downstream writer (N-1 mixed PCM16 binary frames + room/level JSON frames).
    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let ws_msg = match msg {
                LocalClientOutMsg::AudioPcm16(pcm_bytes) => Message::Binary(pcm_bytes.into()),
                LocalClientOutMsg::ScreenVideo(avsc_bytes) => Message::Binary(avsc_bytes.into()),
                LocalClientOutMsg::RequestScreenKeyframe => Message::Text(
                    json!({ "type": "request_keyframe" }).to_string().into(),
                ),
                LocalClientOutMsg::ScreenSharePreempted { by_name } => Message::Text(
                    json!({
                        "type": "screen_share_stopped",
                        "reason": format!("{by_name} 开始了屏幕共享"),
                    })
                    .to_string()
                    .into(),
                ),
                LocalClientOutMsg::RoomState(room) => Message::Text(
                    json!({
                        "type": "room_state",
                        "room": room,
                    })
                    .to_string()
                    .into(),
                ),
                LocalClientOutMsg::SpeakingLevels { room_id, levels } => Message::Text(
                    json!({
                        "type": "speaking_levels",
                        "room_id": room_id,
                        "levels": levels,
                    })
                    .to_string()
                    .into(),
                ),
                LocalClientOutMsg::RoomEnded { room_id, reason } => Message::Text(
                    json!({
                        "type": "room_ended",
                        "room_id": room_id,
                        "reason": reason,
                    })
                    .to_string()
                    .into(),
                ),
            };
            if ws_tx.send(ws_msg).await.is_err() {
                break;
            }
        }
        let _ = ws_tx.close().await;
    });

    // Upstream reader (microphone PCM16 binary frames + mute/invite/leave JSON control frames).
    while let Some(Ok(frame)) = ws_rx.next().await {
        match frame {
            Message::Binary(bytes) => {
                if is_screen_video_frame(&bytes) {
                    group_voice.push_local_screen_frame(&group_id, &client_id, bytes.to_vec());
                } else {
                    let pcm = pcm16_le_bytes_to_samples(&bytes);
                    group_voice.push_local_pcm(&group_id, &client_id, pcm);
                }
            }
            Message::Text(text) => {
                let Ok(val) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                match val.get("type").and_then(Value::as_str).unwrap_or_default() {
                    "mute" => {
                        let muted = val.get("muted").and_then(Value::as_bool).unwrap_or(false);
                        group_voice
                            .set_local_muted(&group_id, &client_id, muted)
                            .await;
                    }
                    "screen_share" => {
                        let sharing = val
                            .get("sharing")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let width = val
                            .get("width")
                            .and_then(Value::as_u64)
                            .unwrap_or(0)
                            .min(u16::MAX as u64) as u16;
                        let height = val
                            .get("height")
                            .and_then(Value::as_u64)
                            .unwrap_or(0)
                            .min(u16::MAX as u64) as u16;
                        let codec = val
                            .get("codec")
                            .and_then(Value::as_u64)
                            .unwrap_or(SCREEN_CODEC_H264 as u64)
                            .min(u8::MAX as u64) as u8;
                        group_voice
                            .set_local_screen_share(
                                &group_id, &client_id, sharing, width, height, codec,
                            )
                            .await;
                    }
                    "request_keyframe" => {
                        group_voice.request_screen_keyframe(&group_id).await;
                    }
                    "invite" => {
                        let account_ids: Vec<String> = val
                            .get("account_ids")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(ToOwned::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        let node_ids: Vec<String> = val
                            .get("node_ids")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(ToOwned::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        if !account_ids.is_empty() || !node_ids.is_empty() {
                            let _ = group_voice
                                .invite_members(&group_id, account_ids, node_ids)
                                .await;
                        }
                    }
                    "leave" => {
                        break;
                    }
                    _ => {}
                }
            }
            Message::Close(_) => break,
            Message::Ping(_) | Message::Pong(_) => {}
        }
    }

    group_voice.leave_local_client(&group_id, &client_id).await;
    writer.abort();
}
