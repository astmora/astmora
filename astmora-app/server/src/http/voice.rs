use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use axum::{
    extract::{
        ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::StatusCode,
    response::IntoResponse,
    Extension, Json,
};
use chrono::Utc;
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch, Mutex};
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest, http::HeaderValue as WsHeaderValue, Message as UpstreamWsMsg,
};

use astmora_core::{
    domain::{NewHistoryEntry, SessionEntry},
    llm::MessageRole,
};

use crate::{
    bus::{
        NewVoiceCall, VoiceCallKind, VoiceCallStatus, VoiceCallUrgency, DEFAULT_CALL_TIMEOUT_SECS,
        MAX_CALL_TIMEOUT_SECS, MIN_CALL_TIMEOUT_SECS,
    },
    devices::{
        control_tool::DeviceControlToolProvider,
        live_control::LiveConfirmBroker,
        live_motor::MotorEpisodeRegistry,
        live_planner::LivePlannerEvent,
        takeover::{ControlMode, DeviceTakeoverArbiter},
    },
    domain::{HUB_AGENT_ID, MAIN_SESSION_ID},
    mesh::MeshManager,
    runtime::{RuntimeEvent, TurnRequest},
};

use super::{
    audio::{
        resolve_asr_config, resolve_tts_config, resolve_voiceprint_settings,
        synthesize_speech_stream_upstream, synthesize_speech_upstream, SpeechRequest,
    },
    ApiError, AppState,
};

const UPSTREAM_ASR_CONNECT_TIMEOUT_SECS: u64 = 10;

#[derive(Debug, Default, Deserialize)]
pub struct VoiceSessionQuery {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub tts_format: Option<String>,
    #[serde(default)]
    pub continuous: bool,
    #[serde(default)]
    pub call_id: Option<String>,
    #[serde(default)]
    pub opening_line: Option<String>,
    #[serde(default)]
    pub speaker_verify: Option<bool>,
    #[serde(default)]
    pub speaker_threshold: Option<f32>,
    #[serde(default)]
    pub defer_actions: bool,
    #[serde(default)]
    pub client: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct InitiateVoiceCallBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub agent_name: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    pub reason: String,
    #[serde(default)]
    pub opening_line: Option<String>,
    #[serde(default)]
    pub urgency: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct RespondVoiceCallBody {
    pub action: String,
    #[serde(default)]
    pub resolved_by: Option<String>,
}

/// `POST /api/voice/calls` — Initiate a proactive outbound voice call to connected clients.
pub async fn initiate_call(
    State(state): State<AppState>,
    Json(body): Json<InitiateVoiceCallBody>,
) -> Result<Json<Value>, ApiError> {
    let reason = body.reason.trim();
    if reason.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "reason must not be empty",
        ));
    }
    let agent_id = body
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(HUB_AGENT_ID)
        .to_owned();
    let agent_name = body
        .agent_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            if agent_id == HUB_AGENT_ID {
                "智能中枢".to_owned()
            } else {
                agent_id.clone()
            }
        });
    let session_id = body
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MAIN_SESSION_ID)
        .to_owned();
    let opening_line = body
        .opening_line
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("你好，我是{agent_name}，有件事想电话跟你说一下：{reason}"));
    let urgency = body
        .urgency
        .as_deref()
        .map(VoiceCallUrgency::parse)
        .unwrap_or(VoiceCallUrgency::Normal);
    let timeout_secs = body
        .timeout_secs
        .unwrap_or(DEFAULT_CALL_TIMEOUT_SECS)
        .clamp(MIN_CALL_TIMEOUT_SECS, MAX_CALL_TIMEOUT_SECS);

    let call = state.bus.initiate_voice_call(NewVoiceCall {
        kind: VoiceCallKind::Hub,
        agent_id,
        agent_name,
        session_id,
        reason: reason.to_owned(),
        opening_line,
        urgency,
        timeout_secs,
        group_id: None,
        group_name: None,
        room_id: None,
        participant_count: None,
    });
    Ok(Json(json!({
        "ok": true,
        "call": call,
    })))
}

/// `GET /api/voice/calls/active` — List currently ringing outbound calls.
pub async fn list_active_calls(State(state): State<AppState>) -> Json<Value> {
    let calls = state.bus.voice_calls().list_active();
    Json(json!({
        "ok": true,
        "calls": calls,
    }))
}

/// `POST /api/voice/calls/{call_id}/respond` — Answer, decline, or cancel an incoming call.
pub async fn respond_call(
    State(state): State<AppState>,
    Path(call_id): Path<String>,
    group_voice: Option<axum::Extension<crate::group_voice::GroupVoiceManager>>,
    Json(body): Json<RespondVoiceCallBody>,
) -> Result<Json<Value>, ApiError> {
    let next_status = match body.action.trim().to_ascii_lowercase().as_str() {
        "answer" | "answered" | "accept" => VoiceCallStatus::Answered,
        "decline" | "declined" | "reject" => VoiceCallStatus::Declined,
        "cancel" | "cancelled" | "hangup" => VoiceCallStatus::Cancelled,
        other => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("unsupported action `{other}` (expected answer|decline|cancel)"),
            ));
        }
    };
    let Some(updated) =
        state
            .bus
            .respond_voice_call(&call_id, next_status, body.resolved_by)
    else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("voice call `{call_id}` not found"),
        ));
    };
    if updated.kind == VoiceCallKind::Group && next_status == VoiceCallStatus::Declined {
        if let (Some(axum::Extension(gv)), Some(gid)) = (group_voice, updated.group_id.as_deref()) {
            let _ = gv.decline_call(gid).await;
        }
    }
    Ok(Json(json!({
        "ok": true,
        "call": updated,
    })))
}

enum OutboundWs {
    Text(String),
    AudioChunk { meta: String, bytes: Vec<u8> },
}

#[derive(Clone, Debug)]
struct VoiceRuntimeConfig {
    agent_id: String,
    session_id: String,
    voice: Option<String>,
    language: Option<String>,
    instructions: Option<String>,
    tts_format: String,
    tts_enabled: bool,
    continuous: bool,
    voiceprint_enabled: bool,
    voiceprint_threshold: f32,
    call_id: Option<String>,
    opening_line: Option<String>,
    defer_actions: bool,
    is_pet_client: bool,
}

#[derive(Debug)]
struct TtsJob {
    turn_id: u64,
    seq: u32,
    text: String,
    voice: Option<String>,
    language: Option<String>,
    instructions: Option<String>,
    response_format: String,
    is_final_marker: bool,
}

enum InternalEvent {
    SpeechStart {
        _asr_gen: u64,
        barge_in: bool,
    },
    SpeechDiscarded {
        _asr_gen: u64,
    },
    SpeakerRejected {
        _asr_gen: u64,
        score: f64,
        threshold: f64,
        preview: String,
    },
    AsrFinal {
        asr_gen: u64,
        text: String,
        language: String,
        speaker_verified: Option<bool>,
        speaker_score: Option<f64>,
        speaker_name: Option<String>,
    },
    AsrClosed {
        asr_gen: u64,
        error: Option<String>,
    },
}

struct ActiveAsrHandle {
    asr_gen: u64,
    tx: mpsc::UnboundedSender<UpstreamWsMsg>,
    reader_task: tokio::task::JoinHandle<()>,
}

impl ActiveAsrHandle {
    fn cancel(self) {
        let _ = self
            .tx
            .send(UpstreamWsMsg::Text(r#"{"type":"cancel"}"#.into()));
        let _ = self.tx.send(UpstreamWsMsg::Close(None));
        self.reader_task.abort();
    }
}

/// `GET /api/voice/session` — Unified full-duplex voice conversation WebSocket for `intelligence-hub`
/// (or any Astmora agent).
///
/// Orchestrates:
/// 1. Real-time PCM16 streaming ASR (via `ASTMORA_ASR_ENDPOINT` `/v1/audio/stream`)
/// 2. Live streaming `Runtime::run_turn` execution synced into the agent's session (`main` by default)
/// 3. Streaming Markdown cleanup + low-latency sentence chunking -> sequential `ASTMORA_TTS_ENDPOINT`
///    synthesis with atomic `(tts_chunk_meta + Binary)` framing
/// 4. Sub-millisecond `barge_in` interruption (cancels TTS queue + `runtime.stop`).
pub async fn session(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Query(query): Query<VoiceSessionQuery>,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, ApiError> {
    let agent_id = query
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(HUB_AGENT_ID)
        .to_owned();
    let session_id = query
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MAIN_SESSION_ID)
        .to_owned();
    let tts_format = match query
        .tts_format
        .as_deref()
        .map(str::trim)
        .unwrap_or("wav")
        .to_ascii_lowercase()
        .as_str()
    {
        "pcm" => "pcm",
        "mp3" => "mp3",
        "ogg" | "opus" => "ogg",
        _ => "wav",
    }
    .to_owned();

    let (default_vp_enabled, default_vp_threshold) = resolve_voiceprint_settings(&state);
    let voiceprint_enabled = query.speaker_verify.unwrap_or(default_vp_enabled);
    let voiceprint_threshold = query
        .speaker_threshold
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.25, 0.90))
        .unwrap_or(default_vp_threshold);

    let cfg = VoiceRuntimeConfig {
        agent_id,
        session_id,
        voice: query
            .voice
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        language: query
            .language
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        instructions: query
            .instructions
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        tts_format,
        tts_enabled: true,
        continuous: query.continuous,
        voiceprint_enabled,
        voiceprint_threshold,
        call_id: query
            .call_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        opening_line: query
            .opening_line
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        defer_actions: query.defer_actions,
        is_pet_client: query.defer_actions
            || query
                .client
                .as_deref()
                .is_some_and(|c| c.trim().eq_ignore_ascii_case("pet")),
    };
    let mesh_opt = mesh.map(|e| e.0);

    Ok(ws.on_upgrade(move |socket| async move {
        handle_voice_session(socket, state, mesh_opt, cfg).await;
    }))
}

fn send_json(out_tx: &mpsc::UnboundedSender<OutboundWs>, val: Value) {
    let _ = out_tx.send(OutboundWs::Text(val.to_string()));
}

async fn handle_voice_session(
    socket: WebSocket,
    state: AppState,
    mesh: Option<MeshManager>,
    initial_cfg: VoiceRuntimeConfig,
) {
    // Non-pet voice calls (e.g. Workbench VoiceCallDialog / Mobile voice call) notify the desktop
    // pet via AttentionBus so its background wake mic automatically pauses and never causes
    // cross-process self-echo or double-listening collisions.
    let _external_voice_guard =
        (!initial_cfg.is_pet_client).then(|| state.bus.enter_external_voice_session());
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<OutboundWs>();

    // Single ordered WebSocket writer guarantees `tts_chunk_meta` + `Binary` pairs are never interleaved.
    let writer_task = tokio::spawn(async move {
        while let Some(item) = out_rx.recv().await {
            match item {
                OutboundWs::Text(text) => {
                    if ws_tx.send(AxumWsMsg::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                OutboundWs::AudioChunk { meta, bytes } => {
                    if ws_tx.send(AxumWsMsg::Text(meta.into())).await.is_err() {
                        break;
                    }
                    if ws_tx.send(AxumWsMsg::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = ws_tx.close().await;
    });

    let asr_configured = resolve_asr_config(&state).ok().flatten().is_some();
    let tts_cfg_init = resolve_tts_config(&state).ok().flatten();
    let tts_configured = tts_cfg_init.is_some();
    let effective_voice = initial_cfg
        .voice
        .clone()
        .or_else(|| tts_cfg_init.as_ref().map(|c| c.voice.clone()))
        .unwrap_or_else(|| "Vivian".to_owned());

    send_json(
        &out_tx,
        json!({
            "type": "ready",
            "agent_id": initial_cfg.agent_id,
            "session_id": initial_cfg.session_id,
            "asr_configured": asr_configured,
            "tts_configured": tts_configured,
            "voice": effective_voice,
            "tts_format": initial_cfg.tts_format,
            "vad_mode": if initial_cfg.continuous { "silero_server" } else { "client" },
            "voiceprint_enabled": initial_cfg.voiceprint_enabled,
            "voiceprint_threshold": initial_cfg.voiceprint_threshold,
        }),
    );
    send_json(
        &out_tx,
        json!({ "type": "state", "state": "idle", "turn_id": 0 }),
    );

    let cfg = Arc::new(Mutex::new(initial_cfg));
    let active_turn_gen = Arc::new(AtomicU64::new(0));
    let (gen_tx, gen_rx) = watch::channel(0u64);
    let (tts_tx, tts_rx) = mpsc::unbounded_channel::<TtsJob>();
    let (internal_tx, mut internal_rx) = mpsc::unbounded_channel::<InternalEvent>();

    // Dedicated sequential TTS worker: synthesizes sentences back-to-back in FIFO order and
    // cancels instantly when `active_turn_gen` advances on barge-in or a new turn.
    let tts_worker = tokio::spawn(run_tts_worker(
        state.clone(),
        tts_rx,
        out_tx.clone(),
        active_turn_gen.clone(),
        gen_rx,
    ));

    let mut asr_gen_counter: u64 = 0;
    let mut active_asr: Option<ActiveAsrHandle> = None;
    let mut active_turn_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut session_had_user_turn = false;
    let mut has_proactive_opening = false;
    let mut last_was_bare_wake = false;

    // If answering a proactive call (`call_id` or `opening_line`), stop ringing everywhere and
    // immediately speak the opening line aloud while syncing call openings to the agent session.
    let (had_call_id, resolved_opening_line) = {
        let mut line = {
            let c = cfg.lock().await;
            c.opening_line.clone()
        };
        let call_id = {
            let c = cfg.lock().await;
            c.call_id.clone()
        };
        let has_cid = call_id.is_some();
        if let Some(cid) = call_id {
            if let Some(answered) = state.bus.respond_voice_call(
                &cid,
                VoiceCallStatus::Answered,
                Some("voice_session".to_owned()),
            ) {
                if line.is_none() && !answered.opening_line.trim().is_empty() {
                    line = Some(answered.opening_line);
                }
            } else if line.is_none() {
                if let Some(existing) = state.bus.voice_calls().get(&cid) {
                    if !existing.opening_line.trim().is_empty() {
                        line = Some(existing.opening_line);
                    }
                }
            }
        }
        (has_cid, line)
    };

    if let Some(opening) = resolved_opening_line.filter(|s| !s.trim().is_empty()) {
        let opening_turn = active_turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = gen_tx.send(opening_turn);
        let snap = cfg.lock().await.clone();

        has_proactive_opening = true;
        last_was_bare_wake = matches!(opening.trim(), "我在，你说" | "我在呢");

        send_json(
            &out_tx,
            json!({
                "type": "assistant_delta",
                "text": opening,
                "turn_id": opening_turn,
            }),
        );
        send_json(
            &out_tx,
            json!({
                "type": "assistant_done",
                "text": opening,
                "turn_id": opening_turn,
            }),
        );

        // Persist real outbound call openings (`call_id` present) into the agent session unless
        // already recorded by companion/proactive delivery; skip bare wake acks ("我在，你说").
        if had_call_id {
            let st_persist = state.clone();
            let aid = snap.agent_id.clone();
            let sid = snap.session_id.clone();
            let opening_persist = opening.clone();
            tokio::spawn(async move {
                persist_proactive_opening_to_session(&st_persist, &aid, &sid, &opening_persist)
                    .await;
            });
        }

        if snap.tts_enabled {
            let mut chunker = SpeechChunker::new();
            let mut seq: u32 = 0;
            let mut queued = false;
            for sentence in chunker.push_delta(&opening) {
                let _ = tts_tx.send(TtsJob {
                    turn_id: opening_turn,
                    seq,
                    text: sentence,
                    voice: snap.voice.clone(),
                    language: snap.language.clone(),
                    instructions: snap.instructions.clone(),
                    response_format: snap.tts_format.clone(),
                    is_final_marker: false,
                });
                seq += 1;
                queued = true;
            }
            if let Some(tail) = chunker.finish() {
                let _ = tts_tx.send(TtsJob {
                    turn_id: opening_turn,
                    seq,
                    text: tail,
                    voice: snap.voice.clone(),
                    language: snap.language.clone(),
                    instructions: snap.instructions.clone(),
                    response_format: snap.tts_format.clone(),
                    is_final_marker: false,
                });
                seq += 1;
                queued = true;
            }
            if queued {
                let _ = tts_tx.send(TtsJob {
                    turn_id: opening_turn,
                    seq,
                    text: String::new(),
                    voice: None,
                    language: None,
                    instructions: None,
                    response_format: snap.tts_format.clone(),
                    is_final_marker: true,
                });
            }
        }
    }

    loop {
        tokio::select! {
            client_frame = ws_rx.next() => {
                match client_frame {
                    Some(Ok(AxumWsMsg::Binary(pcm_bytes))) => {
                        if active_asr.is_none() {
                            asr_gen_counter += 1;
                            let cur_asr_gen = asr_gen_counter;
                            let (lang, is_cont, vp_on, vp_thr) = {
                                let c = cfg.lock().await;
                                (
                                    c.language.clone(),
                                    c.continuous,
                                    c.voiceprint_enabled,
                                    c.voiceprint_threshold,
                                )
                            };
                            match open_upstream_asr(
                                &state,
                                cur_asr_gen,
                                lang,
                                is_cont,
                                vp_on,
                                vp_thr,
                                out_tx.clone(),
                                internal_tx.clone(),
                            ).await {
                                Ok(handle) => {
                                    active_asr = Some(handle);
                                    if !is_cont {
                                        let tid = active_turn_gen.load(Ordering::SeqCst);
                                        send_json(&out_tx, json!({
                                            "type": "state",
                                            "state": "listening",
                                            "turn_id": tid,
                                        }));
                                    }
                                }
                                Err(err) => {
                                    send_json(&out_tx, json!({
                                        "type": "error",
                                        "code": "asr_connect_failed",
                                        "message": err,
                                    }));
                                    continue;
                                }
                            }
                        }
                        if let Some(asr) = active_asr.as_ref() {
                            let _ = asr.tx.send(UpstreamWsMsg::Binary(pcm_bytes));
                        }
                    }
                    Some(Ok(AxumWsMsg::Text(raw_text))) => {
                        let parsed: Value = match serde_json::from_str(raw_text.as_str()) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        let msg_type = parsed
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_ascii_lowercase();
                        match msg_type.as_str() {
                            "ping" => {
                                send_json(&out_tx, json!({ "type": "pong" }));
                            }
                            "set_config" => {
                                let mut c = cfg.lock().await;
                                if let Some(v) = parsed.get("voice").and_then(Value::as_str) {
                                    let trimmed = v.trim();
                                    c.voice = if trimmed.is_empty() { None } else { Some(trimmed.to_owned()) };
                                }
                                if let Some(v) = parsed.get("language").and_then(Value::as_str) {
                                    let trimmed = v.trim();
                                    c.language = if trimmed.is_empty() { None } else { Some(trimmed.to_owned()) };
                                }
                                if let Some(v) = parsed.get("instructions").and_then(Value::as_str) {
                                    let trimmed = v.trim();
                                    c.instructions = if trimmed.is_empty() { None } else { Some(trimmed.to_owned()) };
                                }
                                if let Some(enabled) = parsed.get("tts_enabled").and_then(Value::as_bool) {
                                    c.tts_enabled = enabled;
                                }
                                let mut vp_changed = false;
                                if let Some(vp_en) = parsed.get("voiceprint_enabled").and_then(Value::as_bool) {
                                    c.voiceprint_enabled = vp_en;
                                    vp_changed = true;
                                }
                                if let Some(vp_thr) = parsed.get("voiceprint_threshold").and_then(Value::as_f64) {
                                    if vp_thr.is_finite() {
                                        c.voiceprint_threshold = (vp_thr as f32).clamp(0.25, 0.90);
                                        vp_changed = true;
                                    }
                                }
                                if vp_changed {
                                    if let Some(asr) = active_asr.as_ref() {
                                        let msg = json!({
                                            "type": "voiceprint_config",
                                            "enabled": c.voiceprint_enabled,
                                            "threshold": c.voiceprint_threshold,
                                        })
                                        .to_string();
                                        let _ = asr.tx.send(UpstreamWsMsg::Text(msg.into()));
                                    }
                                }
                                send_json(&out_tx, json!({
                                    "type": "config_updated",
                                    "voice": c.voice,
                                    "language": c.language,
                                    "tts_enabled": c.tts_enabled,
                                    "voiceprint_enabled": c.voiceprint_enabled,
                                    "voiceprint_threshold": c.voiceprint_threshold,
                                }));
                            }
                            "assistant_playback" => {
                                let speaking = parsed
                                    .get("speaking")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                if let Some(asr) = active_asr.as_ref() {
                                    let msg = json!({
                                        "type": "assistant_state",
                                        "speaking": speaking,
                                    })
                                    .to_string();
                                    let _ = asr.tx.send(UpstreamWsMsg::Text(msg.into()));
                                }
                            }
                            "start_listening" => {
                                let (lang, is_cont, vp_on, vp_thr) = {
                                    let c = cfg.lock().await;
                                    (
                                        c.language.clone(),
                                        c.continuous,
                                        c.voiceprint_enabled,
                                        c.voiceprint_threshold,
                                    )
                                };
                                if is_cont && active_asr.is_some() {
                                    let tid = active_turn_gen.load(Ordering::SeqCst);
                                    send_json(&out_tx, json!({
                                        "type": "state",
                                        "state": "listening",
                                        "turn_id": tid,
                                    }));
                                    continue;
                                }
                                if let Some(prev) = active_asr.take() {
                                    prev.cancel();
                                }
                                asr_gen_counter += 1;
                                let cur_asr_gen = asr_gen_counter;
                                match open_upstream_asr(
                                    &state,
                                    cur_asr_gen,
                                    lang,
                                    is_cont,
                                    vp_on,
                                    vp_thr,
                                    out_tx.clone(),
                                    internal_tx.clone(),
                                ).await {
                                    Ok(handle) => {
                                        active_asr = Some(handle);
                                        let tid = active_turn_gen.load(Ordering::SeqCst);
                                        send_json(&out_tx, json!({
                                            "type": "state",
                                            "state": "listening",
                                            "turn_id": tid,
                                        }));
                                    }
                                    Err(err) => {
                                        send_json(&out_tx, json!({
                                            "type": "error",
                                            "code": "asr_connect_failed",
                                            "message": err,
                                        }));
                                    }
                                }
                            }
                            "commit_utterance" | "finish_listening" => {
                                if let Some(asr) = active_asr.as_ref() {
                                    let tid = active_turn_gen.load(Ordering::SeqCst);
                                    send_json(&out_tx, json!({
                                        "type": "state",
                                        "state": "transcribing",
                                        "turn_id": tid,
                                    }));
                                    let _ = asr.tx.send(UpstreamWsMsg::Text(r#"{"type":"finish"}"#.into()));
                                }
                            }
                            "cancel_listening" => {
                                let is_cont = cfg.lock().await.continuous;
                                if is_cont {
                                    if let Some(asr) = active_asr.as_ref() {
                                        let _ = asr.tx.send(UpstreamWsMsg::Text(r#"{"type":"cancel"}"#.into()));
                                    }
                                } else if let Some(prev) = active_asr.take() {
                                    prev.cancel();
                                }
                                let tid = active_turn_gen.load(Ordering::SeqCst);
                                send_json(&out_tx, json!({
                                    "type": "state",
                                    "state": "idle",
                                    "turn_id": tid,
                                }));
                            }
                            "barge_in" | "interrupt" => {
                                let new_gen = active_turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
                                let _ = gen_tx.send(new_gen);
                                if let Some(handle) = active_turn_task.take() {
                                    handle.abort();
                                }
                                let (aid, sid) = {
                                    let c = cfg.lock().await;
                                    (c.agent_id.clone(), c.session_id.clone())
                                };
                                state.runtime.stop(&aid, &sid);
                                send_json(&out_tx, json!({
                                    "type": "state",
                                    "state": "interrupted",
                                    "turn_id": new_gen,
                                }));
                            }
                            "speak" => {
                                let text = parsed
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .trim()
                                    .to_owned();
                                if text.is_empty() {
                                    continue;
                                }
                                let new_gen = active_turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
                                let _ = gen_tx.send(new_gen);
                                if let Some(handle) = active_turn_task.take() {
                                    handle.abort();
                                }
                                let snap = cfg.lock().await.clone();
                                if snap.tts_enabled {
                                    let mut chunker = SpeechChunker::new();
                                    let mut seq: u32 = 0;
                                    let mut queued = false;
                                    for sentence in chunker.push_delta(&text) {
                                        let _ = tts_tx.send(TtsJob {
                                            turn_id: new_gen,
                                            seq,
                                            text: sentence,
                                            voice: snap.voice.clone(),
                                            language: snap.language.clone(),
                                            instructions: snap.instructions.clone(),
                                            response_format: snap.tts_format.clone(),
                                            is_final_marker: false,
                                        });
                                        seq += 1;
                                        queued = true;
                                    }
                                    if let Some(tail) = chunker.finish() {
                                        let _ = tts_tx.send(TtsJob {
                                            turn_id: new_gen,
                                            seq,
                                            text: tail,
                                            voice: snap.voice.clone(),
                                            language: snap.language.clone(),
                                            instructions: snap.instructions.clone(),
                                            response_format: snap.tts_format.clone(),
                                            is_final_marker: false,
                                        });
                                        seq += 1;
                                        queued = true;
                                    }
                                    if queued {
                                        let _ = tts_tx.send(TtsJob {
                                            turn_id: new_gen,
                                            seq,
                                            text: String::new(),
                                            voice: None,
                                            language: None,
                                            instructions: None,
                                            response_format: snap.tts_format.clone(),
                                            is_final_marker: true,
                                        });
                                    }
                                }
                            }
                            "text_input" => {
                                let text = parsed
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .trim()
                                    .to_owned();
                                if text.is_empty() {
                                    continue;
                                }
                                let is_cont = cfg.lock().await.continuous;
                                if !is_cont {
                                    if let Some(prev) = active_asr.take() {
                                        prev.cancel();
                                    }
                                }
                                let new_gen = active_turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
                                let _ = gen_tx.send(new_gen);
                                if let Some(handle) = active_turn_task.take() {
                                    handle.abort();
                                }
                                let snap = cfg.lock().await.clone();
                                session_had_user_turn = true;
                                last_was_bare_wake = false;
                                send_json(&out_tx, json!({
                                    "type": "asr_final",
                                    "text": text,
                                    "language": snap.language.clone().unwrap_or_default(),
                                    "turn_id": new_gen,
                                }));
                                active_turn_task = Some(tokio::spawn(run_unified_voice_turn(
                                    state.clone(),
                                    mesh.clone(),
                                    snap,
                                    new_gen,
                                    text,
                                    out_tx.clone(),
                                    tts_tx.clone(),
                                    active_turn_gen.clone(),
                                    gen_tx.subscribe(),
                                )));
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(AxumWsMsg::Ping(_))) | Some(Ok(AxumWsMsg::Pong(_))) => {}
                    Some(Ok(AxumWsMsg::Close(_))) | None | Some(Err(_)) => {
                        break;
                    }
                }
            }
            ev = internal_rx.recv() => {
                match ev {
                    Some(InternalEvent::SpeechStart { _asr_gen: _, barge_in }) => {
                        if barge_in {
                            let new_gen = active_turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
                            let _ = gen_tx.send(new_gen);
                            if let Some(handle) = active_turn_task.take() {
                                handle.abort();
                            }
                            let (aid, sid) = {
                                let c = cfg.lock().await;
                                (c.agent_id.clone(), c.session_id.clone())
                            };
                            state.runtime.stop(&aid, &sid);
                            send_json(&out_tx, json!({
                                "type": "state",
                                "state": "interrupted",
                                "turn_id": new_gen,
                            }));
                        }
                        let tid = active_turn_gen.load(Ordering::SeqCst);
                        send_json(&out_tx, json!({
                            "type": "state",
                            "state": "listening",
                            "turn_id": tid,
                        }));
                    }
                    Some(InternalEvent::SpeechDiscarded { _asr_gen: _ }) => {
                        let tid = active_turn_gen.load(Ordering::SeqCst);
                        send_json(&out_tx, json!({
                            "type": "state",
                            "state": "idle",
                            "turn_id": tid,
                        }));
                    }
                    Some(InternalEvent::SpeakerRejected {
                        _asr_gen: _,
                        score,
                        threshold,
                        preview,
                    }) => {
                        let tid = active_turn_gen.load(Ordering::SeqCst);
                        send_json(&out_tx, json!({
                            "type": "speaker_rejected",
                            "score": score,
                            "threshold": threshold,
                            "preview": preview,
                            "turn_id": tid,
                        }));
                        send_json(&out_tx, json!({
                            "type": "state",
                            "state": "idle",
                            "turn_id": tid,
                        }));
                    }
                    Some(InternalEvent::AsrFinal {
                        asr_gen,
                        text,
                        language,
                        speaker_verified,
                        speaker_score,
                        speaker_name,
                    }) => {
                        let is_cont = cfg.lock().await.continuous;
                        if !is_cont && active_asr.as_ref().is_some_and(|a| a.asr_gen == asr_gen) {
                            active_asr = None;
                        }
                        let trimmed = text.trim().to_owned();
                        if trimmed.is_empty() {
                            let tid = active_turn_gen.load(Ordering::SeqCst);
                            send_json(&out_tx, json!({
                                "type": "asr_final",
                                "text": "",
                                "empty": true,
                                "language": language,
                                "turn_id": tid,
                            }));
                            send_json(&out_tx, json!({
                                "type": "state",
                                "state": "idle",
                                "turn_id": tid,
                            }));
                            continue;
                        }
                        let snap = cfg.lock().await.clone();

                        // Suppress pure mic-check noise / filler on fresh pet sessions before
                        // touching the agent. Once a proactive question or real user turn is
                        // active, short replies like "好的"/"不用了" are genuine answers and
                        // must NOT be dropped.
                        let suppress_fresh_noise = snap.is_pet_client
                            && !session_had_user_turn
                            && (!has_proactive_opening || last_was_bare_wake);
                        if suppress_fresh_noise
                            && crate::devices::live_smart::is_noise_or_dismissive_filler(&trimmed)
                        {
                            let tid = active_turn_gen.load(Ordering::SeqCst);
                            send_json(&out_tx, json!({
                                "type": "asr_final",
                                "text": trimmed,
                                "ignored": true,
                                "language": language,
                                "turn_id": tid,
                            }));
                            send_json(&out_tx, json!({
                                "type": "state",
                                "state": "idle",
                                "turn_id": tid,
                            }));
                            continue;
                        }

                        // Desktop-pet local UI commands (open/close PiP, wake/proactive toggles,
                        // hangup) are handled directly by the pet client without starting a server turn.
                        if snap.is_pet_client && is_pet_local_ui_command(&trimmed) {
                            let new_gen = active_turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
                            let _ = gen_tx.send(new_gen);
                            if let Some(handle) = active_turn_task.take() {
                                handle.abort();
                            }
                            let mut final_ev = json!({
                                "type": "asr_final",
                                "text": trimmed,
                                "language": language,
                                "turn_id": new_gen,
                            });
                            if let Some(v) = speaker_verified {
                                final_ev["speaker_verified"] = json!(v);
                            }
                            if let Some(s) = speaker_score {
                                final_ev["speaker_score"] = json!(s);
                            }
                            if let Some(n) = speaker_name {
                                final_ev["speaker_name"] = json!(n);
                            }
                            send_json(&out_tx, final_ev);
                            send_json(&out_tx, json!({
                                "type": "state",
                                "state": "idle",
                                "turn_id": new_gen,
                            }));
                            continue;
                        }

                        // Legacy client-side action deferral (only when caller explicitly passes defer_actions=true).
                        if snap.defer_actions
                            && crate::devices::live_smart::looks_like_live_action_or_lookup(&trimmed)
                        {
                            let new_gen = active_turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
                            let _ = gen_tx.send(new_gen);
                            if let Some(handle) = active_turn_task.take() {
                                handle.abort();
                            }
                            let mut final_ev = json!({
                                "type": "asr_final",
                                "text": trimmed,
                                "language": language,
                                "deferred_to_live": true,
                                "turn_id": new_gen,
                            });
                            if let Some(v) = speaker_verified {
                                final_ev["speaker_verified"] = json!(v);
                            }
                            if let Some(s) = speaker_score {
                                final_ev["speaker_score"] = json!(s);
                            }
                            if let Some(n) = speaker_name {
                                final_ev["speaker_name"] = json!(n);
                            }
                            send_json(&out_tx, final_ev);
                            send_json(&out_tx, json!({
                                "type": "state",
                                "state": "idle",
                                "turn_id": new_gen,
                            }));
                            continue;
                        }

                        let new_gen = active_turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
                        let _ = gen_tx.send(new_gen);
                        if let Some(handle) = active_turn_task.take() {
                            handle.abort();
                        }
                        let mut final_ev = json!({
                            "type": "asr_final",
                            "text": trimmed,
                            "language": language,
                            "turn_id": new_gen,
                        });
                        if let Some(v) = speaker_verified {
                            final_ev["speaker_verified"] = json!(v);
                        }
                        if let Some(s) = speaker_score {
                            final_ev["speaker_score"] = json!(s);
                        }
                        if let Some(n) = speaker_name {
                            final_ev["speaker_name"] = json!(n);
                        }
                        send_json(&out_tx, final_ev);

                        // Instant warm response for bare wake/name calls ("小牛", "傻妞", "在吗")
                        // so calling her name never triggers an "unheard fragment" error or a
                        // multi-second turn just to say hello.
                        if crate::devices::live_smart::is_bare_wake_call(&trimmed) {
                            last_was_bare_wake = true;
                            emit_instant_voice_reply(
                                &snap,
                                new_gen,
                                "我在呢，你说。",
                                &out_tx,
                                &tts_tx,
                            );
                            continue;
                        }

                        // Guard ambient pet sessions against isolated unanchored ASR fragments
                        // before any real user turn has occurred so background speech does not
                        // pollute `intelligence-hub/main`.
                        let short_direct_answer = {
                            let c = trimmed.trim_matches(|ch: char| {
                                ch.is_whitespace()
                                    || matches!(
                                        ch,
                                        '.' | '。' | '!' | '！' | ',' | '，' | '?' | '？'
                                    )
                            });
                            matches!(
                                c,
                                "好" | "好的" | "好啊" | "好呀" | "行" | "可以" | "是" | "是的"
                                    | "对" | "嗯好" | "不要" | "不用" | "不是" | "来吧" | "发吧"
                                    | "说说" | "看看"
                            )
                        };
                        if snap.is_pet_client
                            && !session_had_user_turn
                            && (!short_direct_answer || last_was_bare_wake)
                            && crate::devices::live_smart::is_bare_unanchored_fragment(&trimmed)
                        {
                            let label = trimmed.trim_matches(|c: char| {
                                c.is_whitespace()
                                    || matches!(c, '.' | '。' | '!' | '！' | ',' | '，')
                            });
                            let ask = format!("刚只识别到「{label}」，没太听清，你想让我做什么？");
                            emit_instant_voice_reply(&snap, new_gen, &ask, &out_tx, &tts_tx);
                            continue;
                        }

                        session_had_user_turn = true;
                        last_was_bare_wake = false;
                        active_turn_task = Some(tokio::spawn(run_unified_voice_turn(
                            state.clone(),
                            mesh.clone(),
                            snap,
                            new_gen,
                            trimmed,
                            out_tx.clone(),
                            tts_tx.clone(),
                            active_turn_gen.clone(),
                            gen_tx.subscribe(),
                        )));
                    }
                    Some(InternalEvent::AsrClosed { asr_gen, error }) => {
                        if active_asr.as_ref().is_some_and(|a| a.asr_gen == asr_gen) {
                            active_asr = None;
                            if let Some(msg) = error {
                                send_json(&out_tx, json!({
                                    "type": "error",
                                    "code": "asr_stream_error",
                                    "message": msg,
                                }));
                                let tid = active_turn_gen.load(Ordering::SeqCst);
                                send_json(&out_tx, json!({
                                    "type": "state",
                                    "state": "idle",
                                    "turn_id": tid,
                                }));
                            }
                        }
                    }
                    None => break,
                }
            }
        }
    }

    // Clean shutdown
    let final_gen = active_turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = gen_tx.send(final_gen);
    if let Some(asr) = active_asr.take() {
        asr.cancel();
    }
    if let Some(handle) = active_turn_task.take() {
        handle.abort();
    }
    drop(tts_tx);
    tts_worker.abort();
    drop(out_tx);
    writer_task.abort();
}

fn normalize_proactive_dedupe_text(raw: &str) -> String {
    let stripped = raw.trim().strip_prefix("[主动来电]").unwrap_or(raw).trim();
    stripped
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn proactive_opening_already_recorded(existing: &str, candidate: &str) -> bool {
    if existing.contains(candidate) {
        return true;
    }
    let norm_existing = normalize_proactive_dedupe_text(existing);
    let norm_cand = normalize_proactive_dedupe_text(candidate);
    if norm_cand.is_empty() || norm_existing.is_empty() {
        return false;
    }
    if norm_existing.contains(&norm_cand) || norm_cand.contains(&norm_existing) {
        return true;
    }
    // Catch TTS-truncated `[主动来电]` lines where punctuation (e.g. `17.4~24°C` -> `17.4 24°C`)
    // and tail truncation diverge slightly from the full companion message just written.
    let shared_prefix_chars = norm_existing
        .chars()
        .zip(norm_cand.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let cand_chars = norm_cand.chars().count();
    shared_prefix_chars >= 12 && shared_prefix_chars * 2 >= cand_chars
}

async fn persist_proactive_opening_to_session(
    state: &AppState,
    agent_id: &str,
    session_id: &str,
    opening_line: &str,
) {
    let trimmed = opening_line.trim();
    if trimmed.is_empty() {
        return;
    }
    let session = if session_id == MAIN_SESSION_ID {
        state.runtime.sessions().load_or_create_main(agent_id).await
    } else {
        state.runtime.sessions().get(agent_id, session_id).await
    };
    let Ok(session) = session else {
        return;
    };
    // Avoid duplicating when companion / proactive-trigger already delivered this message
    // (including TTS-normalized punctuation or truncated `[主动来电]` variants).
    if session
        .entries
        .iter()
        .rev()
        .take(6)
        .any(|e| e.role == MessageRole::Assistant && proactive_opening_already_recorded(&e.content, trimmed))
    {
        return;
    }
    let now = Utc::now();
    let content = format!("[主动来电] {trimmed}");
    if let Ok(seq) = state.runtime.archive().append(&NewHistoryEntry {
        agent_id,
        session_id: &session.id,
        session_kind: session.kind,
        role: MessageRole::Assistant,
        content: &content,
        thinking: None,
        tool_calls: &[],
        tool_call_id: None,
        tool_name: None,
        tool_path: None,
        created_at: now,
    }) {
        let entry = SessionEntry {
            seq,
            role: MessageRole::Assistant,
            content,
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        };
        let _ = state
            .runtime
            .sessions()
            .append_out_of_band_entries(agent_id, &session.id, vec![entry])
            .await;
    }
}

async fn open_upstream_asr(
    state: &AppState,
    asr_gen: u64,
    language: Option<String>,
    continuous: bool,
    voiceprint_enabled: bool,
    voiceprint_threshold: f32,
    out_tx: mpsc::UnboundedSender<OutboundWs>,
    internal_tx: mpsc::UnboundedSender<InternalEvent>,
) -> Result<ActiveAsrHandle, String> {
    let asr_cfg = resolve_asr_config(state)
        .map_err(|e| e.message)?
        .ok_or_else(|| "服务端尚未配置语音识别地址 (ASTMORA_ASR_ENDPOINT)".to_owned())?;

    let mut upstream_url = reqwest::Url::parse(&asr_cfg.stream_ws_url)
        .map_err(|e| format!("ASR 流式地址无效: {e}"))?;
    if let Some(lang) = language.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        upstream_url.query_pairs_mut().append_pair("language", lang);
    }
    if continuous {
        upstream_url.query_pairs_mut().append_pair("continuous", "1");
    }
    upstream_url.query_pairs_mut().append_pair(
        "prompt",
        "小牛,傻妞,打开微信,打开浏览器,打开百度,搜索,点击,往下滚,往上滚,刷新,关闭标签页,急停,继续,恢复,交还AI,隔离屏,淘宝,京东,B站,知乎,抖音,小红书,网易云音乐,飞书,LibreOffice,workstation",
    );
    if voiceprint_enabled {
        upstream_url
            .query_pairs_mut()
            .append_pair("speaker_verify", "1");
    }
    upstream_url
        .query_pairs_mut()
        .append_pair("speaker_threshold", &format!("{voiceprint_threshold:.2}"));

    let mut req = upstream_url
        .as_str()
        .into_client_request()
        .map_err(|e| format!("构造 ASR WS 请求失败: {e}"))?;
    if let Some(key) = asr_cfg.api_key.as_deref().filter(|s| !s.is_empty()) {
        if let Ok(val) = WsHeaderValue::from_str(&format!("Bearer {key}")) {
            req.headers_mut().insert("authorization", val);
        }
    }

    let (upstream_ws, _) = tokio::time::timeout(
        Duration::from_secs(UPSTREAM_ASR_CONNECT_TIMEOUT_SECS),
        tokio_tungstenite::connect_async(req),
    )
    .await
    .map_err(|_| "流式语音识别服务连接超时".to_owned())?
    .map_err(|e| format!("流式语音识别服务连接失败: {e}"))?;

    let (mut up_tx, mut up_rx) = upstream_ws.split();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<UpstreamWsMsg>();

    let reader_task = tokio::spawn(async move {
        let mut saw_final = false;
        let mut last_error: Option<String> = None;

        let forward_writer = tokio::spawn(async move {
            while let Some(msg) = cmd_rx.recv().await {
                if up_tx.send(msg).await.is_err() {
                    break;
                }
            }
        });

        while let Some(msg) = up_rx.next().await {
            match msg {
                Ok(UpstreamWsMsg::Text(raw)) => {
                    if let Ok(v) = serde_json::from_str::<Value>(raw.as_str()) {
                        match v.get("type").and_then(Value::as_str).unwrap_or("") {
                            "speech_start" => {
                                let barge_in = v
                                    .get("barge_in")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                let _ = internal_tx.send(InternalEvent::SpeechStart {
                                    _asr_gen: asr_gen,
                                    barge_in,
                                });
                            }
                            "speech_discarded" => {
                                let _ = internal_tx.send(InternalEvent::SpeechDiscarded {
                                    _asr_gen: asr_gen,
                                });
                            }
                            "speaker_rejected" => {
                                let score = v.get("score").and_then(Value::as_f64).unwrap_or(0.0);
                                let threshold =
                                    v.get("threshold").and_then(Value::as_f64).unwrap_or(0.58);
                                let preview = v
                                    .get("preview")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned();
                                let _ = internal_tx.send(InternalEvent::SpeakerRejected {
                                    _asr_gen: asr_gen,
                                    score,
                                    threshold,
                                    preview,
                                });
                            }
                            "partial" => {
                                send_json(
                                    &out_tx,
                                    json!({
                                        "type": "asr_partial",
                                        "text": v.get("text").and_then(Value::as_str).unwrap_or(""),
                                        "committed": v.get("committed").and_then(Value::as_str).unwrap_or(""),
                                        "preview": v.get("preview").and_then(Value::as_str).unwrap_or(""),
                                    }),
                                );
                            }
                            "segment" => {
                                send_json(
                                    &out_tx,
                                    json!({
                                        "type": "asr_partial",
                                        "text": v.get("text").and_then(Value::as_str).unwrap_or(""),
                                        "segment": v.get("segment").and_then(Value::as_str).unwrap_or(""),
                                    }),
                                );
                            }
                            "final" => {
                                saw_final = true;
                                let text = v
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned();
                                let language = v
                                    .get("language")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned();
                                let speaker_verified =
                                    v.get("speaker_verified").and_then(Value::as_bool);
                                let speaker_score =
                                    v.get("speaker_score").and_then(Value::as_f64);
                                let speaker_name = v
                                    .get("speaker_name")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned);
                                let _ = internal_tx.send(InternalEvent::AsrFinal {
                                    asr_gen,
                                    text,
                                    language,
                                    speaker_verified,
                                    speaker_score,
                                    speaker_name,
                                });
                                if !continuous {
                                    break;
                                }
                            }
                            "error" => {
                                last_error = Some(
                                    v.get("message")
                                        .and_then(Value::as_str)
                                        .unwrap_or("ASR 服务异常")
                                        .to_owned(),
                                );
                                break;
                            }
                            _ => {}
                        }
                    }
                }
                Ok(UpstreamWsMsg::Close(_)) => break,
                Err(e) => {
                    last_error = Some(format!("ASR 流式连接断开: {e}"));
                    break;
                }
                _ => {}
            }
        }

        forward_writer.abort();
        if !saw_final {
            let _ = internal_tx.send(InternalEvent::AsrClosed {
                asr_gen,
                error: last_error,
            });
        }
    });

    Ok(ActiveAsrHandle {
        asr_gen,
        tx: cmd_tx,
        reader_task,
    })
}

fn emit_instant_voice_reply(
    cfg: &VoiceRuntimeConfig,
    turn_id: u64,
    reply: &str,
    out_tx: &mpsc::UnboundedSender<OutboundWs>,
    tts_tx: &mpsc::UnboundedSender<TtsJob>,
) {
    send_json(
        out_tx,
        json!({
            "type": "assistant_delta",
            "text": reply,
            "turn_id": turn_id,
        }),
    );
    send_json(
        out_tx,
        json!({
            "type": "assistant_done",
            "text": reply,
            "turn_id": turn_id,
        }),
    );
    if cfg.tts_enabled {
        let _ = tts_tx.send(TtsJob {
            turn_id,
            seq: 0,
            text: reply.to_owned(),
            voice: cfg.voice.clone(),
            language: cfg.language.clone(),
            instructions: cfg.instructions.clone(),
            response_format: cfg.tts_format.clone(),
            is_final_marker: false,
        });
        let _ = tts_tx.send(TtsJob {
            turn_id,
            seq: 1,
            text: String::new(),
            voice: None,
            language: None,
            instructions: None,
            response_format: cfg.tts_format.clone(),
            is_final_marker: true,
        });
    } else {
        send_json(out_tx, json!({ "type": "tts_done", "turn_id": turn_id }));
        send_json(
            out_tx,
            json!({ "type": "state", "state": "idle", "turn_id": turn_id }),
        );
    }
}

fn is_pet_local_ui_command(raw: &str) -> bool {
    let clean = raw
        .trim()
        .trim_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '.' | '。' | '!' | '！' | ',' | '，' | '?' | '？' | '、' | ';' | '；'
                )
        })
        .to_ascii_lowercase();
    if clean.is_empty() {
        return false;
    }
    if matches!(
        clean.as_str(),
        "退下"
            | "退下吧"
            | "行了退下"
            | "好了退下"
            | "你可以退下了"
            | "先退下"
            | "挂断"
            | "挂了吧"
            | "先挂了"
            | "拜拜"
            | "再见"
            | "先这样"
            | "没事了"
            | "不用了"
            | "不需要了"
            | "闭麦"
            | "结束对话"
            | "停止对话"
    ) {
        return true;
    }
    if clean.contains("小窗")
        && ["打开", "开启", "呼出", "显示", "弹出", "看看", "关闭", "关掉", "收起", "隐藏"]
            .iter()
            .any(|v| clean.contains(v))
    {
        return true;
    }
    if (clean.contains("语音唤醒") || clean.contains("唤醒词"))
        && ["打开", "开启", "启用", "关闭", "关掉", "停用"]
            .iter()
            .any(|v| clean.contains(v))
    {
        return true;
    }
    if (clean.contains("主动对话") || clean.contains("主动聊") || clean.contains("免打扰"))
        && ["打开", "开启", "启用", "关闭", "关掉", "停用", "别打扰"]
            .iter()
            .any(|v| clean.contains(v))
    {
        return true;
    }
    false
}

fn is_voice_emergency_stop(raw: &str) -> bool {
    let clean = raw
        .trim()
        .trim_matches(|c: char| {
            c.is_whitespace()
                || matches!(c, '.' | '。' | '!' | '！' | ',' | '，' | '?' | '？')
        })
        .to_ascii_lowercase();
    matches!(
        clean.as_str(),
        "急停"
            | "紧急停止"
            | "全部停止"
            | "立刻停止"
            | "马上停止"
            | "停止操作"
            | "别动了"
            | "停下来"
            | "停下"
            | "松手"
            | "放开鼠标"
            | "emergency stop"
    )
}

fn strip_voice_target_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("[→ ") {
        if let Some(idx) = rest.find("] ") {
            return rest[idx + 2..].trim();
        }
    }
    trimmed
}

fn emit_chunked_voice_reply(
    cfg: &VoiceRuntimeConfig,
    turn_id: u64,
    reply: &str,
    out_tx: &mpsc::UnboundedSender<OutboundWs>,
    tts_tx: &mpsc::UnboundedSender<TtsJob>,
) {
    let clean = strip_voice_target_prefix(reply);
    send_json(
        out_tx,
        json!({
            "type": "assistant_delta",
            "text": clean,
            "turn_id": turn_id,
        }),
    );
    send_json(
        out_tx,
        json!({
            "type": "assistant_done",
            "text": clean,
            "turn_id": turn_id,
        }),
    );
    if cfg.tts_enabled && !clean.is_empty() {
        let mut chunker = SpeechChunker::new();
        let mut seq: u32 = 0;
        let mut queued = false;
        for sentence in chunker.push_delta(clean) {
            let _ = tts_tx.send(TtsJob {
                turn_id,
                seq,
                text: sentence,
                voice: cfg.voice.clone(),
                language: cfg.language.clone(),
                instructions: cfg.instructions.clone(),
                response_format: cfg.tts_format.clone(),
                is_final_marker: false,
            });
            seq += 1;
            queued = true;
        }
        if let Some(tail) = chunker.finish() {
            let _ = tts_tx.send(TtsJob {
                turn_id,
                seq,
                text: tail,
                voice: cfg.voice.clone(),
                language: cfg.language.clone(),
                instructions: cfg.instructions.clone(),
                response_format: cfg.tts_format.clone(),
                is_final_marker: false,
            });
            seq += 1;
            queued = true;
        }
        if queued {
            let _ = tts_tx.send(TtsJob {
                turn_id,
                seq,
                text: String::new(),
                voice: None,
                language: None,
                instructions: None,
                response_format: cfg.tts_format.clone(),
                is_final_marker: true,
            });
            return;
        }
    }
    send_json(out_tx, json!({ "type": "tts_done", "turn_id": turn_id }));
    send_json(
        out_tx,
        json!({ "type": "state", "state": "idle", "turn_id": turn_id }),
    );
}

/// Unified voice turn router shared by BOTH desktop pet (`小牛`) and Workbench `VoiceCallDialog`.
/// Desktop/browser/screen-inspect/mode-switch commands hit the low-latency `live_smart` fast-lane
/// directly on the server (with live progress updates, barge-in cancellation, streaming TTS, and
/// main-session sync), while general conversation runs full streaming `intelligence-hub/main`.
#[allow(clippy::too_many_arguments)]
async fn run_unified_voice_turn(
    state: AppState,
    mesh: Option<MeshManager>,
    cfg: VoiceRuntimeConfig,
    turn_id: u64,
    spoken_text: String,
    out_tx: mpsc::UnboundedSender<OutboundWs>,
    tts_tx: mpsc::UnboundedSender<TtsJob>,
    active_turn_gen: Arc<AtomicU64>,
    mut gen_rx: watch::Receiver<u64>,
) {
    if active_turn_gen.load(Ordering::SeqCst) != turn_id {
        return;
    }

    // 1. 0ms voice emergency stop (works identically from pet and Workbench voice call).
    if is_voice_emergency_stop(&spoken_text) {
        let _ = MotorEpisodeRegistry::global().stop_all();
        let _ = LiveConfirmBroker::global().cancel_all(None, "用户语音急停");
        let _ = DeviceTakeoverArbiter::global()
            .emergency_stop(None, Some("用户语音急停".to_owned()));
        emit_chunked_voice_reply(
            &cfg,
            turn_id,
            // fb_84e28511ac4f: "继续" only resumes the task flow and no longer lifts the
            // human-takeover gate — point the user at the explicit hand-back phrase instead.
            "已急停并释放全部键鼠。说「继续」可恢复任务；要交还控制权请说「交还AI」。",
            &out_tx,
            &tts_tx,
        );
        return;
    }

    // 2. Unified fast-lane for desktop/screen/browser/mode-switch actions (same brain for pet & call).
    if cfg.agent_id == HUB_AGENT_ID
        && !cfg.defer_actions
        && crate::devices::live_smart::looks_like_live_action_or_lookup(&spoken_text)
    {
        send_json(
            &out_tx,
            json!({
                "type": "state",
                "state": "thinking",
                "turn_id": turn_id,
            }),
        );
        send_json(
            &out_tx,
            json!({
                "type": "assistant_tool",
                "name": "live_control",
                "label": friendly_tool_label("live_control"),
                "status": "running",
                "turn_id": turn_id,
            }),
        );

        let (primary, _) = super::live_control::resolve_device_aliases(
            Some("local"),
            &state.devices,
            mesh.as_ref(),
        )
        .await;
        let provider = Arc::new(DeviceControlToolProvider::with_bus(
            state.devices.clone(),
            mesh.clone(),
            Some(state.bus.clone()),
        ));
        let eff_display = if DeviceTakeoverArbiter::global()
            .snapshot(&primary)
            .control_mode
            == ControlMode::Background
        {
            Some("ISO-X11".to_owned())
        } else {
            None
        };

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let cancel_guard_gen = active_turn_gen.clone();
        let cancel_watcher = tokio::spawn(async move {
            loop {
                if cancel_guard_gen.load(Ordering::SeqCst) != turn_id {
                    let _ = cancel_tx.send(true);
                    break;
                }
                if gen_rx.changed().await.is_err() {
                    let _ = cancel_tx.send(true);
                    break;
                }
            }
        });

        let (prog_tx, mut prog_rx) = mpsc::unbounded_channel::<LivePlannerEvent>();
        let out_prog = out_tx.clone();
        let prog_gen = active_turn_gen.clone();
        let prog_forwarder = tokio::spawn(async move {
            while let Some(ev) = prog_rx.recv().await {
                if prog_gen.load(Ordering::SeqCst) != turn_id {
                    break;
                }
                if let LivePlannerEvent::Status { message, .. } = ev {
                    let msg = message.trim();
                    if !msg.is_empty() {
                        send_json(
                            &out_prog,
                            json!({
                                "type": "assistant_tool",
                                "name": "live_control",
                                "label": msg,
                                "status": "running",
                                "turn_id": turn_id,
                            }),
                        );
                    }
                }
            }
        });

        let smart_res = crate::devices::live_smart::run_smart_live_command(
            state.llm.api().clone(),
            state.runtime.clone(),
            provider,
            &primary,
            &spoken_text,
            0,
            eff_display,
            None,
            true,
            cancel_rx,
            Some(prog_tx),
            |_| {},
        )
        .await;

        cancel_watcher.abort();
        prog_forwarder.abort();

        if active_turn_gen.load(Ordering::SeqCst) != turn_id {
            return;
        }

        match smart_res {
            Ok(val) => {
                let reply = val
                    .get("reply")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("已执行完成");
                emit_chunked_voice_reply(&cfg, turn_id, reply, &out_tx, &tts_tx);
            }
            Err(err) => {
                let msg = if err.contains("human_takeover") {
                    // fb_84e28511ac4f: "继续" no longer clears the gate; be explicit.
                    "当前处于人工接管状态，说「交还AI」或在隔离屏小窗点「交还 AI」就能恢复。".to_owned()
                } else {
                    let short: String = err.chars().take(72).collect();
                    format!("刚才操作没成功：{short}")
                };
                emit_chunked_voice_reply(&cfg, turn_id, &msg, &out_tx, &tts_tx);
            }
        }
        return;
    }

    // 3. General conversation / multi-agent hub turn (streaming LLM + streaming TTS).
    run_hub_voice_turn(
        state,
        cfg,
        turn_id,
        spoken_text,
        out_tx,
        tts_tx,
        active_turn_gen,
    )
    .await;
}

async fn run_hub_voice_turn(
    state: AppState,
    cfg: VoiceRuntimeConfig,
    turn_id: u64,
    spoken_text: String,
    out_tx: mpsc::UnboundedSender<OutboundWs>,
    tts_tx: mpsc::UnboundedSender<TtsJob>,
    active_turn_gen: Arc<AtomicU64>,
) {
    if active_turn_gen.load(Ordering::SeqCst) != turn_id {
        return;
    }
    send_json(
        &out_tx,
        json!({
            "type": "state",
            "state": "thinking",
            "turn_id": turn_id,
        }),
    );

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RuntimeEvent>();
    let message = format!("[语音] {spoken_text}");
    let req = TurnRequest {
        agent_id: cfg.agent_id.clone(),
        session_id: cfg.session_id.clone(),
        message,
        images: Vec::new(),
        model_override: None,
    };

    let rt = state.runtime.clone();
    let turn_handle = tokio::spawn(async move { rt.run_turn(req, Some(ev_tx)).await });

    let mut chunker = SpeechChunker::new();
    let mut seq: u32 = 0;
    let mut full_reply = String::new();
    let mut queued_any_tts = false;

    while let Some(ev) = ev_rx.recv().await {
        if active_turn_gen.load(Ordering::SeqCst) != turn_id {
            break;
        }
        match ev {
            RuntimeEvent::ContentDelta { delta, .. } => {
                if delta.is_empty() {
                    continue;
                }
                full_reply.push_str(&delta);
                send_json(
                    &out_tx,
                    json!({
                        "type": "assistant_delta",
                        "text": delta,
                        "turn_id": turn_id,
                    }),
                );
                if cfg.tts_enabled {
                    for sentence in chunker.push_delta(&delta) {
                        let _ = tts_tx.send(TtsJob {
                            turn_id,
                            seq,
                            text: sentence,
                            voice: cfg.voice.clone(),
                            language: cfg.language.clone(),
                            instructions: cfg.instructions.clone(),
                            response_format: cfg.tts_format.clone(),
                            is_final_marker: false,
                        });
                        seq += 1;
                        queued_any_tts = true;
                    }
                }
            }
            RuntimeEvent::ToolStart { name, .. } => {
                send_json(
                    &out_tx,
                    json!({
                        "type": "assistant_tool",
                        "name": name,
                        "label": friendly_tool_label(&name),
                        "status": "running",
                        "turn_id": turn_id,
                    }),
                );
            }
            RuntimeEvent::Error { message, .. } => {
                send_json(
                    &out_tx,
                    json!({
                        "type": "error",
                        "code": "turn_error",
                        "message": message,
                        "turn_id": turn_id,
                    }),
                );
            }
            RuntimeEvent::Done { .. } => break,
            _ => {}
        }
    }

    let turn_res = turn_handle.await;
    if active_turn_gen.load(Ordering::SeqCst) != turn_id {
        return;
    }

    if let Ok(Ok(outcome)) = turn_res {
        if full_reply.trim().is_empty() && !outcome.content.trim().is_empty() {
            full_reply = outcome.content;
            send_json(
                &out_tx,
                json!({
                    "type": "assistant_delta",
                    "text": full_reply,
                    "turn_id": turn_id,
                }),
            );
            if cfg.tts_enabled {
                for sentence in chunker.push_delta(&full_reply) {
                    let _ = tts_tx.send(TtsJob {
                        turn_id,
                        seq,
                        text: sentence,
                        voice: cfg.voice.clone(),
                        language: cfg.language.clone(),
                        instructions: cfg.instructions.clone(),
                        response_format: cfg.tts_format.clone(),
                        is_final_marker: false,
                    });
                    seq += 1;
                    queued_any_tts = true;
                }
            }
        }
    } else if let Ok(Err(err)) = turn_res {
        let msg = err.to_string();
        if !msg.contains("cancelled") {
            send_json(
                &out_tx,
                json!({
                    "type": "error",
                    "code": "turn_failed",
                    "message": msg,
                    "turn_id": turn_id,
                }),
            );
        }
    }

    if cfg.tts_enabled {
        if let Some(tail) = chunker.finish() {
            let _ = tts_tx.send(TtsJob {
                turn_id,
                seq,
                text: tail,
                voice: cfg.voice.clone(),
                language: cfg.language.clone(),
                instructions: cfg.instructions.clone(),
                response_format: cfg.tts_format.clone(),
                is_final_marker: false,
            });
            seq += 1;
            queued_any_tts = true;
        }
    }

    send_json(
        &out_tx,
        json!({
            "type": "assistant_done",
            "text": full_reply,
            "turn_id": turn_id,
        }),
    );

    if cfg.tts_enabled && queued_any_tts {
        let _ = tts_tx.send(TtsJob {
            turn_id,
            seq,
            text: String::new(),
            voice: None,
            language: None,
            instructions: None,
            response_format: cfg.tts_format,
            is_final_marker: true,
        });
    } else {
        send_json(
            &out_tx,
            json!({
                "type": "tts_done",
                "turn_id": turn_id,
            }),
        );
        send_json(
            &out_tx,
            json!({
                "type": "state",
                "state": "idle",
                "turn_id": turn_id,
            }),
        );
    }
}

async fn run_tts_worker(
    state: AppState,
    mut tts_rx: mpsc::UnboundedReceiver<TtsJob>,
    out_tx: mpsc::UnboundedSender<OutboundWs>,
    active_turn_gen: Arc<AtomicU64>,
    mut gen_rx: watch::Receiver<u64>,
) {
    let mut speaking_turn_id: Option<u64> = None;

    while let Some(job) = tts_rx.recv().await {
        if active_turn_gen.load(Ordering::SeqCst) != job.turn_id {
            continue;
        }

        if job.is_final_marker {
            if active_turn_gen.load(Ordering::SeqCst) == job.turn_id {
                speaking_turn_id = None;
                send_json(
                    &out_tx,
                    json!({
                        "type": "tts_done",
                        "turn_id": job.turn_id,
                    }),
                );
                send_json(
                    &out_tx,
                    json!({
                        "type": "state",
                        "state": "idle",
                        "turn_id": job.turn_id,
                    }),
                );
            }
            continue;
        }

        let tts_cfg = match resolve_tts_config(&state) {
            Ok(Some(c)) => c,
            Ok(None) => {
                send_json(
                    &out_tx,
                    json!({
                        "type": "error",
                        "code": "tts_not_configured",
                        "message": "服务端尚未配置语音合成地址 (ASTMORA_TTS_ENDPOINT)",
                        "turn_id": job.turn_id,
                    }),
                );
                continue;
            }
            Err(err) => {
                send_json(
                    &out_tx,
                    json!({
                        "type": "error",
                        "code": "tts_config_error",
                        "message": err.message,
                        "turn_id": job.turn_id,
                    }),
                );
                continue;
            }
        };

        let want_pcm_stream = job.response_format.eq_ignore_ascii_case("pcm");
        let req = SpeechRequest {
            input: job.text.clone(),
            model: None,
            voice: job.voice.clone(),
            response_format: Some(job.response_format.clone()),
            speed: None,
            language: job.language.clone(),
            instructions: job.instructions.clone(),
            stream: want_pcm_stream,
        };

        if want_pcm_stream {
            let stream_start = tokio::select! {
                res = synthesize_speech_stream_upstream(&tts_cfg, &req) => Some(res),
                _ = wait_until_generation_changes(&mut gen_rx, job.turn_id) => None,
            };
            let Some(res) = stream_start else {
                speaking_turn_id = None;
                continue;
            };
            if active_turn_gen.load(Ordering::SeqCst) != job.turn_id {
                speaking_turn_id = None;
                continue;
            }
            match res {
                Ok(audio_stream) => {
                    let sr = audio_stream.sample_rate.unwrap_or(24000);
                    let mime = audio_stream.content_type;
                    if mime.contains("pcm") {
                        let mut body_stream = audio_stream.response.bytes_stream();
                        let mut pending: Vec<u8> = Vec::with_capacity(19200);
                        let mut sub_seq: u32 = 0;
                        // Emit ~200ms (9600 bytes @ 24kHz 16-bit mono) chunks immediately for ultra-low TTFA
                        const PCM_FLUSH_BYTES: usize = 9600;
                        loop {
                            let next_item = tokio::select! {
                                item = body_stream.next() => Some(item),
                                _ = wait_until_generation_changes(&mut gen_rx, job.turn_id) => None,
                            };
                            let Some(item) = next_item else {
                                speaking_turn_id = None;
                                break;
                            };
                            if active_turn_gen.load(Ordering::SeqCst) != job.turn_id {
                                speaking_turn_id = None;
                                break;
                            }
                            match item {
                                Some(Ok(chunk)) => {
                                    pending.extend_from_slice(&chunk);
                                    if pending.len() >= PCM_FLUSH_BYTES {
                                        let usable = pending.len() - (pending.len() % 2);
                                        if usable > 0 {
                                            let out_bytes: Vec<u8> = pending.drain(..usable).collect();
                                            if speaking_turn_id != Some(job.turn_id) {
                                                speaking_turn_id = Some(job.turn_id);
                                                send_json(
                                                    &out_tx,
                                                    json!({
                                                        "type": "state",
                                                        "state": "speaking",
                                                        "turn_id": job.turn_id,
                                                    }),
                                                );
                                            }
                                            let meta = json!({
                                                "type": "tts_chunk_meta",
                                                "turn_id": job.turn_id,
                                                "seq": job.seq * 1000 + sub_seq,
                                                "text": if sub_seq == 0 { job.text.as_str() } else { "" },
                                                "mime": mime,
                                                "sample_rate": sr,
                                            })
                                            .to_string();
                                            sub_seq = sub_seq.saturating_add(1);
                                            let _ = out_tx.send(OutboundWs::AudioChunk {
                                                meta,
                                                bytes: out_bytes,
                                            });
                                        }
                                    }
                                }
                                Some(Err(e)) => {
                                    send_json(
                                        &out_tx,
                                        json!({
                                            "type": "error",
                                            "code": "tts_stream_read_failed",
                                            "message": e.to_string(),
                                            "turn_id": job.turn_id,
                                        }),
                                    );
                                    break;
                                }
                                None => {
                                    let usable = pending.len() - (pending.len() % 2);
                                    if usable > 0 && active_turn_gen.load(Ordering::SeqCst) == job.turn_id {
                                        let out_bytes: Vec<u8> = pending.drain(..usable).collect();
                                        if speaking_turn_id != Some(job.turn_id) {
                                            speaking_turn_id = Some(job.turn_id);
                                            send_json(
                                                &out_tx,
                                                json!({
                                                    "type": "state",
                                                    "state": "speaking",
                                                    "turn_id": job.turn_id,
                                                }),
                                            );
                                        }
                                        let meta = json!({
                                            "type": "tts_chunk_meta",
                                            "turn_id": job.turn_id,
                                            "seq": job.seq * 1000 + sub_seq,
                                            "text": if sub_seq == 0 { job.text.as_str() } else { "" },
                                            "mime": mime,
                                            "sample_rate": sr,
                                        })
                                        .to_string();
                                        let _ = out_tx.send(OutboundWs::AudioChunk {
                                            meta,
                                            bytes: out_bytes,
                                        });
                                    }
                                    break;
                                }
                            }
                        }
                    } else if let Ok(bytes) = audio_stream.response.bytes().await {
                        if active_turn_gen.load(Ordering::SeqCst) == job.turn_id && !bytes.is_empty() {
                            if speaking_turn_id != Some(job.turn_id) {
                                speaking_turn_id = Some(job.turn_id);
                                send_json(
                                    &out_tx,
                                    json!({
                                        "type": "state",
                                        "state": "speaking",
                                        "turn_id": job.turn_id,
                                    }),
                                );
                            }
                            let meta = json!({
                                "type": "tts_chunk_meta",
                                "turn_id": job.turn_id,
                                "seq": job.seq,
                                "text": job.text,
                                "mime": mime,
                                "sample_rate": sr,
                            })
                            .to_string();
                            let _ = out_tx.send(OutboundWs::AudioChunk {
                                meta,
                                bytes: bytes.to_vec(),
                            });
                        }
                    }
                }
                Err(err) => {
                    send_json(
                        &out_tx,
                        json!({
                            "type": "error",
                            "code": "tts_synthesis_failed",
                            "message": err.message,
                            "turn_id": job.turn_id,
                        }),
                    );
                }
            }
            continue;
        }

        let synth_result = tokio::select! {
            res = synthesize_speech_upstream(&tts_cfg, &req) => Some(res),
            _ = wait_until_generation_changes(&mut gen_rx, job.turn_id) => None,
        };

        let Some(res) = synth_result else {
            // Interrupted by barge-in or newer turn
            speaking_turn_id = None;
            continue;
        };

        if active_turn_gen.load(Ordering::SeqCst) != job.turn_id {
            speaking_turn_id = None;
            continue;
        }

        match res {
            Ok(audio) => {
                if speaking_turn_id != Some(job.turn_id) {
                    speaking_turn_id = Some(job.turn_id);
                    send_json(
                        &out_tx,
                        json!({
                            "type": "state",
                            "state": "speaking",
                            "turn_id": job.turn_id,
                        }),
                    );
                }
                let meta = json!({
                    "type": "tts_chunk_meta",
                    "turn_id": job.turn_id,
                    "seq": job.seq,
                    "text": job.text,
                    "mime": audio.content_type,
                    "sample_rate": audio.sample_rate.unwrap_or(24000),
                })
                .to_string();
                let _ = out_tx.send(OutboundWs::AudioChunk {
                    meta,
                    bytes: audio.bytes,
                });
            }
            Err(err) => {
                send_json(
                    &out_tx,
                    json!({
                        "type": "error",
                        "code": "tts_synthesis_failed",
                        "message": err.message,
                        "turn_id": job.turn_id,
                    }),
                );
            }
        }
    }
}

async fn wait_until_generation_changes(gen_rx: &mut watch::Receiver<u64>, expected: u64) {
    loop {
        if *gen_rx.borrow() != expected {
            return;
        }
        if gen_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

pub(crate) fn friendly_tool_label(tool_name: &str) -> &'static str {
    match tool_name {
        "live_control" => "正在操控隔离屏",
        "hub_overview" => "正在盘点全局态势",
        "hub_briefing" => "正在获取全局简报",
        "brain_dispatch" => "正在调度执行脑处理",
        "decision_resolve" => "正在提交决策处理",
        "directive_report" => "正在向主脑汇报结果",
        "hub_orchestrate" => "正在委派专家处理",
        "hub_queue" => "正在调度任务队列",
        "hub_companion" => "正在查阅陪伴记忆与天气",
        "hub_evolve" => "正在检视系统自进化",
        "hub_manage_experts" | "agent_foundry" => "正在调度专家团队",
        "hub_manage_plugins" | "capability_registry" => "正在检索插件与能力",
        "hub_strategic_mind" => "正在查阅战略规划",
        "hub_manage_schedules" | "schedule" => "正在处理日程提醒",
        "web_search" => "正在联网搜索",
        "web_fetch" => "正在读取网页内容",
        "kb_search" | "memory_recall" | "experience_recall" => "正在检索记忆与资料库",
        "memory_write" => "正在写入记忆",
        "bash" | "read" | "glob" | "grep" => "正在查询工作区信息",
        _ => "正在调用工具处理",
    }
}

/// Streaming Markdown-aware text cleaner and low-latency sentence chunker for TTS.
#[derive(Debug, Default)]
pub(crate) struct SpeechChunker {
    raw_line: String,
    clean_buf: String,
    in_code_block: bool,
    had_code_block: bool,
    emitted_count: usize,
}

impl SpeechChunker {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn push_delta(&mut self, delta: &str) -> Vec<String> {
        let mut ready = Vec::new();
        for ch in delta.chars() {
            if ch == '\n' {
                let line = std::mem::take(&mut self.raw_line);
                self.ingest_completed_line(&line, &mut ready);
            } else {
                self.raw_line.push(ch);
            }
        }
        // Flush intra-line sentences early for minimal time-to-first-audio (skip while inside code fence
        // or while typing the opening ``` fence or a markdown link/table).
        if !self.in_code_block && !self.raw_line.trim_start().starts_with("```") && !self.raw_line.trim_start().starts_with('|') {
            if let Some(split_byte) = find_inline_flush_boundary(&self.raw_line, self.emitted_count == 0) {
                let head = self.raw_line[..split_byte].to_owned();
                let tail = self.raw_line[split_byte..].to_owned();
                self.raw_line = tail;
                self.append_cleaned_fragment(&head);
                self.drain_ready_sentences(&mut ready, false);
            }
        }
        ready
    }

    pub(crate) fn finish(mut self) -> Option<String> {
        let mut ready = Vec::new();
        if !self.raw_line.is_empty() {
            let line = std::mem::take(&mut self.raw_line);
            self.ingest_completed_line(&line, &mut ready);
        }
        self.drain_ready_sentences(&mut ready, true);
        let combined = ready.join(" ");
        let trimmed = combined.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
        if self.emitted_count == 0 && self.had_code_block {
            return Some("相关代码和详细内容已经显示在屏幕上。".to_owned());
        }
        None
    }

    fn ingest_completed_line(&mut self, line: &str, ready: &mut Vec<String>) {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            self.in_code_block = !self.in_code_block;
            self.had_code_block = true;
            self.drain_ready_sentences(ready, true);
            return;
        }
        if self.in_code_block {
            return;
        }
        // Skip Markdown horizontal rules and table separator rows
        if is_markdown_rule_or_table_sep(trimmed) || trimmed.starts_with('|') {
            return;
        }
        self.append_cleaned_fragment(trimmed);
        if !self.clean_buf.is_empty() && !ends_with_strong_punct(&self.clean_buf) {
            self.clean_buf.push('。');
        }
        self.drain_ready_sentences(ready, false);
    }

    fn append_cleaned_fragment(&mut self, raw: &str) {
        let cleaned = sanitize_markdown_for_speech(raw);
        if cleaned.is_empty() {
            return;
        }
        if !self.clean_buf.is_empty() {
            let last = self.clean_buf.chars().last().unwrap_or(' ');
            let first = cleaned.chars().next().unwrap_or(' ');
            if last.is_ascii_alphanumeric() && first.is_ascii_alphanumeric() {
                self.clean_buf.push(' ');
            }
        }
        self.clean_buf.push_str(&cleaned);
    }

    fn drain_ready_sentences(&mut self, out: &mut Vec<String>, force: bool) {
        loop {
            let first_chunk = self.emitted_count == 0;
            let split_at = if force {
                if self.clean_buf.trim().is_empty() {
                    None
                } else {
                    Some(self.clean_buf.len())
                }
            } else {
                find_chunk_split(&self.clean_buf, first_chunk)
            };
            let Some(idx) = split_at else {
                break;
            };
            let piece = self.clean_buf[..idx].trim().to_owned();
            self.clean_buf = self.clean_buf[idx..].trim_start().to_owned();
            if has_speakable_content(&piece) {
                self.emitted_count += 1;
                out.push(piece);
            }
            if force && self.clean_buf.is_empty() {
                break;
            }
        }
    }
}

fn is_strong_punct(ch: char) -> bool {
    matches!(ch, '。' | '！' | '？' | '!' | '?' | '；' | ';')
}

fn is_soft_punct(ch: char) -> bool {
    matches!(ch, '，' | '、' | ',' | '：' | ':')
}

fn ends_with_strong_punct(s: &str) -> bool {
    s.trim_end()
        .chars()
        .last()
        .is_some_and(|c| is_strong_punct(c) || c == '.')
}

fn has_speakable_content(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(&c))
}

fn is_markdown_rule_or_table_sep(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return true;
    }
    trimmed
        .chars()
        .all(|c| matches!(c, '-' | '_' | '*' | '|' | ':' | ' '))
}

fn find_inline_flush_boundary(raw_line: &str, is_first: bool) -> Option<usize> {
    // Avoid splitting inside open markdown links `[text](url)` or inline code `` `foo` ``
    if raw_line.matches('`').count() % 2 != 0 {
        return None;
    }
    if raw_line.matches('[').count() != raw_line.matches(']').count() {
        return None;
    }
    if raw_line.contains("](") && raw_line.matches('(').count() != raw_line.matches(')').count() {
        return None;
    }
    find_chunk_split(raw_line, is_first)
}

fn find_chunk_split(text: &str, is_first: bool) -> Option<usize> {
    let min_strong = if is_first { 4 } else { 10 };
    let min_soft = if is_first { 14 } else { 42 };
    let hard_cap = if is_first { 52 } else { 84 };

    let mut char_count = 0usize;
    let mut last_soft: Option<usize> = None;
    let mut cap_byte: Option<usize> = None;

    for (idx, ch) in text.char_indices() {
        char_count += 1;
        let end = idx + ch.len_utf8();
        if is_strong_punct(ch) && char_count >= min_strong {
            return Some(end);
        }
        // Treat ASCII period as sentence end only when followed by whitespace or end-of-string (avoid 1.5 / file.rs)
        if ch == '.' && char_count >= min_strong {
            let next_ch = text[end..].chars().next();
            if next_ch.is_none_or(|c| c.is_whitespace()) {
                return Some(end);
            }
        }
        if is_soft_punct(ch) && char_count >= min_soft {
            last_soft = Some(end);
            if is_first {
                return Some(end);
            }
        }
        if char_count >= hard_cap && cap_byte.is_none() {
            cap_byte = Some(end);
            break;
        }
    }

    last_soft.or(cap_byte)
}

pub(crate) fn sanitize_markdown_for_speech(input: &str) -> String {
    let mut s = input.trim().to_owned();
    if s.is_empty() {
        return String::new();
    }

    // Strip leading heading markers (#, ##, ...) and blockquote (> )
    while let Some(rest) = s
        .strip_prefix('#')
        .or_else(|| s.strip_prefix('>'))
    {
        s = rest.trim_start().to_owned();
    }
    // Strip leading unordered list bullet (`- `, `* `, `• `)
    if let Some(rest) = s
        .strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("• "))
    {
        s = rest.trim_start().to_owned();
    }

    // Convert Markdown links `[label](url)` -> `label` (and drop images `![alt](url)` -> `alt`)
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '!' && i + 1 < chars.len() && chars[i + 1] == '[' {
            i += 1;
            continue;
        }
        if chars[i] == '[' {
            if let Some(close_bracket) = chars[i + 1..].iter().position(|&c| c == ']') {
                let close_idx = i + 1 + close_bracket;
                if close_idx + 1 < chars.len() && chars[close_idx + 1] == '(' {
                    if let Some(close_paren) = chars[close_idx + 2..].iter().position(|&c| c == ')')
                    {
                        for &c in &chars[i + 1..close_idx] {
                            out.push(c);
                        }
                        i = close_idx + 2 + close_paren + 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }

    // Strip bare http(s):// URLs and file:// URLs so TTS never reads URLs letter-by-letter
    let mut no_urls = String::with_capacity(out.len());
    for token in out.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("file://")
        {
            continue;
        }
        if !no_urls.is_empty() {
            no_urls.push(' ');
        }
        no_urls.push_str(token);
    }

    // Remove Markdown emphasis/code decorators
    let cleaned: String = no_urls
        .chars()
        .filter(|c| !matches!(c, '`' | '*' | '~'))
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_markdown_strips_links_urls_and_formatting() {
        assert_eq!(
            sanitize_markdown_for_speech("### **当前进度**请看 [部署报告](https://example.com/a) 和 `status`"),
            "当前进度请看 部署报告 和 status"
        );
        assert_eq!(
            sanitize_markdown_for_speech("- 查看 https://astmora.ai/docs 详情"),
            "查看 详情"
        );
    }

    #[test]
    fn speech_chunker_flushes_first_sentence_fast_and_skips_code_blocks() {
        let mut chunker = SpeechChunker::new();
        let mut all = Vec::new();
        all.extend(chunker.push_delta("好的，我已经帮你看完了全局状态，"));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0], "好的，我已经帮你看完了全局状态，");

        all.extend(chunker.push_delta("目前一切正常。\n```rust\nfn main() {}\n```\n接下来你可以直接测试。"));
        if let Some(tail) = chunker.finish() {
            all.push(tail);
        }
        let joined = all.join(" ");
        assert!(joined.contains("目前一切正常"));
        assert!(joined.contains("接下来你可以直接测试"));
        assert!(!joined.contains("fn main"));
    }

    #[test]
    fn speech_chunker_provides_code_only_fallback() {
        let mut chunker = SpeechChunker::new();
        assert!(chunker.push_delta("```python\nprint('hi')\n```\n").is_empty());
        let tail = chunker.finish().expect("fallback text");
        assert!(tail.contains("屏幕"));
    }

    #[tokio::test]
    async fn voice_session_streams_asr_to_hub_and_tts_and_supports_barge_in() {
        use std::path::PathBuf;

        use async_trait::async_trait;
        use axum::{
            body::Body,
            http::{header::CONTENT_TYPE, StatusCode},
            response::Response,
            routing::{get, post},
            Json, Router,
        };
        use tempfile::tempdir;

        use crate::{
            bus::AttentionBus,
            capability::CapabilityRegistry,
            config::{ConfigStore, UpsertConfigItem},
            devices::DeviceHub,
            domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
            llm::{
                AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink,
                LlmClient, LlmError, LlmHub, LlmStore, LlmStreamEvent,
            },
            memory::MemoryStore,
            runtime::{CompactPolicy, Runtime},
        };

        struct StreamingReplyLlm;

        #[async_trait]
        impl LlmClient for StreamingReplyLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                let text = "好的，项目目前运行正常。接下来可以直接测试语音通话。";
                if let Some(tx) = events {
                    let _ = tx.send(LlmStreamEvent::ContentDelta("好的，项目目前运行正常。".into()));
                    let _ = tx.send(LlmStreamEvent::ContentDelta("接下来可以直接测试语音通话。".into()));
                }
                Ok(CompletionResponse {
                    id: "voice-test".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: text.into(),
                    ..Default::default()
                })
            }
        }

        // 1. Mock upstream ASR WS + TTS HTTP
        let mock_up = Router::new()
            .route(
                "/v1/audio/stream",
                get(|ws: WebSocketUpgrade| async move {
                    ws.on_upgrade(|mut sock| async move {
                        let _ = sock
                            .send(AxumWsMsg::Text(json!({"type":"ready"}).to_string().into()))
                            .await;
                        while let Some(Ok(msg)) = sock.next().await {
                            match msg {
                                AxumWsMsg::Binary(_) => {
                                    let _ = sock
                                        .send(AxumWsMsg::Text(
                                            json!({"type":"partial","text":"现在项目"})
                                                .to_string()
                                                .into(),
                                        ))
                                        .await;
                                }
                                AxumWsMsg::Text(t) if t.contains("finish") => {
                                    let _ = sock
                                        .send(AxumWsMsg::Text(
                                            json!({"type":"final","text":"现在项目进度怎么样","language":"Chinese"})
                                                .to_string()
                                                .into(),
                                        ))
                                        .await;
                                    break;
                                }
                                _ => {}
                            }
                        }
                    })
                }),
            )
            .route(
                "/v1/audio/speech",
                post(|Json(body): Json<Value>| async move {
                    let spoken = body["input"].as_str().unwrap_or("");
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_TYPE, "audio/wav")
                        .header("x-audio-sample-rate", "24000")
                        .body(Body::from(format!("WAV:{spoken}").into_bytes()))
                        .unwrap()
                }),
            );
        let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_addr = up_listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(up_listener, mock_up).await.unwrap();
        });

        // 2. Real AppState configured with mock upstream ASR & TTS
        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let llm = LlmHub::new(
            Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
            AcpRuntime::default(),
        );
        let runtime = Runtime::with_custom_client(
            Arc::new(StreamingReplyLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        );
        let state = AppState {
            llm,
            runtime,
            workspace_root: dir.path().to_path_buf(),
            bus: AttentionBus::in_memory().unwrap(),
            devices: DeviceHub::in_memory().unwrap(),
            shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
            config: ConfigStore::in_memory().unwrap(),
        };
        for (key, value) in [
            ("ASTMORA_ASR_ENDPOINT", format!("http://{up_addr}")),
            ("ASTMORA_TTS_ENDPOINT", format!("http://{up_addr}")),
        ] {
            state
                .config
                .upsert_item(UpsertConfigItem {
                    key: key.to_owned(),
                    value,
                    category: Some("llm".to_owned()),
                    description: None,
                    is_secret: Some(false),
                    inject_env: Some(false),
                    enabled: Some(true),
                    preserve_secret_if_empty: false,
                })
                .unwrap();
        }

        let app = Router::new()
            .route("/api/voice/session", get(session))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        // 3. Connect as a voice client and verify full ASR -> Hub -> TTS binary loop
        let (mut ws, _) = tokio_tungstenite::connect_async(format!(
            "ws://{addr}/api/voice/session?agent_id=intelligence-hub&session_id=main&voice=Vivian"
        ))
        .await
        .unwrap();

        let first = ws.next().await.unwrap().unwrap().into_text().unwrap();
        assert!(first.contains("\"type\":\"ready\""));
        assert!(first.contains("\"asr_configured\":true"));
        assert!(first.contains("\"tts_configured\":true"));

        // Stream PCM16 frame + commit utterance
        ws.send(UpstreamWsMsg::Binary(vec![0u8; 1280].into()))
            .await
            .unwrap();
        ws.send(UpstreamWsMsg::Text(r#"{"type":"commit_utterance"}"#.into()))
            .await
            .unwrap();

        let mut saw_asr_final = false;
        let mut saw_assistant_done = false;
        let mut saw_tts_audio = false;
        let mut saw_tts_done = false;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline && !saw_tts_done {
            let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match msg {
                UpstreamWsMsg::Text(t) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    match v["type"].as_str().unwrap_or("") {
                        "asr_final" => {
                            assert_eq!(v["text"].as_str(), Some("现在项目进度怎么样"));
                            saw_asr_final = true;
                        }
                        "assistant_done" => {
                            assert!(v["text"].as_str().unwrap_or("").contains("运行正常"));
                            saw_assistant_done = true;
                        }
                        "tts_done" => {
                            saw_tts_done = true;
                        }
                        _ => {}
                    }
                }
                UpstreamWsMsg::Binary(b) => {
                    assert!(b.starts_with(b"WAV:"));
                    saw_tts_audio = true;
                }
                _ => {}
            }
        }

        assert!(saw_asr_final, "missing asr_final");
        assert!(saw_assistant_done, "missing assistant_done");
        assert!(saw_tts_audio, "missing synthesized TTS audio frame");
        assert!(saw_tts_done, "missing tts_done");

        // 4. Verify barge_in returns interrupted state cleanly
        ws.send(UpstreamWsMsg::Text(r#"{"type":"barge_in"}"#.into()))
            .await
            .unwrap();
        let mut saw_interrupted = false;
        for _ in 0..5 {
            let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let UpstreamWsMsg::Text(t) = msg {
                if t.contains("\"state\":\"interrupted\"") {
                    saw_interrupted = true;
                    break;
                }
            }
        }
        assert!(saw_interrupted, "missing interrupted state after barge_in");
    }

    #[test]
    fn proactive_opening_dedupe_matches_tts_normalized_and_truncated_variants() {
        let full = "早。深圳现在 21.7°C 阴天，体感 22.5，今天 17.4~24°C，降水概率 24%——薄外套够了，伞带不带都行，包里塞把折叠的更稳。";
        let tts_truncated = "早。深圳现在 21.7°C 阴天，体感 22.5，今天 17.4 24°C，降水概率 24%——薄外套够了，伞带";
        assert!(proactive_opening_already_recorded(full, tts_truncated));
        assert!(proactive_opening_already_recorded(
            &format!("[主动来电] {tts_truncated}"),
            tts_truncated
        ));
        assert!(!proactive_opening_already_recorded(
            full,
            "五点半了，盯了一下午屏幕吧？"
        ));
    }
}
