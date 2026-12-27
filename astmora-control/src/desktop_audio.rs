//! Lightweight cross-platform desktop system audio loopback capture (`48kHz Stereo PCM16LE`).
//!
//! - Zero overhead when `audio_enabled == false` (sleeps on `Notify`).
//! - Linux: spawns `parec` (PulseAudio / PipeWire-Pulse `@DEFAULT_MONITOR@`) or `pw-record`
//!   only while a remote viewer actively enables audio, emitting 20ms (3840-byte) 48kHz stereo PCM
//!   chunks straight into `ControlStreamPacket::Audio(AudioPcmFrame)`.
//! - Windows (`desktop-host`): runs `winmedia::capture_render_loopback` (WASAPI Process Loopback
//!   with default render endpoint fallback — works even on headless hosts with no physical speaker),
//!   forwarding native 48kHz stereo PCM16LE 20ms chunks with zero resampling loss.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{mpsc, Notify};

use crate::proto::{AudioPcmFrame, AUDIO_CODEC_PCM16LE};
use crate::stream_engine::ControlStreamPacket;

const AUDIO_SAMPLE_RATE: u32 = 48_000;
const AUDIO_CHANNELS: u8 = 2;
/// 20ms at 48kHz stereo 16-bit PCM = 960 frames * 4 bytes = 3840 bytes.
const CHUNK_BYTES: usize = 3840;

fn now_pts_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

pub(crate) fn spawn_desktop_audio_loop(
    tx: mpsc::Sender<ControlStreamPacket>,
    stop: Arc<AtomicBool>,
    audio_enabled: Arc<AtomicBool>,
    reconfig_notify: Arc<Notify>,
) {
    tokio::spawn(async move {
        loop {
            if stop.load(Ordering::Acquire) || tx.is_closed() {
                break;
            }
            if !audio_enabled.load(Ordering::Acquire) {
                tokio::select! {
                    _ = reconfig_notify.notified() => continue,
                    _ = tokio::time::sleep(Duration::from_millis(250)) => continue,
                }
            }
            #[cfg(target_os = "linux")]
            {
                run_linux_loopback_session(&tx, &stop, &audio_enabled, &reconfig_notify).await;
            }
            #[cfg(all(windows, feature = "desktop-host"))]
            {
                run_windows_loopback_session(&tx, &stop, &audio_enabled, &reconfig_notify).await;
            }
            #[cfg(all(target_os = "macos", feature = "desktop-host"))]
            {
                run_macos_loopback_session(&tx, &stop, &audio_enabled, &reconfig_notify).await;
            }
            #[cfg(not(any(
                target_os = "linux",
                all(windows, feature = "desktop-host"),
                all(target_os = "macos", feature = "desktop-host")
            )))]
            {
                tokio::select! {
                    _ = reconfig_notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                }
            }
        }
    });
}

#[cfg(all(windows, feature = "desktop-host"))]
async fn run_windows_loopback_session(
    tx: &mpsc::Sender<ControlStreamPacket>,
    stop: &Arc<AtomicBool>,
    audio_enabled: &Arc<AtomicBool>,
    reconfig_notify: &Arc<Notify>,
) {
    let session_stop = Arc::new(AtomicBool::new(false));
    let worker_stop = session_stop.clone();
    let worker_tx = tx.clone();

    let mut worker = tokio::task::spawn_blocking(move || {
        let mut accum = Vec::<u8>::with_capacity(CHUNK_BYTES * 2);
        let mut on_ready = || {};
        let _ = winmedia::capture_render_loopback(&worker_stop, &mut on_ready, |pkt| {
            if worker_stop.load(Ordering::Acquire) || worker_tx.is_closed() {
                return false;
            }
            if pkt.len() <= wire::audio::AUDIO_HEADER_LEN {
                return true;
            }
            let pcm48 = &pkt[wire::audio::AUDIO_HEADER_LEN..];
            let aligned = pcm48.len() - (pcm48.len() % 4);
            if aligned > 0 {
                accum.extend_from_slice(&pcm48[..aligned]);
            }
            while accum.len() >= CHUNK_BYTES {
                let chunk: Vec<u8> = accum.drain(..CHUNK_BYTES).collect();
                let frame = AudioPcmFrame {
                    codec: AUDIO_CODEC_PCM16LE,
                    channels: AUDIO_CHANNELS,
                    sample_rate: AUDIO_SAMPLE_RATE,
                    pts_us: now_pts_us(),
                    data: chunk,
                };
                match worker_tx.try_send(ControlStreamPacket::Audio(frame)) {
                    Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                    Err(mpsc::error::TrySendError::Closed(_)) => return false,
                }
            }
            true
        });
    });

    loop {
        if stop.load(Ordering::Acquire) || !audio_enabled.load(Ordering::Acquire) || tx.is_closed() {
            session_stop.store(true, Ordering::Release);
            let _ = worker.await;
            return;
        }
        tokio::select! {
            biased;
            _ = &mut worker => {
                // Capture thread exited (device switch or transient WASAPI error); brief backoff.
                tokio::select! {
                    _ = reconfig_notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(600)) => {}
                }
                return;
            }
            _ = reconfig_notify.notified() => {}
            _ = tokio::time::sleep(Duration::from_millis(120)) => {}
        }
    }
}

#[cfg(all(target_os = "macos", feature = "desktop-host"))]
async fn run_macos_loopback_session(
    tx: &mpsc::Sender<ControlStreamPacket>,
    stop: &Arc<AtomicBool>,
    audio_enabled: &Arc<AtomicBool>,
    reconfig_notify: &Arc<Notify>,
) {
    let session_stop = Arc::new(AtomicBool::new(false));
    let worker_stop = session_stop.clone();
    let worker_tx = tx.clone();

    let mut worker = tokio::task::spawn_blocking(move || {
        let mut accum = Vec::<u8>::with_capacity(CHUNK_BYTES * 2);
        let _ = macmedia::capture_system_audio_loopback(&worker_stop, |pcm48| {
            if worker_stop.load(Ordering::Acquire) || worker_tx.is_closed() {
                return false;
            }
            let aligned = pcm48.len() - (pcm48.len() % 4);
            if aligned > 0 {
                accum.extend_from_slice(&pcm48[..aligned]);
            }
            while accum.len() >= CHUNK_BYTES {
                let chunk: Vec<u8> = accum.drain(..CHUNK_BYTES).collect();
                let frame = AudioPcmFrame {
                    codec: AUDIO_CODEC_PCM16LE,
                    channels: AUDIO_CHANNELS,
                    sample_rate: AUDIO_SAMPLE_RATE,
                    pts_us: now_pts_us(),
                    data: chunk,
                };
                match worker_tx.try_send(ControlStreamPacket::Audio(frame)) {
                    Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                    Err(mpsc::error::TrySendError::Closed(_)) => return false,
                }
            }
            true
        });
    });

    loop {
        if stop.load(Ordering::Acquire) || !audio_enabled.load(Ordering::Acquire) || tx.is_closed() {
            session_stop.store(true, Ordering::Release);
            let _ = worker.await;
            return;
        }
        tokio::select! {
            biased;
            _ = &mut worker => {
                tokio::select! {
                    _ = reconfig_notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(600)) => {}
                }
                return;
            }
            _ = reconfig_notify.notified() => {}
            _ = tokio::time::sleep(Duration::from_millis(120)) => {}
        }
    }
}

#[cfg(target_os = "linux")]
async fn run_linux_loopback_session(
    tx: &mpsc::Sender<ControlStreamPacket>,
    stop: &Arc<AtomicBool>,
    audio_enabled: &Arc<AtomicBool>,
    reconfig_notify: &Arc<Notify>,
) {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;
    use tokio::process::Command;

    let mut child = match Command::new("parec")
        .args([
            "--raw",
            "--format=s16le",
            "--rate=48000",
            "--channels=2",
            "--latency-msec=20",
            "-d",
            "@DEFAULT_MONITOR@",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(_) => match Command::new("pw-record")
            .args([
                "--format",
                "s16",
                "--rate",
                "48000",
                "--channels",
                "2",
                "--target",
                "@DEFAULT_AUDIO_SINK@",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(c) => c,
            Err(_) => {
                tokio::select! {
                    _ = reconfig_notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
                return;
            }
        },
    };

    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill().await;
        return;
    };

    let mut buf = vec![0u8; CHUNK_BYTES];
    loop {
        if stop.load(Ordering::Acquire) || !audio_enabled.load(Ordering::Acquire) || tx.is_closed() {
            break;
        }
        let read_res = tokio::select! {
            biased;
            _ = reconfig_notify.notified() => {
                if stop.load(Ordering::Acquire) || !audio_enabled.load(Ordering::Acquire) {
                    break;
                }
                continue;
            }
            r = stdout.read_exact(&mut buf) => r,
        };
        match read_res {
            Ok(_) => {
                let frame = AudioPcmFrame {
                    codec: AUDIO_CODEC_PCM16LE,
                    channels: AUDIO_CHANNELS,
                    sample_rate: AUDIO_SAMPLE_RATE,
                    pts_us: now_pts_us(),
                    data: buf.clone(),
                };
                match tx.try_send(ControlStreamPacket::Audio(frame)) {
                    Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                    Err(mpsc::error::TrySendError::Closed(_)) => break,
                }
            }
            Err(_) => break,
        }
    }
    let _ = child.kill().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_audio_chunk_matches_20ms_48khz_stereo_pcm16le() {
        assert_eq!(AUDIO_SAMPLE_RATE, 48_000);
        assert_eq!(AUDIO_CHANNELS, 2);
        // 48,000 samples/sec * 0.02s * 2 channels * 2 bytes/sample = 3840 bytes.
        assert_eq!(CHUNK_BYTES, 3840);
    }
}
