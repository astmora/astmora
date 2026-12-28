//! Hardware-accelerated H.264 Annex-B desktop live stream producer with seamless JPEG fallback.
//!
//! - Linux: `capture::LinuxCapture` (wlr-screencopy / DRM-KMS / PipeWire) + `vaapi::Encoder`
//!   (VAAPI hardware H.264 with explicit `LibX264` fallback).
//! - Windows: `winmedia::WgcCapture` (WGC / DXGI / GDI) + `winmedia::MftEncoder`
//!   (MediaFoundation D3D11 hardware H.264).
//! - Automatic graceful fallback to `screen.capture` JPEG streaming when no hardware capture/encoder
//!   session is available (e.g. headless server, X11 without Wayland, or explicit `codec="jpeg"`).

use std::collections::{hash_map::DefaultHasher, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{
    atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering},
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
    LosslessRefineFrame, AUDIO_HEADER_BYTES, H264_HEADER_BYTES, VIDEO_FLAG_KEEPALIVE,
    VIDEO_FLAG_KEYFRAME, WS_BIN_AUDIO_MAGIC, WS_BIN_H264_MAGIC,
};

#[derive(Clone, Debug)]
pub enum ControlStreamPacket {
    Meta(ControlStreamMeta),
    Video(H264VideoFrame),
    Refine(LosslessRefineFrame),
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
        lossless_refine: Option<bool>,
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
#[allow(dead_code)]
enum PendingResolutionOp {
    Set {
        width: u16,
        height: u16,
        scale_percent: Option<u16>,
    },
    Restore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoTrySendError {
    Full,
    Closed,
}

struct VideoQueueState {
    queue: VecDeque<ControlStreamPacket>,
    refine_queue: VecDeque<ControlStreamPacket>,
    closed: bool,
}

struct VideoQueueShared {
    state: StdMutex<VideoQueueState>,
    notify: Notify,
}

struct VideoQueueTxInner(Arc<VideoQueueShared>);

impl Drop for VideoQueueTxInner {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.0.state.lock() {
            guard.closed = true;
        }
        self.0.notify.notify_waiters();
    }
}

/// Low-latency 2-slot video queue with instant IDR superseding:
/// - Delta P-frames are rejected when 2 frames are already queued so encoder requests a fresh IDR
///   instead of building queue latency.
/// - Keyframes (IDRs) flush all stale queued frames immediately so recovery never waits behind
///   old queued frames.
/// - JPEG fallback frames always replace any older pending image (depth 1).
#[derive(Clone)]
pub struct VideoQueueTx {
    inner: Arc<VideoQueueTxInner>,
    max_delta_depth: usize,
}

impl VideoQueueTx {
    pub fn send_idr(&self, pkt: ControlStreamPacket) -> Result<(), ()> {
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
        guard.queue.push_back(pkt);
        drop(guard);
        self.inner.0.notify.notify_waiters();
        Ok(())
    }

    pub fn try_send_delta(&self, pkt: ControlStreamPacket) -> Result<(), VideoTrySendError> {
        let mut guard = self
            .inner
            .0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return Err(VideoTrySendError::Closed);
        }
        if guard.queue.len() >= self.max_delta_depth {
            return Err(VideoTrySendError::Full);
        }
        guard.queue.push_back(pkt);
        drop(guard);
        self.inner.0.notify.notify_waiters();
        Ok(())
    }

    pub fn send_latest_image(&self, pkt: ControlStreamPacket) -> Result<(), ()> {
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
        guard.queue.push_back(pkt);
        drop(guard);
        self.inner.0.notify.notify_waiters();
        Ok(())
    }

    /// Best-effort lower-priority side queue for tiled lossless RGB 4:4:4 refine patches.
    /// Never blocks or delays live H.264 frames and never collides with the 2-slot delta cap.
    pub fn try_send_refine(&self, pkt: ControlStreamPacket) -> Result<(), VideoTrySendError> {
        let mut guard = self
            .inner
            .0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return Err(VideoTrySendError::Closed);
        }
        if guard.refine_queue.len() >= 16 {
            guard.refine_queue.pop_front();
        }
        guard.refine_queue.push_back(pkt);
        drop(guard);
        self.inner.0.notify.notify_waiters();
        Ok(())
    }

    pub fn clear_refine(&self) {
        if let Ok(mut guard) = self.inner.0.state.lock() {
            guard.refine_queue.clear();
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner
            .0
            .state
            .lock()
            .map(|g| g.closed)
            .unwrap_or(true)
    }
}

pub struct VideoQueueRx {
    shared: Arc<VideoQueueShared>,
}

impl Drop for VideoQueueRx {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.shared.state.lock() {
            guard.closed = true;
        }
        self.shared.notify.notify_waiters();
    }
}

impl VideoQueueRx {
    /// Receives the next video packet in FIFO order (cancel-safe for `tokio::select!`).
    pub async fn recv(&mut self) -> Option<ControlStreamPacket> {
        loop {
            let notified = self.shared.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pkt) = guard.queue.pop_front() {
                    return Some(pkt);
                }
                if let Some(pkt) = guard.refine_queue.pop_front() {
                    return Some(pkt);
                }
                if guard.closed {
                    return None;
                }
            }
            notified.await;
        }
    }
}

pub fn video_queue_channel(max_delta_depth: usize) -> (VideoQueueTx, VideoQueueRx) {
    let shared = Arc::new(VideoQueueShared {
        state: StdMutex::new(VideoQueueState {
            queue: VecDeque::with_capacity(max_delta_depth.max(1)),
            refine_queue: VecDeque::with_capacity(16),
            closed: false,
        }),
        notify: Notify::new(),
    });
    let tx = VideoQueueTx {
        inner: Arc::new(VideoQueueTxInner(Arc::clone(&shared))),
        max_delta_depth: max_delta_depth.max(1),
    };
    let rx = VideoQueueRx { shared };
    (tx, rx)
}

#[derive(Default)]
struct PacingState {
    in_flight: VecDeque<(u64, Instant)>,
    smoothed_rtt_ms: f64,
    last_ack_at: Option<Instant>,
}

fn budget_for_rtt(smoothed_rtt_ms: f64, fps: u32) -> usize {
    if smoothed_rtt_ms <= 0.0 {
        return 3;
    }
    let frame_ms = 1000.0 / f64::from(fps.clamp(5, 120));
    ((smoothed_rtt_ms / frame_ms).ceil() as usize + 2).clamp(3, 24)
}

/// Circuit-breaker in-flight budget for streams whose H.264 frames are already encoded
/// (e.g. Android `ShellH264Streamer` hardware Surface encoder). Unlike pre-encode desktop
/// capture where skipping a frame is free, dropping an already-encoded P-frame invalidates
/// the entire GOP and triggers a heavy IDR spike, so normal Wi-Fi DTIM jitter (10-100ms)
/// must never drop P-frames; only true multi-hundred-ms queue bloat should trip recovery.
fn encoded_circuit_breaker_budget(smoothed_rtt_ms: f64, fps: u32) -> usize {
    let rtt = if smoothed_rtt_ms <= 0.0 {
        25.0
    } else {
        smoothed_rtt_ms
    };
    let frame_ms = 1000.0 / f64::from(fps.clamp(5, 120));
    ((rtt / frame_ms).ceil() as usize + 18).clamp(24, 48)
}

/// Receiver-driven RTT-aware in-flight video frame pacer that keeps `/astmora/control/1` QUIC
/// buffers near empty instead of letting 8MB stream windows build multi-second bufferbloat.
pub(crate) struct FramePacingTracker {
    enabled: AtomicBool,
    state: StdMutex<PacingState>,
}

impl FramePacingTracker {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled: AtomicBool::new(enabled),
            state: StdMutex::new(PacingState::default()),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn budget(&self, fps: u32) -> usize {
        let rtt = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .smoothed_rtt_ms;
        budget_for_rtt(rtt, fps)
    }

    #[allow(dead_code)]
    pub(crate) fn allow_delta(&self, fps: u32) -> bool {
        if !self.enabled.load(Ordering::Acquire) {
            return true;
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        while st
            .in_flight
            .front()
            .is_some_and(|(_, t)| now.duration_since(*t) > Duration::from_secs(2))
        {
            st.in_flight.pop_front();
        }
        let rtt = st.smoothed_rtt_ms;
        if let Some(last_ack) = st.last_ack_at {
            let stall_thresh = Duration::from_millis((rtt * 4.0).clamp(600.0, 2000.0) as u64);
            if !st.in_flight.is_empty() && now.duration_since(last_ack) > stall_thresh {
                return false;
            }
        }
        st.in_flight.len() < budget_for_rtt(rtt, fps)
    }

    #[allow(dead_code)]
    pub(crate) fn allow_idr(&self, fps: u32) -> bool {
        if !self.enabled.load(Ordering::Acquire) {
            return true;
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        while st
            .in_flight
            .front()
            .is_some_and(|(_, t)| now.duration_since(*t) > Duration::from_secs(2))
        {
            st.in_flight.pop_front();
        }
        let b = budget_for_rtt(st.smoothed_rtt_ms, fps);
        st.in_flight.len() <= b + 1
            || st
                .in_flight
                .front()
                .is_some_and(|(_, t)| now.duration_since(*t) > Duration::from_millis(250))
    }

    /// Post-encode circuit breaker used by Android shell H.264 streams: never drops encoded
    /// P-frames during normal Wi-Fi jitter; only trips on genuine multi-hundred-ms bloat.
    pub(crate) fn allow_encoded_delta(&self, fps: u32) -> bool {
        if !self.enabled.load(Ordering::Acquire) {
            return true;
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        while st
            .in_flight
            .front()
            .is_some_and(|(_, t)| now.duration_since(*t) > Duration::from_secs(2))
        {
            st.in_flight.pop_front();
        }
        let rtt = st.smoothed_rtt_ms;
        if let Some(last_ack) = st.last_ack_at {
            let stall_thresh = Duration::from_millis((rtt * 5.0).clamp(900.0, 2500.0) as u64);
            if st.in_flight.len() >= 8 && now.duration_since(last_ack) > stall_thresh {
                return false;
            }
        }
        st.in_flight.len() < encoded_circuit_breaker_budget(rtt, fps)
    }

    pub(crate) fn on_frame_sent(&self, pts_us: u64) {
        if !self.enabled.load(Ordering::Acquire) {
            return;
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.in_flight.len() >= 64 {
            st.in_flight.pop_front();
        }
        st.in_flight.push_back((pts_us, Instant::now()));
    }

    pub(crate) fn on_ack(&self, acked_pts_us: u64) {
        self.enabled.store(true, Ordering::Release);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        st.last_ack_at = Some(now);
        let mut matched_sent: Option<Instant> = None;
        while let Some(&(pts, sent_at)) = st.in_flight.front() {
            if pts <= acked_pts_us {
                st.in_flight.pop_front();
                matched_sent = Some(sent_at);
            } else {
                break;
            }
        }
        if let Some(sent_at) = matched_sent {
            let sample_ms = (now.duration_since(sent_at).as_secs_f64() * 1000.0).clamp(0.5, 2000.0);
            st.smoothed_rtt_ms = if st.smoothed_rtt_ms <= 0.0 {
                sample_ms
            } else {
                st.smoothed_rtt_ms * 0.75 + sample_ms * 0.25
            };
        }
    }
}

/// Thread-safe, cloneable handle for mutating an active stream's parameters or requesting
/// keyframes from a dedicated reader task without touching receivers.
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
    lossless_refine_enabled: Arc<AtomicBool>,
    reconfig_notify: Arc<Notify>,
    fast_input_tx: Arc<StdMutex<Option<mpsc::Sender<Value>>>>,
    pending_resolution: Arc<StdMutex<Option<PendingResolutionOp>>>,
    pacing: Arc<FramePacingTracker>,
}

impl LocalStreamController {
    pub fn on_frame_ack(&self, pts_us: u64) {
        self.pacing.on_ack(pts_us);
    }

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
                lossless_refine,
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
                if let Some(lr) = lossless_refine {
                    self.lossless_refine_enabled.store(lr, Ordering::Release);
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
    pub ctrl_rx: mpsc::Receiver<ControlStreamPacket>,
    pub video_rx: VideoQueueRx,
    ctrl_closed: bool,
    video_closed: bool,
    ctrl: LocalStreamController,
}

impl LocalStreamHandle {
    pub fn controller(&self) -> LocalStreamController {
        self.ctrl.clone()
    }

    pub fn send_command(&self, cmd: ControlStreamCommand) {
        self.ctrl.send_command(cmd);
    }

    /// Receives the next packet across prioritized `ctrl_rx` (`Meta`, `Event`, `Audio`) and
    /// `video_rx` (`Video`, `Image`), returning `None` once both channels have closed.
    pub async fn recv(&mut self) -> Option<ControlStreamPacket> {
        while !(self.ctrl_closed && self.video_closed) {
            if !self.ctrl_closed && !self.video_closed {
                tokio::select! {
                    biased;
                    maybe_ctrl = self.ctrl_rx.recv() => match maybe_ctrl {
                        Some(p) => return Some(p),
                        None => self.ctrl_closed = true,
                    },
                    maybe_vid = self.video_rx.recv() => match maybe_vid {
                        Some(p) => return Some(p),
                        None => self.video_closed = true,
                    },
                }
            } else if !self.ctrl_closed {
                match self.ctrl_rx.recv().await {
                    Some(p) => return Some(p),
                    None => self.ctrl_closed = true,
                }
            } else {
                match self.video_rx.recv().await {
                    Some(p) => return Some(p),
                    None => self.video_closed = true,
                }
            }
        }
        None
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
    let is_mobile = is_mobile_platform(host_platform());
    // Separate control/audio events (`ctrl_tx`, cap 32) from video frames (`video_tx`, depth 3
    // desktop / depth 4 mobile with IDR flush) so heavy bursts never delay audio or drop
    // already-encoded H.264 P-frames on brief Wi-Fi/WAN micro-stutters.
    let (ctrl_tx, ctrl_rx) = mpsc::channel::<ControlStreamPacket>(32);
    let (video_tx, video_rx) = video_queue_channel(if is_mobile { 4 } else { 3 });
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
    let lossless_refine_enabled = Arc::new(AtomicBool::new(start.lossless_refine));
    let reconfig_notify = Arc::new(Notify::new());
    let fast_input_tx: Arc<StdMutex<Option<mpsc::Sender<Value>>>> = Arc::new(StdMutex::new(None));
    let pending_resolution: Arc<StdMutex<Option<PendingResolutionOp>>> =
        Arc::new(StdMutex::new(None));
    let pacing = Arc::new(FramePacingTracker::new(start.pacing_ack));

    let ctrl = LocalStreamController {
        stop: stop.clone(),
        keyframe_req: keyframe_req.clone(),
        target_fps: target_fps.clone(),
        target_bitrate: target_bitrate.clone(),
        target_quality: target_quality.clone(),
        target_max_edge: target_max_edge.clone(),
        target_display_id: target_display_id.clone(),
        audio_enabled: audio_enabled.clone(),
        lossless_refine_enabled: lossless_refine_enabled.clone(),
        reconfig_notify: reconfig_notify.clone(),
        fast_input_tx: fast_input_tx.clone(),
        pending_resolution: pending_resolution.clone(),
        pacing: pacing.clone(),
    };
    let handle = LocalStreamHandle {
        ctrl_rx,
        video_rx,
        ctrl_closed: false,
        video_closed: false,
        ctrl,
    };

    let route_isolated_desktop = !is_mobile
        && start.display_id.unwrap_or(0) == 0
        && start.display.as_deref().map(str::trim).is_some_and(|d| {
            if crate::isolated_x11::is_main_screen_alias(Some(d)) {
                return false;
            }
            if crate::isolated_x11::is_isolated_display_alias(Some(d))
                || crate::isolated_win::is_isolated_win_alias(Some(d))
            {
                return cfg!(any(target_os = "linux", windows));
            }
            if d.eq_ignore_ascii_case("@virtual") || d.eq_ignore_ascii_case("virtual") {
                #[cfg(feature = "desktop-host")]
                {
                    if !session::desktop_bridge::SharedDesktopHub::global()
                        .virtual_displays()
                        .is_empty()
                    {
                        return false;
                    }
                }
                #[cfg(target_os = "linux")]
                {
                    return crate::isolated_x11::is_active()
                        || crate::isolated_x11::is_background_isolated_preferred();
                }
                #[cfg(all(feature = "desktop-host", windows))]
                {
                    return true;
                }
                #[cfg(not(any(target_os = "linux", all(feature = "desktop-host", windows))))]
                {
                    return false;
                }
            }
            false
        });

    let want_desktop_h264 = start.codec.eq_ignore_ascii_case("h264")
        && !is_mobile
        && !route_isolated_desktop
        && cfg!(all(
            feature = "desktop-host",
            any(target_os = "linux", windows, target_os = "macos")
        ))
        && start.display_id.unwrap_or(0) == 0;

    tokio::spawn(async move {
        if route_isolated_desktop {
            #[cfg(all(feature = "desktop-host", windows))]
            {
                let iso_w = start.target_width;
                let iso_h = start.target_height;
                if let Ok(Ok((disp, _, _))) = tokio::task::spawn_blocking(move || {
                    crate::isolated_win::ensure_started(iso_w, iso_h)
                })
                .await
                {
                    session::desktop_bridge::SharedDesktopHub::global()
                        .set_agent_display(Some(disp));
                }
            }
            #[cfg(target_os = "linux")]
            {
                let iso_w = start.target_width;
                let iso_h = start.target_height;
                if let Ok(Ok((disp, _, _))) = tokio::task::spawn_blocking(move || {
                    crate::isolated_x11::ensure_started(iso_w, iso_h)
                })
                .await
                {
                    #[cfg(feature = "desktop-host")]
                    session::desktop_bridge::SharedDesktopHub::global()
                        .set_agent_display(Some(disp));
                    #[cfg(not(feature = "desktop-host"))]
                    let _ = disp;
                }
            }
        }
        let initial_status = desktop_status_snapshot().await;
        if is_mobile {
            let mut allow_mobile_h264 = start.codec.eq_ignore_ascii_case("h264");
            while !stop.load(Ordering::Acquire) {
                if allow_mobile_h264 {
                    match run_android_shell_h264_stream(
                        initial_status.clone(),
                        ctrl_tx.clone(),
                        video_tx.clone(),
                        pacing.clone(),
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
                            let _ = ctrl_tx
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
                    ctrl_tx.clone(),
                    video_tx.clone(),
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
            ctrl_tx.clone(),
            stop.clone(),
            audio_enabled.clone(),
            reconfig_notify.clone(),
        );
        if want_desktop_h264 {
            let h264_res = run_h264_stream(
                start.clone(),
                initial_status.clone(),
                ctrl_tx.clone(),
                video_tx.clone(),
                pacing.clone(),
                stop.clone(),
                keyframe_req.clone(),
                target_fps.clone(),
                target_bitrate.clone(),
                target_max_edge.clone(),
                lossless_refine_enabled.clone(),
                pending_resolution.clone(),
            )
            .await;
            match h264_res {
                Ok(()) => return,
                Err(err) => {
                    warn!(%err, "hardware H.264 desktop stream unavailable; falling back to JPEG stream");
                    let _ = ctrl_tx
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
            ctrl_tx,
            video_tx,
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
    ctrl_tx: mpsc::Sender<ControlStreamPacket>,
    video_tx: VideoQueueTx,
    pacing: Arc<FramePacingTracker>,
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
    let init_max_edge = target_max_edge.load(Ordering::Acquire).clamp(720, 3200);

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
    let reader_ctrl_tx = ctrl_tx.clone();
    let reader_video_tx = video_tx.clone();
    let reader_pacing = pacing.clone();
    let reader_fps = target_fps.clone();

    let reader_task = tokio::spawn(async move {
        let mut received_any = false;
        let mut dropped_since_idr = false;
        let mut last_drop_idr_at = Instant::now() - Duration::from_secs(5);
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
                    if reader_ctrl_tx.send(ControlStreamPacket::Meta(meta)).await.is_err() {
                        break Ok(());
                    }
                }
                SHELL_FRAME_H264 => {
                    received_any = true;
                    if payload.len() <= H264_HEADER_BYTES || payload[0] != WS_BIN_H264_MAGIC {
                        continue;
                    }
                    let keyframe = (payload[1] & VIDEO_FLAG_KEYFRAME) != 0;
                    let keepalive = (payload[1] & VIDEO_FLAG_KEEPALIVE) != 0;
                    if dropped_since_idr && !keyframe {
                        // Retry keyframe request periodically while discarding P-frames so a
                        // cooldown-deferred or lost KEYFRAME command can never wedge the stream.
                        if last_drop_idr_at.elapsed() >= Duration::from_millis(450) {
                            last_drop_idr_at = Instant::now();
                            reader_kf.store(true, Ordering::Release);
                            reader_notify.notify_one();
                        }
                        continue;
                    }
                    let cur_fps = reader_fps.load(Ordering::Acquire).clamp(15, 120);
                    if !keyframe && !reader_pacing.allow_encoded_delta(cur_fps) {
                        dropped_since_idr = true;
                        if last_drop_idr_at.elapsed() >= Duration::from_millis(450) {
                            last_drop_idr_at = Instant::now();
                            reader_kf.store(true, Ordering::Release);
                            reader_notify.notify_one();
                        }
                        continue;
                    }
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
                        keepalive,
                        width,
                        height,
                        pts_us,
                        data: payload[H264_HEADER_BYTES..].to_vec(),
                    };
                    if keyframe {
                        if reader_video_tx
                            .send_idr(ControlStreamPacket::Video(frame))
                            .is_err()
                        {
                            break Ok(());
                        }
                        reader_pacing.on_frame_sent(pts_us);
                        dropped_since_idr = false;
                    } else {
                        match reader_video_tx.try_send_delta(ControlStreamPacket::Video(frame)) {
                            Ok(()) => {
                                reader_pacing.on_frame_sent(pts_us);
                            }
                            Err(VideoTrySendError::Full) => {
                                dropped_since_idr = true;
                                if last_drop_idr_at.elapsed() >= Duration::from_millis(400) {
                                    last_drop_idr_at = Instant::now();
                                    reader_kf.store(true, Ordering::Release);
                                    reader_notify.notify_one();
                                }
                            }
                            Err(VideoTrySendError::Closed) => break Ok(()),
                        }
                    }
                }
                SHELL_FRAME_AUDIO => {
                    if payload.len() <= AUDIO_HEADER_BYTES || payload[0] != WS_BIN_AUDIO_MAGIC {
                        continue;
                    }
                    if let Ok(audio) = AudioPcmFrame::decode_ws_packet(&payload) {
                        match reader_ctrl_tx.try_send(ControlStreamPacket::Audio(audio)) {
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
        let next_max_edge = target_max_edge.load(Ordering::Acquire).clamp(720, 3200);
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

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows, target_os = "macos")))]
#[allow(clippy::too_many_arguments)]
async fn run_h264_stream(
    start: ControlStreamStart,
    initial_status: Value,
    ctrl_tx: mpsc::Sender<ControlStreamPacket>,
    video_tx: VideoQueueTx,
    pacing: Arc<FramePacingTracker>,
    stop: Arc<AtomicBool>,
    keyframe_req: Arc<AtomicBool>,
    target_fps: Arc<AtomicU32>,
    target_bitrate: Arc<AtomicU32>,
    target_max_edge: Arc<AtomicU32>,
    lossless_refine_enabled: Arc<AtomicBool>,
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
                ctrl_tx,
                video_tx,
                pacing,
                stop_worker,
                keyframe_req,
                target_fps,
                target_bitrate,
                target_max_edge,
                lossless_refine_enabled,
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

/// Computes the safe DPI scale percentage to apply when the host monitor achieved
/// `(applied_w, applied_h)` for a requested `(requested_w, requested_h, scale)`.
///
/// Prevents a high-DPI viewer (e.g. 4K @ 150%) from forcing oversized 150%+ DPI onto a lower-res
/// physical monitor (e.g. 1920x1080) that cannot reach the requested resolution, while still
/// honoring explicit DPI presets (where `applied == requested`).
#[cfg(any(test, all(feature = "desktop-host", any(target_os = "linux", windows))))]
fn effective_dpi_scale_percent(
    requested_w: u16,
    requested_h: u16,
    applied_w: u32,
    applied_h: u32,
    scale: Option<u16>,
    force_scale: bool,
) -> Option<u16> {
    let scale_pct = scale?.clamp(100, 300);
    let rw = u32::from(requested_w.max(1));
    let rh = u32::from(requested_h.max(1));
    if applied_w >= rw * 80 / 100 && applied_h >= rh * 80 / 100 {
        return Some(scale_pct);
    }
    if !force_scale {
        return None;
    }
    let ratio = (f64::from(applied_w) / f64::from(rw))
        .min(f64::from(applied_h) / f64::from(rh))
        .clamp(0.25, 1.0);
    let proportional = (f64::from(scale_pct) * ratio).round() as u16;
    let snapped = ((proportional + 12) / 25) * 25;
    Some(snapped.clamp(100, 300))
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
fn is_noop_resize_request(
    cur_w: u16,
    cur_h: u16,
    target_w: u16,
    target_h: u16,
    last_scale: Option<u16>,
    target_scale: Option<u16>,
) -> bool {
    cur_w == target_w
        && cur_h == target_h
        && (target_scale.is_none() || target_scale == last_scale)
}

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
fn should_reopen_after_resize(
    current_display: &str,
    applied_display: &str,
    cur_w: u16,
    cur_h: u16,
    applied_w: u32,
    applied_h: u32,
) -> bool {
    !applied_display.eq_ignore_ascii_case(current_display)
        || applied_w != u32::from(cur_w)
        || applied_h != u32::from(cur_h)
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
        restore_on_drop: bool,
    ) -> anyhow::Result<(String, u32, u32)> {
        #[cfg(target_os = "linux")]
        {
            let initial_scale = scale.map(|p| p.clamp(100, 300));
            let (chosen, orig) =
                capture::set_display_resolution_and_scale(display, w, h, initial_scale)?;
            let name = chosen.name;
            let mut applied_w = chosen.width;
            let mut applied_h = chosen.height;
            let desired_scale = effective_dpi_scale_percent(
                w,
                h,
                chosen.width,
                chosen.height,
                scale,
                force_scale,
            );
            if desired_scale != initial_scale {
                if let Some(scale_pct) = desired_scale {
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
            if restore_on_drop
                && !self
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
            let _ = restore_on_drop;
            // First apply the closest supported hardware resolution without forcing DPI scale,
            // then apply an appropriately matched/proportional DPI scale so a 4K@150% viewer
            // never forces oversized 150% DPI onto a 1080p physical monitor.
            let (chosen, mut orig) = winmedia::set_display_resolution(display, w, h)?;
            let name = chosen.device_name;
            let mut applied_w = chosen.width;
            let mut applied_h = chosen.height;
            if let Some(scale_pct) =
                effective_dpi_scale_percent(w, h, chosen.width, chosen.height, scale, force_scale)
            {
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

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows, target_os = "macos")))]
fn tx_closed_or_stopped(stop: &AtomicBool) -> bool {
    stop.load(Ordering::Acquire)
}

#[cfg(not(all(feature = "desktop-host", any(target_os = "linux", windows, target_os = "macos"))))]
#[allow(clippy::too_many_arguments)]
async fn run_h264_stream(
    _start: ControlStreamStart,
    _initial_status: Value,
    _ctrl_tx: mpsc::Sender<ControlStreamPacket>,
    _video_tx: VideoQueueTx,
    _pacing: Arc<FramePacingTracker>,
    _stop: Arc<AtomicBool>,
    _keyframe_req: Arc<AtomicBool>,
    _target_fps: Arc<AtomicU32>,
    _target_bitrate: Arc<AtomicU32>,
    _target_max_edge: Arc<AtomicU32>,
    _lossless_refine_enabled: Arc<AtomicBool>,
    _pending_resolution: Arc<StdMutex<Option<PendingResolutionOp>>>,
) -> anyhow::Result<()> {
    anyhow::bail!("H.264 hardware stream is not supported on this platform")
}

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows, target_os = "macos")))]
enum EmitVideoOutcome {
    Sent,
    DropDeltaRequestIdr,
    Closed,
}

#[cfg(all(feature = "desktop-host", any(target_os = "linux", windows, target_os = "macos")))]
fn push_h264_packet(
    video_tx: &VideoQueueTx,
    pacing: &FramePacingTracker,
    frame: H264VideoFrame,
) -> EmitVideoOutcome {
    let is_idr = frame.keyframe;
    let pts_us = frame.pts_us;
    let pkt = ControlStreamPacket::Video(frame);
    if is_idr {
        if video_tx.send_idr(pkt).is_err() {
            return EmitVideoOutcome::Closed;
        }
        pacing.on_frame_sent(pts_us);
        EmitVideoOutcome::Sent
    } else {
        match video_tx.try_send_delta(pkt) {
            Ok(()) => {
                pacing.on_frame_sent(pts_us);
                EmitVideoOutcome::Sent
            }
            Err(VideoTrySendError::Full) => EmitVideoOutcome::DropDeltaRequestIdr,
            Err(VideoTrySendError::Closed) => EmitVideoOutcome::Closed,
        }
    }
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
fn is_linux_virtual_display_target(
    display: Option<&str>,
    virtual_session: &Option<Arc<capture::VirtualDisplaySession>>,
) -> bool {
    if virtual_session.is_some() {
        return true;
    }
    let Some(name) = display.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if name.eq_ignore_ascii_case("@virtual") {
        return true;
    }
    session::desktop_bridge::SharedDesktopHub::global()
        .virtual_displays()
        .iter()
        .any(|v| v.eq_ignore_ascii_case(name))
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
fn pick_awakened_physical_display(displays: &[capture::CaptureDisplay]) -> Option<String> {
    displays
        .iter()
        .enumerate()
        .filter(|(_, d)| {
            !d.description.starts_with("DRM/KMS (")
                && !capture::is_virtual_head(&d.name, &d.description)
        })
        .max_by_key(|&(idx, d)| {
            (
                d.primary,
                d.x == 0 && d.y == 0,
                u64::from(d.width) * u64::from(d.height),
                d.hz.unwrap_or(0),
                std::cmp::Reverse(idx),
            )
        })
        .map(|(_, d)| d.name.clone())
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
#[allow(clippy::too_many_arguments)]
fn h264_worker_loop(
    start: ControlStreamStart,
    initial_status: Value,
    ctrl_tx: mpsc::Sender<ControlStreamPacket>,
    video_tx: VideoQueueTx,
    pacing: Arc<FramePacingTracker>,
    stop: Arc<AtomicBool>,
    keyframe_req: Arc<AtomicBool>,
    target_fps: Arc<AtomicU32>,
    target_bitrate: Arc<AtomicU32>,
    _target_max_edge: Arc<AtomicU32>,
    _lossless_refine_enabled: Arc<AtomicBool>,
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
        .filter(|s| {
            !s.is_empty()
                && !s.eq_ignore_ascii_case("auto")
                && !crate::isolated_x11::is_main_screen_alias(Some(s))
        });

    // Auto-create / enable a virtual display on headless Linux (e.g. Niri with Virtual-1 disabled
    // or AMD/Intel DRM connectors disconnected).
    let existing_displays = capture::capture_displays().unwrap_or_default();
    let no_active_wayland_output = existing_displays.is_empty()
        || existing_displays
            .iter()
            .all(|d| d.description.starts_with("DRM/KMS ("));
    let explicit_virtual = display_opt.is_some_and(|d| d.eq_ignore_ascii_case("@virtual"));
    let want_virtual = no_active_wayland_output || explicit_virtual;
    let mut virtual_session: Option<Arc<capture::VirtualDisplaySession>> = None;
    let mut resolved_display: Option<String> = display_opt
        .filter(|d| !d.eq_ignore_ascii_case("@virtual"))
        .map(str::to_owned)
        .or_else(|| {
            if want_virtual {
                return None;
            }
            // Prefer the primary / origin (0,0) / highest-refresh monitor so dual-4K Linux setups
            // never accidentally default to a secondary 60Hz output.
            existing_displays
                .iter()
                .enumerate()
                .max_by_key(|&(idx, d)| {
                    (
                        d.primary,
                        d.x == 0 && d.y == 0,
                        u64::from(d.width) * u64::from(d.height),
                        d.hz.unwrap_or(0),
                        std::cmp::Reverse(idx),
                    )
                })
                .map(|(_, d)| d.name.clone())
        });

    if want_virtual {
        if no_active_wayland_output {
            match crate::desktop::acquire_linux_virtual_display() {
                Ok(sess) => {
                    if let Some(first) = sess.assigned_displays.first() {
                        eprintln!("[control/virtual-display] 已自动启用无头虚拟显示输出: {first}");
                        info!(display = %first, "auto-enabled headless Linux virtual display for remote control");
                        resolved_display = Some(first.clone());
                    }
                    virtual_session = Some(sess);
                }
                Err(err) => {
                    eprintln!("[control/virtual-display] 自动启用无头虚拟显示失败: {err:#}");
                    warn!(%err, "failed to auto-enable headless Linux virtual display; continuing with direct capture");
                }
            }
        } else if let Some(first_virt) = session::desktop_bridge::SharedDesktopHub::global()
            .virtual_displays()
            .into_iter()
            .next()
        {
            resolved_display = Some(first_virt);
        } else {
            match crate::desktop::ensure_extend_virtual_display_sync(
                start.target_width,
                start.target_height,
                start.target_scale_percent,
            ) {
                Ok(vd) => {
                    if let Some(first_virt) = vd
                        .get("virtualDisplays")
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.first())
                        .and_then(Value::as_str)
                    {
                        info!(display = %first_virt, "created Extend Linux virtual display for @virtual stream");
                        resolved_display = Some(first_virt.to_owned());
                    }
                }
                Err(err) => {
                    warn!(%err, "failed to create Extend Linux virtual display for @virtual; falling back to direct capture");
                }
            }
        }
    }

    let mut res_guard = ResolutionGuard::default();
    let mut last_applied_scale: Option<u16> = None;
    if is_linux_virtual_display_target(resolved_display.as_deref(), &virtual_session) {
        if let (Some(tw), Some(th)) = (start.target_width, start.target_height) {
            match res_guard.set_resolution(
                resolved_display.as_deref(),
                tw,
                th,
                start.target_scale_percent,
                false,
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
                    last_applied_scale = start.target_scale_percent;
                    std::thread::sleep(Duration::from_millis(120));
                }
                Err(err) => {
                    debug!(%err, target_w = tw, target_h = th, "skipping Linux local-resolution match");
                }
            }
        }
    }

    let mut init_tx = Some(init_tx);
    let mut reopen_failures: u32 = 0;

    'session: while !stop.load(Ordering::Acquire) {
        let fps = target_fps.load(Ordering::Acquire).clamp(5, 120);
        let bitrate = target_bitrate.load(Ordering::Acquire);

        let hide_remote_cursor = start.hide_cursor;
        let mut source = match capture::LinuxCapture::for_display(
            Arc::clone(&clock),
            fps,
            resolved_display.as_deref(),
            !hide_remote_cursor,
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
                            !hide_remote_cursor,
                        ) {
                            Ok(src) => src,
                            Err(retry_err) => {
                                drop(virtual_session);
                                crate::desktop::sync_linux_virtual_displays_hub();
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
                    crate::desktop::sync_linux_virtual_displays_hub();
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
                crate::desktop::sync_linux_virtual_displays_hub();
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
                    crate::desktop::sync_linux_virtual_displays_hub();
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
        static ACTIVE_LINUX_STREAMS: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        ACTIVE_LINUX_STREAMS.fetch_add(1, Ordering::AcqRel);
        session::desktop_bridge::SharedDesktopHub::global()
            .set_stream_active(true, Some(display_name.clone()));
        struct LinuxStreamActiveGuard;
        impl Drop for LinuxStreamActiveGuard {
            fn drop(&mut self) {
                if ACTIVE_LINUX_STREAMS.fetch_sub(1, Ordering::AcqRel) == 1 {
                    session::desktop_bridge::SharedDesktopHub::global()
                        .set_stream_active(false, None);
                }
            }
        }
        let _stream_active_guard = LinuxStreamActiveGuard;
        let backend = format!("{}+{}", source.backend_name(), backend_label);
        info!(width = w, height = h, fps, bitrate, %backend, %display_name, "started Linux H.264 control stream");

        let hub_virtuals = session::desktop_bridge::SharedDesktopHub::global().virtual_displays();
        let live_displays: Value = {
            let list = if virtual_session.is_none()
                && !existing_displays.is_empty()
                && init_tx.is_some()
            {
                existing_displays.clone()
            } else {
                capture::capture_displays().unwrap_or_default()
            };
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
                        let is_virt = capture::is_virtual_head(&d.name, &d.description)
                            || virtual_session
                                .as_ref()
                                .is_some_and(|s| {
                                    s.created_virtual_displays
                                        .iter()
                                        .any(|c| c.eq_ignore_ascii_case(&d.name))
                                })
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
            control_state: serde_json::to_value(
                session::desktop_bridge::SharedDesktopHub::global().status(),
            )
            .ok()
            .or_else(|| initial_status.get("controlState").cloned())
            .unwrap_or(Value::Null),
            displays: live_displays,
            cursor_hidden: hide_remote_cursor && source.is_cursor_hidden(),
        });
        if ctrl_tx.blocking_send(meta_pkt).is_err() {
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
        let mut last_encoded_nv12: Option<Arc<Vec<u8>>> = None;
        let mut refine_remaining: u8 = 0;
        let mut last_sent = Instant::now() - Duration::from_secs(2);
        let mut last_phys_probe_at = Instant::now();
        let mut phys_awake_streak: u8 = 0;

        while !stop.load(Ordering::Acquire) {
            if virtual_session.is_some()
                && !explicit_virtual
                && last_phys_probe_at.elapsed() >= Duration::from_secs(5)
            {
                last_phys_probe_at = Instant::now();
                let awake = capture::capture_displays()
                    .ok()
                    .and_then(|list| pick_awakened_physical_display(&list));
                if let Some(phys_name) = awake {
                    phys_awake_streak = phys_awake_streak.saturating_add(1);
                    if phys_awake_streak >= 2 {
                        info!(
                            physical_display = %phys_name,
                            previous_virtual = %display_name,
                            "physical Linux display woke up; releasing temporary headless virtual display"
                        );
                        resolved_display = Some(phys_name);
                        virtual_session = None;
                        crate::desktop::sync_linux_virtual_displays_hub();
                        let _ = ctrl_tx.try_send(ControlStreamPacket::Event(json!({
                            "type": "notice",
                            "message": "检测到物理显示器已唤醒，已自动关闭临时无头虚拟屏并切回物理屏",
                        })));
                        reopen_needed = true;
                        break;
                    }
                } else {
                    phys_awake_streak = 0;
                }
            }
            if let Some(res_op) = pending_resolution.lock().ok().and_then(|mut s| s.take()) {
                match res_op {
                    PendingResolutionOp::Set {
                        width: tw,
                        height: th,
                        scale_percent,
                    } if is_linux_virtual_display_target(Some(&display_name), &virtual_session) => {
                        if is_noop_resize_request(
                            w,
                            h,
                            tw,
                            th,
                            last_applied_scale,
                            scale_percent,
                        ) {
                            debug!(display = %display_name, w, h, ?scale_percent, "ignoring no-op Linux virtual resize");
                            continue;
                        }
                        match res_guard.set_resolution(
                            Some(&display_name),
                            tw,
                            th,
                            scale_percent,
                            scale_percent.is_some(),
                            false,
                        ) {
                            Ok((applied_name, aw, ah)) => {
                                let needs_reopen = should_reopen_after_resize(
                                    &display_name,
                                    &applied_name,
                                    w,
                                    h,
                                    aw,
                                    ah,
                                );
                                resolved_display = Some(applied_name);
                                last_applied_scale = scale_percent.or(last_applied_scale);
                                if needs_reopen {
                                    let _ = ctrl_tx.try_send(ControlStreamPacket::Event(json!({
                                        "type": "notice",
                                        "message": format!(
                                            "已切换分辨率：{aw}×{ah}{}",
                                            scale_percent.map(|s| format!(" @ {s}%")).unwrap_or_default()
                                        ),
                                    })));
                                    reopen_needed = true;
                                    break;
                                }
                                debug!(display = %display_name, aw, ah, "virtual display pixel dims unchanged; keeping capture/encoder alive");
                            }
                            Err(err) => {
                                let _ = ctrl_tx.try_send(ControlStreamPacket::Event(json!({
                                    "type": "notice",
                                    "message": format!("切换分辨率失败：{err}"),
                                })));
                            }
                        }
                    }
                    PendingResolutionOp::Set { .. } => {
                        debug!(display = %display_name, "ignoring resolution resize on physical Linux monitor");
                    }
                    PendingResolutionOp::Restore => {
                        res_guard.restore_all();
                        let _ = ctrl_tx.try_send(ControlStreamPacket::Event(json!({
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
                        // Hysteresis for VAAPI restarts: avoid tearing down the hardware context
                        // every 5s on tiny ABR ramp ticks unless the change is material.
                        let diff = cur_bitrate.abs_diff(desired_bps);
                        let significant = diff * 100 >= cur_bitrate.saturating_mul(18)
                            && diff >= 1_000_000;
                        let hit_floor = desired_bps <= 2_000_000 && cur_bitrate > 2_000_000;
                        if significant || hit_floor {
                            if let Ok((replacement, _)) =
                                open_linux_h264_encoder(w, h, cur_fps, desired_bps)
                            {
                                encoder = replacement;
                                cur_bitrate = desired_bps;
                                force_idr_remaining = 1;
                            }
                        }
                    }
                    Err(_) => {}
                }
            }
            if keyframe_req.swap(false, Ordering::AcqRel) {
                force_idr_remaining = force_idr_remaining.max(1);
            }
            if video_tx.is_closed() {
                break 'session;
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
            let cur_nv12_arc = match &frame {
                media::GpuFrame::CpuNv12(nv12) => Some(Arc::clone(&nv12.data)),
                #[allow(unreachable_patterns)]
                _ => None,
            };
            if need_idr {
                if !pacing.allow_idr(cur_fps) {
                    std::thread::sleep(Duration::from_millis(12));
                    continue;
                }
            } else {
                let keepalive = last_sent.elapsed() >= Duration::from_secs(1);
                if let Some(cur_nv12) = &cur_nv12_arc {
                    let unchanged = last_encoded_nv12
                        .as_ref()
                        .is_some_and(|prev| prev.as_slice() == cur_nv12.as_slice());
                    if unchanged {
                        if !keepalive {
                            if refine_remaining > 0 {
                                refine_remaining -= 1;
                            } else {
                                continue;
                            }
                        }
                    } else {
                        refine_remaining = 1;
                    }
                }
                // Pre-encode pacing skip: encoder never saw this raw frame so the H.264 DPB
                // reference chain remains 100% intact. Never force an IDR here!
                if !pacing.allow_delta(cur_fps) {
                    continue;
                }
            }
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
                    if cur_nv12_arc.is_some() {
                        last_encoded_nv12 = cur_nv12_arc;
                    }
                    last_sent = Instant::now();
                    let is_idr = au.meta.idr;
                    let h264_frame = H264VideoFrame {
                        keyframe: is_idr,
                        keepalive: false,
                        width: w,
                        height: h,
                        pts_us: au.meta.pts_us,
                        data: au.data,
                    };
                    match push_h264_packet(&video_tx, &pacing, h264_frame) {
                        EmitVideoOutcome::Sent => {
                            if is_idr {
                                dropped_since_idr = false;
                            }
                        }
                        EmitVideoOutcome::DropDeltaRequestIdr => {
                            dropped_since_idr = true;
                            if last_drop_idr_at.elapsed() >= Duration::from_millis(250) {
                                last_drop_idr_at = Instant::now();
                                force_idr_remaining = force_idr_remaining.max(1);
                            }
                        }
                        EmitVideoOutcome::Closed => break 'session,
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
    crate::desktop::sync_linux_virtual_displays_hub();
    stop.store(true, Ordering::Release);
}

#[cfg(all(feature = "desktop-host", target_os = "linux"))]
fn open_linux_h264_encoder(
    w: u16,
    h: u16,
    fps: u32,
    bitrate: u32,
) -> anyhow::Result<(vaapi::Encoder, &'static str)> {
    static PREFERRED_VAAPI_DEV: StdMutex<Option<Option<String>>> = StdMutex::new(None);
    let cached_dev = PREFERRED_VAAPI_DEV.lock().ok().and_then(|g| g.clone());
    if let Some(dev) = &cached_dev {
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
    for dev in vaapi::probe_devices() {
        if cached_dev.as_ref() == Some(&dev) {
            continue;
        }
        if let Ok(enc) = vaapi::Encoder::with_rate_control(
            vaapi::Backend::VAAPI,
            w,
            h,
            fps,
            bitrate,
            dev.as_deref(),
            vaapi::RateControl::BitratePriority,
        ) {
            if let Ok(mut g) = PREFERRED_VAAPI_DEV.lock() {
                *g = Some(dev);
            }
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
    ctrl_tx: mpsc::Sender<ControlStreamPacket>,
    video_tx: VideoQueueTx,
    pacing: Arc<FramePacingTracker>,
    stop: Arc<AtomicBool>,
    keyframe_req: Arc<AtomicBool>,
    target_fps: Arc<AtomicU32>,
    target_bitrate: Arc<AtomicU32>,
    target_max_edge: Arc<AtomicU32>,
    lossless_refine_enabled: Arc<AtomicBool>,
    pending_resolution: Arc<StdMutex<Option<PendingResolutionOp>>>,
    init_tx: tokio::sync::oneshot::Sender<anyhow::Result<()>>,
) {
    use media::{FrameSource, VideoEncoder};
    use metrics::Clock;

    winmedia::com_init();
    // Enable 1 ms Windows multimedia timer resolution + media thread priority so 60/120 FPS
    // WGC/MFT frame pacing never overshoots into 15.625 ms OS timer quantums (~20-30 FPS stutter).
    let _high_res_timer = winmedia::HighResTimerGuard::acquire();
    winmedia::boost_media_thread_priority();
    let _ = winmedia::ensure_console_session();
    let clock = Clock::shared();
    let raw_display = start
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));
    let explicit_virtual = raw_display
        .is_some_and(|d| d.eq_ignore_ascii_case("@virtual") || d.eq_ignore_ascii_case("virtual"));
    let explicit_isolated = raw_display.is_some_and(|d| {
        crate::isolated_x11::is_isolated_display_alias(Some(d))
            || crate::isolated_win::is_isolated_win_alias(Some(d))
    });
    if explicit_isolated {
        let _ = init_tx.send(Err(anyhow::anyhow!(
            "隔离桌面 (ISO-WIN) 使用独立隐藏桌面通道，不走主屏 WGC 管线"
        )));
        return;
    }
    let explicit_display = if raw_display.is_some_and(|d| crate::isolated_x11::is_main_screen_alias(Some(d))) {
        None
    } else if explicit_virtual {
        let existing_virt = session::desktop_bridge::SharedDesktopHub::global()
            .virtual_displays()
            .into_iter()
            .next();
        if let Some(virt) = existing_virt {
            Some(virt)
        } else {
            match crate::desktop::ensure_extend_virtual_display_sync(
                start.target_width,
                start.target_height,
                start.target_scale_percent,
            ) {
                Ok(vd) => {
                    if let Some(first_virt) = vd
                        .get("virtualDisplays")
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.first())
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                    {
                        info!(display = %first_virt, "resolved Windows virtual display for @virtual H.264 stream");
                        Some(first_virt)
                    } else {
                        let _ = init_tx.send(Err(anyhow::anyhow!(
                            "未检测到可用的 Windows 虚拟显示器，拒绝静默回退主屏"
                        )));
                        return;
                    }
                }
                Err(err) => {
                    let _ = init_tx.send(Err(anyhow::anyhow!(
                        "启用 Windows 虚拟显示器失败（{err}），拒绝静默回退主屏"
                    )));
                    return;
                }
            }
        }
    } else {
        raw_display.map(str::to_owned)
    };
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
                    true,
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
        let max_w = target_max_edge.load(Ordering::Acquire).clamp(640, 3840);
        let max_h = max_w.min(2160);
        let session_opened_at = Instant::now();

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
        let actual_cursor_hidden = hide_remote_cursor && source.is_cursor_hidden();
        let backend = format!("{}+{}", source.backend_name(), encoder.backend_name());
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
            cursor_hidden: actual_cursor_hidden,
        });
        if ctrl_tx.blocking_send(meta_pkt).is_err() {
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

        // Background tiled lossless RGB 4:4:4 progressive refinement worker: divides the desktop
        // into a 160x120 tile grid (exact divisor of 1080p/2K/4K), tracks per-tile exact RGB
        // hashes + DXGI dirty rects, keeps animated tiles (floating speed-ball, 1s clock, 60fps
        // pet) transparently on live hardware H.264 while locking the remaining ~95% static text
        // & IDE code in pixel-perfect lossless RGB 4:4:4 with zero shimmer.
        let mut refine_grid = RefineTileGrid::new(u32::from(w), u32::from(h), Instant::now());
        let failed_refine_tiles: Arc<StdMutex<Vec<(usize, u64)>>> =
            Arc::new(StdMutex::new(Vec::new()));
        // Always spawn the lightweight refine worker when at native 1:1 capture scale so
        // adaptive quality tiers can smoothly toggle lossless RGB 4:4:4 on/off live without
        // reopening the H.264 stream.
        let mut cur_refine_enabled = lossless_refine_enabled.load(Ordering::Acquire);
        let refine_tx = if u32::from(w) == src_w && u32::from(h) == src_h {
            let (tx, rx) = std::sync::mpsc::sync_channel::<RefineTileJob>(12);
            let gens_ref = refine_grid.tile_gens();
            let failed_ref = Arc::clone(&failed_refine_tiles);
            let stop_ref = Arc::clone(&stop);
            let vtx = video_tx.clone();
            let frame_w = w;
            let frame_h = h;
            let _ = std::thread::Builder::new()
                .name("astmora-win-refine".into())
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        if stop_ref.load(Ordering::Acquire) {
                            break;
                        }
                        let still_valid = || {
                            job.expected_gens.iter().all(|&(idx, gen)| {
                                gens_ref
                                    .get(idx)
                                    .is_some_and(|a| a.load(Ordering::Acquire) == gen)
                            })
                        };
                        if !still_valid() {
                            if let Ok(mut f) = failed_ref.lock() {
                                f.extend_from_slice(&job.expected_gens);
                            }
                            continue;
                        }
                        match winmedia::snapshot::encode_bgra_to_png_wic(
                            &job.rect_bgra,
                            job.rw,
                            job.rh,
                        ) {
                            Ok(png) if png.len() <= 3_500_000 && still_valid() => {
                                let frame = LosslessRefineFrame::tile_patch(
                                    frame_w,
                                    frame_h,
                                    job.snapshot_seq,
                                    job.rx as u16,
                                    job.ry as u16,
                                    job.rw as u16,
                                    job.rh as u16,
                                    &png,
                                );
                                if vtx
                                    .try_send_refine(ControlStreamPacket::Refine(frame))
                                    .is_err()
                                {
                                    if let Ok(mut f) = failed_ref.lock() {
                                        f.extend_from_slice(&job.expected_gens);
                                    }
                                }
                            }
                            Ok(_) => {
                                if let Ok(mut f) = failed_ref.lock() {
                                    f.extend_from_slice(&job.expected_gens);
                                }
                            }
                            Err(err) => {
                                debug!(%err, "tiled lossless PNG refine encode skipped");
                                if let Ok(mut f) = failed_ref.lock() {
                                    f.extend_from_slice(&job.expected_gens);
                                }
                            }
                        }
                    }
                });
            Some(tx)
        } else {
            None
        };
        let mut last_refine_tick = Instant::now();
        let mut pending_refine_clear_all = false;
        // Ensure viewer starts with a clean transparent refine overlay on session open/reopen.
        if refine_tx.is_some() {
            video_tx.clear_refine();
            if ctrl_tx
                .try_send(ControlStreamPacket::Event(json!({
                    "type": "refine_clear",
                    "seq": refine_grid.seq(),
                    "all": true,
                })))
                .is_err()
            {
                pending_refine_clear_all = true;
            }
        }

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
                        let _ = ctrl_tx.try_send(ControlStreamPacket::Event(json!({
                            "type": "cursor",
                            "shape": css,
                        })));
                    }
                }
            }
            if let Some(res_op) = pending_resolution.lock().ok().and_then(|mut s| s.take()) {
                let _ = winmedia::sync_thread_to_input_desktop();
                if winmedia::is_input_desktop_secure() {
                    let _ = ctrl_tx.try_send(ControlStreamPacket::Event(json!({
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
                                true,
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
                                    let _ = ctrl_tx.try_send(ControlStreamPacket::Event(json!({
                                        "type": "notice",
                                        "message": note,
                                    })));
                                    reopen_needed = true;
                                    break;
                                }
                                Err(err) => {
                                    let _ = ctrl_tx.try_send(ControlStreamPacket::Event(json!({
                                        "type": "notice",
                                        "message": format!("切换分辨率失败：{err}"),
                                    })));
                                }
                            }
                        }
                        PendingResolutionOp::Restore => {
                            res_guard.restore_all();
                            let _ = ctrl_tx.try_send(ControlStreamPacket::Event(json!({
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
            // Adaptive tier live toggle for lossless RGB 4:4:4 tile refinement (T0..T2 on, T3..T4 off).
            let want_refine = lossless_refine_enabled.load(Ordering::Acquire);
            if want_refine != cur_refine_enabled {
                cur_refine_enabled = want_refine;
                if !cur_refine_enabled {
                    video_tx.clear_refine();
                    refine_grid.reset_refined();
                    let _ = ctrl_tx.try_send(ControlStreamPacket::Event(json!({
                        "type": "refine_clear",
                        "seq": refine_grid.seq(),
                        "all": true,
                    })));
                } else if let Some((bgra, bw, bh)) = source.latest_bgra_slice() {
                    if bw == u32::from(w) && bh == u32::from(h) {
                        let _ = refine_grid.update_from_bgra(bgra, bw, bh, None, Instant::now());
                    }
                }
            }
            // Adaptive tier live capture downscale (e.g., severe weak network T3 1600 / T4 1280):
            // only reopen when the actual output width changes AND after a 4s anti-thrash guard.
            if session_opened_at.elapsed() >= Duration::from_secs(4) {
                let desired_edge = target_max_edge.load(Ordering::Acquire).clamp(640, 3840);
                let desired_h_lim = desired_edge.min(2160);
                let scale = (desired_edge.min(src_w) as f64 / src_w as f64)
                    .min(desired_h_lim.min(src_h) as f64 / src_h as f64)
                    .min(1.0);
                let desired_w = (((src_w as f64 * scale) as u32).max(2)) & !1;
                if desired_w != u32::from(w) {
                    reopen_needed = true;
                    break;
                }
            }
            if keyframe_req.swap(false, Ordering::AcqRel) {
                force_idr_remaining = force_idr_remaining.max(2);
            }
            if video_tx.is_closed() {
                break 'session;
            }

            let interval = Duration::from_secs_f64(1.0 / f64::from(cur_fps));
            let now = Instant::now();
            if next_deadline < now {
                next_deadline = now + interval;
            }
            let keepalive = last_sent.elapsed() >= Duration::from_secs(1);

            let maybe_dispatch_refine = |grid: &mut RefineTileGrid,
                                         src: &winmedia::WgcCapture,
                                         rtx_opt: &Option<std::sync::mpsc::SyncSender<RefineTileJob>>,
                                         failed_ref: &Arc<StdMutex<Vec<(usize, u64)>>>,
                                         last_tick: &mut Instant| {
                let Some(ref rtx) = rtx_opt else {
                    return;
                };
                if last_tick.elapsed() < Duration::from_millis(120) {
                    return;
                }
                *last_tick = Instant::now();
                if let Ok(mut failed) = failed_ref.lock() {
                    if !failed.is_empty() {
                        grid.requeue_aborted(&failed);
                        failed.clear();
                    }
                }
                if let Some((bgra, bw, bh)) = src.latest_bgra_slice() {
                    if bw == u32::from(w) && bh == u32::from(h) {
                        let jobs = grid.collect_ready_jobs(bgra, bw, bh, Instant::now());
                        for job in jobs {
                            let expected = job.expected_gens.clone();
                            if rtx.try_send(job).is_err() {
                                grid.requeue_aborted(&expected);
                                break;
                            }
                        }
                    }
                }
            };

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
                Ok(None) => {
                    if cur_refine_enabled {
                        maybe_dispatch_refine(
                            &mut refine_grid,
                            &source,
                            &refine_tx,
                            &failed_refine_tiles,
                            &mut last_refine_tick,
                        );
                    }
                    continue;
                }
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
            if pending_refine_clear_all {
                if ctrl_tx
                    .try_send(ControlStreamPacket::Event(json!({
                        "type": "refine_clear",
                        "seq": refine_grid.seq(),
                        "all": true,
                    })))
                    .is_ok()
                {
                    pending_refine_clear_all = false;
                }
            }
            let is_fresh_frame = source.last_capture_fresh();
            if is_fresh_frame && cur_refine_enabled && refine_tx.is_some() {
                let dirty_rects = source.take_last_dirty_rects();
                if let Some((bgra, bw, bh)) = source.latest_bgra_slice() {
                    if bw == u32::from(w) && bh == u32::from(h) {
                        let clear = refine_grid.update_from_bgra(
                            bgra,
                            bw,
                            bh,
                            dirty_rects.as_deref(),
                            Instant::now(),
                        );
                        match clear {
                            RefineClearAction::None => {}
                            RefineClearAction::All(seq) => {
                                video_tx.clear_refine();
                                if ctrl_tx
                                    .try_send(ControlStreamPacket::Event(json!({
                                        "type": "refine_clear",
                                        "seq": seq,
                                        "all": true,
                                    })))
                                    .is_err()
                                {
                                    pending_refine_clear_all = true;
                                }
                            }
                            RefineClearAction::Rects(seq, rects) => {
                                if ctrl_tx
                                    .try_send(ControlStreamPacket::Event(json!({
                                        "type": "refine_clear",
                                        "seq": seq,
                                        "rects": rects,
                                    })))
                                    .is_err()
                                {
                                    video_tx.clear_refine();
                                    refine_grid.reset_refined();
                                    pending_refine_clear_all = true;
                                }
                            }
                        }
                    }
                }
            }
            // Dispatch settled static tiles even while OTHER tiles animate continuously at 60 FPS
            // (e.g. desktop pet on DISPLAY2 or floating speed-ball/clock on DISPLAY1).
            if cur_refine_enabled {
                maybe_dispatch_refine(
                    &mut refine_grid,
                    &source,
                    &refine_tx,
                    &failed_refine_tiles,
                    &mut last_refine_tick,
                );
            }
            let want_idr = force_idr_remaining > 0 || dropped_since_idr;
            if want_idr {
                if !pacing.allow_idr(cur_fps) {
                    std::thread::sleep(Duration::from_millis(12));
                    continue;
                }
            } else if !pacing.allow_delta(cur_fps) {
                // Pre-encode pacing skip: encoder never saw this raw frame so H.264 DPB stays
                // intact; skip cleanly instead of triggering a congestion-amplifying IDR storm.
                continue;
            }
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
                    let h264_frame = H264VideoFrame {
                        keyframe: is_idr,
                        keepalive: !is_fresh_frame,
                        width: w,
                        height: h,
                        pts_us: au.meta.pts_us,
                        data: au.data,
                    };
                    match push_h264_packet(&video_tx, &pacing, h264_frame) {
                        EmitVideoOutcome::Sent => {
                            if is_idr {
                                dropped_since_idr = false;
                            }
                        }
                        EmitVideoOutcome::DropDeltaRequestIdr => {
                            dropped_since_idr = true;
                            if last_drop_idr_at.elapsed() >= Duration::from_millis(250) {
                                last_drop_idr_at = Instant::now();
                                force_idr_remaining = force_idr_remaining.max(1);
                            }
                        }
                        EmitVideoOutcome::Closed => break 'session,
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

#[cfg(all(feature = "desktop-host", target_os = "macos"))]
#[allow(clippy::too_many_arguments)]
fn h264_worker_loop(
    start: ControlStreamStart,
    initial_status: Value,
    ctrl_tx: mpsc::Sender<ControlStreamPacket>,
    video_tx: VideoQueueTx,
    pacing: Arc<FramePacingTracker>,
    stop: Arc<AtomicBool>,
    keyframe_req: Arc<AtomicBool>,
    target_fps: Arc<AtomicU32>,
    target_bitrate: Arc<AtomicU32>,
    target_max_edge: Arc<AtomicU32>,
    lossless_refine_enabled: Arc<AtomicBool>,
    pending_resolution: Arc<StdMutex<Option<PendingResolutionOp>>>,
    init_tx: tokio::sync::oneshot::Sender<anyhow::Result<()>>,
) {
    let mut init_tx = Some(init_tx);
    let mut reopen_failures: u32 = 0;
    let mut res_guard = macmedia::MacResolutionGuard::new();

    let orig_display_pref = start
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(str::to_owned)
        .or_else(|| session::desktop_bridge::SharedDesktopHub::global().agent_display());
    let mut active_display = orig_display_pref.clone();

    if let (Some(tw), Some(th)) = (start.target_width, start.target_height) {
        if tw >= 640 && th >= 480 {
            let base_disp = macmedia::resolve_display(active_display.as_deref()).ok();
            let already_matches = base_disp.as_ref().is_some_and(|d| {
                let px_w = d.pixel_width.max(d.width);
                let px_h = d.pixel_height.max(d.height);
                px_w.abs_diff(u32::from(tw)) <= 32 && px_h.abs_diff(u32::from(th)) <= 32
            });
            if !already_matches {
                let base_id = base_disp.map(|d| d.id).unwrap_or(0);
                match res_guard.set_resolution(
                    base_id,
                    u32::from(tw),
                    u32::from(th),
                    start.target_scale_percent,
                ) {
                    Ok(applied) => {
                        info!(
                            display = %applied.display_name,
                            logical_w = applied.logical_width,
                            logical_h = applied.logical_height,
                            pixel_w = applied.pixel_width,
                            pixel_h = applied.pixel_height,
                            is_virtual = applied.is_virtual,
                            "applied initial macOS local resolution match"
                        );
                        active_display = Some(applied.display_name);
                    }
                    Err(err) => {
                        warn!(%err, tw, th, "initial macOS resolution match failed; continuing on native display");
                    }
                }
            }
        }
    }

    'session: while !stop.load(Ordering::Acquire) {
        let session_opened_at = Instant::now();
        let fps = target_fps.load(Ordering::Acquire).clamp(5, 120);
        let bitrate = target_bitrate.load(Ordering::Acquire).clamp(400_000, 40_000_000);
        let raw_max_edge = target_max_edge.load(Ordering::Acquire).clamp(320, 3840);
        let max_edge = res_guard
            .target_capture_max_edge()
            .map_or(raw_max_edge, |cap| raw_max_edge.min(cap));
        let hide_remote_cursor = start.hide_cursor;

        let pacer = Arc::clone(&pacing);
        let pacer_fps = Arc::clone(&target_fps);
        let can_encode: macmedia::CanEncodeFn = Arc::new(move |is_idr: bool| -> bool {
            let f = pacer_fps.load(Ordering::Acquire).clamp(5, 120);
            if is_idr {
                pacer.allow_idr(f)
            } else {
                pacer.allow_delta(f)
            }
        });

        let stream = match macmedia::MacVideoStream::start_with_pacer(
            active_display.as_deref(),
            max_edge,
            fps,
            bitrate,
            hide_remote_cursor,
            Some(can_encode),
        ) {
            Ok(s) => s,
            Err(err) => {
                if let Some(tx_init) = init_tx.take() {
                    let _ = tx_init.send(Err(err));
                    return;
                }
                reopen_failures = reopen_failures.saturating_add(1);
                if reopen_failures >= 8 {
                    warn!(%err, "macOS ScreenCaptureKit H.264 reopen failed persistently; ending stream");
                    break 'session;
                }
                std::thread::sleep(Duration::from_millis(250));
                continue 'session;
            }
        };
        reopen_failures = 0;

        let display_name = stream.display.name.clone();
        static ACTIVE_MACOS_STREAMS: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        ACTIVE_MACOS_STREAMS.fetch_add(1, Ordering::AcqRel);
        session::desktop_bridge::SharedDesktopHub::global()
            .set_stream_active(true, Some(display_name.clone()));
        struct MacStreamActiveGuard;
        impl Drop for MacStreamActiveGuard {
            fn drop(&mut self) {
                if ACTIVE_MACOS_STREAMS.fetch_sub(1, Ordering::AcqRel) == 1 {
                    session::desktop_bridge::SharedDesktopHub::global()
                        .set_stream_active(false, None);
                }
            }
        }
        let _stream_active_guard = MacStreamActiveGuard;

        info!(
            width = stream.width,
            height = stream.height,
            src_width = stream.src_width,
            src_height = stream.src_height,
            fps,
            bitrate,
            display = %display_name,
            "started macOS ScreenCaptureKit + VideoToolbox H.264 control stream"
        );

        let live_displays: Value = {
            let list = macmedia::list_displays();
            if list.is_empty() {
                initial_status
                    .get("displays")
                    .cloned()
                    .unwrap_or_else(|| json!([]))
            } else {
                Value::Array(
                    list.into_iter()
                        .map(|d| {
                            let is_active = d.name.eq_ignore_ascii_case(&display_name);
                            json!({
                                "id": d.id,
                                "name": d.name,
                                "description": d.description,
                                "left": d.x,
                                "top": d.y,
                                "width": d.width,
                                "height": d.height,
                                "hz": d.hz,
                                "primary": d.primary,
                                "active": is_active,
                                "is_virtual": d.is_virtual,
                            })
                        })
                        .collect(),
                )
            }
        };

        let meta_pkt = ControlStreamPacket::Meta(ControlStreamMeta {
            codec: "h264".to_owned(),
            width: stream.width,
            height: stream.height,
            screen_width: stream.src_width,
            screen_height: stream.src_height,
            display: Some(display_name.clone()),
            display_id: None,
            backend: "sck+videotoolbox-h264".to_owned(),
            control_state: serde_json::to_value(
                session::desktop_bridge::SharedDesktopHub::global().status(),
            )
            .ok()
            .or_else(|| initial_status.get("controlState").cloned())
            .unwrap_or(Value::Null),
            displays: live_displays,
            cursor_hidden: hide_remote_cursor,
        });
        if ctrl_tx.blocking_send(meta_pkt).is_err() {
            if let Some(tx_init) = init_tx.take() {
                let _ = tx_init.send(Ok(()));
            }
            break 'session;
        }
        if let Some(tx_init) = init_tx.take() {
            let _ = tx_init.send(Ok(()));
        }

        // Dedicated off-critical-path lossless RGB 4:4:4 tiled refinement worker:
        // runs completely asynchronously from both SCStream capture and H.264 frame forwarding,
        // sampling the retained native 32BGRA CVPixelBuffer + WindowServer dirty rects and
        // encoding settled static UI/text tiles via macOS ImageIO PNG.
        let refine_session_stop = Arc::new(AtomicBool::new(false));
        let refine_handle = if stream.width >= stream.src_width && stream.height >= stream.src_height {
            let sampler = stream.frame_sampler();
            let stop_global = Arc::clone(&stop);
            let stop_sess = Arc::clone(&refine_session_stop);
            let refine_enabled = Arc::clone(&lossless_refine_enabled);
            let r_ctrl_tx = ctrl_tx.clone();
            let r_video_tx = video_tx.clone();
            let rw = stream.width;
            let rh = stream.height;
            std::thread::Builder::new()
                .name("astmora-mac-refine".into())
                .spawn(move || {
                    if rw == 0 || rh == 0 || rw > u32::from(u16::MAX) || rh > u32::from(u16::MAX) {
                        return;
                    }
                    let mut grid = RefineTileGrid::new(rw, rh, Instant::now());
                    let mut cur_enabled = refine_enabled.load(Ordering::Acquire);
                    let mut last_seq: u64 = 0;
                    let mut last_collect_at = Instant::now();
                    let mut pending_clear_all = true;

                    r_video_tx.clear_refine();
                    if r_ctrl_tx
                        .try_send(ControlStreamPacket::Event(json!({
                            "type": "refine_clear",
                            "seq": grid.seq(),
                            "all": true,
                        })))
                        .is_ok()
                    {
                        pending_clear_all = false;
                    }

                    while !stop_global.load(Ordering::Acquire)
                        && !stop_sess.load(Ordering::Acquire)
                        && !sampler.is_stopped()
                        && !r_video_tx.is_closed()
                    {
                        let want_refine = refine_enabled.load(Ordering::Acquire);
                        if want_refine != cur_enabled {
                            cur_enabled = want_refine;
                            if !cur_enabled {
                                r_video_tx.clear_refine();
                                grid.reset_refined();
                                last_seq = 0;
                                pending_clear_all = r_ctrl_tx
                                    .try_send(ControlStreamPacket::Event(json!({
                                        "type": "refine_clear",
                                        "seq": grid.seq(),
                                        "all": true,
                                    })))
                                    .is_err();
                            }
                        }
                        if !cur_enabled {
                            std::thread::sleep(Duration::from_millis(120));
                            continue;
                        }
                        if pending_clear_all {
                            if r_ctrl_tx
                                .try_send(ControlStreamPacket::Event(json!({
                                    "type": "refine_clear",
                                    "seq": grid.seq(),
                                    "all": true,
                                })))
                                .is_ok()
                            {
                                pending_clear_all = false;
                            }
                        }

                        // Pure-CPU dirty-rect metadata invalidation: reads ONLY SCStream's
                        // WindowServer dirty rects without calling CVPixelBufferLockBaseAddress.
                        // Eliminates 60Hz synchronous GPU-to-CPU IOSurface DMA readbacks (2 GB/s
                        // at 4K) during active motion/scrolling while still clearing stale 4:4:4
                        // overlays within a single 16ms frame.
                        let ingest_latest = |grid: &mut RefineTileGrid,
                                             last_seq: &mut u64,
                                             pending_clear_all: &mut bool| {
                            let cur_seq = sampler.frame_seq();
                            if cur_seq == 0 || cur_seq == *last_seq {
                                return;
                            }
                            if let Some(dirty) = sampler.take_dirty_rects() {
                                *last_seq = dirty.seq;
                                let clear = grid.mark_dirty_metadata(
                                    dirty.dirty_rects.as_deref(),
                                    Instant::now(),
                                );
                                match clear {
                                    RefineClearAction::None => {}
                                    RefineClearAction::All(seq) => {
                                        r_video_tx.clear_refine();
                                        if r_ctrl_tx
                                            .try_send(ControlStreamPacket::Event(json!({
                                                "type": "refine_clear",
                                                "seq": seq,
                                                "all": true,
                                            })))
                                            .is_err()
                                        {
                                            *pending_clear_all = true;
                                        }
                                    }
                                    RefineClearAction::Rects(seq, rects) => {
                                        if r_ctrl_tx
                                            .try_send(ControlStreamPacket::Event(json!({
                                                "type": "refine_clear",
                                                "seq": seq,
                                                "rects": rects,
                                            })))
                                            .is_err()
                                        {
                                            r_video_tx.clear_refine();
                                            grid.reset_refined();
                                            *pending_clear_all = true;
                                        }
                                    }
                                }
                            }
                        };

                        ingest_latest(&mut grid, &mut last_seq, &mut pending_clear_all);

                        let now = Instant::now();
                        if last_seq > 0
                            && last_collect_at.elapsed() >= Duration::from_millis(80)
                            && grid.has_pending_ready(now)
                        {
                            last_collect_at = now;
                            // Lock read-only ONLY long enough to extract settled sub-rectangles,
                            // releasing the CVPixelBuffer before running ImageIO PNG encoding.
                            let jobs = if let Some(frame) = sampler.lock_latest_bgra(false) {
                                if frame.width == rw && frame.height == rh {
                                    grid.collect_ready_jobs_strided(
                                        frame.bytes(),
                                        frame.stride,
                                        rw,
                                        rh,
                                        Instant::now(),
                                    )
                                } else {
                                    Vec::new()
                                }
                            } else {
                                Vec::new()
                            };
                            for job in jobs {
                                if stop_global.load(Ordering::Acquire)
                                    || stop_sess.load(Ordering::Acquire)
                                    || !refine_enabled.load(Ordering::Acquire)
                                    || r_video_tx.is_closed()
                                {
                                    break;
                                }
                                match macmedia::encode_bgra_to_png(&job.rect_bgra, job.rw, job.rh) {
                                    Ok(png) if png.len() <= 3_500_000 => {
                                        // Re-check for new screen changes before emitting so a
                                        // stale tile patch never flashes over fresh motion.
                                        ingest_latest(&mut grid, &mut last_seq, &mut pending_clear_all);
                                        let gens = grid.tile_gens();
                                        let still_valid = job.expected_gens.iter().all(|&(idx, gen)| {
                                            gens.get(idx)
                                                .is_some_and(|a| a.load(Ordering::Acquire) == gen)
                                        });
                                        if still_valid {
                                            let frame = LosslessRefineFrame::tile_patch(
                                                rw as u16,
                                                rh as u16,
                                                job.snapshot_seq,
                                                job.rx as u16,
                                                job.ry as u16,
                                                job.rw as u16,
                                                job.rh as u16,
                                                &png,
                                            );
                                            if r_video_tx
                                                .try_send_refine(ControlStreamPacket::Refine(frame))
                                                .is_err()
                                            {
                                                grid.requeue_aborted(&job.expected_gens);
                                                break;
                                            }
                                        } else {
                                            grid.requeue_aborted(&job.expected_gens);
                                        }
                                    }
                                    Ok(_) => {
                                        grid.requeue_aborted(&job.expected_gens);
                                    }
                                    Err(err) => {
                                        debug!(%err, "macOS tiled lossless PNG refine encode skipped");
                                        grid.requeue_aborted(&job.expected_gens);
                                    }
                                }
                            }
                        }

                        // Poll at 16ms (1 frame) while refined tiles are active so motion/scroll
                        // clears stale overlays immediately; relax to 40ms while waiting to settle.
                        let sleep_ms = if grid.has_refined_tiles() { 16 } else { 40 };
                        std::thread::sleep(Duration::from_millis(sleep_ms));
                    }
                })
                .ok()
        } else {
            None
        };

        let mut cur_fps = fps;
        let mut cur_bitrate = bitrate;
        let mut dropped_since_idr = false;
        let mut last_drop_idr_at = Instant::now() - Duration::from_secs(5);
        let mut last_idr_sent_at = Instant::now() - Duration::from_secs(5);
        let mut reopen_needed = false;
        let mut deferred_res_op: Option<PendingResolutionOp> = None;
        let active_stream_disp_id = stream.display.id;

        while !stop.load(Ordering::Acquire) {
            if stream.is_stopped() {
                reopen_needed = true;
                break;
            }
            let want_fps = target_fps.load(Ordering::Acquire).clamp(5, 120);
            if want_fps != cur_fps {
                cur_fps = want_fps;
                stream.set_fps(cur_fps);
            }
            let want_bitrate = target_bitrate.load(Ordering::Acquire).clamp(400_000, 40_000_000);
            if want_bitrate != cur_bitrate {
                cur_bitrate = want_bitrate;
                stream.set_bitrate(cur_bitrate);
            }
            let pending_op = pending_resolution.lock().ok().and_then(|mut g| g.take());
            if let Some(op) = pending_op {
                // Stop ScreenCaptureKit & VideoToolbox BEFORE mutating WindowServer virtual
                // displays so display teardown never stalls SCStream stopCapture.
                deferred_res_op = Some(op);
                reopen_needed = true;
                break;
            }
            if session_opened_at.elapsed() >= Duration::from_secs(4) {
                let raw_want_edge = target_max_edge.load(Ordering::Acquire).clamp(320, 3840);
                let want_edge = res_guard
                    .target_capture_max_edge()
                    .map_or(raw_want_edge, |cap| raw_want_edge.min(cap));
                let (desired_w, desired_h) = macmedia::compute_capture_dims(
                    stream.src_pixel_width,
                    stream.src_pixel_height,
                    want_edge,
                );
                if desired_w != stream.width || desired_h != stream.height {
                    reopen_needed = true;
                    break;
                }
            }
            if stream.take_channel_dropped() {
                dropped_since_idr = true;
                if last_drop_idr_at.elapsed() >= Duration::from_millis(200) {
                    last_drop_idr_at = Instant::now();
                    stream.force_keyframe();
                }
            }
            if keyframe_req.swap(false, Ordering::AcqRel)
                && (dropped_since_idr || last_idr_sent_at.elapsed() >= Duration::from_millis(180))
            {
                stream.force_keyframe();
            }

            match stream.recv_timeout(Duration::from_millis(40)) {
                Ok(frame) => {
                    if dropped_since_idr && !frame.keyframe {
                        if last_drop_idr_at.elapsed() >= Duration::from_millis(250) {
                            last_drop_idr_at = Instant::now();
                            stream.force_keyframe();
                        }
                        continue;
                    }
                    // Pre-encode pacing already gated raw frames before VideoToolbox; post-encode
                    // only apply the wide circuit-breaker so normal jitter never drops P-frames.
                    if !frame.keyframe && !pacing.allow_encoded_delta(cur_fps) {
                        dropped_since_idr = true;
                        if last_drop_idr_at.elapsed() >= Duration::from_millis(250) {
                            last_drop_idr_at = Instant::now();
                            stream.force_keyframe();
                        }
                        continue;
                    }
                    let is_idr = frame.keyframe;
                    let h264_frame = H264VideoFrame {
                        keyframe: is_idr,
                        keepalive: false,
                        width: frame.width.min(u32::from(u16::MAX)) as u16,
                        height: frame.height.min(u32::from(u16::MAX)) as u16,
                        pts_us: frame.pts_us,
                        data: frame.data,
                    };
                    match push_h264_packet(&video_tx, &pacing, h264_frame) {
                        EmitVideoOutcome::Sent => {
                            if is_idr {
                                dropped_since_idr = false;
                                last_idr_sent_at = Instant::now();
                            }
                        }
                        EmitVideoOutcome::DropDeltaRequestIdr => {
                            dropped_since_idr = true;
                            if last_drop_idr_at.elapsed() >= Duration::from_millis(250) {
                                last_drop_idr_at = Instant::now();
                                stream.force_keyframe();
                            }
                        }
                        EmitVideoOutcome::Closed => break 'session,
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    reopen_needed = true;
                    break;
                }
            }
        }

        refine_session_stop.store(true, Ordering::Release);
        drop(stream);
        if let Some(h) = refine_handle {
            let _ = h.join();
        }

        if let Some(op) = deferred_res_op.take() {
            match op {
                PendingResolutionOp::Set {
                    width,
                    height,
                    scale_percent,
                } => {
                    match res_guard.set_resolution(
                        active_stream_disp_id,
                        u32::from(width),
                        u32::from(height),
                        scale_percent,
                    ) {
                        Ok(applied) => {
                            info!(
                                display = %applied.display_name,
                                logical_w = applied.logical_width,
                                logical_h = applied.logical_height,
                                pixel_w = applied.pixel_width,
                                pixel_h = applied.pixel_height,
                                is_virtual = applied.is_virtual,
                                "switched macOS display resolution live"
                            );
                            active_display = Some(applied.display_name);
                            let _ = ctrl_tx.try_send(ControlStreamPacket::Event(json!({
                                "type": "notice",
                                "message": format!(
                                    "已切换 macOS 分辨率为 {}×{}（逻辑 {}×{}，断开自动恢复）",
                                    width, height, applied.logical_width, applied.logical_height
                                ),
                            })));
                        }
                        Err(err) => {
                            warn!(%err, width, height, "live macOS resolution switch failed");
                            let _ = ctrl_tx.try_send(ControlStreamPacket::Event(json!({
                                "type": "notice",
                                "message": format!("macOS 分辨率切换失败：{err}"),
                            })));
                        }
                    }
                }
                PendingResolutionOp::Restore => {
                    if res_guard.is_active() {
                        res_guard.restore();
                        active_display = orig_display_pref.clone();
                        let _ = ctrl_tx.try_send(ControlStreamPacket::Event(json!({
                            "type": "notice",
                            "message": "已恢复 macOS 原始分辨率",
                        })));
                    }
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

const REFINE_TILE_W: u32 = 160;
const REFINE_TILE_H: u32 = 120;
const REFINE_SETTLE_FAST: Duration = Duration::from_millis(360);
const REFINE_SETTLE_PERIODIC: Duration = Duration::from_millis(1450);
const REFINE_PERIODIC_WINDOW: Duration = Duration::from_millis(2600);
const REFINE_FLIP_COOLDOWN: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
enum RefineClearAction {
    None,
    All(u64),
    Rects(u64, Vec<[u32; 4]>),
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct RefineTileJob {
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    snapshot_seq: u64,
    expected_gens: Vec<(usize, u64)>,
    rect_bgra: Vec<u8>,
}

#[derive(Clone, Copy, Debug)]
struct RefineTileState {
    hash: u64,
    hash_valid: bool,
    pending_verify: bool,
    dirty_seq: u64,
    in_flight_seq: u64,
    last_dirty_at: Instant,
    recent_window_start: Instant,
    recent_dirty_count: u8,
    refined: bool,
    refined_at: Instant,
    cooldown_until: Instant,
}

impl RefineTileState {
    fn new(now: Instant) -> Self {
        Self {
            hash: 0,
            hash_valid: false,
            pending_verify: false,
            dirty_seq: 0,
            in_flight_seq: 0,
            last_dirty_at: now,
            recent_window_start: now,
            recent_dirty_count: 0,
            refined: false,
            refined_at: now,
            cooldown_until: now,
        }
    }
}

/// Exact fast 64-bit RGB hash over a 32bpp BGRA rectangle with arbitrary row stride
/// (supports zero-copy CVPixelBuffer / IOSurface planes; alpha masked out so compositor alpha
/// noise never causes spurious tile invalidations).
#[allow(dead_code)]
fn hash_bgra_tile_strided(
    bgra: &[u8],
    row_bytes: usize,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
) -> u64 {
    let x0 = rx as usize;
    let y0 = ry as usize;
    let w = rw as usize;
    let h = rh as usize;
    let mut acc: u64 = 0xcbf2_9ce4_8422_2325 ^ ((rw as u64) << 16) ^ (rh as u64);
    const PRIME: u64 = 0x9e37_79b9_7f4a_7c15;
    const RGB_MASK_2PX: u64 = 0x00ff_ffff_00ff_ffff;
    for row in 0..h {
        let start = (y0 + row) * row_bytes + x0 * 4;
        let slice = &bgra[start..start + w * 4];
        let mut chunks = slice.chunks_exact(8);
        for c in &mut chunks {
            let v = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]])
                & RGB_MASK_2PX;
            acc = (acc ^ v).wrapping_mul(PRIME);
            acc ^= acc >> 29;
        }
        let rem = chunks.remainder();
        if rem.len() == 4 {
            let v = u32::from_le_bytes([rem[0], rem[1], rem[2], 0]) as u64;
            acc = (acc ^ v).wrapping_mul(PRIME);
        }
    }
    acc
}

/// Exact fast 64-bit RGB hash over a tightly-packed 32bpp BGRA rectangle.
#[allow(dead_code)]
fn hash_bgra_tile(bgra: &[u8], full_w: u32, rx: u32, ry: u32, rw: u32, rh: u32) -> u64 {
    hash_bgra_tile_strided(bgra, (full_w as usize) * 4, rx, ry, rw, rh)
}

/// Copies a sub-rectangle `(rx, ry, rw, rh)` out of a 32bpp BGRA frame with arbitrary row stride
/// into a tightly-packed `rw * 4 * rh` buffer.
#[allow(dead_code)]
fn extract_rect_bgra_strided(
    bgra: &[u8],
    src_row_bytes: usize,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
) -> Vec<u8> {
    let x0 = rx as usize;
    let y0 = ry as usize;
    let w = rw as usize;
    let h = rh as usize;
    let dst_row_bytes = w * 4;
    let mut out = vec![0u8; dst_row_bytes * h];
    for row in 0..h {
        let s = (y0 + row) * src_row_bytes + x0 * 4;
        let d = row * dst_row_bytes;
        out[d..d + dst_row_bytes].copy_from_slice(&bgra[s..s + dst_row_bytes]);
    }
    out
}

/// Copies a sub-rectangle `(rx, ry, rw, rh)` out of a tightly-packed 32bpp BGRA frame.
#[allow(dead_code)]
fn extract_rect_bgra(bgra: &[u8], full_w: u32, rx: u32, ry: u32, rw: u32, rh: u32) -> Vec<u8> {
    extract_rect_bgra_strided(bgra, (full_w as usize) * 4, rx, ry, rw, rh)
}

/// Greedily merges contiguous `true` tiles in a `cols x rows` mask into maximal 2D pixel
/// rectangles `(x, y, w, h, tile_indices)` so static bands encode as 1–5 compact PNGs instead
/// of 100 tiny tiles.
#[allow(dead_code)]
fn merge_tile_mask_to_rects(
    mask: &[bool],
    cols: usize,
    rows: usize,
    full_w: u32,
    full_h: u32,
) -> Vec<(u32, u32, u32, u32, Vec<usize>)> {
    let mut visited = vec![false; cols * rows];
    let mut out = Vec::new();
    for ty in 0..rows {
        for tx in 0..cols {
            let idx = ty * cols + tx;
            if !mask[idx] || visited[idx] {
                continue;
            }
            let mut tx_end = tx + 1;
            while tx_end < cols {
                let n = ty * cols + tx_end;
                if !mask[n] || visited[n] {
                    break;
                }
                tx_end += 1;
            }
            let mut ty_end = ty + 1;
            'grow_y: while ty_end < rows {
                for cx in tx..tx_end {
                    let n = ty_end * cols + cx;
                    if !mask[n] || visited[n] {
                        break 'grow_y;
                    }
                }
                ty_end += 1;
            }
            let mut indices = Vec::with_capacity((tx_end - tx) * (ty_end - ty));
            for cy in ty..ty_end {
                for cx in tx..tx_end {
                    let n = cy * cols + cx;
                    visited[n] = true;
                    indices.push(n);
                }
            }
            let rx = (tx as u32) * REFINE_TILE_W;
            let ry = (ty as u32) * REFINE_TILE_H;
            let x1 = ((tx_end as u32) * REFINE_TILE_W).min(full_w);
            let y1 = ((ty_end as u32) * REFINE_TILE_H).min(full_h);
            if x1 > rx && y1 > ry {
                out.push((rx, ry, x1 - rx, y1 - ry, indices));
            }
        }
    }
    out
}

#[allow(dead_code)]
struct RefineTileGrid {
    width: u32,
    height: u32,
    cols: usize,
    rows: usize,
    seq: u64,
    tiles: Vec<RefineTileState>,
    tile_gens: Arc<Vec<AtomicU64>>,
}

#[allow(dead_code)]
impl RefineTileGrid {
    fn new(width: u32, height: u32, now: Instant) -> Self {
        let cols = width.div_ceil(REFINE_TILE_W).max(1) as usize;
        let rows = height.div_ceil(REFINE_TILE_H).max(1) as usize;
        let count = cols * rows;
        let mut gens = Vec::with_capacity(count);
        for _ in 0..count {
            gens.push(AtomicU64::new(0));
        }
        Self {
            width,
            height,
            cols,
            rows,
            seq: 0,
            tiles: vec![RefineTileState::new(now); count],
            tile_gens: Arc::new(gens),
        }
    }

    fn seq(&self) -> u64 {
        self.seq
    }

    fn tile_gens(&self) -> Arc<Vec<AtomicU64>> {
        Arc::clone(&self.tile_gens)
    }

    fn tile_rect(&self, tx: usize, ty: usize) -> (u32, u32, u32, u32) {
        let rx = (tx as u32) * REFINE_TILE_W;
        let ry = (ty as u32) * REFINE_TILE_H;
        let rw = REFINE_TILE_W.min(self.width.saturating_sub(rx));
        let rh = REFINE_TILE_H.min(self.height.saturating_sub(ry));
        (rx, ry, rw, rh)
    }

    fn has_refined_tiles(&self) -> bool {
        self.tiles.iter().any(|t| t.refined)
    }

    fn has_pending_ready(&self, now: Instant) -> bool {
        for tile in &self.tiles {
            if (!tile.hash_valid && !tile.pending_verify)
                || tile.refined
                || tile.in_flight_seq >= tile.dirty_seq
            {
                continue;
            }
            if now < tile.cooldown_until {
                continue;
            }
            let is_periodic = tile.recent_dirty_count >= 2
                && now.saturating_duration_since(tile.recent_window_start)
                    <= REFINE_PERIODIC_WINDOW;
            let settle = if is_periodic {
                REFINE_SETTLE_PERIODIC
            } else {
                REFINE_SETTLE_FAST
            };
            if now.saturating_duration_since(tile.last_dirty_at) >= settle {
                return true;
            }
        }
        false
    }

    /// Marks tiles overlapping `dirty_rects` (or the entire frame when `None`) dirty using ONLY
    /// compositor metadata — zero pixel reads / zero GPU surface locks. Immediately clears any
    /// overlapping refined tiles so stale 4:4:4 overlays vanish within one frame, deferring
    /// pixel readback until tiles settle (`has_pending_ready`).
    fn mark_dirty_metadata(
        &mut self,
        dirty_rects: Option<&[[u32; 4]]>,
        now: Instant,
    ) -> RefineClearAction {
        let count = self.tiles.len();
        let mut scan_mask = vec![false; count];
        match dirty_rects {
            Some(rects) if !rects.is_empty() => {
                for &[x, y, rw, rh] in rects {
                    if rw == 0 || rh == 0 {
                        continue;
                    }
                    let tx0 = (x / REFINE_TILE_W) as usize;
                    let ty0 = (y / REFINE_TILE_H) as usize;
                    let tx1 = (x.saturating_add(rw).saturating_sub(1) / REFINE_TILE_W) as usize;
                    let ty1 = (y.saturating_add(rh).saturating_sub(1) / REFINE_TILE_H) as usize;
                    for ty in ty0..=ty1.min(self.rows - 1) {
                        for tx in tx0..=tx1.min(self.cols - 1) {
                            scan_mask[ty * self.cols + tx] = true;
                        }
                    }
                }
            }
            _ => {
                scan_mask.fill(true);
            }
        }

        let mut cleared_mask = vec![false; count];
        let mut cleared_count = 0usize;
        let mut next_seq: Option<u64> = None;

        for (idx, dirty) in scan_mask.iter().copied().enumerate() {
            if !dirty {
                continue;
            }
            let seq = *next_seq.get_or_insert_with(|| {
                self.seq = self.seq.saturating_add(1);
                self.seq
            });
            let tile = &mut self.tiles[idx];
            tile.pending_verify = true;
            tile.dirty_seq = seq;
            tile.last_dirty_at = now;
            self.tile_gens[idx].store(seq, Ordering::Release);
            if now.saturating_duration_since(tile.recent_window_start) > REFINE_PERIODIC_WINDOW {
                tile.recent_window_start = now;
                tile.recent_dirty_count = 1;
            } else {
                tile.recent_dirty_count = tile.recent_dirty_count.saturating_add(1);
            }
            if tile.refined {
                tile.refined = false;
                cleared_mask[idx] = true;
                cleared_count += 1;
                if now.saturating_duration_since(tile.refined_at) < Duration::from_millis(2200) {
                    tile.cooldown_until = now + REFINE_FLIP_COOLDOWN;
                }
            }
        }

        if cleared_count == 0 {
            return RefineClearAction::None;
        }
        let seq = next_seq.unwrap_or(self.seq);
        if cleared_count * 5 >= count * 4 {
            for t in &mut self.tiles {
                t.refined = false;
            }
            return RefineClearAction::All(seq);
        }
        let merged = merge_tile_mask_to_rects(
            &cleared_mask,
            self.cols,
            self.rows,
            self.width,
            self.height,
        );
        let rects = merged
            .into_iter()
            .map(|(rx, ry, rw, rh, _)| [rx, ry, rw, rh])
            .collect();
        RefineClearAction::Rects(seq, rects)
    }

    fn update_from_bgra(
        &mut self,
        bgra: &[u8],
        full_w: u32,
        full_h: u32,
        dirty_rects: Option<&[[u32; 4]]>,
        now: Instant,
    ) -> RefineClearAction {
        self.update_from_bgra_strided(bgra, (full_w as usize) * 4, full_w, full_h, dirty_rects, now)
    }

    fn update_from_bgra_strided(
        &mut self,
        bgra: &[u8],
        row_bytes: usize,
        full_w: u32,
        full_h: u32,
        dirty_rects: Option<&[[u32; 4]]>,
        now: Instant,
    ) -> RefineClearAction {
        let min_row_bytes = (full_w as usize).saturating_mul(4);
        let expected = row_bytes.saturating_mul(full_h as usize);
        if full_w != self.width
            || full_h != self.height
            || min_row_bytes == 0
            || row_bytes < min_row_bytes
            || expected == 0
            || bgra.len() < expected
        {
            return RefineClearAction::None;
        }
        let count = self.tiles.len();
        let mut scan_mask = vec![false; count];
        match dirty_rects {
            Some(rects) if !rects.is_empty() => {
                for &[x, y, rw, rh] in rects {
                    if rw == 0 || rh == 0 {
                        continue;
                    }
                    let tx0 = (x / REFINE_TILE_W) as usize;
                    let ty0 = (y / REFINE_TILE_H) as usize;
                    let tx1 = (x.saturating_add(rw).saturating_sub(1) / REFINE_TILE_W) as usize;
                    let ty1 = (y.saturating_add(rh).saturating_sub(1) / REFINE_TILE_H) as usize;
                    for ty in ty0..=ty1.min(self.rows - 1) {
                        for tx in tx0..=tx1.min(self.cols - 1) {
                            scan_mask[ty * self.cols + tx] = true;
                        }
                    }
                }
            }
            _ => {
                scan_mask.fill(true);
            }
        }

        let mut cleared_mask = vec![false; count];
        let mut cleared_count = 0usize;
        let mut next_seq: Option<u64> = None;

        for ty in 0..self.rows {
            for tx in 0..self.cols {
                let idx = ty * self.cols + tx;
                if !scan_mask[idx] {
                    continue;
                }
                let (rx, ry, rw, rh) = self.tile_rect(tx, ty);
                if rw == 0 || rh == 0 {
                    continue;
                }
                let h = hash_bgra_tile_strided(bgra, row_bytes, rx, ry, rw, rh);
                let tile = &mut self.tiles[idx];
                if !tile.hash_valid || tile.hash != h {
                    let seq = *next_seq.get_or_insert_with(|| {
                        self.seq = self.seq.saturating_add(1);
                        self.seq
                    });
                    tile.hash = h;
                    tile.hash_valid = true;
                    tile.dirty_seq = seq;
                    tile.last_dirty_at = now;
                    self.tile_gens[idx].store(seq, Ordering::Release);
                    if now.saturating_duration_since(tile.recent_window_start)
                        > REFINE_PERIODIC_WINDOW
                    {
                        tile.recent_window_start = now;
                        tile.recent_dirty_count = 1;
                    } else {
                        tile.recent_dirty_count = tile.recent_dirty_count.saturating_add(1);
                    }
                    if tile.refined {
                        tile.refined = false;
                        cleared_mask[idx] = true;
                        cleared_count += 1;
                        if now.saturating_duration_since(tile.refined_at)
                            < Duration::from_millis(2200)
                        {
                            tile.cooldown_until = now + REFINE_FLIP_COOLDOWN;
                        }
                    }
                }
            }
        }

        if cleared_count == 0 {
            return RefineClearAction::None;
        }
        let seq = next_seq.unwrap_or(self.seq);
        if cleared_count * 5 >= count * 4 {
            for t in &mut self.tiles {
                t.refined = false;
            }
            return RefineClearAction::All(seq);
        }
        let merged = merge_tile_mask_to_rects(
            &cleared_mask,
            self.cols,
            self.rows,
            self.width,
            self.height,
        );
        let rects = merged
            .into_iter()
            .map(|(rx, ry, rw, rh, _)| [rx, ry, rw, rh])
            .collect();
        RefineClearAction::Rects(seq, rects)
    }

    fn collect_ready_jobs(
        &mut self,
        bgra: &[u8],
        full_w: u32,
        full_h: u32,
        now: Instant,
    ) -> Vec<RefineTileJob> {
        self.collect_ready_jobs_strided(bgra, (full_w as usize) * 4, full_w, full_h, now)
    }

    fn collect_ready_jobs_strided(
        &mut self,
        bgra: &[u8],
        row_bytes: usize,
        full_w: u32,
        full_h: u32,
        now: Instant,
    ) -> Vec<RefineTileJob> {
        let min_row_bytes = (full_w as usize).saturating_mul(4);
        let expected = row_bytes.saturating_mul(full_h as usize);
        if full_w != self.width
            || full_h != self.height
            || min_row_bytes == 0
            || row_bytes < min_row_bytes
            || expected == 0
            || bgra.len() < expected
        {
            return Vec::new();
        }
        let mut ready = vec![false; self.tiles.len()];
        let mut any_ready = false;
        for (idx, tile) in self.tiles.iter().enumerate() {
            if (!tile.hash_valid && !tile.pending_verify)
                || tile.refined
                || tile.in_flight_seq >= tile.dirty_seq
            {
                continue;
            }
            if now < tile.cooldown_until {
                continue;
            }
            let is_periodic = tile.recent_dirty_count >= 2
                && now.saturating_duration_since(tile.recent_window_start)
                    <= REFINE_PERIODIC_WINDOW;
            let settle = if is_periodic {
                REFINE_SETTLE_PERIODIC
            } else {
                REFINE_SETTLE_FAST
            };
            if now.saturating_duration_since(tile.last_dirty_at) >= settle {
                ready[idx] = true;
                any_ready = true;
            }
        }
        if !any_ready {
            return Vec::new();
        }
        let merged =
            merge_tile_mask_to_rects(&ready, self.cols, self.rows, self.width, self.height);
        let mut jobs = Vec::with_capacity(merged.len());
        let snap_seq = self.seq;
        for (rx, ry, rw, rh, indices) in merged {
            let mut expected_gens = Vec::with_capacity(indices.len());
            for idx in indices {
                let tile = &mut self.tiles[idx];
                tile.pending_verify = false;
                tile.refined = true;
                tile.in_flight_seq = tile.dirty_seq;
                tile.refined_at = now;
                expected_gens.push((idx, tile.dirty_seq));
            }
            let rect_bgra = extract_rect_bgra_strided(bgra, row_bytes, rx, ry, rw, rh);
            jobs.push(RefineTileJob {
                rx,
                ry,
                rw,
                rh,
                snapshot_seq: snap_seq,
                expected_gens,
                rect_bgra,
            });
        }
        jobs
    }

    fn requeue_aborted(&mut self, aborted: &[(usize, u64)]) {
        for &(idx, expected_seq) in aborted {
            if let Some(tile) = self.tiles.get_mut(idx) {
                if tile.dirty_seq == expected_seq && tile.in_flight_seq == expected_seq {
                    tile.refined = false;
                    tile.in_flight_seq = 0;
                    tile.pending_verify = true;
                }
            }
        }
    }

    fn reset_refined(&mut self) {
        self.seq = self.seq.saturating_add(1);
        for (idx, tile) in self.tiles.iter_mut().enumerate() {
            tile.refined = false;
            tile.in_flight_seq = 0;
            tile.hash_valid = false;
            tile.pending_verify = false;
            self.tile_gens[idx].store(self.seq, Ordering::Release);
        }
    }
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
    ctrl_tx: mpsc::Sender<ControlStreamPacket>,
    video_tx: VideoQueueTx,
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
                    let resolved_disp = shot.display.or_else(|| start.display.clone());
                    let backend = match resolved_disp.as_deref() {
                        Some(d)
                            if d.eq_ignore_ascii_case(
                                crate::isolated_win::ISOLATED_WIN_DISPLAY_NAME,
                            ) =>
                        {
                            "isolated_win".to_owned()
                        }
                        Some(d)
                            if d.eq_ignore_ascii_case(
                                crate::isolated_x11::ISOLATED_DISPLAY_NAME,
                            ) =>
                        {
                            "isolated_x11".to_owned()
                        }
                        _ => "jpeg-snapshot".to_owned(),
                    };
                    let meta = ControlStreamMeta {
                        codec: "jpeg".to_owned(),
                        width: shot.width,
                        height: shot.height,
                        screen_width: shot.screen_width,
                        screen_height: shot.screen_height,
                        display: resolved_disp,
                        display_id: if current_display_id > 0 {
                            Some(current_display_id)
                        } else {
                            start.display_id
                        },
                        backend,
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
                    if ctrl_tx.send(ControlStreamPacket::Meta(meta)).await.is_err() {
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
                    if video_tx.send_latest_image(ControlStreamPacket::Image(img)).is_err() {
                        break;
                    }
                }
            }
            Err(err) => {
                if ctrl_tx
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

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_h264(keyframe: bool, pts_us: u64) -> ControlStreamPacket {
        ControlStreamPacket::Video(H264VideoFrame {
            keyframe,
            keepalive: false,
            width: 1280,
            height: 720,
            pts_us,
            data: vec![0, 0, 0, 1, if keyframe { 0x65 } else { 0x41 }, pts_us as u8],
        })
    }

    #[tokio::test]
    async fn video_queue_drops_after_two_deltas_and_idr_flushes_stale_frames() {
        let (tx, mut rx) = video_queue_channel(2);
        assert!(tx.try_send_delta(mk_h264(false, 100)).is_ok());
        assert!(tx.try_send_delta(mk_h264(false, 200)).is_ok());
        assert_eq!(
            tx.try_send_delta(mk_h264(false, 300)),
            Err(VideoTrySendError::Full)
        );

        // Fresh IDR clears stale P-frames so viewer receives only the IDR immediately.
        assert!(tx.send_idr(mk_h264(true, 400)).is_ok());
        match rx.recv().await {
            Some(ControlStreamPacket::Video(v)) => {
                assert!(v.keyframe);
                assert_eq!(v.pts_us, 400);
            }
            other => panic!("expected IDR video frame, got {other:?}"),
        }

        // JPEG fallback replaces stale image (depth 1).
        let img1 = ControlStreamPacket::Image(ImageFallbackFrame {
            is_png: false,
            width: 640,
            height: 360,
            data: vec![1, 2, 3],
        });
        let img2 = ControlStreamPacket::Image(ImageFallbackFrame {
            is_png: false,
            width: 640,
            height: 360,
            data: vec![4, 5, 6],
        });
        assert!(tx.send_latest_image(img1).is_ok());
        assert!(tx.send_latest_image(img2).is_ok());
        match rx.recv().await {
            Some(ControlStreamPacket::Image(img)) => assert_eq!(img.data, vec![4, 5, 6]),
            other => panic!("expected latest image, got {other:?}"),
        }

        drop(tx);
        assert!(rx.recv().await.is_none());
    }

    #[test]
    fn frame_pacing_tracker_adapts_budget_and_enforces_backpressure() {
        let pacer = FramePacingTracker::new(true);
        assert_eq!(pacer.budget(60), 3);

        // Up to 3 frames in flight allowed before gating deltas.
        pacer.on_frame_sent(10_000);
        pacer.on_frame_sent(26_000);
        assert!(pacer.allow_delta(60));
        pacer.on_frame_sent(42_000);
        assert!(!pacer.allow_delta(60));
        // IDR still has headroom (<= budget + 1).
        assert!(pacer.allow_idr(60));

        // ACK clears all <= acked pts and unlocks deltas cleanly.
        pacer.on_ack(42_000);
        assert!(pacer.allow_delta(60));

        // High-RTT WAN simulation: sustains full 60fps BDP instead of prematurely clamping at 8.
        assert_eq!(budget_for_rtt(5.0, 60), 3);
        assert_eq!(budget_for_rtt(100.0, 60), 8);
        assert_eq!(budget_for_rtt(136.0, 60), 11);
        assert_eq!(budget_for_rtt(500.0, 60), 24);
        assert_eq!(budget_for_rtt(2.0, 30), 3);

        // Post-encode Android shell circuit breaker tolerates normal Wi-Fi jitter bursts
        // without dropping P-frames, only tripping on genuine multi-hundred-ms bloat.
        let mobile_pacer = FramePacingTracker::new(true);
        for i in 1..=20u64 {
            mobile_pacer.on_frame_sent(i * 16_666);
            assert!(
                mobile_pacer.allow_encoded_delta(60),
                "normal Wi-Fi burst frame {i} must not drop encoded P-frames"
            );
        }
        for i in 21..=24u64 {
            mobile_pacer.on_frame_sent(i * 16_666);
        }
        assert!(
            !mobile_pacer.allow_encoded_delta(60),
            "circuit breaker must trip once >= 24 frames pile up unacked"
        );
        mobile_pacer.on_ack(24 * 16_666);
        assert!(mobile_pacer.allow_encoded_delta(60));
    }

    #[test]
    fn effective_dpi_scale_percent_prevents_4k_scale_bleeding_onto_1080p_physical_monitor() {
        // 4K @ 150% requested against a 1080p physical monitor must NOT force 150% DPI.
        assert_eq!(
            effective_dpi_scale_percent(3840, 2160, 1920, 1080, Some(150), false),
            None
        );
        assert_eq!(
            effective_dpi_scale_percent(3840, 2160, 1920, 1080, Some(150), true),
            Some(100)
        );
        // 4K @ 200% requested against a 2K monitor scales proportionally to 125%.
        assert_eq!(
            effective_dpi_scale_percent(3840, 2160, 2560, 1440, Some(200), true),
            Some(125)
        );
        // Exact match (e.g. ZakoVDD 4K@150% or manual 1080p DPI preset) applies requested scale.
        assert_eq!(
            effective_dpi_scale_percent(3840, 2160, 3840, 2160, Some(150), true),
            Some(150)
        );
        assert_eq!(
            effective_dpi_scale_percent(1920, 1080, 1920, 1080, Some(125), true),
            Some(125)
        );
    }

    #[cfg(all(feature = "desktop-host", any(target_os = "linux", windows)))]
    #[test]
    fn noop_resize_and_reopen_guards_prevent_encoder_thrash() {
        assert!(is_noop_resize_request(1920, 1080, 1920, 1080, Some(150), Some(150)));
        assert!(is_noop_resize_request(1920, 1080, 1920, 1080, Some(150), None));
        assert!(!is_noop_resize_request(1920, 1080, 1920, 1080, Some(150), Some(100)));
        assert!(!is_noop_resize_request(1920, 1080, 2560, 1440, Some(150), Some(150)));

        assert!(!should_reopen_after_resize("DP-5", "DP-5", 1920, 1080, 1920, 1080));
        assert!(should_reopen_after_resize("DP-5", "DP-5", 1920, 1080, 1440, 810));
        assert!(should_reopen_after_resize("DP-5", "DP-6", 1920, 1080, 1920, 1080));
    }

    #[cfg(all(feature = "desktop-host", target_os = "linux"))]
    #[test]
    fn pick_awakened_physical_display_ignores_virtual_and_drm_fallback() {
        let only_virtual_and_drm = vec![
            capture::CaptureDisplay {
                name: "DP-8".into(),
                description: "MicroDisplay Corporation - MoraDesk VDD - DP-8".into(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                hz: Some(60),
                primary: true,
            },
            capture::CaptureDisplay {
                name: "DP-1".into(),
                description: "DRM/KMS (card1-DP-1)".into(),
                x: 0,
                y: 0,
                width: 3840,
                height: 2160,
                hz: Some(60),
                primary: false,
            },
        ];
        assert_eq!(pick_awakened_physical_display(&only_virtual_and_drm), None);

        let mixed = vec![
            capture::CaptureDisplay {
                name: "DP-8".into(),
                description: "MicroDisplay Corporation - MoraDesk VDD - DP-8".into(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                hz: Some(60),
                primary: true,
            },
            capture::CaptureDisplay {
                name: "HDMI-A-1".into(),
                description: "Guangxi 27C1U".into(),
                x: 2560,
                y: 0,
                width: 3840,
                height: 2160,
                hz: Some(60),
                primary: false,
            },
            capture::CaptureDisplay {
                name: "DP-1".into(),
                description: "Technical Concepts Ltd R27U91".into(),
                x: 0,
                y: 0,
                width: 3840,
                height: 2160,
                hz: Some(144),
                primary: false,
            },
        ];
        assert_eq!(
            pick_awakened_physical_display(&mixed).as_deref(),
            Some("DP-1")
        );
    }

    #[test]
    fn refine_tile_grid_isolates_periodic_widgets_and_merges_static_regions() {
        let w = 1920u32;
        let h = 1080u32;
        let mut frame = vec![0x20u8; (w * h * 4) as usize];
        let t0 = Instant::now();
        let mut grid = RefineTileGrid::new(w, h, t0);

        // Initial desktop populate: all 12x9 tiles hash fresh, none refined yet -> no clear event.
        assert_eq!(
            grid.update_from_bgra(&frame, w, h, None, t0),
            RefineClearAction::None
        );

        // Simulate 500ms floating speed-ball ticking in top-right tile (col 11, row 0) BEFORE first
        // fast settle (e.g., at +200ms) -> marks that tile periodic (recent_dirty_count >= 2).
        frame[(11 * 160) * 4] = 0xAA;
        let t1 = t0 + Duration::from_millis(200);
        assert_eq!(
            grid.update_from_bgra(&frame, w, h, Some(&[[1760, 0, 160, 120]]), t1),
            RefineClearAction::None
        );

        // At +400ms: all 107 static tiles settled (>=360ms), while tile (11,0) is periodic and only
        // 200ms old -> static tiles collapse into exactly 2 clean merged rectangles!
        let jobs = grid.collect_ready_jobs(&frame, w, h, t0 + Duration::from_millis(400));
        assert_eq!(jobs.len(), 2, "expected 2 merged rects around top-right widget");
        let covered_px: u64 = jobs.iter().map(|j| u64::from(j.rw) * u64::from(j.rh)).sum();
        assert_eq!(
            covered_px,
            u64::from(w) * u64::from(h) - u64::from(REFINE_TILE_W) * u64::from(REFINE_TILE_H)
        );

        // Next 500ms tick of the speed-ball in tile (11,0): tile is already unrefined -> ZERO
        // refine_clear events emitted (zero shimmer / zero overhead)!
        frame[(11 * 160) * 4] = 0xBB;
        let t2 = t0 + Duration::from_millis(700);
        assert_eq!(
            grid.update_from_bgra(&frame, w, h, Some(&[[1760, 0, 160, 120]]), t2),
            RefineClearAction::None
        );

        // Even if DWM reports a full-screen dirty rect (`None`), only the single modified tile in
        // col 2, row 3 triggers a targeted refine_clear — all other 106 refined tiles stay locked!
        let px_off = ((3 * 120 + 5) * w as usize + (2 * 160 + 5)) * 4;
        frame[px_off] = 0xFF;
        let t3 = t0 + Duration::from_millis(900);
        match grid.update_from_bgra(&frame, w, h, None, t3) {
            RefineClearAction::Rects(_, rects) => {
                assert_eq!(rects, vec![[320, 360, 160, 120]]);
            }
            other => panic!("expected single tile clear, got {other:?}"),
        }
    }

    #[test]
    fn refine_tile_grid_handles_padded_cvpixelbuffer_stride() {
        let w = 320u32;
        let h = 240u32;
        let stride = (w as usize) * 4 + 64; // 64-byte IOSurface row padding
        let mut padded = vec![0x33u8; stride * (h as usize)];
        // Fill padding bytes with changing garbage to prove they never affect tile hashes or extracted pixels.
        for row in 0..(h as usize) {
            for p in ((w as usize) * 4)..stride {
                padded[row * stride + p] = ((row + p) & 0xff) as u8;
            }
        }
        let t0 = Instant::now();
        let mut grid = RefineTileGrid::new(w, h, t0);
        assert!(!grid.has_refined_tiles());
        assert_eq!(
            grid.update_from_bgra_strided(&padded, stride, w, h, None, t0),
            RefineClearAction::None
        );
        assert!(!grid.has_pending_ready(t0 + Duration::from_millis(100)));
        assert!(grid.has_pending_ready(t0 + Duration::from_millis(400)));
        let jobs = grid.collect_ready_jobs_strided(&padded, stride, w, h, t0 + Duration::from_millis(400));
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].rect_bgra.len(), (w * h * 4) as usize);
        assert!(jobs[0].rect_bgra.iter().all(|&b| b == 0x33));
        assert!(grid.has_refined_tiles());

        // Mutate only padding bytes -> must NOT invalidate any refined tile.
        padded[(w as usize) * 4 + 7] ^= 0xff;
        assert_eq!(
            grid.update_from_bgra_strided(&padded, stride, w, h, None, t0 + Duration::from_millis(500)),
            RefineClearAction::None
        );
    }

    #[test]
    fn refine_tile_grid_metadata_invalidation_clears_without_pixel_read_and_collects_after_settle() {
        let w = 320u32;
        let h = 240u32;
        let stride = (w as usize) * 4;
        let frame = vec![0x42u8; stride * (h as usize)];
        let t0 = Instant::now();
        let mut grid = RefineTileGrid::new(w, h, t0);

        // Initial full-frame dirty metadata (no pixel buffer needed yet).
        assert_eq!(grid.mark_dirty_metadata(None, t0), RefineClearAction::None);
        assert!(!grid.has_pending_ready(t0 + Duration::from_millis(100)));
        assert!(grid.has_pending_ready(t0 + Duration::from_millis(400)));

        // Single pixel lock after settle emits 1 merged rect covering all 2x2 tiles.
        let jobs = grid.collect_ready_jobs_strided(&frame, stride, w, h, t0 + Duration::from_millis(400));
        assert_eq!(jobs.len(), 1);
        assert!(grid.has_refined_tiles());
        assert!(!grid.has_pending_ready(t0 + Duration::from_millis(500)));

        // Localized dirty rect immediately clears ONLY the touched tile without reading pixels.
        match grid.mark_dirty_metadata(Some(&[[0, 0, 100, 80]]), t0 + Duration::from_millis(500)) {
            RefineClearAction::Rects(_, rects) => assert_eq!(rects, vec![[0, 0, 160, 120]]),
            other => panic!("expected single tile clear, got {other:?}"),
        }
        // Subsequent motion frames in the same tile emit NO duplicate clear events and wait to settle.
        assert_eq!(
            grid.mark_dirty_metadata(Some(&[[0, 0, 100, 80]]), t0 + Duration::from_millis(520)),
            RefineClearAction::None
        );
        assert!(!grid.has_pending_ready(t0 + Duration::from_millis(650)));
        // After periodic settle, ONLY the single touched tile is collected.
        let jobs2 = grid.collect_ready_jobs_strided(&frame, stride, w, h, t0 + Duration::from_millis(2000));
        assert_eq!(jobs2.len(), 1);
        assert_eq!((jobs2[0].rx, jobs2[0].ry, jobs2[0].rw, jobs2[0].rh), (0, 0, 160, 120));
    }

    #[tokio::test]
    async fn video_queue_prioritizes_h264_over_refine_side_queue() {
        let (tx, mut rx) = video_queue_channel(2);
        let patch = LosslessRefineFrame::tile_patch(1920, 1080, 7, 0, 0, 160, 120, &[1, 2, 3]);
        assert!(tx
            .try_send_refine(ControlStreamPacket::Refine(patch.clone()))
            .is_ok());
        assert!(tx.try_send_delta(mk_h264(false, 500)).is_ok());

        // Live H.264 delta MUST dequeue ahead of background refine patch!
        match rx.recv().await {
            Some(ControlStreamPacket::Video(v)) => assert_eq!(v.pts_us, 500),
            other => panic!("expected H.264 before refine, got {other:?}"),
        }
        match rx.recv().await {
            Some(ControlStreamPacket::Refine(r)) => assert_eq!(r.pts_us, 7),
            other => panic!("expected refine patch second, got {other:?}"),
        }
    }
}
