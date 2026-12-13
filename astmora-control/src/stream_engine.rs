//! Hardware-accelerated H.264 Annex-B desktop live stream producer with seamless JPEG fallback.
//!
//! - Linux: `capture::LinuxCapture` (wlr-screencopy / DRM-KMS / PipeWire) + `vaapi::Encoder`
//!   (VAAPI hardware H.264 with explicit `LibX264` fallback).
//! - Windows: `winmedia::WgcCapture` (WGC / DXGI / GDI) + `winmedia::MftEncoder`
//!   (MediaFoundation D3D11 hardware H.264).
//! - Automatic graceful fallback to `screen.capture` JPEG streaming when no hardware capture/encoder
//!   session is available (e.g. headless server, X11 without Wayland, or explicit `codec="jpeg"`).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{
    atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering},
    Arc, Mutex as StdMutex,
};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, Notify};
use tracing::warn;
#[cfg(feature = "desktop-host")]
use tracing::{debug, info};

use crate::desktop::{capture_screen_raw, desktop_status_snapshot, host_platform, is_mobile_platform};
use crate::desktop_audio;
use crate::mobile_bridge;
use crate::proto::{
    AudioPcmFrame, ControlStreamMeta, ControlStreamStart, H264VideoFrame, ImageFallbackFrame,
    AUDIO_HEADER_BYTES, H264_HEADER_BYTES, VIDEO_FLAG_KEYFRAME, WS_BIN_AUDIO_MAGIC,
    WS_BIN_H264_MAGIC,
};

#[derive(Clone, Debug)]
pub enum ControlStreamPacket {
    Meta(ControlStreamMeta),
    Video(H264VideoFrame),
    Image(ImageFallbackFrame),
    Audio(AudioPcmFrame),
    Event(Value),
}

#[derive(Clone, Debug)]
pub enum ControlStreamCommand {
    RequestKeyframe,
    Reconfigure {
        fps: Option<u32>,
        bitrate_bps: Option<u32>,
        quality: Option<u8>,
        max_edge: Option<u32>,
        display_id: Option<i32>,
    },
    SetResolution {
        width: u16,
        height: u16,
        scale_percent: Option<u16>,
    },
    RestoreResolution,
    SetAudio {
        enabled: bool,
    },
    Refresh,
}

#[derive(Clone, Copy, Debug)]
enum PendingResolutionOp {
    Set {
        width: u16,
        height: u16,
        scale_percent: Option<u16>,
    },
    Restore,
}

/// Thread-safe, cloneable handle for mutating an active stream's parameters or requesting
/// keyframes from a dedicated reader task without touching `mpsc::Receiver`.
#[derive(Clone)]
pub struct LocalStreamController {
    stop: Arc<AtomicBool>,
    keyframe_req: Arc<AtomicBool>,
    target_fps: Arc<AtomicU32>,
    target_bitrate: Arc<AtomicU32>,
    target_quality: Arc<AtomicU32>,
    target_max_edge: Arc<AtomicU32>,
    target_display_id: Arc<AtomicI32>,
    audio_enabled: Arc<AtomicBool>,
    reconfig_notify: Arc<Notify>,
    fast_input_tx: Arc<StdMutex<Option<mpsc::Sender<Value>>>>,
    pending_resolution: Arc<StdMutex<Option<PendingResolutionOp>>>,
}

impl LocalStreamController {
    pub fn try_send_fast_input(&self, payload: Value) -> bool {
        let tx = self
            .fast_input_tx
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        if let Some(tx) = tx {
            tx.try_send(payload).is_ok()
        } else {
            false
        }
    }

    pub fn send_command(&self, cmd: ControlStreamCommand) {
        match cmd {
            ControlStreamCommand::RequestKeyframe | ControlStreamCommand::Refresh => {
                self.keyframe_req.store(true, Ordering::Release);
                self.reconfig_notify.notify_one();
            }
            ControlStreamCommand::Reconfigure {
                fps,
                bitrate_bps,
                quality,
                max_edge,
                display_id,
            } => {
                if let Some(f) = fps {
                    self.target_fps.store(f.clamp(1, 120), Ordering::Release);
                }
                if let Some(b) = bitrate_bps {
                    self.target_bitrate
                        .store(b.clamp(500_000, 60_000_000), Ordering::Release);
                }
                if let Some(q) = quality {
                    self.target_quality
                        .store(u32::from(q.clamp(30, 95)), Ordering::Release);
                }
                if let Some(m) = max_edge {
                    self.target_max_edge
                        .store(m.clamp(480, 3840), Ordering::Release);
                }
                if let Some(did) = display_id {
                    self.target_display_id.store(did.max(0), Ordering::Release);
                }
                self.keyframe_req.store(true, Ordering::Release);
                self.reconfig_notify.notify_one();
            }
            ControlStreamCommand::SetResolution {
                width,
                height,
                scale_percent,
            } => {
                if let Ok(mut slot) = self.pending_resolution.lock() {
                    *slot = Some(PendingResolutionOp::Set {
                        width: width.clamp(640, 7680),
                        height: height.clamp(480, 4320),
                        scale_percent: scale_percent.map(|s| s.clamp(100, 300)),
                    });
                }
                self.reconfig_notify.notify_one();
            }
            ControlStreamCommand::RestoreResolution => {
                if let Ok(mut slot) = self.pending_resolution.lock() {
                    *slot = Some(PendingResolutionOp::Restore);
                }
                self.reconfig_notify.notify_one();
            }
            ControlStreamCommand::SetAudio { enabled } => {
                self.audio_enabled.store(enabled, Ordering::Release);
                self.reconfig_notify.notify_one();
            }
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.reconfig_notify.notify_one();
    }
}

pub struct LocalStreamHandle {
    pub rx: mpsc::Receiver<ControlStreamPacket>,
    ctrl: LocalStreamController,
}

impl LocalStreamHandle {
    pub fn controller(&self) -> LocalStreamController {
        self.ctrl.clone()
    }

    pub fn send_command(&self, cmd: ControlStreamCommand) {
        self.ctrl.send_command(cmd);
    }

    pub fn stop(&self) {
        self.ctrl.stop();
    }
}

impl Drop for LocalStreamHandle {
    fn drop(&mut self) {
        self.ctrl.stop();
    }
}

pub fn spawn_local_stream(start: ControlStreamStart) -> LocalStreamHandle {
    // Keep outbound buffer deep enough (16 frames, ~266ms at 60fps) so 20Mbps IDR bursts over
    // WAN/Relay jitter do not falsely drop P-frames while still bounding worst-case latency.
    let (tx, rx) = mpsc::channel::<ControlStreamPacket>(16);
    let stop = Arc::new(AtomicBool::new(false));
    let keyframe_req = Arc::new(AtomicBool::new(true));
    let target_fps = Arc::new(AtomicU32::new(start.fps.clamp(1, 120)));
    let target_bitrate = Arc::new(AtomicU32::new(
        start.bitrate_bps.clamp(500_000, 60_000_000),
    ));
    let target_quality = Arc::new(AtomicU32::new(u32::from(start.quality.clamp(30, 95))));
    let target_max_edge = Arc::new(AtomicU32::new(start.max_edge.clamp(480, 3840)));
    let target_display_id = Arc::new(AtomicI32::new(start.display_id.unwrap_or(0).max(0)));
    let audio_enabled = Arc::new(AtomicBool::new(start.audio));
    let reconfig_notify = Arc::new(Notify::new());
    let fast_input_tx: Arc<StdMutex<Option<mpsc::Sender<Value>>>> = Arc::new(StdMutex::new(None));
    let pending_resolution: Arc<StdMutex<Option<PendingResolutionOp>>> =
        Arc::new(StdMutex::new(None));

    let ctrl = LocalStreamController {
        stop: stop.clone(),
        keyframe_req: keyframe_req.clone(),
        target_fps: target_fps.clone(),
        target_bitrate: target_bitrate.clone(),
        target_quality: target_quality.clone(),
        target_max_edge: target_max_edge.clone(),
        target_display_id: target_display_id.clone(),
        audio_enabled: audio_enabled.clone(),
        reconfig_notify: reconfig_notify.clone(),
        fast_input_tx: fast_input_tx.clone(),
        pending_resolution: pending_resolution.clone(),
    };
    let handle = LocalStreamHandle { rx, ctrl };

    let is_mobile = is_mobile_platform(host_platform());
    let want_desktop_h264 = start.codec.eq_ignore_ascii_case("h264")
        && !is_mobile
        && cfg!(all(
            feature = "desktop-host",
            any(target_os = "linux", windows)
        ))
        && start.display_id.unwrap_or(0) == 0;

    tokio::spawn(async move {
        let initial_status = desktop_status_snapshot().await;
        if is_mobile {
            let mut allow_mobile_h264 = start.codec.eq_ignore_ascii_case("h264");
            while !stop.load(Ordering::Acquire) {
                if allow_mobile_h264 {
                    match run_android_shell_h264_stream(
                        initial_status.clone(),
                        tx.clone(),
                        stop.clone(),
                        keyframe_req.clone(),
                        target_fps.clone(),
                        target_bitrate.clone(),
                        target_max_edge.clone(),
                        target_display_id.clone(),
                        audio_enabled.clone(),
                        reconfig_notify.clone(),
                        fast_input_tx.clone(),
                    )
                    .await
                    {
                        Ok(AndroidH264Exit::Stopped) => return,
                        Ok(AndroidH264Exit::RestartRequested) => continue,
                        Err(err) => {
                            allow_mobile_h264 = false;
                            warn!(%err, "Android shell H.264 stream unavailable; falling back to JPEG stream");
                            let _ = tx
                                .send(ControlStreamPacket::Event(json!({
                                    "type": "notice",
                                    "message": format!("Android H.264 硬件串流不可用，已自动回退 JPEG 模式：{err}"),
                                })))
                                .await;
                        }
                    }
                }
                let exit_to_h264 = run_jpeg_fallback_stream(
                    start.clone(),
                    initial_status.clone(),
                    tx.clone(),
                    stop.clone(),
                    keyframe_req.clone(),
                    target_fps.clone(),
                    target_quality.clone(),
                    target_max_edge.clone(),
                    target_display_id.clone(),
                    allow_mobile_h264,
                )
                .await;
                if !exit_to_h264 {
                    break;
                }
            }
            return;
        }
        desktop_audio::spawn_desktop_audio_loop(
            tx.clone(),
            stop.clone(),
            audio_enabled.clone(),
            reconfig_notify.clone(),
        );
        if want_desktop_h264 {
            let h264_res = run_h264_stream(
                start.clone(),
                initial_status.clone(),
                tx.clone(),
                stop.clone(),
                keyframe_req.clone(),
                target_fps.clone(),
                target_bitrate.clone(),
                pending_resolution.clone(),
            )
            .await;
            match h264_res {
                Ok(()) => return,
                Err(err) => {
                    warn!(%err, "hardware H.264 desktop stream unavailable; falling back to JPEG stream");
                    let _ = tx
                        .send(ControlStreamPacket::Event(json!({
                            "type": "notice",
                            "message": format!("H.264 硬件串流不可用，已自动回退 JPEG 模式：{err}"),
                        })))
                        .await;
                }
            }
        }
        let _ = run_jpeg_fallback_stream(
            start,
            initial_status,
            tx,
            stop,
            keyframe_req,
            target_fps,
            target_quality,
            target_max_edge,
            target_display_id,
            false,
        )
        .await;
    });

    handle
}

enum AndroidH264Exit {
    Stopped,
    RestartRequested,
}

const SHELL_FRAME_META: u8 = 0x01;
const SHELL_FRAME_H264: u8 = 0x02;
const SHELL_FRAME_ERROR: u8 = 0x03;
const SHELL_FRAME_AUDIO: u8 = 0x04;
const MAX_SHELL_STREAM_PAYLOAD: usize = 16 * 1024 * 1024;

#[allow(clippy::too_many_arguments)]
async fn run_android_shell_h264_stream(
    initial_status: Value,
    tx: mpsc::Sender<ControlStreamPacket>,
    stop: Arc<AtomicBool>,
    keyframe_req: Arc<AtomicBool>,
    target_fps: Arc<AtomicU32>,
    target_bitrate: Arc<AtomicU32>,
    target_max_edge: Arc<AtomicU32>,
    target_display_id: Arc<AtomicI32>,
    audio_enabled: Arc<AtomicBool>,
    reconfig_notify: Arc<Notify>,
    fast_input_tx: Arc<StdMutex<Option<mpsc::Sender<Value>>>>,
) -> anyhow::Result<AndroidH264Exit> {
    let addr = mobile_bridge::shell_host_addr();
    let stream = tokio::time::timeout(Duration::from_millis(1500), TcpStream::connect(&addr))
        .await
        .map_err(|_| anyhow::anyhow!("连接 astmora_shell ({addr}) 超时"))?
        .map_err(|e| anyhow::anyhow!("无法连接 astmora_shell ({addr}): {e}"))?;
    let _ = stream.set_nodelay(true);

    let active_did = target_display_id.load(Ordering::Acquire).max(0);
    let init_fps = target_fps.load(Ordering::Acquire).clamp(15, 120);
    let init_bitrate = target_bitrate
        .load(Ordering::Acquire)
        .clamp(1_000_000, 32_000_000);
    let init_max_edge = target_max_edge.load(Ordering::Acquire).clamp(720, 2400);

    let init_audio = audio_enabled.load(Ordering::Acquire);

    let (mut read_half, mut write_half) = stream.into_split();
    let start_line = format!(
        "STREAM {}\n",
        json!({
            "fps": init_fps,
            "bitrateBps": init_bitrate,
            "maxEdge": init_max_edge,
            "displayId": active_did,
            "audio": init_audio,
        })
    );
    write_half
        .write_all(start_line.as_bytes())
        .await
        .map_err(|e| anyhow::anyhow!("发送 STREAM 命令失败: {e}"))?;
    write_half
        .flush()
        .await
        .map_err(|e| anyhow::anyhow!("刷新 STREAM 命令失败: {e}"))?;

    let (in_tx, mut in_rx) = mpsc::channel::<Value>(128);
    if let Ok(mut slot) = fast_input_tx.lock() {
        *slot = Some(in_tx);
    }
    struct FastInputGuard(Arc<StdMutex<Option<mpsc::Sender<Value>>>>);
    impl Drop for FastInputGuard {
        fn drop(&mut self) {
            if let Ok(mut slot) = self.0.lock() {
                *slot = None;
            }
        }
    }
    let _fast_guard = FastInputGuard(fast_input_tx);

    let (reader_done_tx, mut reader_done_rx) = oneshot::channel::<Result<(), String>>();
    let reader_stop = stop.clone();
    let reader_kf = keyframe_req.clone();
    let reader_notify = reconfig_notify.clone();
    let reader_tx = tx.clone();

    let reader_task = tokio::spawn(async move {
        let mut received_any = false;
        let outcome: Result<(), String> = loop {
            if reader_stop.load(Ordering::Acquire) {
                break Ok(());
            }
            let mut hdr = [0u8; 5];
            let read_res = if !received_any {
                match tokio::time::timeout(Duration::from_secs(5), read_half.read_exact(&mut hdr))
                    .await
                {
                    Ok(r) => r,
                    Err(_) => {
                        break Err("等待 astmora_shell H.264 首帧超时".to_owned());
                    }
                }
            } else {
                read_half.read_exact(&mut hdr).await
            };
            if let Err(err) = read_res {
                if received_any || reader_stop.load(Ordering::Acquire) {
                    break Ok(());
                }
                break Err(format!("读取 astmora_shell H.264 流失败: {err}"));
            }
            let ftype = hdr[0];
            let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
            if len > MAX_SHELL_STREAM_PAYLOAD {
                break Err(format!("astmora_shell 帧过大 ({len} bytes)"));
            }
            let mut payload = vec![0u8; len];
            if len > 0 {
                if let Err(err) = read_half.read_exact(&mut payload).await {
                    if received_any || reader_stop.load(Ordering::Acquire) {
                        break Ok(());
                    }
                    break Err(format!("读取 astmora_shell 帧体失败: {err}"));
                }
            }
            match ftype {
                SHELL_FRAME_META => {
                    received_any = true;
                    let Ok(val) = serde_json::from_slice::<Value>(&payload) else {
                        continue;
                    };
                    let width = val.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
                    let height = val.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
                    let screen_w = val
                        .get("screenWidth")
                        .or_else(|| val.get("screen_width"))
                        .and_then(Value::as_u64)
                        .unwrap_or(u64::from(width)) as u32;
                    let screen_h = val
                        .get("screenHeight")
                        .or_else(|| val.get("screen_height"))
                        .and_then(Value::as_u64)
                        .unwrap_or(u64::from(height)) as u32;
                    let reported_did = val
                        .get("displayId")
                        .or_else(|| val.get("display_id"))
                        .and_then(Value::as_i64)
                        .map(|v| (v as i32).max(0));
                    if active_did > 0 && reported_did != Some(active_did) {
                        break Err(format!(
                            "astmora_shell 尚未升级虚拟屏 H.264（请求 displayId={active_did}，返回 {:?}）",
                            reported_did
                        ));
                    }
                    let meta_did = reported_did.unwrap_or(active_did);
                    let backend = val
                        .get("backend")
                        .and_then(Value::as_str)
                        .unwrap_or(if meta_did > 0 {
                            "shell-virtual+avc"
                        } else {
                            "shell-mirror+avc"
                        })
                        .to_owned();
                    let meta = ControlStreamMeta {
                        codec: "h264".to_owned(),
                        width,
                        height,
                        screen_width: screen_w,
                        screen_height: screen_h,
                        display: None,
                        display_id: Some(meta_did),
                        backend,
                        control_state: initial_status
                            .get("controlState")
                            .cloned()
                            .unwrap_or(Value::Null),
                        displays: initial_status
                            .get("displays")
                            .cloned()
                            .unwrap_or_else(|| json!([])),
                        cursor_hidden: false,
                    };
                    if reader_tx.send(ControlStreamPacket::Meta(meta)).await.is_err() {
                        break Ok(());
                    }
                }
                SHELL_FRAME_H264 => {
                    received_any = true;
                    if payload.len() <= H264_HEADER_BYTES || payload[0] != WS_BIN_H264_MAGIC {
                        continue;
                    }
                    let keyframe = (payload[1] & VIDEO_FLAG_KEYFRAME) != 0;
                    let width = u16::from_be_bytes([payload[2], payload[3]]);
                    let height = u16::from_be_bytes([payload[4], payload[5]]);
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
                    let frame = H264VideoFrame {
                        keyframe,
                        width,
                        height,
                        pts_us,
                        data: payload[H264_HEADER_BYTES..].to_vec(),
                    };
                    match reader_tx.try_send(ControlStreamPacket::Video(frame)) {
                        Ok(()) => {}
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            reader_kf.store(true, Ordering::Release);
                            reader_notify.notify_one();
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => break Ok(()),
                    }
                }
                SHELL_FRAME_AUDIO => {
                    if payload.len() <= AUDIO_HEADER_BYTES || payload[0] != WS_BIN_AUDIO_MAGIC {
                        continue;
                    }
                    if let Ok(audio) = AudioPcmFrame::decode_ws_packet(&payload) {
                        match reader_tx.try_send(ControlStreamPacket::Audio(audio)) {
                            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                            Err(mpsc::error::TrySendError::Closed(_)) => break Ok(()),
                        }
                    }
                }
                SHELL_FRAME_ERROR => {
                    let msg = String::from_utf8_lossy(&payload).trim().to_owned();
                    break Err(if msg.is_empty() {
                        "astmora_shell H.264 编码失败".to_owned()
                    } else {
                        msg
                    });
                }
                _ => {}
            }
        };
        let _ = reader_done_tx.send(outcome);
    });

    let mut active_bitrate = init_bitrate;
    let mut active_audio = init_audio;
    let active_fps = init_fps;
    let active_max_edge = init_max_edge;
    let mut exit_reason = AndroidH264Exit::Stopped;
    let mut err_out: Option<String> = None;

    loop {
        if stop.load(Ordering::Acquire) {
            let _ = write_half.write_all(b"STOP\n").await;
            let _ = write_half.flush().await;
            break;
        }
        if target_display_id.load(Ordering::Acquire).max(0) != active_did {
            let _ = write_half.write_all(b"STOP\n").await;
            let _ = write_half.flush().await;
            exit_reason = AndroidH264Exit::RestartRequested;
            break;
        }
        let next_fps = target_fps.load(Ordering::Acquire).clamp(15, 120);
        let next_max_edge = target_max_edge.load(Ordering::Acquire).clamp(720, 2400);
        if next_fps != active_fps || next_max_edge != active_max_edge {
            let _ = write_half.write_all(b"STOP\n").await;
            let _ = write_half.flush().await;
            exit_reason = AndroidH264Exit::RestartRequested;
            break;
        }
        let next_bitrate = target_bitrate
            .load(Ordering::Acquire)
            .clamp(1_000_000, 32_000_000);
        if next_bitrate != active_bitrate {
            active_bitrate = next_bitrate;
            let line = format!("BITRATE {active_bitrate}\n");
            if write_half.write_all(line.as_bytes()).await.is_err()
                || write_half.flush().await.is_err()
            {
                break;
            }
        }
        if keyframe_req.swap(false, Ordering::AcqRel) {
            if write_half.write_all(b"KEYFRAME\n").await.is_err()
                || write_half.flush().await.is_err()
            {
                break;
            }
        }
        let next_audio = audio_enabled.load(Ordering::Acquire);
        if next_audio != active_audio {
            active_audio = next_audio;
            let cmd = if active_audio {
                b"AUDIO ON\n".as_slice()
            } else {
                b"AUDIO OFF\n".as_slice()
            };
            if write_half.write_all(cmd).await.is_err() || write_half.flush().await.is_err() {
                break;
            }
        }

        tokio::select! {
            biased;
            done = &mut reader_done_rx => {
                if let Ok(Err(e)) = done {
                    err_out = Some(e);
                }
                break;
            }
            maybe_in = in_rx.recv() => {
                let Some(mut payload) = maybe_in else { break };
                if active_did > 0 {
                    if let Some(obj) = payload.as_object_mut() {
                        if !obj.contains_key("displayId") && !obj.contains_key("display_id") {
                            obj.insert("displayId".to_owned(), json!(active_did));
                        }
                    }
                }
                if let Ok(serialized) = serde_json::to_string(&payload) {
                    let line = format!("INPUT {serialized}\n");
                    if write_half.write_all(line.as_bytes()).await.is_err()
                        || write_half.flush().await.is_err()
                    {
                        break;
                    }
                }
            }
            _ = reconfig_notify.notified() => {}
            _ = tokio::time::sleep(Duration::from_millis(80)) => {}
        }
    }

    reader_task.abort();
    if let Some(err) = err_out {
        return Err(anyhow::anyhow!(err));
    }
    Ok(exit_reason)
}

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
#[allow(clippy::too_many_arguments)]
async fn run_h264_stream(
    start: ControlStreamStart,
    initial_status: Value,
    tx: mpsc::Sender<ControlStreamPacket>,
    stop: Arc<AtomicBool>,
    keyframe_req: Arc<AtomicBool>,
    target_fps: Arc<AtomicU32>,
    target_bitrate: Arc<AtomicU32>,
    pending_resolution: Arc<StdMutex<Option<PendingResolutionOp>>>,
) -> anyhow::Result<()> {
    let (init_tx, init_rx) = tokio::sync::oneshot::channel::<anyhow::Result<()>>();
    let stop_worker = stop.clone();
    let _worker = std::thread::Builder::new()
        .name("astmora-ctrl-h264".into())
        .spawn(move || {
            h264_worker_loop(
                start,
                initial_status,
                tx,
                stop_worker,
                keyframe_req,
                target_fps,
                target_bitrate,
                pending_resolution,
                init_tx,
            );
        })?;

    match init_rx.await {
        Ok(Ok(())) => {
            // Worker is running until `stop` is set or `tx` closes; wait cleanly without blocking.
            while !tx_closed_or_stopped(&stop) {
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            Ok(())
        }
        Ok(Err(e)) => Err(e),
        Err(_) => Err(anyhow::anyhow!("H.264 worker thread exited prematurely")),
    }
}

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
#[derive(Default)]
struct ResolutionGuard {
    #[cfg(target_os = "linux")]
    originals: Vec<(String, capture::OriginalOutputMode)>,
    #[cfg(windows)]
    originals: Vec<(String, winmedia::OriginalDisplayMode)>,
}

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
impl ResolutionGuard {
    fn set_resolution(
        &mut self,
        display: Option<&str>,
        w: u16,
        h: u16,
        scale: Option<u16>,
        force_scale: bool,
    ) -> anyhow::Result<(String, u32, u32)> {
        #[cfg(target_os = "linux")]
        {
            let (chosen, orig) = capture::set_display_resolution(display, w, h)?;
            let name = chosen.name;
            let mut applied_w = chosen.width;
            let mut applied_h = chosen.height;
            let matched_close = force_scale
                || (chosen.width >= u32::from(w) * 80 / 100
                    && chosen.height >= u32::from(h) * 80 / 100);
            if matched_close {
                if let Some(scale_pct) = scale {
                    if let Ok((scaled, _)) = capture::set_display_resolution_and_scale(
                        Some(&name),
                        chosen.width.min(u32::from(u16::MAX)) as u16,
                        chosen.height.min(u32::from(u16::MAX)) as u16,
                        Some(scale_pct),
                    ) {
                        applied_w = scaled.width;
                        applied_h = scaled.height;
                    }
                }
            }
            if !self
                .originals
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case(&name))
            {
                self.originals.push((name.clone(), orig));
            }
            Ok((name, applied_w, applied_h))
        }
        #[cfg(windows)]
        {
            // First apply the closest supported hardware resolution without forcing DPI scale,
            // then apply DPI scale if explicitly requested (`force_scale`) or when the resulting
            // resolution approximates the requested size.
            let (chosen, mut orig) = winmedia::set_display_resolution(display, w, h)?;
            let name = chosen.device_name;
            let mut applied_w = chosen.width;
            let mut applied_h = chosen.height;
            let matched_close = force_scale
                || (chosen.width >= u32::from(w) * 80 / 100
                    && chosen.height >= u32::from(h) * 80 / 100);
            if matched_close {
                if let Some(scale_pct) = scale {
                    if let Ok((scaled, dpi_orig)) = winmedia::set_display_resolution_and_scale(
                        Some(&name),
                        chosen.width.min(u32::from(u16::MAX)) as u16,
                        chosen.height.min(u32::from(u16::MAX)) as u16,
                        Some(scale_pct),
                    ) {
                        applied_w = scaled.width;
                        applied_h = scaled.height;
                        if orig.dpi_restore.is_none() {
                            orig.dpi_restore = dpi_orig.dpi_restore;
                        }
                    }
                }
            }
            if let Some((_, existing)) = self
                .originals
                .iter_mut()
                .find(|(n, _)| n.eq_ignore_ascii_case(&name))
            {
                if existing.dpi_restore.is_none() && orig.dpi_restore.is_some() {
                    existing.dpi_restore = orig.dpi_restore;
                }
            } else {
                self.originals.push((name.clone(), orig));
            }
            Ok((name, applied_w, applied_h))
        }
    }

    fn restore_all(&mut self) {
        #[cfg(target_os = "linux")]
        while let Some((name, orig)) = self.originals.pop() {
            if let Err(err) = capture::restore_display_resolution(&orig) {
                warn!(%err, display = %name, "failed to restore Linux display resolution");
            }
        }
        #[cfg(windows)]
        while let Some((name, orig)) = self.originals.pop() {
            if let Err(err) = winmedia::restore_display_resolution(&orig) {
                warn!(%err, display = %name, "failed to restore Windows display resolution");
            }
        }
    }
}

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
impl Drop for ResolutionGuard {
    fn drop(&mut self) {
        self.restore_all();
    }
}

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
fn tx_closed_or_stopped(stop: &AtomicBool) -> bool {
    stop.load(Ordering::Acquire)
}

#[cfg(not(all(feature = "desktop-host", any(target_os = "linux", windows))))]
#[allow(clippy::too_many_arguments)]
async fn run_h264_stream(
    _start: ControlStreamStart,
    _initial_status: Value,
    _tx: mpsc::Sender<ControlStreamPacket>,
    _stop: Arc<AtomicBool>,
    _keyframe_req: Arc<AtomicBool>,
    _target_fps: Arc<AtomicU32>,
    _target_bitrate: Arc<AtomicU32>,
    _pending_resolution: Arc<StdMutex<Option<PendingResolutionOp>>>,
) -> anyhow::Result<()> {
    anyhow::bail!("H.264 hardware stream is not supported on this platform")
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
#[allow(clippy::too_many_arguments)]
fn h264_worker_loop(
    start: ControlStreamStart,
    initial_status: Value,
    tx: mpsc::Sender<ControlStreamPacket>,
    stop: Arc<AtomicBool>,
    keyframe_req: Arc<AtomicBool>,
    target_fps: Arc<AtomicU32>,
    target_bitrate: Arc<AtomicU32>,
    pending_resolution: Arc<StdMutex<Option<PendingResolutionOp>>>,
    init_tx: tokio::sync::oneshot::Sender<anyhow::Result<()>>,
) {
    use media::{FrameSource, VideoEncoder};
    use metrics::Clock;

    let clock = Clock::shared();
    let display_opt = start
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));

    // Auto-create / enable a virtual display on headless Linux (e.g. Niri with Virtual-1 disabled
    // or AMD/Intel DRM connectors disconnected).
    let existing_displays = capture::capture_displays().unwrap_or_default();
    let no_active_wayland_output = existing_displays.is_empty()
        || existing_displays
            .iter()
            .all(|d| d.description.starts_with("DRM/KMS ("));
    let want_virtual = no_active_wayland_output
        || display_opt.is_some_and(|d| d.eq_ignore_ascii_case("@virtual"));
    let mut virtual_session: Option<Arc<capture::VirtualDisplaySession>> = None;
    let mut resolved_display: Option<String> = display_opt
        .filter(|d| !d.eq_ignore_ascii_case("@virtual"))
        .map(str::to_owned);

    if want_virtual {
        match crate::desktop::acquire_linux_virtual_display() {
            Ok(sess) => {
                if let Some(first) = sess.assigned_displays.first() {
                    eprintln!("[control/virtual-display] 已自动启用虚拟显示输出: {first}");
                    info!(display = %first, "auto-enabled headless Linux virtual display for remote control");
                    resolved_display = Some(first.clone());
                }
                virtual_session = Some(sess);
            }
            Err(err) => {
                eprintln!("[control/virtual-display] 自动启用虚拟显示失败: {err:#}");
                warn!(%err, "failed to auto-enable Linux virtual display; continuing with direct capture");
            }
        }
    }

    let mut res_guard = ResolutionGuard::default();
    if let (Some(tw), Some(th)) = (start.target_width, start.target_height) {
        match res_guard.set_resolution(
            resolved_display.as_deref(),
            tw,
            th,
            start.target_scale_percent,
            false,
        ) {
            Ok((applied_name, aw, ah)) => {
                info!(
                    display = %applied_name,
                    target_w = tw,
                    target_h = th,
                    applied_w = aw,
                    applied_h = ah,
                    scale = ?start.target_scale_percent,
                    "matched Linux display resolution to viewer"
                );
                resolved_display = Some(applied_name);
                std::thread::sleep(Duration::from_millis(120));
            }
            Err(err) => {
                debug!(%err, target_w = tw, target_h = th, "skipping Linux local-resolution match");
            }
        }
    }

    let mut init_tx = Some(init_tx);
    let mut reopen_failures: u32 = 0;

    'session: while !stop.load(Ordering::Acquire) {
        let fps = target_fps.load(Ordering::Acquire).clamp(5, 120);
        let bitrate = target_bitrate.load(Ordering::Acquire);

        let mut source = match capture::LinuxCapture::for_display(
            Arc::clone(&clock),
            fps,
            resolved_display.as_deref(),
            true,
        ) {
            Ok(src) => src,
            Err(first_err) => {
                if virtual_session.is_none() && init_tx.is_some() {
                    if let Ok(sess) = crate::desktop::acquire_linux_virtual_display() {
                        let retry_disp = sess.assigned_displays.first().cloned();
                        virtual_session = Some(sess);
                        match capture::LinuxCapture::for_display(
                            Arc::clone(&clock),
                            fps,
                            retry_disp.as_deref(),
                            true,
                        ) {
                            Ok(src) => src,
                            Err(retry_err) => {
                                drop(virtual_session);
                                if let Some(tx_init) = init_tx.take() {
                                    let _ = tx_init.send(Err(retry_err));
                                }
                                return;
                            }
                        }
                    } else {
                        if let Some(tx_init) = init_tx.take() {
                            let _ = tx_init.send(Err(first_err));
                        }
                        return;
                    }
                } else if let Some(tx_init) = init_tx.take() {
                    drop(virtual_session);
                    let _ = tx_init.send(Err(first_err));
                    return;
                } else {
                    reopen_failures = reopen_failures.saturating_add(1);
                    if reopen_failures >= 10 {
                        warn!(%first_err, "Linux capture reopen failed persistently; ending H.264 stream");
                        break 'session;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                    continue 'session;
                }
            }
        };
        let (w, h) = source.dims();
        if w < 2 || h < 2 || w % 2 != 0 || h % 2 != 0 {
            let err = anyhow::anyhow!(
                "Linux capture returned unsupported odd dimensions {w}x{h}"
            );
            if let Some(tx_init) = init_tx.take() {
                drop(virtual_session);
                let _ = tx_init.send(Err(err));
                return;
            }
            reopen_failures = reopen_failures.saturating_add(1);
            if reopen_failures >= 10 {
                break 'session;
            }
            std::thread::sleep(Duration::from_millis(200));
            continue 'session;
        }

        let (mut encoder, backend_label) = match open_linux_h264_encoder(w, h, fps, bitrate) {
            Ok(pair) => pair,
            Err(err) => {
                if let Some(tx_init) = init_tx.take() {
                    drop(virtual_session);
                    let _ = tx_init.send(Err(err));
                    return;
                }
                reopen_failures = reopen_failures.saturating_add(1);
                if reopen_failures >= 10 {
                    break 'session;
                }
                std::thread::sleep(Duration::from_millis(200));
                continue 'session;
            }
        };
        reopen_failures = 0;

        let display_name = source.display_name().to_owned();
        resolved_display = Some(display_name.clone());
        crate::desktop::set_active_linux_capture_state(
            Some(display_name.clone()),
            u32::from(w),
            u32::from(h),
        );
        let backend = format!("{}+{}", source.backend_name(), backend_label);
        info!(width = w, height = h, fps, bitrate, %backend, %display_name, "started Linux H.264 control stream");

        let hub_virtuals = session::desktop_bridge::SharedDesktopHub::global().virtual_displays();
        let live_displays: Value = {
            let list = capture::capture_displays().unwrap_or_default();
            if list.is_empty() {
                initial_status
                    .get("displays")
                    .cloned()
                    .unwrap_or_else(|| json!([]))
            } else {
                let mapped: Vec<Value> = list
                    .into_iter()
                    .map(|d| {
                        let is_active = d.name.eq_ignore_ascii_case(&display_name);
                        let is_virt = virtual_session
                            .as_ref()
                            .is_some_and(|s| s.created_virtual_displays.iter().any(|c| c.eq_ignore_ascii_case(&d.name)))
                            || hub_virtuals.iter().any(|c| c.eq_ignore_ascii_case(&d.name));
                        json!({
                            "name": d.name,
                            "description": d.description,
                            "left": d.x,
                            "top": d.y,
                            "width": d.width,
                            "height": d.height,
                            "hz": d.hz,
                            "primary": d.primary,
                            "active": is_active,
                            "is_virtual": is_virt,
                        })
                    })
                    .collect();
                Value::Array(mapped)
            }
        };

        let meta_pkt = ControlStreamPacket::Meta(ControlStreamMeta {
            codec: "h264".to_owned(),
            width: u32::from(w),
            height: u32::from(h),
            screen_width: u32::from(w),
            screen_height: u32::from(h),
            display: Some(display_name.clone()),
            display_id: None,
            backend: backend.clone(),
            control_state: initial_status
                .get("controlState")
                .cloned()
                .unwrap_or(Value::Null),
            displays: live_displays,
            cursor_hidden: false,
        });
        if tx.blocking_send(meta_pkt).is_err() {
            if let Some(tx_init) = init_tx.take() {
                let _ = tx_init.send(Ok(()));
            }
            break 'session;
        }
        if let Some(tx_init) = init_tx.take() {
            let _ = tx_init.send(Ok(()));
        }

        let mut cur_fps = fps;
        let mut cur_bitrate = bitrate;
        let mut next_deadline = Instant::now();
        let mut force_idr_remaining: u8 = 2;
        let mut dropped_since_idr = false;
        let mut last_drop_idr_at = Instant::now() - Duration::from_secs(5);
        let mut reopen_needed = false;

        while !stop.load(Ordering::Acquire) {
            if let Some(res_op) = pending_resolution.lock().ok().and_then(|mut s| s.take()) {
                match res_op {
                    PendingResolutionOp::Set {
                        width: tw,
                        height: th,
                        scale_percent,
                    } => match res_guard.set_resolution(
                        Some(&display_name),
                        tw,
                        th,
                        scale_percent,
                        scale_percent.is_some(),
                    ) {
                        Ok((applied_name, aw, ah)) => {
                            resolved_display = Some(applied_name);
                            let _ = tx.try_send(ControlStreamPacket::Event(json!({
                                "type": "notice",
                                "message": format!(
                                    "已切换分辨率：{aw}×{ah}{}",
                                    scale_percent.map(|s| format!(" @ {s}%")).unwrap_or_default()
                                ),
                            })));
                            reopen_needed = true;
                            break;
                        }
                        Err(err) => {
                            let _ = tx.try_send(ControlStreamPacket::Event(json!({
                                "type": "notice",
                                "message": format!("切换分辨率失败：{err}"),
                            })));
                        }
                    },
                    PendingResolutionOp::Restore => {
                        res_guard.restore_all();
                        let _ = tx.try_send(ControlStreamPacket::Event(json!({
                            "type": "notice",
                            "message": "已恢复原始分辨率",
                        })));
                        reopen_needed = true;
                        break;
                    }
                }
            }

            let desired_fps = target_fps.load(Ordering::Acquire).clamp(5, 120);
            if desired_fps != cur_fps {
                cur_fps = desired_fps;
                source.set_fps(cur_fps);
            }
            let desired_bps = target_bitrate.load(Ordering::Acquire);
            if desired_bps != cur_bitrate {
                match encoder.set_bitrate(desired_bps) {
                    Ok(media::BitrateUpdate::Accepted | media::BitrateUpdate::Unchanged) => {
                        cur_bitrate = desired_bps;
                    }
                    Ok(media::BitrateUpdate::RestartRequired) => {
                        if let Ok((replacement, _)) = open_linux_h264_encoder(w, h, cur_fps, desired_bps) {
                            encoder = replacement;
                            cur_bitrate = desired_bps;
                            force_idr_remaining = 1;
                        }
                    }
                    Err(_) => {}
                }
            }
            if keyframe_req.swap(false, Ordering::AcqRel) {
                force_idr_remaining = force_idr_remaining.max(1);
            }

            let interval = Duration::from_secs_f64(1.0 / f64::from(cur_fps));
            let target_deadline = next_deadline;
            let Some((frame, fmeta)) = source.next_frame(target_deadline) else {
                debug!("Linux capture ended; reopening");
                reopen_needed = true;
                break;
            };
            let after_cap = Instant::now();
            next_deadline = if after_cap > target_deadline + interval {
                after_cap + interval
            } else {
                target_deadline + interval
            };
            let (fw, fh) = source.dims();
            if (fw, fh) != (w, h) {
                reopen_needed = true;
                break;
            }
            let need_idr = force_idr_remaining > 0 || dropped_since_idr;
            match encoder.encode(frame, fmeta, need_idr) {
                Ok(au) => {
                    if dropped_since_idr && !au.meta.idr {
                        force_idr_remaining = force_idr_remaining.max(1);
                        continue;
                    }
                    if au.meta.idr {
                        force_idr_remaining = 0;
                    } else {
                        force_idr_remaining = force_idr_remaining.saturating_sub(1);
                    }
                    let is_idr = au.meta.idr;
                    let pkt = ControlStreamPacket::Video(H264VideoFrame {
                        keyframe: is_idr,
                        width: w,
                        height: h,
                        pts_us: au.meta.pts_us,
                        data: au.data,
                    });
                    if is_idr {
                        if tx.blocking_send(pkt).is_err() {
                            break 'session;
                        }
                        dropped_since_idr = false;
                    } else {
                        match tx.try_send(pkt) {
                            Ok(()) => {}
                            Err(mpsc::error::TrySendError::Full(_)) => {
                                dropped_since_idr = true;
                                if last_drop_idr_at.elapsed() >= Duration::from_millis(350) {
                                    last_drop_idr_at = Instant::now();
                                    force_idr_remaining = force_idr_remaining.max(1);
                                }
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => break 'session,
                        }
                    }
                }
                Err(err) => {
                    warn!(%err, "Linux H.264 encode frame error");
                    force_idr_remaining = 1;
                }
            }
        }

        if !reopen_needed {
            break 'session;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    drop(virtual_session);
    stop.store(true, Ordering::Release);
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
fn open_linux_h264_encoder(
    w: u16,
    h: u16,
    fps: u32,
    bitrate: u32,
) -> anyhow::Result<(vaapi::Encoder, &'static str)> {
    for dev in vaapi::probe_devices() {
        if let Ok(enc) = vaapi::Encoder::with_rate_control(
            vaapi::Backend::VAAPI,
            w,
            h,
            fps,
            bitrate,
            dev.as_deref(),
            vaapi::RateControl::BitratePriority,
        ) {
            return Ok((enc, "vaapi-h264"));
        }
    }
    let sw = vaapi::Encoder::with_rate_control(
        vaapi::Backend::LibX264,
        w,
        h,
        fps,
        bitrate,
        None,
        vaapi::RateControl::BitratePriority,
    )?;
    Ok((sw, "x264"))
}

#[cfg(all(feature = "desktop-host", windows))]
#[allow(clippy::too_many_arguments)]
fn h264_worker_loop(
    start: ControlStreamStart,
    initial_status: Value,
    tx: mpsc::Sender<ControlStreamPacket>,
    stop: Arc<AtomicBool>,
    keyframe_req: Arc<AtomicBool>,
    target_fps: Arc<AtomicU32>,
    target_bitrate: Arc<AtomicU32>,
    pending_resolution: Arc<StdMutex<Option<PendingResolutionOp>>>,
    init_tx: tokio::sync::oneshot::Sender<anyhow::Result<()>>,
) {
    use media::{FrameSource, VideoEncoder};
    use metrics::Clock;

    winmedia::com_init();
    let _ = winmedia::ensure_console_session();
    let clock = Clock::shared();
    let max_w = start.max_edge.clamp(640, 3840);
    let max_h = max_w.min(2160);
    let explicit_display = start
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(str::to_owned);
    let mut resolved_display = explicit_display.or_else(|| {
        initial_status
            .get("displays")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|d| d.get("primary").and_then(Value::as_bool) == Some(true))
                    .and_then(|d| d.get("name").and_then(Value::as_str))
                    .map(str::to_owned)
            })
    });

    let mut init_tx = Some(init_tx);
    let mut reopen_failures: u32 = 0;
    let mut res_guard = ResolutionGuard::default();
    let mut resolution_matched = false;

    'session: while !stop.load(Ordering::Acquire) {
        let _ = winmedia::sync_thread_to_input_desktop();
        if !resolution_matched && !winmedia::is_input_desktop_secure() {
            resolution_matched = true;
            if let (Some(tw), Some(th)) = (start.target_width, start.target_height) {
                match res_guard.set_resolution(
                    resolved_display.as_deref(),
                    tw,
                    th,
                    start.target_scale_percent,
                    false,
                ) {
                    Ok((applied_name, aw, ah)) => {
                        info!(
                            display = %applied_name,
                            target_w = tw,
                            target_h = th,
                            applied_w = aw,
                            applied_h = ah,
                            scale = ?start.target_scale_percent,
                            "matched Windows display resolution to viewer"
                        );
                        resolved_display = Some(applied_name);
                        std::thread::sleep(Duration::from_millis(120));
                    }
                    Err(err) => {
                        debug!(%err, target_w = tw, target_h = th, "skipping Windows local-resolution match");
                    }
                }
            }
        }
        let fps = target_fps.load(Ordering::Acquire).clamp(5, 120);
        let bitrate = target_bitrate.load(Ordering::Acquire);

        let hide_remote_cursor = start.hide_cursor;
        let mut source = match winmedia::WgcCapture::for_display_with_cursor(
            Arc::clone(&clock),
            fps,
            max_w,
            max_h,
            resolved_display.as_deref(),
            !hide_remote_cursor,
        ) {
            Ok(src) => src,
            Err(err) => {
                if let Some(tx_init) = init_tx.take() {
                    let _ = tx_init.send(Err(err));
                    return;
                }
                reopen_failures = reopen_failures.saturating_add(1);
                if reopen_failures >= 15 {
                    warn!(%err, "Windows capture reopen failed persistently; ending H.264 stream");
                    break 'session;
                }
                debug!(%err, reopen_failures, "Windows capture reopen failed during desktop switch; retrying");
                std::thread::sleep(Duration::from_millis(250));
                continue 'session;
            }
        };
        let (w, h) = source.dims();
        if w < 2 || h < 2 || w % 2 != 0 || h % 2 != 0 {
            let err = anyhow::anyhow!(
                "Windows WGC capture returned unsupported odd dimensions {w}x{h}"
            );
            if let Some(tx_init) = init_tx.take() {
                let _ = tx_init.send(Err(err));
                return;
            }
            reopen_failures = reopen_failures.saturating_add(1);
            if reopen_failures >= 15 {
                break 'session;
            }
            std::thread::sleep(Duration::from_millis(250));
            continue 'session;
        }

        let mut encoder = match unsafe {
            winmedia::MftEncoder::new_with_d3d_and_codec(
                u32::from(w),
                u32::from(h),
                fps,
                bitrate,
                source.dxgi_manager(),
                winmedia::VideoCodec::H264,
            )
        } {
            Ok(enc) => enc,
            Err(err) => {
                if let Some(tx_init) = init_tx.take() {
                    let _ = tx_init.send(Err(err));
                    return;
                }
                reopen_failures = reopen_failures.saturating_add(1);
                if reopen_failures >= 15 {
                    break 'session;
                }
                std::thread::sleep(Duration::from_millis(250));
                continue 'session;
            }
        };
        reopen_failures = 0;
        let _ = source.set_gpu_output(encoder.is_d3d11_hardware());
        let (src_w, src_h) = source.src_dims();
        let display_name = source.display_name().map(str::to_owned);
        let backend = format!("wgc+{}", encoder.backend_name());
        static ACTIVE_WIN_STREAMS: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        ACTIVE_WIN_STREAMS.fetch_add(1, Ordering::AcqRel);
        session::desktop_bridge::SharedDesktopHub::global()
            .set_stream_active(true, display_name.clone());
        struct StreamActiveGuard;
        impl Drop for StreamActiveGuard {
            fn drop(&mut self) {
                if ACTIVE_WIN_STREAMS.fetch_sub(1, Ordering::AcqRel) == 1 {
                    session::desktop_bridge::SharedDesktopHub::global()
                        .set_stream_active(false, None);
                }
            }
        }
        let _stream_active_guard = StreamActiveGuard;

        info!(width = w, height = h, src_w, src_h, fps, bitrate, %backend, ?display_name, "started Windows H.264 control stream");

        let live_displays: Value = winmedia::desktop::list_displays(
            session::desktop_bridge::SharedDesktopHub::global(),
        )
        .ok()
        .and_then(|list| serde_json::to_value(list).ok())
        .unwrap_or_else(|| {
            initial_status
                .get("displays")
                .cloned()
                .unwrap_or_else(|| json!([]))
        });

        let meta_pkt = ControlStreamPacket::Meta(ControlStreamMeta {
            codec: "h264".to_owned(),
            width: u32::from(w),
            height: u32::from(h),
            screen_width: src_w.max(u32::from(w)),
            screen_height: src_h.max(u32::from(h)),
            display: display_name.clone(),
            display_id: None,
            backend,
            control_state: serde_json::to_value(
                session::desktop_bridge::SharedDesktopHub::global().status(),
            )
            .ok()
            .or_else(|| initial_status.get("controlState").cloned())
            .unwrap_or(Value::Null),
            displays: live_displays,
            cursor_hidden: hide_remote_cursor,
        });
        if tx.blocking_send(meta_pkt).is_err() {
            if let Some(tx_init) = init_tx.take() {
                let _ = tx_init.send(Ok(()));
            }
            break 'session;
        }
        if let Some(tx_init) = init_tx.take() {
            let _ = tx_init.send(Ok(()));
        }

        let mut cur_fps = fps;
        let mut cur_bitrate = bitrate;
        let mut next_deadline = Instant::now();
        let mut last_sent = Instant::now();
        let mut force_idr_remaining: u8 = 2;
        let mut dropped_since_idr = false;
        let mut last_drop_idr_at = Instant::now() - Duration::from_secs(5);
        let mut reopen_needed = false;
        let mut cursor_sensor = hide_remote_cursor.then(winmedia::CursorSensor::new);
        let mut last_cursor_poll = Instant::now() - Duration::from_secs(1);

        while !stop.load(Ordering::Acquire) {
            if let Some(ref mut sensor) = cursor_sensor {
                if last_cursor_poll.elapsed() >= Duration::from_millis(33) {
                    last_cursor_poll = Instant::now();
                    if let Some(shape) = sensor.poll() {
                        let css = match shape {
                            session::control::CursorShape::Default => "default",
                            session::control::CursorShape::Hidden => "none",
                            session::control::CursorShape::ContextMenu => "context-menu",
                            session::control::CursorShape::Help => "help",
                            session::control::CursorShape::Pointer => "pointer",
                            session::control::CursorShape::Progress => "progress",
                            session::control::CursorShape::Wait => "wait",
                            session::control::CursorShape::Cell => "cell",
                            session::control::CursorShape::Crosshair => "crosshair",
                            session::control::CursorShape::Text => "text",
                            session::control::CursorShape::Move => "move",
                            session::control::CursorShape::NotAllowed => "not-allowed",
                            session::control::CursorShape::Grab => "grab",
                            session::control::CursorShape::Grabbing => "grabbing",
                            session::control::CursorShape::EwResize => "ew-resize",
                            session::control::CursorShape::NsResize => "ns-resize",
                            session::control::CursorShape::NeswResize => "nesw-resize",
                            session::control::CursorShape::NwseResize => "nwse-resize",
                        };
                        let _ = tx.try_send(ControlStreamPacket::Event(json!({
                            "type": "cursor",
                            "shape": css,
                        })));
                    }
                }
            }
            if let Some(res_op) = pending_resolution.lock().ok().and_then(|mut s| s.take()) {
                let _ = winmedia::sync_thread_to_input_desktop();
                if winmedia::is_input_desktop_secure() {
                    let _ = tx.try_send(ControlStreamPacket::Event(json!({
                        "type": "notice",
                        "message": "锁屏界面下无法切换分辨率，请先解锁 Windows 桌面",
                    })));
                } else {
                    match res_op {
                        PendingResolutionOp::Set {
                            width: tw,
                            height: th,
                            scale_percent,
                        } => {
                            let target_disp = display_name
                                .as_deref()
                                .or(resolved_display.as_deref());
                            match res_guard.set_resolution(
                                target_disp,
                                tw,
                                th,
                                scale_percent,
                                scale_percent.is_some(),
                            ) {
                                Ok((applied_name, aw, ah)) => {
                                    resolved_display = Some(applied_name);
                                    let note = if aw != u32::from(tw) || ah != u32::from(th) {
                                        format!(
                                            "物理屏最高支持 {aw}×{ah}（若需 {tw}×{th} 可点击顶栏「虚拟屏」）"
                                        )
                                    } else {
                                        format!(
                                            "已切换分辨率：{aw}×{ah}{}",
                                            scale_percent
                                                .map(|s| format!(" @ {s}%"))
                                                .unwrap_or_default()
                                        )
                                    };
                                    let _ = tx.try_send(ControlStreamPacket::Event(json!({
                                        "type": "notice",
                                        "message": note,
                                    })));
                                    reopen_needed = true;
                                    break;
                                }
                                Err(err) => {
                                    let _ = tx.try_send(ControlStreamPacket::Event(json!({
                                        "type": "notice",
                                        "message": format!("切换分辨率失败：{err}"),
                                    })));
                                }
                            }
                        }
                        PendingResolutionOp::Restore => {
                            res_guard.restore_all();
                            let _ = tx.try_send(ControlStreamPacket::Event(json!({
                                "type": "notice",
                                "message": "已恢复原始分辨率与缩放",
                            })));
                            reopen_needed = true;
                            break;
                        }
                    }
                }
            }
            let desired_fps = target_fps.load(Ordering::Acquire).clamp(5, 120);
            if desired_fps != cur_fps {
                cur_fps = desired_fps;
                source.set_fps(cur_fps);
            }
            let desired_bps = target_bitrate.load(Ordering::Acquire);
            if desired_bps != cur_bitrate {
                match encoder.set_bitrate(desired_bps) {
                    Ok(media::BitrateUpdate::Accepted | media::BitrateUpdate::Unchanged) => {
                        cur_bitrate = desired_bps;
                    }
                    Ok(media::BitrateUpdate::RestartRequired) => {
                        if let Ok(replacement) = unsafe {
                            winmedia::MftEncoder::new_with_d3d_and_codec(
                                u32::from(w),
                                u32::from(h),
                                cur_fps,
                                desired_bps,
                                source.dxgi_manager(),
                                winmedia::VideoCodec::H264,
                            )
                        } {
                            encoder = replacement;
                            let _ = source.set_gpu_output(encoder.is_d3d11_hardware());
                            cur_bitrate = desired_bps;
                            force_idr_remaining = 2;
                        }
                    }
                    Err(_) => {}
                }
            }
            if keyframe_req.swap(false, Ordering::AcqRel) {
                force_idr_remaining = force_idr_remaining.max(2);
            }

            let interval = Duration::from_secs_f64(1.0 / f64::from(cur_fps));
            let now = Instant::now();
            if next_deadline < now {
                next_deadline = now + interval;
            }
            let keepalive = last_sent.elapsed() >= Duration::from_secs(1);

            let (frame, fmeta) = match source
                .next_frame_with_refresh(
                    next_deadline,
                    force_idr_remaining > 0 || dropped_since_idr || keepalive,
                )
            {
                Ok(Some(pair)) => {
                    next_deadline = Instant::now() + interval;
                    pair
                }
                Ok(None) => continue,
                Err(err) => {
                    debug!(%err, "Windows capture switched desktop or resized; reopening seamlessly");
                    reopen_needed = true;
                    break;
                }
            };
            if source.dims() != (w, h) {
                reopen_needed = true;
                break;
            }
            let want_idr = force_idr_remaining > 0 || dropped_since_idr;
            match encoder.encode(frame, fmeta, want_idr) {
                Ok(au) => {
                    if dropped_since_idr && !au.meta.idr {
                        // Never send dependent P-frames after a dropped P-frame; wait for the
                        // clean IDR so browser WebCodecs/MSE never stalls or corrupts.
                        force_idr_remaining = force_idr_remaining.max(1);
                        continue;
                    }
                    if au.meta.idr {
                        force_idr_remaining = 0;
                    } else {
                        force_idr_remaining = force_idr_remaining.saturating_sub(1);
                    }
                    last_sent = Instant::now();
                    let is_idr = au.meta.idr;
                    let pkt = ControlStreamPacket::Video(H264VideoFrame {
                        keyframe: is_idr,
                        width: w,
                        height: h,
                        pts_us: au.meta.pts_us,
                        data: au.data,
                    });
                    if is_idr {
                        if tx.blocking_send(pkt).is_err() {
                            break 'session;
                        }
                        dropped_since_idr = false;
                    } else {
                        match tx.try_send(pkt) {
                            Ok(()) => {}
                            Err(mpsc::error::TrySendError::Full(_)) => {
                                dropped_since_idr = true;
                                if last_drop_idr_at.elapsed() >= Duration::from_millis(350) {
                                    last_drop_idr_at = Instant::now();
                                    force_idr_remaining = force_idr_remaining.max(1);
                                }
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => break 'session,
                        }
                    }
                }
                Err(err) => {
                    warn!(%err, "Windows MFT H.264 encode frame error");
                    force_idr_remaining = 2;
                }
            }
        }

        if !reopen_needed {
            break 'session;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    stop.store(true, Ordering::Release);
}

fn fast_image_fingerprint(bytes: &[u8]) -> u64 {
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

#[allow(clippy::too_many_arguments)]
async fn run_jpeg_fallback_stream(
    start: ControlStreamStart,
    initial_status: Value,
    tx: mpsc::Sender<ControlStreamPacket>,
    stop: Arc<AtomicBool>,
    keyframe_req: Arc<AtomicBool>,
    target_fps: Arc<AtomicU32>,
    target_quality: Arc<AtomicU32>,
    target_max_edge: Arc<AtomicU32>,
    target_display_id: Arc<AtomicI32>,
    return_when_main_h264: bool,
) -> bool {
    let mut sent_meta = false;
    let mut last_display_id = target_display_id.load(Ordering::Acquire).max(0);
    let mut last_fp: Option<u64> = None;
    let mut last_sent = Instant::now() - Duration::from_secs(5);
    while !stop.load(Ordering::Acquire) {
        let fps = target_fps.load(Ordering::Acquire).clamp(1, 20);
        let quality = target_quality.load(Ordering::Acquire).clamp(30, 95);
        let raw_max_edge = target_max_edge.load(Ordering::Acquire).clamp(480, 2560);
        // When an Android phone falls back from H.264 (which asks for 1920px) to screencap JPEG,
        // cap snapshot resolution so frames stay responsive instead of stalling at ~600ms/frame.
        let max_edge = if is_mobile_platform(host_platform()) {
            raw_max_edge.min(960)
        } else {
            raw_max_edge
        };
        let current_display_id = target_display_id.load(Ordering::Acquire).max(0);
        if return_when_main_h264 && current_display_id == 0 {
            return true;
        }
        if current_display_id != last_display_id {
            last_display_id = current_display_id;
            sent_meta = false;
            last_fp = None;
        }
        let started = Instant::now();
        let force_send = keyframe_req.swap(false, Ordering::AcqRel);

        let mut params = json!({
            "quality": quality,
            "max_long_edge": max_edge,
            "maxLongEdge": max_edge,
        });
        if let Some(ref disp) = start.display {
            if !disp.is_empty() && !disp.eq_ignore_ascii_case("auto") {
                params["display"] = json!(disp);
            }
        }
        if current_display_id > 0 {
            params["display_id"] = json!(current_display_id);
            params["displayId"] = json!(current_display_id);
        }

        match capture_screen_raw(&params).await {
            Ok(shot) => {
                if !sent_meta {
                    sent_meta = true;
                    let meta = ControlStreamMeta {
                        codec: "jpeg".to_owned(),
                        width: shot.width,
                        height: shot.height,
                        screen_width: shot.screen_width,
                        screen_height: shot.screen_height,
                        display: shot.display.or_else(|| start.display.clone()),
                        display_id: if current_display_id > 0 {
                            Some(current_display_id)
                        } else {
                            start.display_id
                        },
                        backend: "jpeg-snapshot".to_owned(),
                        control_state: shot
                            .control_state
                            .or_else(|| initial_status.get("controlState").cloned())
                            .unwrap_or(Value::Null),
                        displays: initial_status
                            .get("displays")
                            .cloned()
                            .unwrap_or_else(|| json!([])),
                        cursor_hidden: false,
                    };
                    if tx.send(ControlStreamPacket::Meta(meta)).await.is_err() {
                        break;
                    }
                }

                let fp = fast_image_fingerprint(&shot.bytes);
                let changed = last_fp != Some(fp);
                let heartbeat = last_sent.elapsed() >= Duration::from_secs(2);
                if force_send || changed || heartbeat {
                    last_fp = Some(fp);
                    last_sent = Instant::now();
                    let img = ImageFallbackFrame {
                        is_png: shot.is_png,
                        width: shot.width.min(u32::from(u16::MAX)) as u16,
                        height: shot.height.min(u32::from(u16::MAX)) as u16,
                        data: shot.bytes,
                    };
                    match tx.try_send(ControlStreamPacket::Image(img)) {
                        Ok(()) => {}
                        Err(mpsc::error::TrySendError::Full(_)) => {}
                        Err(mpsc::error::TrySendError::Closed(_)) => break,
                    }
                }
            }
            Err(err) => {
                if tx
                    .send(ControlStreamPacket::Event(json!({
                        "type": "error",
                        "message": err,
                    })))
                    .await
                    .is_err()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(800)).await;
                continue;
            }
        }

        let target_interval = Duration::from_millis((1000 / u64::from(fps)).max(45));
        if let Some(rem) = target_interval.checked_sub(started.elapsed()) {
            tokio::time::sleep(rem).await;
        }
    }
    stop.store(true, Ordering::Release);
    false
}
