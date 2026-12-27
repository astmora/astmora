//! Zero-latency musical cute-robot micro-vocalization synthesizer (Astro Bot / WALL-E / EVE style).
//!
//! Synthesizes silky FM-warmed harmonic glissando chirps directly into 24 kHz mono s16le PCM16
//! and plays them asynchronously via `paplay` (or `pw-cat` fallback) on a single lightweight
//! worker thread — zero external audio files, zero UI blocking, automatic rapid-event debounce,
//! and distinct pitch profiles for Boy ("小墨") vs Girl ("小柠").

use std::{
    f64::consts::PI,
    io::Write,
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

const SAMPLE_RATE: u32 = 24_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RobotSfxKind {
    /// Cheerful rising double chirp when poked / happy smile `^ ^` ("bi-bo♪")
    Greet,
    /// Bright ascending sparkle when starting to listen / wake ("ding-li♪")
    Listen,
    /// Gentle inquisitive two-step hum when pondering ("mm-du?")
    Thinking,
    /// Ultra-crisp subtle electronic tap when AI Operator clicks a button ("da♪")
    Click,
    /// Tiny crystalline 3-tick flurry when AI Operator types ("ta-ta-ta♪")
    Type,
    /// Warm joyful three-note resolution chord on task completion ("du-li-ding♪")
    Done,
    /// Soft descending gentle coo when entering sleep / stop ("wu-lu...")
    Sleep,
}

#[derive(Clone, Copy)]
struct ChirpNote {
    start_s: f64,
    dur_s: f64,
    f0_hz: f64,
    f1_hz: f64,
    gain: f64,
}

fn notes_for(kind: RobotSfxKind, is_girl: bool) -> &'static [ChirpNote] {
    // Girl persona sings +4 semitones higher (~1.26x) for bright, sparkling cute tone;
    // Boy persona sits in a warm, clear, friendly mid-high register (1.0x).
    if is_girl {
        match kind {
            RobotSfxKind::Greet => &[
                ChirpNote { start_s: 0.00, dur_s: 0.075, f0_hz: 740.0, f1_hz: 988.0, gain: 0.22 },
                ChirpNote { start_s: 0.068, dur_s: 0.115, f0_hz: 988.0, f1_hz: 1318.0, gain: 0.24 },
            ],
            RobotSfxKind::Listen => &[
                ChirpNote { start_s: 0.00, dur_s: 0.065, f0_hz: 660.0, f1_hz: 880.0, gain: 0.18 },
                ChirpNote { start_s: 0.055, dur_s: 0.095, f0_hz: 988.0, f1_hz: 1245.0, gain: 0.22 },
            ],
            RobotSfxKind::Thinking => &[
                ChirpNote { start_s: 0.00, dur_s: 0.065, f0_hz: 698.0, f1_hz: 784.0, gain: 0.14 },
                ChirpNote { start_s: 0.075, dur_s: 0.085, f0_hz: 784.0, f1_hz: 932.0, gain: 0.15 },
            ],
            RobotSfxKind::Click => &[
                ChirpNote { start_s: 0.00, dur_s: 0.052, f0_hz: 920.0, f1_hz: 1280.0, gain: 0.13 },
            ],
            RobotSfxKind::Type => &[
                ChirpNote { start_s: 0.00, dur_s: 0.032, f0_hz: 980.0, f1_hz: 1120.0, gain: 0.10 },
                ChirpNote { start_s: 0.038, dur_s: 0.032, f0_hz: 1120.0, f1_hz: 1280.0, gain: 0.10 },
                ChirpNote { start_s: 0.076, dur_s: 0.036, f0_hz: 1040.0, f1_hz: 1360.0, gain: 0.11 },
            ],
            RobotSfxKind::Done => &[
                ChirpNote { start_s: 0.00, dur_s: 0.065, f0_hz: 784.0, f1_hz: 880.0, gain: 0.18 },
                ChirpNote { start_s: 0.06, dur_s: 0.065, f0_hz: 988.0, f1_hz: 1046.0, gain: 0.19 },
                ChirpNote { start_s: 0.12, dur_s: 0.125, f0_hz: 1175.0, f1_hz: 1397.0, gain: 0.22 },
            ],
            RobotSfxKind::Sleep => &[
                ChirpNote { start_s: 0.00, dur_s: 0.095, f0_hz: 880.0, f1_hz: 698.0, gain: 0.16 },
                ChirpNote { start_s: 0.09, dur_s: 0.135, f0_hz: 659.0, f1_hz: 494.0, gain: 0.15 },
            ],
        }
    } else {
        match kind {
            RobotSfxKind::Greet => &[
                ChirpNote { start_s: 0.00, dur_s: 0.075, f0_hz: 587.0, f1_hz: 784.0, gain: 0.22 },
                ChirpNote { start_s: 0.068, dur_s: 0.115, f0_hz: 784.0, f1_hz: 1046.0, gain: 0.24 },
            ],
            RobotSfxKind::Listen => &[
                ChirpNote { start_s: 0.00, dur_s: 0.065, f0_hz: 523.0, f1_hz: 698.0, gain: 0.18 },
                ChirpNote { start_s: 0.055, dur_s: 0.095, f0_hz: 784.0, f1_hz: 988.0, gain: 0.22 },
            ],
            RobotSfxKind::Thinking => &[
                ChirpNote { start_s: 0.00, dur_s: 0.065, f0_hz: 554.0, f1_hz: 622.0, gain: 0.14 },
                ChirpNote { start_s: 0.075, dur_s: 0.085, f0_hz: 622.0, f1_hz: 740.0, gain: 0.15 },
            ],
            RobotSfxKind::Click => &[
                ChirpNote { start_s: 0.00, dur_s: 0.052, f0_hz: 730.0, f1_hz: 1020.0, gain: 0.13 },
            ],
            RobotSfxKind::Type => &[
                ChirpNote { start_s: 0.00, dur_s: 0.032, f0_hz: 780.0, f1_hz: 890.0, gain: 0.10 },
                ChirpNote { start_s: 0.038, dur_s: 0.032, f0_hz: 890.0, f1_hz: 1015.0, gain: 0.10 },
                ChirpNote { start_s: 0.076, dur_s: 0.036, f0_hz: 825.0, f1_hz: 1080.0, gain: 0.11 },
            ],
            RobotSfxKind::Done => &[
                ChirpNote { start_s: 0.00, dur_s: 0.065, f0_hz: 622.0, f1_hz: 698.0, gain: 0.18 },
                ChirpNote { start_s: 0.06, dur_s: 0.065, f0_hz: 784.0, f1_hz: 830.0, gain: 0.19 },
                ChirpNote { start_s: 0.12, dur_s: 0.125, f0_hz: 932.0, f1_hz: 1109.0, gain: 0.22 },
            ],
            RobotSfxKind::Sleep => &[
                ChirpNote { start_s: 0.00, dur_s: 0.095, f0_hz: 698.0, f1_hz: 554.0, gain: 0.16 },
                ChirpNote { start_s: 0.09, dur_s: 0.135, f0_hz: 523.0, f1_hz: 392.0, gain: 0.15 },
            ],
        }
    }
}

/// Synthesizes 24 kHz mono s16le PCM bytes for a cute harmonic robot chirp.
pub fn synthesize_sfx_pcm16(kind: RobotSfxKind, is_girl: bool) -> Vec<u8> {
    let notes = notes_for(kind, is_girl);
    let total_s = notes
        .iter()
        .map(|n| n.start_s + n.dur_s)
        .fold(0.0_f64, f64::max)
        + 0.025;
    let total_samples = ((total_s * SAMPLE_RATE as f64).ceil() as usize).max(1);
    let mut mix = vec![0.0_f64; total_samples];

    for note in notes {
        let i0 = (note.start_s * SAMPLE_RATE as f64).round() as usize;
        let len = ((note.dur_s * SAMPLE_RATE as f64).round() as usize).max(1);
        let mut phase = 0.0_f64;
        for j in 0..len {
            let idx = i0 + j;
            if idx >= total_samples {
                break;
            }
            let u = j as f64 / (len.saturating_sub(1).max(1) as f64);
            // Smooth ease-out frequency glide for playful vocalized robot inflection
            let glide = 1.0 - (1.0 - u) * (1.0 - u);
            let freq = note.f0_hz + (note.f1_hz - note.f0_hz) * glide;
            phase += 2.0 * PI * freq / (SAMPLE_RATE as f64);

            // Silky rounded envelope: fast 14% attack, smooth exponential vocal decay
            let attack = (u / 0.14).min(1.0);
            let attack_smooth = attack * attack * (3.0 - 2.0 * attack);
            let decay = ((1.0 - u) / 0.86).clamp(0.0, 1.0).powf(1.55);
            let env = attack_smooth * decay;

            // Warm bell-vocal tone: fundamental + subtle 2nd harmonic + micro vibrato shimmer
            let shimmer = (phase * 2.0).sin() * 0.20 + (phase * 3.0).sin() * 0.05;
            let sample = (phase.sin() + shimmer) * env * note.gain;
            mix[idx] += sample;
        }
    }

    let mut out = Vec::with_capacity(total_samples * 2);
    for s in mix {
        let clamped = s.clamp(-0.92, 0.92);
        let v = (clamped * 32767.0).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn play_pcm16_blocking(pcm: &[u8]) {
    let rate = SAMPLE_RATE.to_string();
    let spawn_paplay = || {
        Command::new("paplay")
            .args([
                "--raw",
                "--format=s16le",
                &format!("--rate={rate}"),
                "--channels=1",
                "--client-name=astmora-sfx",
                "--stream-name=robot-chirp",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    };
    let child = spawn_paplay().or_else(|_| {
        Command::new("pw-cat")
            .args([
                "--playback",
                "--raw",
                "--format",
                "s16",
                "--rate",
                &rate,
                "--channels",
                "1",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    });
    if let Ok(mut c) = child {
        if let Some(mut stdin) = c.stdin.take() {
            let _ = stdin.write_all(pcm);
            let _ = stdin.flush();
        }
        let _ = c.wait();
    }
}

pub struct RobotSfxPlayer {
    tx: mpsc::SyncSender<(RobotSfxKind, bool)>,
}

impl RobotSfxPlayer {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::sync_channel::<(RobotSfxKind, bool)>(4);
        let _ = std::thread::Builder::new()
            .name("astmora-robot-sfx".to_owned())
            .spawn(move || {
                let mut last_played = Instant::now() - Duration::from_secs(1);
                while let Ok((kind, is_girl)) = rx.recv() {
                    let min_gap = match kind {
                        RobotSfxKind::Click | RobotSfxKind::Type => Duration::from_millis(95),
                        _ => Duration::from_millis(65),
                    };
                    if last_played.elapsed() < min_gap {
                        continue;
                    }
                    last_played = Instant::now();
                    let pcm = synthesize_sfx_pcm16(kind, is_girl);
                    play_pcm16_blocking(&pcm);
                }
            });
        Self { tx }
    }

    pub fn play(&self, kind: RobotSfxKind, is_girl: bool, enabled: bool) {
        if !enabled {
            return;
        }
        let _ = self.tx.try_send((kind, is_girl));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesizes_clean_clip_free_boy_and_girl_chirps() {
        for kind in [
            RobotSfxKind::Greet,
            RobotSfxKind::Listen,
            RobotSfxKind::Thinking,
            RobotSfxKind::Click,
            RobotSfxKind::Type,
            RobotSfxKind::Done,
            RobotSfxKind::Sleep,
        ] {
            let boy = synthesize_sfx_pcm16(kind, false);
            let girl = synthesize_sfx_pcm16(kind, true);
            assert!(!boy.is_empty());
            assert_eq!(boy.len(), girl.len());
            assert_ne!(boy, girl, "boy and girl chirps should have distinct pitch profiles");
            let peak = boy
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
                .max()
                .unwrap_or(0);
            assert!(peak > 500 && peak < 31_500, "unexpected peak={peak} for {kind:?}");
        }
    }
}
