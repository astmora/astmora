//! Lightweight cross-platform desktop system audio loopback capture (`24kHz Stereo PCM16LE`).
//!
//! - Zero overhead when `audio_enabled == false` (sleeps on `Notify`).
//! - Linux: spawns `parec` (PulseAudio / PipeWire-Pulse `@DEFAULT_MONITOR@`) or `pw-record`
//!   only while a remote viewer actively enables audio, emitting 20ms (1920-byte) PCM chunks
//!   straight into `ControlStreamPacket::Audio(AudioPcmFrame)`.
//! - Windows (`desktop-host`): runs `winmedia::capture_render_loopback` (WASAPI Process Loopback
//!   with default render endpoint fallback — works even on headless hosts with no physical speaker),
//!   box-downsampling 48kHz stereo PCM16LE to 24kHz stereo 20ms chunks!

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{mpsc, Notify};

use crate::proto::{AudioPcmFrame, AUDIO_CODEC_PCM16LE};
use crate::stream_engine::ControlStreamPacket;

const AUDIO_SAMPLE_RATE: u32 = 24_000;
const AUDIO_CHANNELS: u8 = 2;
/// 20ms at 24kHz stereo 16-bit PCM = 480 frames * 4 bytes = 1920 bytes.
const CHUNK_BYTES: usize = 1920;

fn now_pts_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// 2:1 box-filter downsample from 48kHz stereo PCM16LE to 24kHz stereo PCM16LE.
#[cfg_attr(not(all(windows, feature = "desktop-host")), allow(dead_code))]
fn downsample_48k_to_24k_stereo(src: &[u8], out: &mut Vec<u8>) {
    let pairs = src.len() / 8; // 2 stereo frames = 8 bytes
    out.reserve(pairs * 4);
    for i in 0..pairs {
        let o = i * 8;
        let l0 = i16::from_le_bytes([src[o], src[o + 1]]) as i32;
        let r0 = i16::from_le_bytes([src[o + 2], src[o + 3]]) as i32;
        let l1 = i16::from_le_bytes([src[o + 4], src[o + 5]]) as i32;
        let r1 = i16::from_le_bytes([src[o + 6], src[o + 7]]) as i32;
        let l = ((l0 + l1) >> 1) as i16;
        let r = ((r0 + r1) >> 1) as i16;
        out.extend_from_slice(&l.to_le_bytes());
        out.extend_from_slice(&r.to_le_bytes());
    }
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
            #[cfg(not(any(target_os = "linux", all(windows, feature = "desktop-host"))))]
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
            downsample_48k_to_24k_stereo(pcm48, &mut accum);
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
            "--rate=24000",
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
                "24000",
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
    fn downsample_48k_to_24k_stereo_averages_adjacent_frames() {
        let mut src = Vec::new();
        // Frame 0: L=1000, R=-1000; Frame 1: L=3000, R=-3000 -> Avg: L=2000, R=-2000
        src.extend_from_slice(&1000i16.to_le_bytes());
        src.extend_from_slice(&(-1000i16).to_le_bytes());
        src.extend_from_slice(&3000i16.to_le_bytes());
        src.extend_from_slice(&(-3000i16).to_le_bytes());
        let mut out = Vec::new();
        downsample_48k_to_24k_stereo(&src, &mut out);
        assert_eq!(out.len(), 4);
        assert_eq!(i16::from_le_bytes([out[0], out[1]]), 2000);
        assert_eq!(i16::from_le_bytes([out[2], out[3]]), -2000);
    }
}
