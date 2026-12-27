//! Framed async transport for `/astmora/control/1` over `astmora-mesh` QUIC bi-streams
//! (or any `AsyncRead` + `AsyncWrite` stream).

use std::sync::{
    atomic::{AtomicI32, Ordering},
    Arc, Mutex as StdMutex,
};

use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, Notify};
use tracing::debug;

use crate::desktop::{desktop_status_snapshot, execute_local_action, StreamInputWorker};
use crate::proto::{
    AudioPcmFrame, ControlProtoError, ControlRpcRequest, ControlRpcResponse, ControlStreamMeta,
    ControlStreamStart, H264VideoFrame, ImageFallbackFrame, LosslessRefineFrame,
    AUDIO_HEADER_BYTES, FRAME_AUDIO_PCM, FRAME_CONTROL_AUTH, FRAME_IMAGE_FALLBACK, FRAME_RPC_REQ,
    FRAME_RPC_RESP, FRAME_STREAM_CMD, FRAME_STREAM_EVENT, FRAME_STREAM_META, FRAME_STREAM_START,
    FRAME_VIDEO_H264, FRAME_VIDEO_REFINE, H264_HEADER_BYTES, MAX_CONTROL_FRAME_BYTES,
    REFINE_HEADER_BYTES, VIDEO_FLAG_KEYFRAME, WS_BIN_AUDIO_MAGIC, WS_BIN_H264_MAGIC,
    WS_BIN_REFINE_MAGIC,
};
use crate::stream_engine::{spawn_local_stream, ControlStreamCommand, ControlStreamPacket};

pub async fn write_control_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    tag: u8,
    payload: &[u8],
) -> Result<(), ControlProtoError> {
    if payload.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(ControlProtoError::FrameTooLarge(payload.len()));
    }
    // Coalesce the 5-byte frame header and payload into one contiguous write so QUIC does
    // not fragment header and body across separate stream frames.
    let mut buf = Vec::with_capacity(5 + payload.len());
    buf.push(tag);
    buf.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    buf.extend_from_slice(payload);
    w.write_all(&buf).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_control_frame<R: AsyncRead + Unpin>(
    r: &mut R,
) -> Result<(u8, Vec<u8>), ControlProtoError> {
    let mut hdr = [0u8; 5];
    match r.read_exact(&mut hdr).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Err(ControlProtoError::Eof);
        }
        Err(e) => return Err(ControlProtoError::Io(e)),
    }
    let tag = hdr[0];
    let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
    if len > MAX_CONTROL_FRAME_BYTES {
        return Err(ControlProtoError::FrameTooLarge(len));
    }
    let mut payload = vec![0u8; len];
    if len > 0 {
        r.read_exact(&mut payload).await?;
    }
    Ok((tag, payload))
}

/// Host-side `/astmora/control/1` QUIC bi-stream handler.
///
/// Supports two session modes selected by the first frame:
/// - `FRAME_RPC_REQ`: single request/response RPC (`device.info`, `screen.capture`, `input.action`,
///   `desktop.status`, `desktop.control`, `desktop.ui`, `clipboard.*`, etc.)
/// - `FRAME_STREAM_START`: full-duplex live H.264/JPEG screen stream + live input/control commands.
pub async fn handle_control_stream<W, R>(send: W, mut recv: R)
where
    W: AsyncWrite + Unpin + Send + 'static,
    R: AsyncRead + Unpin + Send + 'static,
{
    let (tag, payload) = match read_control_frame(&mut recv).await {
        Ok(pair) => pair,
        Err(err) => {
            debug!(%err, "control stream closed before initial frame");
            return;
        }
    };
    handle_control_stream_with_initial_frame(send, recv, tag, payload).await;
}

/// Host-side `/astmora/control/1` handler when the caller has already read and validated
/// (e.g., interactively authorized) the initial control frame.
pub async fn handle_control_stream_with_initial_frame<W, R>(
    mut send: W,
    recv: R,
    tag: u8,
    payload: Vec<u8>,
) where
    W: AsyncWrite + Unpin + Send + 'static,
    R: AsyncRead + Unpin + Send + 'static,
{
    match tag {
        FRAME_RPC_REQ => {
            let resp = match serde_json::from_slice::<ControlRpcRequest>(&payload) {
                Ok(req) => match execute_local_action(&req.action, &req.params, req.ai).await {
                    Ok(val) => ControlRpcResponse::ok(val),
                    Err(err) => ControlRpcResponse::err(err),
                },
                Err(err) => ControlRpcResponse::err(format!("invalid RPC request JSON: {err}")),
            };
            if let Ok(bytes) = serde_json::to_vec(&resp) {
                let _ = write_control_frame(&mut send, FRAME_RPC_RESP, &bytes).await;
            }
            let _ = send.shutdown().await;
        }
        FRAME_STREAM_START => {
            let start = match serde_json::from_slice::<ControlStreamStart>(&payload) {
                Ok(s) => s,
                Err(err) => {
                    let ev = json!({ "type": "error", "message": format!("invalid stream start: {err}") });
                    if let Ok(b) = serde_json::to_vec(&ev) {
                        let _ = write_control_frame(&mut send, FRAME_STREAM_EVENT, &b).await;
                    }
                    return;
                }
            };
            serve_live_control_stream(send, recv, start).await;
        }
        other => {
            let ev = json!({ "type": "error", "message": format!("unsupported control frame tag 0x{other:02x}") });
            if let Ok(b) = serde_json::to_vec(&ev) {
                let _ = write_control_frame(&mut send, FRAME_STREAM_EVENT, &b).await;
            }
        }
    }
}

fn is_mouse_move_payload(payload: &Value) -> bool {
    let kind = payload
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("mouse");
    let action = payload.get("action").and_then(Value::as_str).unwrap_or("");
    kind.eq_ignore_ascii_case("mouse") && action.eq_ignore_ascii_case("move")
}

async fn serve_live_control_stream<W, R>(
    mut send: W,
    mut recv: R,
    start: ControlStreamStart,
) where
    W: AsyncWrite + Unpin + Send + 'static,
    R: AsyncRead + Unpin + Send + 'static,
{
    let active_display_id = Arc::new(AtomicI32::new(start.display_id.unwrap_or(0).max(0)));
    let active_display_name: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(
        start
            .display
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
            .map(str::to_owned),
    ));
    let mut stream = spawn_local_stream(start);
    let stream_ctrl = stream.controller();
    let (ev_tx, mut ev_rx) = mpsc::channel::<Value>(32);

    // Single ordered input worker: desktop hosts execute via a persistent `"astmora-input"` OS
    // thread (zero Tokio spawn_blocking per 125Hz mouse move), falling back cleanly to `input_tx`
    // for Android/macOS or Unicode text paste; discrete actions stay FIFO while hover moves coalesce.
    let (input_tx, mut input_rx) = mpsc::channel::<Value>(64);
    let latest_move: Arc<StdMutex<Option<Value>>> = Arc::new(StdMutex::new(None));
    let move_notify = Arc::new(Notify::new());
    let input_worker = Arc::new(StreamInputWorker::spawn(ev_tx.clone(), input_tx.clone()));

    let input_task = {
        let latest_move = Arc::clone(&latest_move);
        let move_notify = Arc::clone(&move_notify);
        let ev_tx = ev_tx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    maybe_cmd = input_rx.recv() => {
                        let Some(payload) = maybe_cmd else { break };
                        // Discrete mouse actions include target coordinates; drop any superseded hover move.
                        if let Ok(mut slot) = latest_move.lock() {
                            *slot = None;
                        }
                        if let Err(err) = execute_local_action("input.action", &payload, false).await {
                            let _ = ev_tx.try_send(json!({ "type": "input_error", "message": err }));
                        }
                    }
                    _ = move_notify.notified() => {
                        let mv = latest_move.lock().ok().and_then(|mut slot| slot.take());
                        if let Some(payload) = mv {
                            if let Err(err) = execute_local_action("input.action", &payload, false).await {
                                let _ = ev_tx.try_send(json!({ "type": "input_error", "message": err }));
                            }
                        }
                    }
                }
            }
        })
    };

    // Dedicated reader task owns `recv` exclusively so `read_control_frame` (which uses
    // non-cancel-safe `read_exact`) is NEVER cancelled mid-frame by a `tokio::select!`.
    let (reader_closed_tx, mut reader_closed_rx) = oneshot::channel::<()>();
    let reader_task = {
        let stream_ctrl = stream_ctrl.clone();
        let ev_tx = ev_tx.clone();
        let input_worker = Arc::clone(&input_worker);
        let latest_move = Arc::clone(&latest_move);
        let move_notify = Arc::clone(&move_notify);
        let active_display_id = Arc::clone(&active_display_id);
        let active_display_name = Arc::clone(&active_display_name);
        tokio::spawn(async move {
            while let Ok((tag, payload)) = read_control_frame(&mut recv).await {
                if tag != FRAME_STREAM_CMD {
                    continue;
                }
                let Ok(val) = serde_json::from_slice::<Value>(&payload) else {
                    continue;
                };
                match val.get("type").and_then(Value::as_str).unwrap_or("") {
                    "keyframe" => stream_ctrl.send_command(ControlStreamCommand::RequestKeyframe),
                    "refresh" => stream_ctrl.send_command(ControlStreamCommand::Refresh),
                    "ping" => {
                        let pong = if let Some(t) = val.get("t") {
                            json!({ "type": "pong", "t": t })
                        } else {
                            json!({ "type": "pong" })
                        };
                        let _ = ev_tx.try_send(pong);
                    }
                    "ack" | "frame_ack" => {
                        if let Some(pts_us) = val
                            .get("pts_us")
                            .or_else(|| val.get("ptsUs"))
                            .and_then(Value::as_u64)
                        {
                            stream_ctrl.on_frame_ack(pts_us);
                        }
                    }
                    "config" => {
                        let next_display_id = val
                            .get("display_id")
                            .or_else(|| val.get("displayId"))
                            .and_then(Value::as_i64)
                            .map(|v| (v.max(0)) as i32);
                        if let Some(did) = next_display_id {
                            active_display_id.store(did, Ordering::Release);
                        }
                        stream_ctrl.send_command(ControlStreamCommand::Reconfigure {
                            fps: val.get("fps").and_then(Value::as_u64).map(|v| v as u32),
                            bitrate_bps: val
                                .get("bitrate_bps")
                                .and_then(Value::as_u64)
                                .map(|v| v as u32),
                            quality: val.get("quality").and_then(Value::as_u64).map(|v| v as u8),
                            max_edge: val
                                .get("max_edge")
                                .and_then(Value::as_u64)
                                .map(|v| v as u32),
                            display_id: next_display_id,
                            lossless_refine: val.get("lossless_refine").and_then(Value::as_bool),
                        });
                    }
                    "set_resolution" => {
                        let w = val
                            .get("width")
                            .and_then(Value::as_u64)
                            .map(|v| v.clamp(640, 7680) as u16);
                        let h = val
                            .get("height")
                            .and_then(Value::as_u64)
                            .map(|v| v.clamp(480, 4320) as u16);
                        let scale_percent = val
                            .get("scale_percent")
                            .or_else(|| val.get("scalePercent"))
                            .and_then(Value::as_u64)
                            .map(|v| v.clamp(100, 300) as u16);
                        if let (Some(width), Some(height)) = (w, h) {
                            stream_ctrl.send_command(ControlStreamCommand::SetResolution {
                                width,
                                height,
                                scale_percent,
                            });
                        }
                    }
                    "restore_resolution" => {
                        stream_ctrl.send_command(ControlStreamCommand::RestoreResolution);
                    }
                    "audio" => {
                        let enabled = val
                            .get("enabled")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        stream_ctrl.send_command(ControlStreamCommand::SetAudio { enabled });
                    }
                    "input" => {
                        let mut input_payload =
                            val.get("payload").cloned().unwrap_or_else(|| val.clone());
                        let did = active_display_id.load(Ordering::Acquire);
                        if did > 0 {
                            if let Some(obj) = input_payload.as_object_mut() {
                                if !obj.contains_key("displayId") && !obj.contains_key("display_id") {
                                    obj.insert("displayId".to_owned(), json!(did));
                                }
                            }
                        } else if let Some(disp) = active_display_name
                            .lock()
                            .ok()
                            .and_then(|g| g.clone())
                        {
                            if let Some(obj) = input_payload.as_object_mut() {
                                let has_disp = obj
                                    .get("display")
                                    .and_then(Value::as_str)
                                    .is_some_and(|s| !s.trim().is_empty() && !s.eq_ignore_ascii_case("auto"));
                                if !has_disp {
                                    obj.insert("display".to_owned(), json!(disp));
                                }
                            }
                        }
                        if stream_ctrl.try_send_fast_input(input_payload.clone()) {
                            continue;
                        }
                        let is_move = is_mouse_move_payload(&input_payload);
                        if input_worker.is_native_active() {
                            if is_move {
                                input_worker.set_latest_move(input_payload);
                            } else {
                                input_worker.push_discrete(input_payload);
                            }
                        } else if is_move {
                            if let Ok(mut slot) = latest_move.lock() {
                                *slot = Some(input_payload);
                            }
                            move_notify.notify_one();
                        } else {
                            let _ = input_tx.try_send(input_payload);
                        }
                    }
                    "control" => {
                        let ctrl_payload = val.clone();
                        let ev_tx_c = ev_tx.clone();
                        tokio::spawn(async move {
                            match execute_local_action("desktop.control", &ctrl_payload, false).await
                            {
                                Ok(_) => {
                                    let st = desktop_status_snapshot().await;
                                    let _ = ev_tx_c.try_send(json!({
                                        "type": "control",
                                        "controlState": st.get("controlState").cloned().unwrap_or(Value::Null),
                                        "displays": st.get("displays").cloned().unwrap_or_else(|| json!([])),
                                    }));
                                }
                                Err(err) => {
                                    let _ = ev_tx_c.try_send(json!({
                                        "type": "input_error",
                                        "message": err
                                    }));
                                }
                            }
                        });
                    }
                    _ => {}
                }
            }
            stream_ctrl.stop();
            let _ = reader_closed_tx.send(());
        })
    };

    // Outbound writer loop selects only cancel-safe channel receivers with strict priority:
    // control replies > control/audio stream events > low-latency video frames.
    let mut ctrl_closed = false;
    let mut video_closed = false;
    loop {
        if ctrl_closed && video_closed {
            break;
        }
        tokio::select! {
            biased;
            _ = &mut reader_closed_rx => {
                break;
            }
            maybe_ev = ev_rx.recv() => {
                if let Some(ev) = maybe_ev {
                    if let Ok(b) = serde_json::to_vec(&ev) {
                        if write_control_frame(&mut send, FRAME_STREAM_EVENT, &b).await.is_err() {
                            break;
                        }
                    }
                }
            }
            maybe_ctrl = stream.ctrl_rx.recv(), if !ctrl_closed => {
                let Some(pkt) = maybe_ctrl else {
                    ctrl_closed = true;
                    continue;
                };
                if write_stream_packet(&mut send, pkt, &active_display_name).await.is_err() {
                    break;
                }
            }
            maybe_vid = stream.video_rx.recv(), if !video_closed => {
                let Some(pkt) = maybe_vid else {
                    video_closed = true;
                    continue;
                };
                if write_stream_packet(&mut send, pkt, &active_display_name).await.is_err() {
                    break;
                }
            }
        }
    }

    stream.stop();
    reader_task.abort();
    input_task.abort();
    drop(input_worker);
    let _ = send.shutdown().await;
}

async fn write_stream_packet<W: AsyncWrite + Unpin>(
    send: &mut W,
    pkt: ControlStreamPacket,
    active_display_name: &StdMutex<Option<String>>,
) -> Result<(), ControlProtoError> {
    match pkt {
        ControlStreamPacket::Meta(meta) => {
            if let Some(ref disp) = meta.display {
                if !disp.trim().is_empty() {
                    if let Ok(mut slot) = active_display_name.lock() {
                        *slot = Some(disp.clone());
                    }
                }
            }
            if let Ok(b) = serde_json::to_vec(&meta) {
                write_control_frame(send, FRAME_STREAM_META, &b).await?;
            }
        }
        ControlStreamPacket::Video(frame) => {
            let wire = frame.encode_control_frame()?;
            send.write_all(&wire).await?;
            send.flush().await?;
        }
        ControlStreamPacket::Refine(frame) => {
            let wire = frame.encode_control_frame()?;
            send.write_all(&wire).await?;
            send.flush().await?;
        }
        ControlStreamPacket::Image(img) => {
            let raw = img.encode();
            write_control_frame(send, FRAME_IMAGE_FALLBACK, &raw).await?;
        }
        ControlStreamPacket::Audio(audio) => {
            let wire = audio.encode_control_frame()?;
            send.write_all(&wire).await?;
            send.flush().await?;
        }
        ControlStreamPacket::Event(ev) => {
            if let Ok(b) = serde_json::to_vec(&ev) {
                write_control_frame(send, FRAME_STREAM_EVENT, &b).await?;
            }
        }
    }
    Ok(())
}

/// Client-side single RPC call over an opened `/astmora/control/1` bi-stream.
pub async fn invoke_control_rpc<W, R>(
    mut send: W,
    mut recv: R,
    req: &ControlRpcRequest,
) -> Result<ControlRpcResponse, ControlProtoError>
where
    W: AsyncWrite + Unpin,
    R: AsyncRead + Unpin,
{
    let req_bytes = serde_json::to_vec(req)?;
    write_control_frame(&mut send, FRAME_RPC_REQ, &req_bytes).await?;
    let _ = send.shutdown().await;
    let (tag, resp_bytes) = read_control_frame(&mut recv).await?;
    if tag != FRAME_RPC_RESP {
        return Err(ControlProtoError::InvalidHeader);
    }
    Ok(serde_json::from_slice(&resp_bytes)?)
}

/// Client-side single RPC call prefixed with a `FRAME_CONTROL_AUTH` ticket frame for
/// standalone invite-code remote control sessions.
pub async fn invoke_control_rpc_with_auth<W, R>(
    mut send: W,
    mut recv: R,
    auth_payload: &[u8],
    req: &ControlRpcRequest,
) -> Result<ControlRpcResponse, ControlProtoError>
where
    W: AsyncWrite + Unpin,
    R: AsyncRead + Unpin,
{
    write_control_frame(&mut send, FRAME_CONTROL_AUTH, auth_payload).await?;
    let req_bytes = serde_json::to_vec(req)?;
    write_control_frame(&mut send, FRAME_RPC_REQ, &req_bytes).await?;
    let _ = send.shutdown().await;
    let (tag, resp_bytes) = read_control_frame(&mut recv).await?;
    if tag != FRAME_RPC_RESP {
        return Err(ControlProtoError::InvalidHeader);
    }
    Ok(serde_json::from_slice(&resp_bytes)?)
}

/// Client-side handle for an active remote `/astmora/control/1` live stream.
pub struct RemoteControlStream<W, R> {
    send: W,
    recv: R,
}

impl<W, R> RemoteControlStream<W, R>
where
    W: AsyncWrite + Unpin,
    R: AsyncRead + Unpin,
{
    pub async fn send_command(&mut self, cmd: &Value) -> Result<(), ControlProtoError> {
        send_stream_command(&mut self.send, cmd).await
    }

    pub async fn recv_packet(&mut self) -> Result<ControlStreamPacket, ControlProtoError> {
        recv_stream_packet(&mut self.recv).await
    }

    pub fn into_split(self) -> (W, R) {
        (self.send, self.recv)
    }
}

pub async fn send_stream_command<W: AsyncWrite + Unpin>(
    send: &mut W,
    cmd: &Value,
) -> Result<(), ControlProtoError> {
    let bytes = serde_json::to_vec(cmd)?;
    write_control_frame(send, FRAME_STREAM_CMD, &bytes).await
}

#[derive(Clone, Debug)]
pub enum RawControlStreamPacket {
    Meta(ControlStreamMeta),
    VideoRaw {
        keyframe: bool,
        pts_us: u64,
        ws_packet: Vec<u8>,
    },
    RefineRaw(Vec<u8>),
    Image(ImageFallbackFrame),
    AudioRaw(Vec<u8>),
    Event(Value),
}

pub async fn recv_stream_packet<R: AsyncRead + Unpin>(
    recv: &mut R,
) -> Result<ControlStreamPacket, ControlProtoError> {
    let (tag, payload) = read_control_frame(recv).await?;
    match tag {
        FRAME_STREAM_META => {
            let meta: ControlStreamMeta = serde_json::from_slice(&payload)?;
            Ok(ControlStreamPacket::Meta(meta))
        }
        FRAME_VIDEO_H264 => {
            let frame = H264VideoFrame::decode_ws_packet(&payload)?;
            Ok(ControlStreamPacket::Video(frame))
        }
        FRAME_VIDEO_REFINE => {
            let frame = LosslessRefineFrame::decode_ws_packet(&payload)?;
            Ok(ControlStreamPacket::Refine(frame))
        }
        FRAME_IMAGE_FALLBACK => {
            let img = ImageFallbackFrame::decode(&payload)?;
            Ok(ControlStreamPacket::Image(img))
        }
        FRAME_AUDIO_PCM => {
            let audio = AudioPcmFrame::decode_ws_packet(&payload)?;
            Ok(ControlStreamPacket::Audio(audio))
        }
        FRAME_STREAM_EVENT => {
            let ev: Value = serde_json::from_slice(&payload)?;
            Ok(ControlStreamPacket::Event(ev))
        }
        _ => Err(ControlProtoError::InvalidHeader),
    }
}

/// Receives a stream packet while preserving raw H.264 / PCM WebSocket binary payloads verbatim
/// (zero decode + re-encode copy on the WebSocket bridge relay path).
pub async fn recv_raw_stream_packet<R: AsyncRead + Unpin>(
    recv: &mut R,
) -> Result<RawControlStreamPacket, ControlProtoError> {
    let (tag, payload) = read_control_frame(recv).await?;
    match tag {
        FRAME_STREAM_META => {
            let meta: ControlStreamMeta = serde_json::from_slice(&payload)?;
            Ok(RawControlStreamPacket::Meta(meta))
        }
        FRAME_VIDEO_H264 => {
            if payload.len() < H264_HEADER_BYTES || payload[0] != WS_BIN_H264_MAGIC {
                return Err(ControlProtoError::InvalidHeader);
            }
            let keyframe = (payload[1] & VIDEO_FLAG_KEYFRAME) != 0;
            let pts_us = u64::from_be_bytes([
                payload[6],
                payload[7],
                payload[8],
                payload[9],
                payload[10],
                payload[11],
                payload[12],
                payload[13],
            ]);
            Ok(RawControlStreamPacket::VideoRaw {
                keyframe,
                pts_us,
                ws_packet: payload,
            })
        }
        FRAME_VIDEO_REFINE => {
            if payload.len() < REFINE_HEADER_BYTES || payload[0] != WS_BIN_REFINE_MAGIC {
                return Err(ControlProtoError::InvalidHeader);
            }
            Ok(RawControlStreamPacket::RefineRaw(payload))
        }
        FRAME_IMAGE_FALLBACK => {
            let img = ImageFallbackFrame::decode(&payload)?;
            Ok(RawControlStreamPacket::Image(img))
        }
        FRAME_AUDIO_PCM => {
            if payload.len() < AUDIO_HEADER_BYTES || payload[0] != WS_BIN_AUDIO_MAGIC {
                return Err(ControlProtoError::InvalidHeader);
            }
            Ok(RawControlStreamPacket::AudioRaw(payload))
        }
        FRAME_STREAM_EVENT => {
            let ev: Value = serde_json::from_slice(&payload)?;
            Ok(RawControlStreamPacket::Event(ev))
        }
        _ => Err(ControlProtoError::InvalidHeader),
    }
}

pub async fn open_remote_control_stream<W, R>(
    mut send: W,
    recv: R,
    start: &ControlStreamStart,
) -> Result<RemoteControlStream<W, R>, ControlProtoError>
where
    W: AsyncWrite + Unpin,
    R: AsyncRead + Unpin,
{
    let start_bytes = serde_json::to_vec(start)?;
    write_control_frame(&mut send, FRAME_STREAM_START, &start_bytes).await?;
    Ok(RemoteControlStream { send, recv })
}

/// Opens a remote live screen stream prefixed with a `FRAME_CONTROL_AUTH` ticket frame
/// for standalone invite-code remote control sessions.
pub async fn open_remote_control_stream_with_auth<W, R>(
    mut send: W,
    recv: R,
    auth_payload: &[u8],
    start: &ControlStreamStart,
) -> Result<RemoteControlStream<W, R>, ControlProtoError>
where
    W: AsyncWrite + Unpin,
    R: AsyncRead + Unpin,
{
    write_control_frame(&mut send, FRAME_CONTROL_AUTH, auth_payload).await?;
    let start_bytes = serde_json::to_vec(start)?;
    write_control_frame(&mut send, FRAME_STREAM_START, &start_bytes).await?;
    Ok(RemoteControlStream { send, recv })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rpc_device_info_and_desktop_control_roundtrip_over_duplex() {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (c_read, c_write) = tokio::io::split(client_io);
        let (s_read, s_write) = tokio::io::split(server_io);

        let srv = tokio::spawn(handle_control_stream(s_write, s_read));
        let resp = invoke_control_rpc(
            c_write,
            c_read,
            &ControlRpcRequest {
                action: "device.info".to_owned(),
                params: json!({}),
                ai: false,
            },
        )
        .await
        .expect("rpc device.info");
        srv.await.unwrap();

        assert!(resp.ok, "expected ok device.info, got {:?}", resp.error);
        assert!(resp.result.get("platform").and_then(Value::as_str).is_some());
        assert!(resp.result.get("actions").and_then(Value::as_array).is_some());

        // Also test desktop.control human_takeover -> resume_agent roundtrip.
        let (client_io2, server_io2) = tokio::io::duplex(64 * 1024);
        let (c_r2, c_w2) = tokio::io::split(client_io2);
        let (s_r2, s_w2) = tokio::io::split(server_io2);
        let srv2 = tokio::spawn(handle_control_stream(s_w2, s_r2));
        let resp2 = invoke_control_rpc(
            c_w2,
            c_r2,
            &ControlRpcRequest {
                action: "desktop.control".to_owned(),
                params: json!({ "mode": "human_takeover", "reason": "test" }),
                ai: false,
            },
        )
        .await
        .expect("rpc desktop.control");
        srv2.await.unwrap();
        assert!(resp2.ok);
        assert_eq!(resp2.result["mode"], "human_takeover");
    }

    #[tokio::test]
    async fn full_duplex_large_video_frames_and_rapid_commands_never_corrupt_framing() {
        // Tiny 512-byte duplex buffer forces every 16 KiB frame to yield across dozens of
        // partial `read_exact` polls while commands stream in the opposite direction.
        let (client_io, server_io) = tokio::io::duplex(512);
        let (mut c_read, mut c_write) = tokio::io::split(client_io);
        let (mut s_read, mut s_write) = tokio::io::split(server_io);

        let frames_to_send = 32u32;
        let cmds_to_send = 64u32;

        let server_reader = tokio::spawn(async move {
            let mut count = 0u32;
            while let Ok((tag, payload)) = read_control_frame(&mut s_read).await {
                assert_eq!(tag, FRAME_STREAM_CMD);
                let v: Value = serde_json::from_slice(&payload).expect("valid cmd json");
                assert_eq!(v["seq"].as_u64(), Some(u64::from(count)));
                count += 1;
            }
            count
        });

        let server_writer = tokio::spawn(async move {
            for seq in 0..frames_to_send {
                let frame = H264VideoFrame {
                    keyframe: seq % 8 == 0,
                    keepalive: false,
                    width: 1920,
                    height: 1080,
                    pts_us: u64::from(seq) * 33_333,
                    data: vec![(seq & 0xff) as u8; 16 * 1024],
                };
                write_control_frame(&mut s_write, FRAME_VIDEO_H264, &frame.encode_ws_packet())
                    .await
                    .expect("write video frame");
            }
            let _ = s_write.shutdown().await;
        });

        let client_writer = tokio::spawn(async move {
            for seq in 0..cmds_to_send {
                send_stream_command(&mut c_write, &json!({ "type": "ping", "seq": seq }))
                    .await
                    .expect("write command");
            }
            let _ = c_write.shutdown().await;
        });

        let mut received = 0u32;
        while let Ok(pkt) = recv_stream_packet(&mut c_read).await {
            match pkt {
                ControlStreamPacket::Video(frame) => {
                    assert_eq!(frame.pts_us, u64::from(received) * 33_333);
                    assert_eq!(frame.data.len(), 16 * 1024);
                    assert_eq!(frame.data[0], (received & 0xff) as u8);
                    received += 1;
                }
                other => panic!("unexpected packet: {other:?}"),
            }
        }

        client_writer.await.unwrap();
        server_writer.await.unwrap();
        let server_cmd_count = server_reader.await.unwrap();
        assert_eq!(received, frames_to_send);
        assert_eq!(server_cmd_count, cmds_to_send);
    }

    #[tokio::test]
    async fn control_auth_frame_precedes_rpc_request_over_duplex() {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (c_read, c_write) = tokio::io::split(client_io);
        let (mut s_read, s_write) = tokio::io::split(server_io);

        let ticket_bytes = br#"{"session_id":"cs_test","sig":"ok"}"#;
        let srv = tokio::spawn(async move {
            let (tag1, auth_payload) = read_control_frame(&mut s_read).await.unwrap();
            assert_eq!(tag1, FRAME_CONTROL_AUTH);
            assert_eq!(auth_payload, br#"{"session_id":"cs_test","sig":"ok"}"#);
            let (tag2, req_payload) = read_control_frame(&mut s_read).await.unwrap();
            assert_eq!(tag2, FRAME_RPC_REQ);
            handle_control_stream_with_initial_frame(s_write, s_read, tag2, req_payload).await;
        });

        let resp = invoke_control_rpc_with_auth(
            c_write,
            c_read,
            ticket_bytes,
            &ControlRpcRequest {
                action: "device.info".to_owned(),
                params: json!({}),
                ai: false,
            },
        )
        .await
        .expect("auth-prefixed rpc");
        srv.await.unwrap();
        assert!(resp.ok);
    }

    #[tokio::test]
    async fn raw_stream_packet_roundtrips_single_alloc_video_and_audio_frames() {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (mut c_read, mut _c_write) = tokio::io::split(client_io);
        let (_s_read, mut s_write) = tokio::io::split(server_io);

        let video = H264VideoFrame {
            keyframe: true,
            keepalive: false,
            width: 1920,
            height: 1080,
            pts_us: 999_111,
            data: vec![0x00, 0x00, 0x00, 0x01, 0x65, 0x88],
        };
        let expected_v = video.encode_ws_packet();
        let wire_v = video.encode_control_frame().unwrap();

        let audio = AudioPcmFrame {
            codec: crate::proto::AUDIO_CODEC_PCM16LE,
            channels: 2,
            sample_rate: 24_000,
            pts_us: 888_222,
            data: vec![1, 2, 3, 4],
        };
        let expected_a = audio.encode_ws_packet();
        let wire_a = audio.encode_control_frame().unwrap();

        tokio::spawn(async move {
            s_write.write_all(&wire_v).await.unwrap();
            s_write.write_all(&wire_a).await.unwrap();
            let _ = s_write.shutdown().await;
        });

        match recv_raw_stream_packet(&mut c_read).await.unwrap() {
            RawControlStreamPacket::VideoRaw {
                keyframe,
                pts_us,
                ws_packet,
            } => {
                assert!(keyframe);
                assert_eq!(pts_us, 999_111);
                assert_eq!(ws_packet, expected_v);
            }
            other => panic!("expected VideoRaw, got {other:?}"),
        }

        match recv_raw_stream_packet(&mut c_read).await.unwrap() {
            RawControlStreamPacket::AudioRaw(ws_packet) => {
                assert_eq!(ws_packet, expected_a);
            }
            other => panic!("expected AudioRaw, got {other:?}"),
        }
    }
}
