//! Pure-Rust PipeWire/PulseAudio native voice engine for Astmora Desktop Intelligence Hub.
//!
//! Streams 16kHz mono s16le PCM16 from `parecord` (or `pw-record` fallback) to:
//! - `WS /api/audio/stream?language=zh` for instant voice-controlled desktop actions (`LiveControl`), or
//! - `WS /api/voice/session?agent_id=intelligence-hub&session_id=main&continuous=true&tts_format=pcm&language=zh&defer_actions=true`
//!   for hands-free full-duplex conversation directly with Astmora Hub (`intelligence-hub/main`), with
//!   Silero VAD, streaming 24kHz TTS, live tool notices, and <5ms hardware barge-in (`FullDuplex`).
//!
//! Synthesized 24kHz mono s16le PCM16 replies from `qwen3-tts-1.7b` play through `paplay`
//! (or `pw-play` fallback) with `.kill_on_drop(true)` so zero audio subprocesses ever linger.

use std::{
    process::Stdio,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc as std_mpsc, Arc,
    },
    time::{Duration, Instant},
};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdin, Command},
    sync::{mpsc as tokio_mpsc, oneshot},
    task::JoinHandle,
    time::sleep,
};
use tokio_tungstenite::{connect_async, tungstenite::Message};

use super::live_client::normalize_http_base;
use super::smart_intent::{
    is_end_dialogue_voice_command, match_wake_word_utterance, parse_custom_wake_words,
    WakeWordMatch,
};

const MIC_RATE_HZ: u32 = 16_000;
const DEFAULT_TTS_RATE_HZ: u32 = 24_000;
const PCM_CHUNK_BYTES: usize = 1_600; // 50ms @ 16kHz 16-bit mono
const VAD_RMS_THRESHOLD_MIN: f32 = 0.0045;
const VAD_RMS_THRESHOLD_MAX: f32 = 0.015;
const SILENCE_COMMIT_MS: u64 = 520;
const MIN_CAPTURE_BEFORE_COMMIT_MS: u64 = 400;
const MAX_CAPTURE_SECS: u64 = 25;
const ASR_FINAL_WAIT_SECS: u64 = 5;
// Keep ASR prompt strictly limited to short brand wake names: long comma-separated command lists
// cause qwen3-asr-1.7b to regurgitate the entire prompt verbatim during silence/ambient breath.
const VOICE_CONTROL_HOTWORDS: &str = "Astmora,阿斯莫拉,莫拉,小墨,小柠";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceMode {
    LiveControl,
    FullDuplex,
}

impl VoiceMode {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::LiveControl => "声控",
            Self::FullDuplex => "对话",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoicePhase {
    Idle,
    Standby,
    Connecting,
    Listening,
    Transcribing,
    Thinking,
    Speaking,
}

#[derive(Clone, Debug)]
pub struct VoiceImageInput {
    pub mime_type: String,
    pub data_base64: String,
}

#[derive(Clone, Debug)]
pub enum VoiceCmd {
    RefreshStatus,
    StartWakeStandby,
    StartListening { mode: VoiceMode },
    StartProactiveDialogue {
        call_id: Option<String>,
        opening_line: String,
        listen_idle_timeout_secs: u64,
        is_proactive_outreach: bool,
    },
    StartFullDuplexWithUserText {
        text: String,
        listen_idle_timeout_secs: u64,
    },
    SendTextInput {
        text: String,
        images: Vec<VoiceImageInput>,
    },
    StopListening,
    SetTtsEnabled(bool),
    SetContinuousMode(bool),
    SpeakText { text: String },
    InterruptPlayback,
    Shutdown,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub enum VoiceEvent {
    StatusLoaded {
        voice_ready: bool,
        asr_model: Option<String>,
        tts_voice: Option<String>,
    },
    PhaseChanged(VoicePhase),
    InputLevel(f32),
    PartialTranscript(String),
    FinalLiveCommand(String),
    WakeTriggered(WakeWordMatch),
    UserUtterance {
        text: String,
        deferred_to_live: bool,
    },
    AssistantDelta(String),
    AssistantReply(String),
    ProactiveTimedOut,
    SessionEnded,
    Notice(String),
    Error(String),
}

pub struct VoiceHandle {
    cmd_tx: tokio_mpsc::UnboundedSender<VoiceCmd>,
    ev_rx: std_mpsc::Receiver<VoiceEvent>,
}

impl VoiceHandle {
    pub fn send(&self, cmd: VoiceCmd) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn clone_cmd_sender(&self) -> tokio_mpsc::UnboundedSender<VoiceCmd> {
        self.cmd_tx.clone()
    }

    pub fn drain_events(&self) -> Vec<VoiceEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.ev_rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

pub fn spawn_voice_engine(http_base: String) -> VoiceHandle {
    let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel::<VoiceCmd>();
    let (ev_tx, ev_rx) = std_mpsc::channel::<VoiceEvent>();
    let base = normalize_http_base(&http_base);

    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .expect("build tokio runtime for astmora-pet voice engine");
        rt.block_on(run_voice_loop(base, cmd_rx, ev_tx));
    });

    VoiceHandle { cmd_tx, ev_rx }
}

fn http_to_ws_base(http_base: &str) -> String {
    let base = normalize_http_base(http_base);
    if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        format!("ws://{base}")
    }
}

fn encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() * 2);
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b',') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn build_asr_stream_ws_url(http_base: &str, language: &str) -> String {
    build_asr_stream_ws_url_with_extra_hotwords(http_base, language, &[])
}

pub fn build_asr_stream_ws_url_with_extra_hotwords(
    http_base: &str,
    language: &str,
    extra_hotwords: &[String],
) -> String {
    let ws_base = http_to_ws_base(http_base);
    let lang = if language.trim().is_empty() {
        "zh"
    } else {
        language.trim()
    };
    let merged = if extra_hotwords.is_empty() {
        VOICE_CONTROL_HOTWORDS.to_owned()
    } else {
        format!("{},{VOICE_CONTROL_HOTWORDS}", extra_hotwords.join(","))
    };
    let prompt = encode_query_component(&merged);
    format!("{ws_base}/api/audio/stream?language={lang}&continuous=1&prompt={prompt}")
}

pub fn build_voice_session_ws_url(http_base: &str, language: &str) -> String {
    let ws_base = http_to_ws_base(http_base);
    let lang = if language.trim().is_empty() {
        "zh"
    } else {
        language.trim()
    };
    format!("{ws_base}/api/voice/session?agent_id=intelligence-hub&session_id=main&continuous=true&tts_format=pcm&language={lang}&client=pet")
}

pub fn build_proactive_voice_session_ws_url(
    http_base: &str,
    language: &str,
    call_id: Option<&str>,
    opening_line: &str,
) -> String {
    let mut url = build_voice_session_ws_url(http_base, language);
    if let Some(cid) = call_id.map(str::trim).filter(|s| !s.is_empty()) {
        url.push_str("&call_id=");
        url.push_str(&encode_query_component(cid));
    }
    let clean_open = opening_line.trim();
    if !clean_open.is_empty() {
        url.push_str("&opening_line=");
        url.push_str(&encode_query_component(clean_open));
    }
    url
}

pub fn compute_pcm16_rms(pcm: &[u8]) -> f32 {
    let pairs = pcm.len() / 2;
    if pairs == 0 {
        return 0.0;
    }
    let mut sum_sq: f64 = 0.0;
    for chunk in pcm.chunks_exact(2) {
        let sample = i16::from_le_bytes([chunk[0], chunk[1]]) as f64 / 32768.0;
        sum_sq += sample * sample;
    }
    (sum_sq / pairs as f64).sqrt().clamp(0.0, 1.0) as f32
}

pub fn prepare_tts_summary(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    // Strip timing tails appended for UI cards (e.g., " · 123ms")
    let without_ms = if let Some(idx) = trimmed.rfind(" · ") {
        let tail = trimmed[idx + " · ".len()..].trim();
        if tail.ends_with("ms") && tail[..tail.len() - 2].chars().all(|c| c.is_ascii_digit()) {
            trimmed[..idx].trim()
        } else {
            trimmed
        }
    } else {
        trimmed
    };

    let cleaned: String = without_ms
        .chars()
        .map(|c| match c {
            '`' | '*' | '#' | '~' | '\n' | '\r' | '\t' => ' ',
            _ => c,
        })
        .collect();

    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(collapsed.len().min(96 * 3));
    for (count, ch) in collapsed.chars().enumerate() {
        if count >= 96 {
            break;
        }
        out.push(ch);
    }
    out
}

const ECHO_TAIL_GRACE_MS: u64 = 750;

/// Detects whether PipeWire / PulseAudio already exposes an echo-cancelled microphone source
/// (e.g., `echo-cancel-source`). When present, `parecord` attaches to it directly so full-duplex
/// hardware/WebRTC AEC works; otherwise we gate raw mic PCM during TTS playback + tail grace.
fn detect_pulse_echo_cancel_source() -> Option<String> {
    let out = std::process::Command::new("pactl")
        .args(["list", "short", "sources"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let mut cols = line.split_whitespace();
        let _idx = cols.next();
        let Some(name) = cols.next() else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if !lower.ends_with(".monitor")
            && (lower.contains("echo-cancel") || lower.contains("echo_cancel"))
        {
            return Some(name.to_owned());
        }
    }
    None
}

fn spawn_mic_recorder() -> Result<(Child, bool), String> {
    let rate = MIC_RATE_HZ.to_string();
    let aec_source = detect_pulse_echo_cancel_source();
    let mut parecord = Command::new("parecord");
    parecord.args([
        "--raw",
        "--format=s16le",
        "--rate",
        &rate,
        "--channels=1",
        "--latency-msec=40",
        "--client-name=astmora-hub",
        "--stream-name=astmora-mic",
    ]);
    if let Some(ref dev) = aec_source {
        parecord.arg(format!("--device={dev}"));
    }
    parecord
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Ok(child) = parecord.spawn() {
        return Ok((child, aec_source.is_some()));
    }

    let mut pw = Command::new("pw-record");
    pw.args(["--format", "s16", "--rate", &rate, "--channels", "1", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    pw.spawn()
        .map(|child| (child, false))
        .map_err(|e| format!("无法启动麦克风录音 (parecord/pw-record): {e}"))
}

fn spawn_pcm_player(sample_rate: u32) -> Result<Child, String> {
    let sr = sample_rate.max(8_000).to_string();
    let mut paplay = Command::new("paplay");
    paplay
        .args([
            "--raw",
            "--format=s16le",
            "--rate",
            &sr,
            "--channels=1",
            "--latency-msec=40",
            "--client-name=astmora-hub",
            "--stream-name=astmora-voice",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Ok(child) = paplay.spawn() {
        return Ok(child);
    }

    let mut pw = Command::new("pw-play");
    pw.args(["--format", "s16", "--rate", &sr, "--channels", "1", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    pw.spawn()
        .map_err(|e| format!("无法启动语音播放 (paplay/pw-play): {e}"))
}

struct OneShotPlayback {
    kill_tx: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl OneShotPlayback {
    fn stop_now(mut self) {
        if let Some(tx) = self.kill_tx.take() {
            let _ = tx.send(());
        }
        self.task.abort();
    }
}

struct VoiceEngineCtx {
    http: reqwest::Client,
    base: String,
    ev_tx: std_mpsc::Sender<VoiceEvent>,
    speech_gen: Arc<AtomicU64>,
    one_shot: Option<OneShotPlayback>,
    custom_wake_words: Vec<String>,
    tts_enabled: bool,
    continuous_mode: bool,
}

impl VoiceEngineCtx {
    fn interrupt_one_shot(&mut self) {
        self.speech_gen.fetch_add(1, Ordering::SeqCst);
        if let Some(prev) = self.one_shot.take() {
            prev.stop_now();
        }
    }

    fn emit(&self, ev: VoiceEvent) {
        let _ = self.ev_tx.send(ev);
    }
}

async fn refresh_audio_status(
    http: &reqwest::Client,
    base: &str,
    ev_tx: &std_mpsc::Sender<VoiceEvent>,
) {
    let url = format!("{base}/api/audio/status");
    let Ok(resp) = http.get(url).send().await else {
        let _ = ev_tx.send(VoiceEvent::StatusLoaded {
            voice_ready: false,
            asr_model: None,
            tts_voice: None,
        });
        return;
    };
    let Ok(val) = resp.json::<Value>().await else {
        return;
    };
    let voice_ready = val
        .get("voice_ready")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let asr_model = val
        .get("asr")
        .and_then(|a| a.get("model"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let tts_voice = val
        .get("tts")
        .and_then(|t| t.get("voice"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let _ = ev_tx.send(VoiceEvent::StatusLoaded {
        voice_ready,
        asr_model,
        tts_voice,
    });
}

fn spawn_one_shot_tts(ctx: &mut VoiceEngineCtx, raw_text: &str) {
    spawn_one_shot_tts_with_notify(ctx, raw_text, None, VoicePhase::Idle);
}

fn spawn_one_shot_tts_with_notify(
    ctx: &mut VoiceEngineCtx,
    raw_text: &str,
    on_done: Option<tokio_mpsc::UnboundedSender<u64>>,
    done_phase: VoicePhase,
) {
    let clean = prepare_tts_summary(raw_text);
    if clean.is_empty() {
        if let Some(tx) = on_done {
            let _ = tx.send(ctx.speech_gen.load(Ordering::SeqCst));
        }
        return;
    }
    ctx.interrupt_one_shot();
    let my_gen = ctx.speech_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let gen_ref = ctx.speech_gen.clone();
    let http = ctx.http.clone();
    let url = format!("{}/api/audio/speech", ctx.base);
    let ev_tx = ctx.ev_tx.clone();
    let (kill_tx, mut kill_rx) = oneshot::channel::<()>();

    let task = tokio::spawn(async move {
        let req_fut = http
            .post(&url)
            .json(&json!({
                "input": clean,
                "response_format": "pcm",
                "language": "zh",
                "stream": true,
            }))
            .send();

        let mut resp = tokio::select! {
            r = req_fut => match r {
                Ok(resp) => resp,
                Err(_) => {
                    if let Some(tx) = on_done {
                        let _ = tx.send(my_gen);
                    }
                    return;
                }
            },
            _ = &mut kill_rx => {
                if let Some(tx) = on_done {
                    let _ = tx.send(my_gen);
                }
                return;
            }
        };

        if !resp.status().is_success() || gen_ref.load(Ordering::SeqCst) != my_gen {
            if let Some(tx) = on_done {
                let _ = tx.send(my_gen);
            }
            return;
        }

        let sample_rate = resp
            .headers()
            .get("x-audio-sample-rate")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(DEFAULT_TTS_RATE_HZ);

        let mut player: Option<Child> = None;
        let mut player_stdin: Option<ChildStdin> = None;
        let mut carry: Option<u8> = None;

        loop {
            let chunk_opt = tokio::select! {
                c = resp.chunk() => match c {
                    Ok(opt) => opt,
                    Err(_) => break,
                },
                _ = &mut kill_rx => {
                    drop(player_stdin.take());
                    if let Some(mut p) = player.take() {
                        let _ = p.kill().await;
                    }
                    if let Some(tx) = on_done {
                        let _ = tx.send(my_gen);
                    }
                    return;
                }
            };
            let Some(bytes) = chunk_opt else {
                break;
            };
            if bytes.is_empty() {
                continue;
            }
            if gen_ref.load(Ordering::SeqCst) != my_gen {
                drop(player_stdin.take());
                if let Some(mut p) = player.take() {
                    let _ = p.kill().await;
                }
                if let Some(tx) = on_done {
                    let _ = tx.send(my_gen);
                }
                return;
            }

            let mut frame_buf = Vec::with_capacity(bytes.len() + 1);
            if let Some(prev_b) = carry.take() {
                frame_buf.push(prev_b);
            }
            frame_buf.extend_from_slice(&bytes);
            if frame_buf.len() % 2 == 1 {
                carry = frame_buf.pop();
            }
            if frame_buf.is_empty() {
                continue;
            }

            if player.is_none() {
                match spawn_pcm_player(sample_rate) {
                    Ok(mut c) => {
                        player_stdin = c.stdin.take();
                        player = Some(c);
                        let _ = ev_tx.send(VoiceEvent::PhaseChanged(VoicePhase::Speaking));
                    }
                    Err(err) => {
                        let _ = ev_tx.send(VoiceEvent::Error(err));
                        if let Some(tx) = on_done {
                            let _ = tx.send(my_gen);
                        }
                        return;
                    }
                }
            }

            if let Some(stdin) = player_stdin.as_mut() {
                let w = tokio::select! {
                    res = stdin.write_all(&frame_buf) => res,
                    _ = &mut kill_rx => {
                        drop(player_stdin.take());
                        if let Some(mut p) = player.take() {
                            let _ = p.kill().await;
                        }
                        if let Some(tx) = on_done {
                            let _ = tx.send(my_gen);
                        }
                        return;
                    }
                };
                if w.is_err() {
                    break;
                }
            }
        }

        if let Some(mut stdin) = player_stdin.take() {
            let _ = stdin.flush().await;
            drop(stdin);
        }

        if let Some(mut child) = player.take() {
            tokio::select! {
                _ = child.wait() => {}
                _ = &mut kill_rx => {
                    let _ = child.kill().await;
                }
            }
        }

        if let Some(tx) = on_done {
            let _ = tx.send(my_gen);
        }
        if gen_ref.load(Ordering::SeqCst) == my_gen {
            let _ = ev_tx.send(VoiceEvent::PhaseChanged(done_phase));
        }
    });

    ctx.one_shot = Some(OneShotPlayback {
        kill_tx: Some(kill_tx),
        task,
    });
}

async fn run_voice_loop(
    base: String,
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<VoiceCmd>,
    ev_tx: std_mpsc::Sender<VoiceEvent>,
) {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let custom_wake_words =
        parse_custom_wake_words(std::env::var("ASTMORA_PET_WAKE_WORDS").ok().as_deref());

    let mut ctx = VoiceEngineCtx {
        http: http.clone(),
        base: base.clone(),
        ev_tx: ev_tx.clone(),
        speech_gen: Arc::new(AtomicU64::new(0)),
        one_shot: None,
        custom_wake_words,
        tts_enabled: true,
        continuous_mode: true,
    };

    refresh_audio_status(&http, &base, &ev_tx).await;

    let mut pending_cmd: Option<VoiceCmd> = None;

    loop {
        let next_cmd = match pending_cmd.take() {
            Some(c) => Some(c),
            None => cmd_rx.recv().await,
        };
        let Some(cmd) = next_cmd else {
            ctx.interrupt_one_shot();
            return;
        };

        match cmd {
            VoiceCmd::Shutdown => {
                ctx.interrupt_one_shot();
                return;
            }
            VoiceCmd::RefreshStatus => {
                refresh_audio_status(&ctx.http, &ctx.base, &ctx.ev_tx).await;
            }
            VoiceCmd::SpeakText { text } => {
                spawn_one_shot_tts(&mut ctx, &text);
            }
            VoiceCmd::InterruptPlayback => {
                ctx.interrupt_one_shot();
                ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
            }
            VoiceCmd::StopListening => {
                ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
            }
            VoiceCmd::SetTtsEnabled(enabled) => {
                ctx.tts_enabled = enabled;
                if !enabled {
                    ctx.interrupt_one_shot();
                }
            }
            VoiceCmd::SetContinuousMode(enabled) => {
                ctx.continuous_mode = enabled;
            }
            VoiceCmd::StartWakeStandby => {
                pending_cmd = run_wake_standby(&mut ctx, &mut cmd_rx).await;
            }
            VoiceCmd::StartListening { mode } => {
                ctx.interrupt_one_shot();
                pending_cmd = match mode {
                    VoiceMode::LiveControl => {
                        run_live_control_capture(&mut ctx, &mut cmd_rx).await
                    }
                    VoiceMode::FullDuplex => {
                        run_full_duplex_session(&mut ctx, &mut cmd_rx, None).await
                    }
                };
            }
            VoiceCmd::StartProactiveDialogue {
                call_id,
                opening_line,
                listen_idle_timeout_secs,
                is_proactive_outreach,
            } => {
                ctx.interrupt_one_shot();
                pending_cmd = run_full_duplex_session(
                    &mut ctx,
                    &mut cmd_rx,
                    Some(DuplexSessionOpts {
                        call_id,
                        opening_line: Some(opening_line),
                        initial_user_text: None,
                        initial_user_images: Vec::new(),
                        initial_idle_timeout_secs: listen_idle_timeout_secs.clamp(8, 120),
                        is_proactive_outreach,
                        start_mic: true,
                    }),
                )
                .await;
            }
            VoiceCmd::StartFullDuplexWithUserText {
                text,
                listen_idle_timeout_secs,
            } => {
                ctx.interrupt_one_shot();
                pending_cmd = run_full_duplex_session(
                    &mut ctx,
                    &mut cmd_rx,
                    Some(DuplexSessionOpts {
                        call_id: None,
                        opening_line: None,
                        initial_user_text: Some(text),
                        initial_user_images: Vec::new(),
                        initial_idle_timeout_secs: listen_idle_timeout_secs.clamp(12, 120),
                        is_proactive_outreach: false,
                        start_mic: true,
                    }),
                )
                .await;
            }
            VoiceCmd::SendTextInput { text, images } => {
                ctx.interrupt_one_shot();
                pending_cmd = run_full_duplex_session(
                    &mut ctx,
                    &mut cmd_rx,
                    Some(DuplexSessionOpts {
                        call_id: None,
                        opening_line: None,
                        initial_user_text: Some(text),
                        initial_user_images: images,
                        initial_idle_timeout_secs: 90,
                        is_proactive_outreach: false,
                        start_mic: false,
                    }),
                )
                .await;
            }
        }
    }
}

/// Low-overhead always-on wake-word standby powered by server-side Silero v5 VAD + streaming ASR.
/// Silently ignores all non-wake speech, gates assistant playback against self-echo, and auto-heals
/// across transient network or server restarts without spamming UI notices.
async fn run_wake_standby(
    ctx: &mut VoiceEngineCtx,
    cmd_rx: &mut tokio_mpsc::UnboundedReceiver<VoiceCmd>,
) -> Option<VoiceCmd> {
    let mut backoff_secs: u64 = 1;

    loop {
        let ws_url =
            build_asr_stream_ws_url_with_extra_hotwords(&ctx.base, "zh", &ctx.custom_wake_words);
        let ws_conn = tokio::time::timeout(Duration::from_secs(8), connect_async(&ws_url)).await;
        let stream = match ws_conn {
            Ok(Ok((ws, _))) => {
                backoff_secs = 1;
                ws
            }
            _ => {
                ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
                let wait = sleep(Duration::from_secs(backoff_secs));
                tokio::pin!(wait);
                backoff_secs = (backoff_secs * 2).min(8);
                loop {
                    tokio::select! {
                        _ = &mut wait => break,
                        cmd_opt = cmd_rx.recv() => {
                            match cmd_opt {
                                None | Some(VoiceCmd::Shutdown) => return Some(VoiceCmd::Shutdown),
                                Some(VoiceCmd::StopListening) => return None,
                                Some(VoiceCmd::StartWakeStandby) => break,
                                Some(VoiceCmd::SpeakText { text }) => spawn_one_shot_tts(ctx, &text),
                                Some(VoiceCmd::InterruptPlayback) => ctx.interrupt_one_shot(),
                                Some(VoiceCmd::SetTtsEnabled(enabled)) => {
                                    ctx.tts_enabled = enabled;
                                    if !enabled {
                                        ctx.interrupt_one_shot();
                                    }
                                }
                                Some(VoiceCmd::SetContinuousMode(enabled)) => {
                                    ctx.continuous_mode = enabled;
                                }
                                Some(VoiceCmd::RefreshStatus) => {
                                    refresh_audio_status(&ctx.http, &ctx.base, &ctx.ev_tx).await;
                                }
                                Some(other) => return Some(other),
                            }
                        }
                    }
                }
                continue;
            }
        };

        let (mut mic_child, client_has_aec) = match spawn_mic_recorder() {
            Ok(pair) => pair,
            Err(err) => {
                ctx.emit(VoiceEvent::Error(err));
                ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
                return None;
            }
        };
        let Some(mut mic_stdout) = mic_child.stdout.take() else {
            let _ = mic_child.kill().await;
            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
            return None;
        };

        let (mut ws_tx, mut ws_rx) = stream.split();
        ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Standby));

        let mut pcm_buf = vec![0u8; PCM_CHUNK_BYTES];
        let mut speaking_tts = false;
        let mut echo_tail_until: Option<Instant> = None;
        let (tts_done_tx, mut tts_done_rx) = tokio_mpsc::unbounded_channel::<u64>();
        let mut deferred_cmd: Option<VoiceCmd> = None;
        let mut exit_standby = false;

        loop {
            tokio::select! {
                biased;
                cmd_opt = cmd_rx.recv() => {
                    match cmd_opt {
                        None | Some(VoiceCmd::Shutdown) => {
                            ctx.interrupt_one_shot();
                            deferred_cmd = Some(VoiceCmd::Shutdown);
                            exit_standby = true;
                            break;
                        }
                        Some(VoiceCmd::StopListening) => {
                            ctx.interrupt_one_shot();
                            exit_standby = true;
                            break;
                        }
                        Some(VoiceCmd::StartWakeStandby) => {}
                        Some(VoiceCmd::RefreshStatus) => {
                            refresh_audio_status(&ctx.http, &ctx.base, &ctx.ev_tx).await;
                        }
                        Some(VoiceCmd::SetTtsEnabled(enabled)) => {
                            ctx.tts_enabled = enabled;
                            if !enabled {
                                ctx.interrupt_one_shot();
                            }
                        }
                        Some(VoiceCmd::SetContinuousMode(enabled)) => {
                            ctx.continuous_mode = enabled;
                        }
                        Some(VoiceCmd::InterruptPlayback) => {
                            ctx.interrupt_one_shot();
                            echo_tail_until = None;
                            if speaking_tts {
                                speaking_tts = false;
                                let _ = ws_tx
                                    .send(Message::Text(r#"{"type":"assistant_state","speaking":false}"#.into()))
                                    .await;
                                ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Standby));
                            }
                        }
                        Some(VoiceCmd::SpeakText { text }) => {
                            speaking_tts = true;
                            echo_tail_until = None;
                            let _ = ws_tx
                                .send(Message::Text(r#"{"type":"assistant_state","speaking":true}"#.into()))
                                .await;
                            spawn_one_shot_tts_with_notify(
                                ctx,
                                &text,
                                Some(tts_done_tx.clone()),
                                VoicePhase::Standby,
                            );
                        }
                        Some(other) => {
                            ctx.interrupt_one_shot();
                            deferred_cmd = Some(other);
                            exit_standby = true;
                            break;
                        }
                    }
                }
                Some(done_gen) = tts_done_rx.recv() => {
                    if speaking_tts && ctx.speech_gen.load(Ordering::SeqCst) == done_gen {
                        speaking_tts = false;
                        echo_tail_until = Some(Instant::now() + Duration::from_millis(ECHO_TAIL_GRACE_MS));
                        let _ = ws_tx
                            .send(Message::Text(r#"{"type":"assistant_state","speaking":false}"#.into()))
                            .await;
                        ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Standby));
                    }
                }
                read_res = mic_stdout.read(&mut pcm_buf) => {
                    match read_res {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let echo_blocked = !client_has_aec
                                && (speaking_tts
                                    || echo_tail_until.is_some_and(|t| Instant::now() < t));
                            if echo_blocked {
                                continue;
                            }
                            if ws_tx.send(Message::Binary(pcm_buf[..n].to_vec().into())).await.is_err() {
                                break;
                            }
                        }
                    }
                }
                ws_opt = ws_rx.next() => {
                    match ws_opt {
                        Some(Ok(Message::Text(raw))) => {
                            if let Ok(v) = serde_json::from_str::<Value>(raw.as_str()) {
                                match v.get("type").and_then(Value::as_str).unwrap_or("") {
                                    "speech_start" => {
                                        let barge_in = v.get("barge_in").and_then(Value::as_bool).unwrap_or(false);
                                        if barge_in && speaking_tts {
                                            ctx.interrupt_one_shot();
                                            speaking_tts = false;
                                            let _ = ws_tx
                                                .send(Message::Text(r#"{"type":"assistant_state","speaking":false}"#.into()))
                                                .await;
                                        }
                                    }
                                    "final" => {
                                        let t = v.get("text").and_then(Value::as_str).unwrap_or("").trim();
                                        if let Some(matched) =
                                            match_wake_word_utterance(t, &ctx.custom_wake_words)
                                        {
                                            ctx.emit(VoiceEvent::WakeTriggered(matched));
                                        }
                                    }
                                    "error" => break,
                                    _ => {}
                                }
                            }
                        }
                        Some(Ok(Message::Ping(p))) => {
                            let _ = ws_tx.send(Message::Pong(p)).await;
                        }
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                        _ => {}
                    }
                }
            }
        }

        let _ = mic_child.kill().await;
        let _ = ws_tx.send(Message::Text(r#"{"type":"cancel"}"#.into())).await;
        let _ = ws_tx.close().await;

        if exit_standby {
            if deferred_cmd.is_none() {
                ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
            }
            return deferred_cmd;
        }

        // Transient WS drop: pause briefly before silently re-entering standby.
        let retry_wait = sleep(Duration::from_secs(backoff_secs));
        tokio::pin!(retry_wait);
        backoff_secs = (backoff_secs * 2).min(8);
        tokio::select! {
            _ = &mut retry_wait => {}
            cmd_opt = cmd_rx.recv() => {
                match cmd_opt {
                    None | Some(VoiceCmd::Shutdown) => return Some(VoiceCmd::Shutdown),
                    Some(VoiceCmd::StopListening) => {
                        ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
                        return None;
                    }
                    Some(VoiceCmd::StartWakeStandby) => {}
                    Some(VoiceCmd::SetTtsEnabled(enabled)) => {
                        ctx.tts_enabled = enabled;
                        if !enabled {
                            ctx.interrupt_one_shot();
                        }
                    }
                    Some(VoiceCmd::SetContinuousMode(enabled)) => {
                        ctx.continuous_mode = enabled;
                    }
                    Some(other) => return Some(other),
                }
            }
        }
    }
}

async fn run_live_control_capture(
    ctx: &mut VoiceEngineCtx,
    cmd_rx: &mut tokio_mpsc::UnboundedReceiver<VoiceCmd>,
) -> Option<VoiceCmd> {
    ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Connecting));
    let ws_url = build_asr_stream_ws_url(&ctx.base, "zh");

    let stream = match tokio::time::timeout(Duration::from_secs(8), connect_async(&ws_url)).await {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(err)) => {
            ctx.emit(VoiceEvent::Error(format!("语音识别连接失败: {err}")));
            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
            return None;
        }
        Err(_) => {
            ctx.emit(VoiceEvent::Error("语音识别连接超时".to_owned()));
            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
            return None;
        }
    };

    let (mut mic_child, client_has_aec) = match spawn_mic_recorder() {
        Ok(pair) => pair,
        Err(err) => {
            ctx.emit(VoiceEvent::Error(err));
            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
            return None;
        }
    };
    let Some(mut mic_stdout) = mic_child.stdout.take() else {
        let _ = mic_child.kill().await;
        ctx.emit(VoiceEvent::Error("麦克风输出流打开失败".to_owned()));
        ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
        return None;
    };

    let (mut ws_tx, mut ws_rx) = stream.split();
    ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Listening));

    let started_at = Instant::now();
    let mut last_speech_at = Instant::now();
    let mut last_level_emit = Instant::now() - Duration::from_millis(100);
    let mut heard_speech = false;
    let mut server_vad = false;
    let mut noise_floor: f32 = 0.0015;
    let mut speaking_tts = false;
    let mut echo_tail_until: Option<Instant> = None;
    let mut last_partial = String::new();
    let finalize: bool;
    let mut immediate_final: Option<String> = None;
    let mut deferred_cmd: Option<VoiceCmd> = None;
    let mut pcm_buf = vec![0u8; PCM_CHUNK_BYTES];
    let mut silence_tick = tokio::time::interval(Duration::from_millis(100));
    let (tts_done_tx, mut tts_done_rx) = tokio_mpsc::unbounded_channel::<u64>();

    loop {
        tokio::select! {
            biased;
            cmd_opt = cmd_rx.recv() => {
                match cmd_opt {
                    None | Some(VoiceCmd::Shutdown) => {
                        ctx.interrupt_one_shot();
                        let _ = mic_child.kill().await;
                        let _ = ws_tx.send(Message::Text(r#"{"type":"cancel"}"#.into())).await;
                        let _ = ws_tx.close().await;
                        ctx.emit(VoiceEvent::InputLevel(0.0));
                        ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
                        return Some(VoiceCmd::Shutdown);
                    }
                    Some(VoiceCmd::StopListening) => {
                        ctx.interrupt_one_shot();
                        finalize = !server_vad && (heard_speech || !last_partial.is_empty());
                        break;
                    }
                    Some(VoiceCmd::StartListening { mode: VoiceMode::LiveControl }) => {
                        ctx.interrupt_one_shot();
                        finalize = !server_vad && (heard_speech || !last_partial.is_empty());
                        break;
                    }
                    Some(VoiceCmd::StartListening { mode: VoiceMode::FullDuplex }) => {
                        ctx.interrupt_one_shot();
                        finalize = false;
                        deferred_cmd = Some(VoiceCmd::StartListening { mode: VoiceMode::FullDuplex });
                        break;
                    }
                    Some(cmd @ VoiceCmd::StartProactiveDialogue { .. })
                    | Some(cmd @ VoiceCmd::StartFullDuplexWithUserText { .. })
                    | Some(cmd @ VoiceCmd::SendTextInput { .. }) => {
                        if !heard_speech {
                            ctx.interrupt_one_shot();
                            finalize = false;
                            deferred_cmd = Some(cmd);
                            break;
                        }
                    }
                    Some(VoiceCmd::StartWakeStandby) => {
                        ctx.interrupt_one_shot();
                        finalize = false;
                        deferred_cmd = Some(VoiceCmd::StartWakeStandby);
                        break;
                    }
                    Some(VoiceCmd::InterruptPlayback) => {
                        ctx.interrupt_one_shot();
                        echo_tail_until = None;
                        if speaking_tts {
                            speaking_tts = false;
                            let _ = ws_tx
                                .send(Message::Text(r#"{"type":"assistant_state","speaking":false}"#.into()))
                                .await;
                            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Listening));
                        }
                    }
                    Some(VoiceCmd::SpeakText { text }) => {
                        if server_vad {
                            speaking_tts = true;
                            echo_tail_until = None;
                            let _ = ws_tx
                                .send(Message::Text(r#"{"type":"assistant_state","speaking":true}"#.into()))
                                .await;
                            spawn_one_shot_tts_with_notify(
                                ctx,
                                &text,
                                Some(tts_done_tx.clone()),
                                VoicePhase::Listening,
                            );
                        }
                    }
                    Some(VoiceCmd::RefreshStatus) => {}
                    Some(VoiceCmd::SetTtsEnabled(enabled)) => {
                        ctx.tts_enabled = enabled;
                        if !enabled {
                            ctx.interrupt_one_shot();
                        }
                    }
                    Some(VoiceCmd::SetContinuousMode(enabled)) => {
                        ctx.continuous_mode = enabled;
                    }
                }
            }
            Some(done_gen) = tts_done_rx.recv() => {
                if speaking_tts && ctx.speech_gen.load(Ordering::SeqCst) == done_gen {
                    speaking_tts = false;
                    echo_tail_until = Some(Instant::now() + Duration::from_millis(ECHO_TAIL_GRACE_MS));
                    let _ = ws_tx
                        .send(Message::Text(r#"{"type":"assistant_state","speaking":false}"#.into()))
                        .await;
                    ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Listening));
                }
            }
            read_res = mic_stdout.read(&mut pcm_buf) => {
                match read_res {
                    Ok(0) | Err(_) => {
                        finalize = !server_vad && (heard_speech || !last_partial.is_empty());
                        break;
                    }
                    Ok(n) => {
                        let echo_blocked = !client_has_aec
                            && (speaking_tts
                                || echo_tail_until.is_some_and(|t| Instant::now() < t));
                        if echo_blocked {
                            if last_level_emit.elapsed() >= Duration::from_millis(66) {
                                last_level_emit = Instant::now();
                                ctx.emit(VoiceEvent::InputLevel(0.0));
                            }
                            continue;
                        }
                        let slice = &pcm_buf[..n];
                        let rms = compute_pcm16_rms(slice);
                        let adaptive_thr = (noise_floor * 3.5).clamp(VAD_RMS_THRESHOLD_MIN, VAD_RMS_THRESHOLD_MAX);
                        if rms >= adaptive_thr {
                            heard_speech = true;
                            last_speech_at = Instant::now();
                        } else if !speaking_tts {
                            noise_floor = noise_floor * 0.96 + rms * 0.04;
                        }
                        if last_level_emit.elapsed() >= Duration::from_millis(66) {
                            last_level_emit = Instant::now();
                            let level = ((rms - (noise_floor * 1.1)).max(0.0) * 14.0).clamp(0.0, 1.0);
                            ctx.emit(VoiceEvent::InputLevel(level));
                        }
                        if ws_tx.send(Message::Binary(slice.to_vec().into())).await.is_err() {
                            finalize = false;
                            break;
                        }
                    }
                }
            }
            ws_opt = ws_rx.next() => {
                match ws_opt {
                    Some(Ok(Message::Text(raw))) => {
                        if let Ok(v) = serde_json::from_str::<Value>(raw.as_str()) {
                            match v.get("type").and_then(Value::as_str).unwrap_or("") {
                                "ready" => {
                                    if v.get("mode").and_then(Value::as_str) == Some("continuous_vad") {
                                        server_vad = true;
                                    }
                                }
                                "speech_start" => {
                                    server_vad = true;
                                    heard_speech = true;
                                    last_speech_at = Instant::now();
                                    let barge_in = v.get("barge_in").and_then(Value::as_bool).unwrap_or(false);
                                    if barge_in || speaking_tts {
                                        ctx.interrupt_one_shot();
                                        speaking_tts = false;
                                        let _ = ws_tx
                                            .send(Message::Text(r#"{"type":"assistant_state","speaking":false}"#.into()))
                                            .await;
                                    }
                                    ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Listening));
                                }
                                "speech_discarded" => {
                                    last_partial.clear();
                                    if !speaking_tts {
                                        ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Listening));
                                    }
                                }
                                "partial" | "segment" => {
                                    let t = v.get("text").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                                    if !t.is_empty() {
                                        heard_speech = true;
                                        if t != last_partial {
                                            last_partial = t.clone();
                                            last_speech_at = Instant::now();
                                        }
                                        ctx.emit(VoiceEvent::PartialTranscript(t));
                                    }
                                }
                                "final" => {
                                    let t = v.get("text").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                                    last_partial.clear();
                                    heard_speech = false;
                                    if !t.is_empty() {
                                        if server_vad {
                                            // Hands-free continuous voice control: dispatch command and stay listening!
                                            ctx.emit(VoiceEvent::FinalLiveCommand(t));
                                            if !speaking_tts {
                                                ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Listening));
                                            }
                                        } else {
                                            immediate_final = Some(t);
                                            finalize = true;
                                            break;
                                        }
                                    }
                                }
                                "error" => {
                                    let msg = v.get("message").and_then(Value::as_str).unwrap_or("ASR 服务异常");
                                    ctx.emit(VoiceEvent::Error(msg.to_owned()));
                                    finalize = false;
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                    Some(Ok(Message::Ping(p))) => {
                        let _ = ws_tx.send(Message::Pong(p)).await;
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                        finalize = !server_vad && (heard_speech || !last_partial.is_empty());
                        break;
                    }
                    _ => {}
                }
            }
            _ = silence_tick.tick(), if !server_vad => {
                let quiet_enough = heard_speech
                    && last_speech_at.elapsed() >= Duration::from_millis(SILENCE_COMMIT_MS)
                    && started_at.elapsed() >= Duration::from_millis(MIN_CAPTURE_BEFORE_COMMIT_MS);
                if quiet_enough || started_at.elapsed() >= Duration::from_secs(MAX_CAPTURE_SECS) {
                    finalize = heard_speech || !last_partial.is_empty();
                    break;
                }
            }
        }
    }

    let _ = mic_child.kill().await;
    ctx.emit(VoiceEvent::InputLevel(0.0));

    if server_vad && immediate_final.is_none() {
        let _ = ws_tx.send(Message::Text(r#"{"type":"cancel"}"#.into())).await;
        let _ = ws_tx.close().await;
        ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
        if deferred_cmd.is_none() {
            ctx.emit(VoiceEvent::SessionEnded);
        }
        return deferred_cmd;
    }

    if let Some(cmd_text) = immediate_final {
        let _ = ws_tx.close().await;
        ctx.emit(VoiceEvent::FinalLiveCommand(cmd_text));
        ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
        if deferred_cmd.is_none() {
            ctx.emit(VoiceEvent::SessionEnded);
        }
        return deferred_cmd;
    }

    if !finalize {
        let _ = ws_tx.send(Message::Text(r#"{"type":"cancel"}"#.into())).await;
        let _ = ws_tx.close().await;
        if deferred_cmd.is_none() {
            ctx.emit(VoiceEvent::Notice("未检测到语音输入".to_owned()));
            ctx.emit(VoiceEvent::SessionEnded);
        }
        ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
        return deferred_cmd;
    }

    ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Transcribing));
    let _ = ws_tx.send(Message::Text(r#"{"type":"finish"}"#.into())).await;

    let mut final_text: Option<String> = None;
    let deadline = sleep(Duration::from_secs(ASR_FINAL_WAIT_SECS));
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            _ = &mut deadline => break,
            cmd_opt = cmd_rx.recv() => {
                if let Some(c) = cmd_opt {
                    match c {
                        VoiceCmd::Shutdown => {
                            let _ = ws_tx.close().await;
                            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
                            return Some(VoiceCmd::Shutdown);
                        }
                        VoiceCmd::InterruptPlayback | VoiceCmd::StopListening => break,
                        VoiceCmd::StartListening { .. }
                        | VoiceCmd::StartProactiveDialogue { .. }
                        | VoiceCmd::StartFullDuplexWithUserText { .. }
                        | VoiceCmd::SendTextInput { .. }
                        | VoiceCmd::StartWakeStandby => {
                            deferred_cmd = Some(c);
                            break;
                        }
                        VoiceCmd::SpeakText { .. }
                        | VoiceCmd::RefreshStatus => {}
                        VoiceCmd::SetTtsEnabled(enabled) => {
                            ctx.tts_enabled = enabled;
                        }
                        VoiceCmd::SetContinuousMode(enabled) => {
                            ctx.continuous_mode = enabled;
                        }
                    }
                } else {
                    return Some(VoiceCmd::Shutdown);
                }
            }
            ws_opt = ws_rx.next() => {
                match ws_opt {
                    Some(Ok(Message::Text(raw))) => {
                        if let Ok(v) = serde_json::from_str::<Value>(raw.as_str()) {
                            match v.get("type").and_then(Value::as_str).unwrap_or("") {
                                "partial" | "segment" => {
                                    let t = v.get("text").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                                    if !t.is_empty() {
                                        last_partial = t.clone();
                                        ctx.emit(VoiceEvent::PartialTranscript(t));
                                    }
                                }
                                "final" => {
                                    let t = v.get("text").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                                    if !t.is_empty() {
                                        final_text = Some(t);
                                    }
                                    break;
                                }
                                "error" => {
                                    let msg = v.get("message").and_then(Value::as_str).unwrap_or("ASR 服务异常");
                                    ctx.emit(VoiceEvent::Error(msg.to_owned()));
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                    Some(Ok(Message::Ping(p))) => {
                        let _ = ws_tx.send(Message::Pong(p)).await;
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }

    let _ = ws_tx.close().await;
    if let Some(cmd_text) = final_text.or_else(|| (!last_partial.is_empty()).then_some(last_partial))
    {
        ctx.emit(VoiceEvent::FinalLiveCommand(cmd_text));
    } else if deferred_cmd.is_none() {
        ctx.emit(VoiceEvent::Notice("未识别到清晰指令".to_owned()));
    }
    ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
    if deferred_cmd.is_none() {
        ctx.emit(VoiceEvent::SessionEnded);
    }
    deferred_cmd
}

struct DuplexAudioOut {
    stdin: Option<ChildStdin>,
    child: Child,
    sample_rate: u32,
}

async fn kill_duplex_player(
    player: &mut Option<DuplexAudioOut>,
    drain_wait: &mut Option<JoinHandle<()>>,
) {
    if let Some(handle) = drain_wait.take() {
        handle.abort();
    }
    if let Some(mut p) = player.take() {
        drop(p.stdin.take());
        let _ = p.child.kill().await;
    }
}

struct DuplexSessionOpts {
    call_id: Option<String>,
    opening_line: Option<String>,
    initial_user_text: Option<String>,
    initial_user_images: Vec<VoiceImageInput>,
    initial_idle_timeout_secs: u64,
    is_proactive_outreach: bool,
    start_mic: bool,
}

fn build_text_input_ws_payload(text: &str, images: &[VoiceImageInput]) -> String {
    if images.is_empty() {
        json!({ "type": "text_input", "text": text }).to_string()
    } else {
        let imgs: Vec<_> = images
            .iter()
            .take(4)
            .map(|img| {
                json!({
                    "mime_type": img.mime_type,
                    "data_base64": img.data_base64,
                })
            })
            .collect();
        json!({ "type": "text_input", "text": text, "images": imgs }).to_string()
    }
}

async fn run_full_duplex_session(
    ctx: &mut VoiceEngineCtx,
    cmd_rx: &mut tokio_mpsc::UnboundedReceiver<VoiceCmd>,
    opts: Option<DuplexSessionOpts>,
) -> Option<VoiceCmd> {
    ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Connecting));
    let start_mic = opts.as_ref().map(|p| p.start_mic).unwrap_or(true);
    let initial_idle_timeout_secs = opts
        .as_ref()
        .map(|p| p.initial_idle_timeout_secs)
        .unwrap_or(0);
    let has_idle_timeout = initial_idle_timeout_secs > 0;
    let is_proactive_outreach = opts
        .as_ref()
        .is_some_and(|p| p.is_proactive_outreach);
    let has_opening_line = opts
        .as_ref()
        .and_then(|p| p.opening_line.as_deref())
        .is_some_and(|s| !s.trim().is_empty());
    let initial_user_text = opts
        .as_ref()
        .and_then(|p| p.initial_user_text.clone())
        .filter(|s| !s.trim().is_empty());
    let initial_user_images = opts
        .as_ref()
        .map(|p| p.initial_user_images.clone())
        .unwrap_or_default();
    let precheck_has_aec = start_mic && detect_pulse_echo_cancel_source().is_some();
    let mut ws_url = match opts.as_ref() {
        Some(o) if o.opening_line.is_some() || o.call_id.is_some() => {
            build_proactive_voice_session_ws_url(
                &ctx.base,
                "zh",
                o.call_id.as_deref(),
                o.opening_line.as_deref().unwrap_or(""),
            )
        }
        _ => build_voice_session_ws_url(&ctx.base, "zh"),
    };
    if precheck_has_aec {
        ws_url.push_str("&aec=1");
    }

    let stream = match tokio::time::timeout(Duration::from_secs(8), connect_async(&ws_url)).await {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(err)) => {
            ctx.emit(VoiceEvent::Error(format!("语音通话连接失败: {err}")));
            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
            ctx.emit(VoiceEvent::SessionEnded);
            return None;
        }
        Err(_) => {
            ctx.emit(VoiceEvent::Error("语音通话连接超时".to_owned()));
            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
            ctx.emit(VoiceEvent::SessionEnded);
            return None;
        }
    };

    let (mut ws_tx, mut ws_rx) = stream.split();
    if !ctx.tts_enabled {
        let cfg_msg = json!({ "type": "config", "tts_enabled": false }).to_string();
        let _ = ws_tx.send(Message::Text(cfg_msg.into())).await;
    }

    let (mut mic_child, mut mic_stdout, client_has_aec) = if start_mic {
        if ws_tx
            .send(Message::Text(r#"{"type":"start_listening"}"#.into()))
            .await
            .is_err()
        {
            ctx.emit(VoiceEvent::Error("语音会话初始化失败".to_owned()));
            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
            ctx.emit(VoiceEvent::SessionEnded);
            return None;
        }

        let (mut child, has_aec) = match spawn_mic_recorder() {
            Ok(pair) => pair,
            Err(err) => {
                let _ = ws_tx
                    .send(Message::Text(r#"{"type":"cancel_listening"}"#.into()))
                    .await;
                let _ = ws_tx.close().await;
                ctx.emit(VoiceEvent::Error(err));
                ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
                ctx.emit(VoiceEvent::SessionEnded);
                return None;
            }
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill().await;
            let _ = ws_tx.close().await;
            ctx.emit(VoiceEvent::Error("麦克风输出流打开失败".to_owned()));
            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
            ctx.emit(VoiceEvent::SessionEnded);
            return None;
        };
        (Some(child), Some(stdout), has_aec)
    } else {
        (None, None, false)
    };
    let rest_phase = if start_mic {
        VoicePhase::Listening
    } else {
        VoicePhase::Idle
    };

    let mut pcm_buf = vec![0u8; PCM_CHUNK_BYTES];
    let mut last_level_emit = Instant::now() - Duration::from_millis(100);
    let mut pending_sample_rate = DEFAULT_TTS_RATE_HZ;
    let mut duplex_player: Option<DuplexAudioOut> = None;
    let mut drain_wait: Option<JoinHandle<()>> = None;
    let (done_tx, mut done_rx) = tokio_mpsc::unbounded_channel::<()>();
    let mut speaking_announced = false;
    let mut in_speaking_state = false;
    let mut echo_tail_until: Option<Instant> = None;
    let mut proactive_opening_pending = false;
    let session_started_at = Instant::now();
    let mut user_turn_count: u32 = 0;
    let mut thinking_active = false;
    let mut waiting_for_reply_since: Option<Instant> = None;
    let mut idle_tick = tokio::time::interval(Duration::from_secs(1));
    let mut deferred_cmd: Option<VoiceCmd> = None;

    if has_opening_line {
        speaking_announced = true;
        in_speaking_state = true;
        proactive_opening_pending = true;
        let _ = ws_tx
            .send(Message::Text(r#"{"type":"assistant_playback","speaking":true}"#.into()))
            .await;
        ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Speaking));
    } else if initial_user_text.is_some() || !initial_user_images.is_empty() {
        let user_text = initial_user_text.unwrap_or_else(|| "请看看这张截图".to_owned());
        user_turn_count = 1;
        thinking_active = true;
        let payload = build_text_input_ws_payload(&user_text, &initial_user_images);
        let _ = ws_tx.send(Message::Text(payload.into())).await;
        ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Thinking));
    } else {
        ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Listening));
    }

    loop {
        tokio::select! {
            biased;
            cmd_opt = cmd_rx.recv() => {
                match cmd_opt {
                    None | Some(VoiceCmd::Shutdown) => {
                        deferred_cmd = Some(VoiceCmd::Shutdown);
                        break;
                    }
                    Some(VoiceCmd::StopListening) => {
                        break;
                    }
                    Some(VoiceCmd::StartWakeStandby) => {
                        deferred_cmd = Some(VoiceCmd::StartWakeStandby);
                        break;
                    }
                    Some(VoiceCmd::StartListening { mode: VoiceMode::FullDuplex }) => {
                        if !start_mic {
                            deferred_cmd =
                                Some(VoiceCmd::StartListening { mode: VoiceMode::FullDuplex });
                            break;
                        }
                    }
                    Some(VoiceCmd::StartListening { mode: VoiceMode::LiveControl }) => {
                        deferred_cmd = Some(VoiceCmd::StartListening { mode: VoiceMode::LiveControl });
                        break;
                    }
                    Some(VoiceCmd::SendTextInput { text, images }) => {
                        let clean = text.trim();
                        if !clean.is_empty() || !images.is_empty() {
                            let final_text = if clean.is_empty() {
                                "请看看这张截图"
                            } else {
                                clean
                            };
                            kill_duplex_player(&mut duplex_player, &mut drain_wait).await;
                            speaking_announced = false;
                            in_speaking_state = false;
                            echo_tail_until = None;
                            proactive_opening_pending = false;
                            user_turn_count = user_turn_count.saturating_add(1);
                            thinking_active = true;
                            waiting_for_reply_since = None;
                            let payload = build_text_input_ws_payload(final_text, &images);
                            if ws_tx.send(Message::Text(payload.into())).await.is_err() {
                                deferred_cmd = Some(VoiceCmd::SendTextInput {
                                    text: final_text.to_owned(),
                                    images,
                                });
                                break;
                            }
                            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Thinking));
                        }
                    }
                    Some(cmd @ VoiceCmd::StartProactiveDialogue { .. })
                    | Some(cmd @ VoiceCmd::StartFullDuplexWithUserText { .. }) => {
                        deferred_cmd = Some(cmd);
                        break;
                    }
                    Some(VoiceCmd::SetTtsEnabled(enabled)) => {
                        ctx.tts_enabled = enabled;
                        let cfg_msg = json!({ "type": "config", "tts_enabled": enabled }).to_string();
                        let _ = ws_tx.send(Message::Text(cfg_msg.into())).await;
                        if !enabled {
                            kill_duplex_player(&mut duplex_player, &mut drain_wait).await;
                            if speaking_announced || in_speaking_state {
                                speaking_announced = false;
                                in_speaking_state = false;
                                proactive_opening_pending = false;
                                waiting_for_reply_since = Some(Instant::now());
                                let _ = ws_tx
                                    .send(Message::Text(r#"{"type":"assistant_playback","speaking":false}"#.into()))
                                    .await;
                                ctx.emit(VoiceEvent::PhaseChanged(rest_phase));
                            }
                        }
                    }
                    Some(VoiceCmd::SetContinuousMode(enabled)) => {
                        ctx.continuous_mode = enabled;
                    }
                    Some(VoiceCmd::InterruptPlayback) => {
                        kill_duplex_player(&mut duplex_player, &mut drain_wait).await;
                        speaking_announced = false;
                        in_speaking_state = false;
                        echo_tail_until = None;
                        proactive_opening_pending = false;
                        waiting_for_reply_since = Some(Instant::now());
                        let _ = ws_tx.send(Message::Text(r#"{"type":"barge_in"}"#.into())).await;
                        let _ = ws_tx
                            .send(Message::Text(r#"{"type":"assistant_playback","speaking":false}"#.into()))
                            .await;
                        ctx.emit(VoiceEvent::PhaseChanged(rest_phase));
                    }
                    Some(VoiceCmd::SpeakText { text }) => {
                        let clean = prepare_tts_summary(&text);
                        if !clean.is_empty() {
                            waiting_for_reply_since = None;
                            thinking_active = false;
                            let payload = json!({ "type": "speak", "text": clean }).to_string();
                            let _ = ws_tx.send(Message::Text(payload.into())).await;
                        }
                    }
                    Some(VoiceCmd::RefreshStatus) => {}
                }
            }
            Some(()) = done_rx.recv() => {
                let was_opening = proactive_opening_pending;
                if speaking_announced || in_speaking_state {
                    speaking_announced = false;
                    in_speaking_state = false;
                    echo_tail_until = Some(Instant::now() + Duration::from_millis(ECHO_TAIL_GRACE_MS));
                    proactive_opening_pending = false;
                    waiting_for_reply_since = Some(Instant::now());
                    let _ = ws_tx
                        .send(Message::Text(r#"{"type":"assistant_playback","speaking":false}"#.into()))
                        .await;
                    if start_mic && !ctx.continuous_mode && !was_opening && user_turn_count > 0 {
                        break;
                    }
                    ctx.emit(VoiceEvent::PhaseChanged(rest_phase));
                }
            }
            _ = idle_tick.tick(), if has_idle_timeout => {
                // Safety valve if proactive opening TTS produced no audio within 5s
                if proactive_opening_pending
                    && session_started_at.elapsed() >= Duration::from_secs(5)
                {
                    proactive_opening_pending = false;
                    speaking_announced = false;
                    waiting_for_reply_since = Some(Instant::now());
                    let _ = ws_tx
                        .send(Message::Text(r#"{"type":"assistant_playback","speaking":false}"#.into()))
                        .await;
                    ctx.emit(VoiceEvent::PhaseChanged(rest_phase));
                }
                if !speaking_announced && !thinking_active {
                    let wait_start = *waiting_for_reply_since.get_or_insert_with(Instant::now);
                    let limit_secs = if !start_mic {
                        initial_idle_timeout_secs
                    } else if user_turn_count == 0 {
                        initial_idle_timeout_secs
                    } else {
                        45
                    };
                    if limit_secs > 0 && wait_start.elapsed() >= Duration::from_secs(limit_secs) {
                        if user_turn_count == 0 && is_proactive_outreach {
                            ctx.emit(VoiceEvent::ProactiveTimedOut);
                        } else if start_mic {
                            ctx.emit(VoiceEvent::Notice("已退回待机，随时可语音唤醒".to_owned()));
                        }
                        break;
                    }
                }
            }
            read_res = async {
                match mic_stdout.as_mut() {
                    Some(stdout) => stdout.read(&mut pcm_buf).await,
                    None => std::future::pending().await,
                }
            } => {
                match read_res {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        // Always drain `mic_stdout` so `parecord` never queues stale frames,
                        // but suppress forwarding to ASR while loudspeaker TTS is playing + room
                        // echo-tail grace unless a real PipeWire AEC source is attached.
                        let echo_blocked = !client_has_aec
                            && (speaking_announced
                                || in_speaking_state
                                || echo_tail_until.is_some_and(|t| Instant::now() < t));
                        if echo_blocked {
                            if last_level_emit.elapsed() >= Duration::from_millis(66) {
                                last_level_emit = Instant::now();
                                ctx.emit(VoiceEvent::InputLevel(0.0));
                            }
                            continue;
                        }
                        let slice = &pcm_buf[..n];
                        let rms = compute_pcm16_rms(slice);
                        if last_level_emit.elapsed() >= Duration::from_millis(66) {
                            last_level_emit = Instant::now();
                            ctx.emit(VoiceEvent::InputLevel((rms * 5.0).clamp(0.0, 1.0)));
                        }
                        if ws_tx.send(Message::Binary(slice.to_vec().into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
            ws_opt = ws_rx.next() => {
                match ws_opt {
                    Some(Ok(Message::Text(raw))) => {
                        if let Ok(v) = serde_json::from_str::<Value>(raw.as_str()) {
                            match v.get("type").and_then(Value::as_str).unwrap_or("") {
                                "state" => {
                                    let st = v.get("state").and_then(Value::as_str).unwrap_or("");
                                    match st {
                                        "interrupted" => {
                                            kill_duplex_player(&mut duplex_player, &mut drain_wait).await;
                                            speaking_announced = false;
                                            in_speaking_state = false;
                                            echo_tail_until = None;
                                            proactive_opening_pending = false;
                                            thinking_active = false;
                                            waiting_for_reply_since = Some(Instant::now());
                                            let _ = ws_tx
                                                .send(Message::Text(r#"{"type":"assistant_playback","speaking":false}"#.into()))
                                                .await;
                                            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Listening));
                                        }
                                        "transcribing" => {
                                            thinking_active = true;
                                            waiting_for_reply_since = None;
                                            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Transcribing));
                                        }
                                        "thinking" => {
                                            thinking_active = true;
                                            waiting_for_reply_since = None;
                                            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Thinking));
                                        }
                                        "speaking" => {
                                            thinking_active = false;
                                            in_speaking_state = true;
                                            waiting_for_reply_since = None;
                                            ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Speaking));
                                        }
                                        "listening" => {
                                            thinking_active = false;
                                            waiting_for_reply_since = Some(Instant::now());
                                            if !speaking_announced {
                                                in_speaking_state = false;
                                                ctx.emit(VoiceEvent::PhaseChanged(rest_phase));
                                            }
                                        }
                                        "idle" => {
                                            thinking_active = false;
                                            if !speaking_announced && !in_speaking_state {
                                                waiting_for_reply_since = Some(Instant::now());
                                                ctx.emit(VoiceEvent::PhaseChanged(rest_phase));
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                "asr_partial" => {
                                    let t = v.get("text").and_then(Value::as_str).unwrap_or("").trim();
                                    if !t.is_empty() {
                                        waiting_for_reply_since = Some(Instant::now());
                                        ctx.emit(VoiceEvent::PartialTranscript(t.to_owned()));
                                    }
                                }
                                "asr_final" => {
                                    let t = v.get("text").and_then(Value::as_str).unwrap_or("").trim();
                                    let ignored = v.get("ignored").and_then(Value::as_bool) == Some(true);
                                    if ignored && !is_end_dialogue_voice_command(t) {
                                        continue;
                                    }
                                    let deferred_to_live = v
                                        .get("deferred_to_live")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false);
                                    if !t.is_empty() {
                                        user_turn_count = user_turn_count.saturating_add(1);
                                        waiting_for_reply_since = Some(Instant::now());
                                        ctx.emit(VoiceEvent::UserUtterance {
                                            text: t.to_owned(),
                                            deferred_to_live,
                                        });
                                    }
                                }
                                "assistant_tool" => {
                                    thinking_active = true;
                                    waiting_for_reply_since = None;
                                    let lbl = v
                                        .get("label")
                                        .or_else(|| v.get("name"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .trim();
                                    if !lbl.is_empty() {
                                        ctx.emit(VoiceEvent::Notice(format!("🔧 {lbl}…")));
                                    }
                                }
                                "assistant_delta" => {
                                    let t = v.get("text").and_then(Value::as_str).unwrap_or("");
                                    if !t.is_empty() {
                                        ctx.emit(VoiceEvent::AssistantDelta(t.to_owned()));
                                    }
                                }
                                "assistant_done" => {
                                    thinking_active = false;
                                    let t = v.get("text").and_then(Value::as_str).unwrap_or("").trim();
                                    if !t.is_empty() {
                                        ctx.emit(VoiceEvent::AssistantReply(t.to_owned()));
                                    }
                                    if !ctx.tts_enabled && duplex_player.is_none() {
                                        speaking_announced = false;
                                        in_speaking_state = false;
                                        waiting_for_reply_since = Some(Instant::now());
                                        if start_mic && !ctx.continuous_mode && user_turn_count > 0 {
                                            break;
                                        }
                                        ctx.emit(VoiceEvent::PhaseChanged(rest_phase));
                                    }
                                }
                                "tts_chunk_meta" => {
                                    in_speaking_state = true;
                                    echo_tail_until = None;
                                    if let Some(sr) = v.get("sample_rate").and_then(Value::as_u64) {
                                        pending_sample_rate = sr.clamp(8_000, 96_000) as u32;
                                    }
                                }
                                "tts_done" => {
                                    let was_opening = proactive_opening_pending;
                                    proactive_opening_pending = false;
                                    if let Some(mut p) = duplex_player.take() {
                                        drop(p.stdin.take());
                                        let tx = done_tx.clone();
                                        if let Some(old) = drain_wait.take() {
                                            old.abort();
                                        }
                                        drain_wait = Some(tokio::spawn(async move {
                                            if tokio::time::timeout(
                                                Duration::from_secs(24),
                                                p.child.wait(),
                                            )
                                            .await
                                            .is_err()
                                            {
                                                let _ = p.child.kill().await;
                                            }
                                            let _ = tx.send(());
                                        }));
                                    } else {
                                        speaking_announced = false;
                                        in_speaking_state = false;
                                        waiting_for_reply_since = Some(Instant::now());
                                        let _ = ws_tx
                                            .send(Message::Text(r#"{"type":"assistant_playback","speaking":false}"#.into()))
                                            .await;
                                        if start_mic && !ctx.continuous_mode && !was_opening && user_turn_count > 0 {
                                            break;
                                        }
                                        ctx.emit(VoiceEvent::PhaseChanged(rest_phase));
                                    }
                                }
                                "error" => {
                                    thinking_active = false;
                                    let msg = v.get("message").and_then(Value::as_str).unwrap_or("语音会话异常");
                                    ctx.emit(VoiceEvent::Error(msg.to_owned()));
                                }
                                _ => {}
                            }
                        }
                    }
                    Some(Ok(Message::Binary(pcm_bytes))) => {
                        proactive_opening_pending = false;
                        waiting_for_reply_since = None;
                        let need_respawn = duplex_player
                            .as_ref()
                            .is_none_or(|p| p.sample_rate != pending_sample_rate);
                        if need_respawn {
                            kill_duplex_player(&mut duplex_player, &mut drain_wait).await;
                            match spawn_pcm_player(pending_sample_rate) {
                                Ok(mut child) => {
                                    let stdin = child.stdin.take();
                                    duplex_player = Some(DuplexAudioOut {
                                        stdin,
                                        child,
                                        sample_rate: pending_sample_rate,
                                    });
                                }
                                Err(err) => {
                                    ctx.emit(VoiceEvent::Error(err));
                                }
                            }
                        }
                        if let Some(p) = duplex_player.as_mut() {
                            if let Some(stdin) = p.stdin.as_mut() {
                                if stdin.write_all(pcm_bytes.as_ref()).await.is_ok() {
                                    if !speaking_announced {
                                        speaking_announced = true;
                                        let _ = ws_tx
                                            .send(Message::Text(r#"{"type":"assistant_playback","speaking":true}"#.into()))
                                            .await;
                                        ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Speaking));
                                    }
                                } else {
                                    kill_duplex_player(&mut duplex_player, &mut drain_wait).await;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Ping(p))) => {
                        let _ = ws_tx.send(Message::Pong(p)).await;
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }

    if let Some(mut child) = mic_child.take() {
        let _ = child.kill().await;
    }
    kill_duplex_player(&mut duplex_player, &mut drain_wait).await;
    let _ = ws_tx
        .send(Message::Text(r#"{"type":"cancel_listening"}"#.into()))
        .await;
    let _ = ws_tx.close().await;
    ctx.emit(VoiceEvent::InputLevel(0.0));
    ctx.emit(VoiceEvent::PhaseChanged(VoicePhase::Idle));
    if deferred_cmd.is_none() {
        ctx.emit(VoiceEvent::SessionEnded);
    }
    deferred_cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_voice_websocket_urls_from_http_and_https_bases() {
        let asr_url = build_asr_stream_ws_url("http://127.0.0.1:8000/", "zh");
        assert!(asr_url.starts_with("ws://127.0.0.1:8000/api/audio/stream?language=zh&continuous=1&prompt="));
        assert_eq!(
            build_voice_session_ws_url("https://dev.astmora.local:8443/", "zh"),
            "wss://dev.astmora.local:8443/api/voice/session?agent_id=intelligence-hub&session_id=main&continuous=true&tts_format=pcm&language=zh&client=pet"
        );
        let proactive_url = build_proactive_voice_session_ws_url(
            "http://127.0.0.1:8000",
            "zh",
            Some("vcall-1"),
            "你好",
        );
        assert!(proactive_url.contains("agent_id=intelligence-hub&session_id=main"));
        assert!(proactive_url.contains("client=pet"));
        assert!(!proactive_url.contains("defer_actions"));
        assert!(!proactive_url.contains("fast_voice"));
        assert!(proactive_url.contains("&call_id=vcall-1"));
        assert!(proactive_url.contains("&opening_line=%E4%BD%A0%E5%A5%BD"));
    }

    #[test]
    fn computes_pcm16_rms_safely() {
        assert_eq!(compute_pcm16_rms(&[]), 0.0);
        assert_eq!(compute_pcm16_rms(&[0x7f]), 0.0);
        assert_eq!(compute_pcm16_rms(&[0, 0, 0, 0]), 0.0);

        let loud: Vec<u8> = [16_384i16, -16_384i16]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        let rms = compute_pcm16_rms(&loud);
        assert!((rms - 0.5).abs() < 0.01, "expected ~0.5 RMS, got {rms}");
    }

    #[test]
    fn prepares_clean_utf8_tts_summary() {
        assert_eq!(prepare_tts_summary("   "), "");
        assert_eq!(
            prepare_tts_summary("已启动「**微信**」 · 142ms"),
            "已启动「 微信 」"
        );
        let long = "打开".repeat(80);
        let trimmed = prepare_tts_summary(&long);
        assert_eq!(trimmed.chars().count(), 96);
    }

    #[test]
    fn voice_mode_labels_match_modes() {
        assert_eq!(VoiceMode::LiveControl.label(), "声控");
        assert_eq!(VoiceMode::FullDuplex.label(), "对话");
    }
}
