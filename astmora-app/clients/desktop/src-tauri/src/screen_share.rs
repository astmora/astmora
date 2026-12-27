use std::sync::{Arc, Mutex};

use astmora_control::{
    proto::{ControlStreamStart, H264VideoFrame, ImageFallbackFrame},
    stream_engine::{
        spawn_local_stream, ControlStreamCommand, ControlStreamPacket, LocalStreamController,
    },
};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::StatusCode,
    response::IntoResponse,
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::oneshot;

const SCREEN_MAGIC: [u8; 4] = *b"AVSC";
const SCREEN_VERSION: u8 = 1;
const SCREEN_CODEC_H264: u8 = 1;
const SCREEN_CODEC_JPEG: u8 = 2;
const SCREEN_FLAG_KEYFRAME: u8 = 0x01;

struct ActiveNativeShare {
    controller: Arc<Mutex<Option<LocalStreamController>>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
pub struct DesktopScreenShareState {
    active: Mutex<Option<ActiveNativeShare>>,
}

impl DesktopScreenShareState {
    pub fn stop_active(&self) {
        let prev = self.active.lock().ok().and_then(|mut g| g.take());
        if let Some(mut active) = prev {
            if let Ok(mut ctrl) = active.controller.lock() {
                if let Some(c) = ctrl.take() {
                    c.stop();
                }
            }
            if let Some(tx) = active.shutdown_tx.take() {
                let _ = tx.send(());
            }
        }
    }

    pub fn request_keyframe(&self) {
        if let Ok(guard) = self.active.lock() {
            if let Some(active) = guard.as_ref() {
                if let Ok(ctrl) = active.controller.lock() {
                    if let Some(c) = ctrl.as_ref() {
                        c.send_command(ControlStreamCommand::RequestKeyframe);
                    }
                }
            }
        }
    }

    pub fn shutdown(&self) {
        self.stop_active();
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DesktopDisplayOption {
    pub id: i32,
    pub name: String,
    pub label: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    pub is_virtual: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct NativeScreenShareSession {
    pub ws_url: String,
    pub codec: &'static str,
}

#[derive(Clone)]
struct LoopbackWsState {
    token: String,
    display: Option<String>,
    display_id: Option<i32>,
    controller: Arc<Mutex<Option<LocalStreamController>>>,
}

#[derive(Debug, Deserialize)]
struct WsQuery {
    token: Option<String>,
}

fn encode_avsc_frame(
    codec: u8,
    keyframe: bool,
    width: u16,
    height: u16,
    seq: u32,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + payload.len());
    out.extend_from_slice(&SCREEN_MAGIC);
    out.push(SCREEN_VERSION);
    out.push(codec);
    out.push(if keyframe { SCREEN_FLAG_KEYFRAME } else { 0 });
    out.push(0);
    out.extend_from_slice(&width.max(1).to_be_bytes());
    out.extend_from_slice(&height.max(1).to_be_bytes());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

async fn ws_stream_handler(
    ws: WebSocketUpgrade,
    Query(query): Query<WsQuery>,
    State(state): State<LoopbackWsState>,
) -> impl IntoResponse {
    if query.token.as_deref() != Some(state.token.as_str()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(move |socket| run_stream_socket(socket, state))
}

async fn run_stream_socket(socket: WebSocket, state: LoopbackWsState) {
    let (mut ws_tx, mut ws_rx) = socket.split();

    let mut handle = spawn_local_stream(ControlStreamStart {
        display: state.display.clone(),
        // Desktop multi-monitor selection uses `display` (name like "HDMI-A-1"/"DP-1");
        // `display_id > 0` is reserved for Android virtual displays and disables desktop H.264.
        display_id: None,
        codec: "h264".to_string(),
        fps: 30,
        bitrate_bps: 6_000_000,
        max_edge: 1920,
        quality: 82,
        target_width: None,
        target_height: None,
        target_scale_percent: None,
        audio: false,
        hide_cursor: false,
        pacing_ack: false,
        lossless_refine: false,
    });
    let ctrl = handle.controller();
    if let Ok(mut slot) = state.controller.lock() {
        *slot = Some(ctrl.clone());
    }

    let ctrl_for_rx = ctrl.clone();
    let reader = tokio::spawn(async move {
        while let Some(Ok(msg)) = ws_rx.next().await {
            match msg {
                Message::Text(text) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&text) {
                        if v.get("type").and_then(Value::as_str) == Some("request_keyframe") {
                            ctrl_for_rx.send_command(ControlStreamCommand::RequestKeyframe);
                        }
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        ctrl_for_rx.stop();
    });

    let mut seq: u32 = 0;
    while let Some(pkt) = handle.recv().await {
        match pkt {
            ControlStreamPacket::Meta(meta) => {
                let txt = json!({
                    "type": "meta",
                    "codec": meta.codec,
                    "width": meta.width,
                    "height": meta.height,
                    "backend": meta.backend,
                })
                .to_string();
                if ws_tx.send(Message::Text(txt.into())).await.is_err() {
                    break;
                }
            }
            ControlStreamPacket::Video(H264VideoFrame {
                keyframe,
                width,
                height,
                data,
                ..
            }) => {
                if data.is_empty() {
                    continue;
                }
                seq = seq.wrapping_add(1);
                let avsc = encode_avsc_frame(
                    SCREEN_CODEC_H264,
                    keyframe,
                    width,
                    height,
                    seq,
                    &data,
                );
                if ws_tx.send(Message::Binary(avsc.into())).await.is_err() {
                    break;
                }
            }
            ControlStreamPacket::Image(ImageFallbackFrame {
                is_png,
                width,
                height,
                data,
            }) => {
                if is_png || data.is_empty() {
                    continue;
                }
                seq = seq.wrapping_add(1);
                let avsc =
                    encode_avsc_frame(SCREEN_CODEC_JPEG, true, width, height, seq, &data);
                if ws_tx.send(Message::Binary(avsc.into())).await.is_err() {
                    break;
                }
            }
            ControlStreamPacket::Audio(_) => {}
            ControlStreamPacket::Refine(_) => {}
            ControlStreamPacket::Event(_) => {}
        }
    }

    handle.stop();
    reader.abort();
    if let Ok(mut slot) = state.controller.lock() {
        *slot = None;
    }
    let _ = ws_tx.close().await;
}

#[tauri::command]
pub async fn list_group_screen_displays() -> Result<Vec<DesktopDisplayOption>, String> {
    let raw = astmora_control::desktop::list_local_displays().await;
    let Some(arr) = raw.as_array() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let desc = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let width = item.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
        let height = item.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
        let primary = item
            .get("primary")
            .or_else(|| item.get("isPrimary"))
            .and_then(Value::as_bool)
            .unwrap_or(idx == 0);
        let is_virtual = item
            .get("is_virtual")
            .or_else(|| item.get("isVirtual"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let id = item
            .get("id")
            .and_then(Value::as_i64)
            .map(|v| v as i32)
            .unwrap_or(idx as i32);
        let label = if !desc.is_empty() && !name.is_empty() && desc != name {
            format!("{name} · {desc}")
        } else if !name.is_empty() {
            name.clone()
        } else if !desc.is_empty() {
            desc
        } else {
            format!("显示器 {}", idx + 1)
        };
        out.push(DesktopDisplayOption {
            id,
            name,
            label,
            width,
            height,
            primary,
            is_virtual,
        });
    }
    Ok(out)
}

#[tauri::command]
pub async fn start_group_screen_share(
    state: tauri::State<'_, DesktopScreenShareState>,
    display: Option<String>,
    display_id: Option<i32>,
) -> Result<NativeScreenShareSession, String> {
    state.stop_active();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("无法绑定本机屏幕共享通道：{e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("读取屏幕共享端口失败：{e}"))?;

    let token = uuid::Uuid::new_v4().to_string();
    let controller = Arc::new(Mutex::new(None));
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    let router = Router::new()
        .route("/stream", get(ws_stream_handler))
        .with_state(LoopbackWsState {
            token: token.clone(),
            display: display.and_then(|s| {
                let t = s.trim().to_string();
                if t.is_empty() { None } else { Some(t) }
            }),
            display_id,
            controller: controller.clone(),
        });

    tauri::async_runtime::spawn(async move {
        let server = axum::serve(listener, router).with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
        });
        let _ = server.await;
    });

    if let Ok(mut guard) = state.active.lock() {
        *guard = Some(ActiveNativeShare {
            controller,
            shutdown_tx: Some(shutdown_tx),
        });
    }

    Ok(NativeScreenShareSession {
        ws_url: format!("ws://127.0.0.1:{}/stream?token={}", addr.port(), token),
        codec: "h264",
    })
}

#[tauri::command]
pub fn stop_group_screen_share(state: tauri::State<'_, DesktopScreenShareState>) -> Result<(), String> {
    state.stop_active();
    Ok(())
}

#[tauri::command]
pub fn request_group_screen_keyframe(
    state: tauri::State<'_, DesktopScreenShareState>,
) -> Result<(), String> {
    state.request_keyframe();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn native_capture_produces_video_frame_on_this_desktop() {
        let mut handle = spawn_local_stream(ControlStreamStart {
            display: None,
            display_id: None,
            codec: "h264".to_string(),
            fps: 30,
            bitrate_bps: 6_000_000,
            max_edge: 1920,
            quality: 82,
            target_width: None,
            target_height: None,
            target_scale_percent: None,
            audio: false,
            hide_cursor: false,
            pacing_ack: false,
            lossless_refine: false,
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        let mut got_frame = None;
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_secs(2), handle.recv()).await {
                Ok(Some(ControlStreamPacket::Meta(m))) => {
                    eprintln!("META: codec={} {}x{} backend={}", m.codec, m.width, m.height, m.backend);
                }
                Ok(Some(ControlStreamPacket::Video(v))) => {
                    eprintln!("VIDEO_H264: {}x{} keyframe={} bytes={}", v.width, v.height, v.keyframe, v.data.len());
                    got_frame = Some(("h264", v.width, v.height, v.data.len()));
                    break;
                }
                Ok(Some(ControlStreamPacket::Image(img))) => {
                    eprintln!("IMAGE: {}x{} png={} bytes={}", img.width, img.height, img.is_png, img.data.len());
                    got_frame = Some(("image", img.width, img.height, img.data.len()));
                    break;
                }
                Ok(Some(ControlStreamPacket::Audio(_))) => {}
                Ok(Some(ControlStreamPacket::Event(_))) => {}
                _ => break,
            }
        }
        handle.stop();
        assert!(got_frame.is_some(), "expected at least one captured desktop frame");
    }
}
