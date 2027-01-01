#![allow(unused_imports)]

mod asr;
mod fast_lane;
mod guard;
mod omni;
mod session;
mod session_client;
mod session_events;
mod speech;
mod tts;
mod turns;
#[cfg(test)]
mod tests;

pub(crate) use guard::is_asr_prompt_hallucination;
pub(crate) use speech::{friendly_tool_label, sanitize_markdown_for_speech, SpeechChunker};

use asr::*;
use fast_lane::*;
use guard::*;
use omni::*;
use session::handle_voice_session;
use speech::*;
use tts::*;
use turns::*;

use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex as StdMutex,
    },
    time::{Duration, Instant},
};

use axum::{
    extract::{
        ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Extension, Json,
};
use chrono::{DateTime, Datelike, Local, Timelike, Utc};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch, Mutex};
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest, http::HeaderValue as WsHeaderValue, Message as UpstreamWsMsg,
};

use astmora_core::{
    domain::{
        DagStatus, HotSession, NewHistoryEntry, SessionEntry, SessionPlanPhase, SessionPlanState,
    },
    llm::{CompletionRequest, ImageAttachment, LlmClient, LlmMessage, LlmStreamEvent, MessageRole},
    runtime::decision_router::{DecisionRouteInput, IntentRoute, RecentTurnDigest},
};

use crate::{
    bus::{
        NewVoiceCall, VoiceCallKind, VoiceCallStatus, VoiceCallUrgency, DEFAULT_CALL_TIMEOUT_SECS,
        MAX_CALL_TIMEOUT_SECS, MIN_CALL_TIMEOUT_SECS,
    },
    devices::{
        control_tool::{DeviceControlToolProvider, OnlineControlDevice},
        live_control::{ConfirmRequest, LiveConfirmBroker},
        live_motor::MotorEpisodeRegistry,
        live_planner::LivePlannerEvent,
        live_realtime::{
            build_minicpm_omni_input_append, build_minicpm_omni_session_init,
            f32_le_b64_to_pcm16_le_bytes, pcm16_le_bytes_to_f32_le_b64,
            MINICPM_DUPLEX_UNIT_PCM16_BYTES,
        },
        takeover::{ControlMode, DeviceTakeoverArbiter},
    },
    domain::{HUB_AGENT_ID, MAIN_SESSION_ID},
    mesh::MeshManager,
    runtime::{RuntimeEvent, TurnOriginDevice, TurnRequest},
};

use crate::http::{
    audio::{
        apply_robot_dsp_to_audio, is_local_or_private_endpoint, omni_synthesize_pcm16,
        omni_synthesize_pcm16_stream, omni_transcribe_pcm16_16k, resolve_asr_config,
        resolve_asr_transport_mode, resolve_local_omni_audio, resolve_tts_config,
        resolve_voiceprint_settings, synthesize_speech_stream_upstream,
        synthesize_speech_upstream, transcribe_pcm16_http_upstream, wrap_pcm16_as_wav,
        AsrTransportMode, SpeechRequest, LOCAL_OMNI_VOICE_ID,
    },
    robot_voice_dsp::CuteRobotVoiceProcessor,
    ApiError, AppState,
};

pub(super) const UPSTREAM_ASR_CONNECT_TIMEOUT_SECS: u64 = 10;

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
    /// Set `true` only when the client captures from a real hardware/OS AEC pipeline
    /// (e.g., Android `VOICE_COMMUNICATION` or PipeWire `echo-cancel-source`).
    /// Defaults to `false` so raw desktop/WebKitGTK mics without AEC are server-gated during TTS.
    #[serde(default)]
    pub aec: Option<bool>,
    /// Originating device identity (speaker/mic device) for multi-device voice collaboration.
    #[serde(default)]
    pub origin_device_id: Option<String>,
    #[serde(default)]
    pub origin_device_name: Option<String>,
    #[serde(default)]
    pub origin_platform: Option<String>,
    /// Optional initial sticky target device for voice commands (defaults to origin_device_id -> local).
    #[serde(default)]
    pub target_device_id: Option<String>,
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

pub(super) enum OutboundWs {
    Text(String),
    AudioChunk { meta: String, bytes: Vec<u8> },
}

#[derive(Clone, Debug)]
pub(super) struct VoiceRuntimeConfig {
    pub(super) agent_id: String,
    pub(super) session_id: String,
    pub(super) voice: Option<String>,
    pub(super) language: Option<String>,
    pub(super) instructions: Option<String>,
    pub(super) tts_format: String,
    pub(super) tts_enabled: bool,
    pub(super) continuous: bool,
    pub(super) voiceprint_enabled: bool,
    pub(super) voiceprint_threshold: f32,
    pub(super) call_id: Option<String>,
    pub(super) opening_line: Option<String>,
    pub(super) defer_actions: bool,
    pub(super) is_pet_client: bool,
    pub(super) client_has_aec: bool,
    pub(super) origin_device_id: Option<String>,
    pub(super) origin_device_name: Option<String>,
    pub(super) origin_platform: Option<String>,
    pub(super) initial_target_device_id: Option<String>,
}


#[derive(Debug)]
pub(super) struct TtsJob {
    pub(super) turn_id: u64,
    pub(super) seq: u32,
    pub(super) text: String,
    pub(super) voice: Option<String>,
    pub(super) language: Option<String>,
    pub(super) instructions: Option<String>,
    pub(super) response_format: String,
    pub(super) is_final_marker: bool,
}

pub(super) enum InternalEvent {
    TtsStarted {
        _turn_id: u64,
    },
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

pub(super) struct ActiveAsrHandle {
    pub(super) asr_gen: u64,
    pub(super) tx: mpsc::UnboundedSender<UpstreamWsMsg>,
    pub(super) reader_task: tokio::task::JoinHandle<()>,
}

impl ActiveAsrHandle {
    pub(super) fn cancel(self) {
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
    headers: HeaderMap,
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

    let origin_device_id = clean_opt_str(query.origin_device_id.as_deref(), 256)
        .or_else(|| header_opt_str(&headers, "x-astmora-origin-device-id", 256));
    let origin_device_name = clean_opt_str(query.origin_device_name.as_deref(), 256)
        .or_else(|| header_opt_str(&headers, "x-astmora-origin-device-name", 256));
    let origin_platform = clean_opt_str(query.origin_platform.as_deref(), 64)
        .or_else(|| header_opt_str(&headers, "x-astmora-origin-platform", 64));
    let initial_target_device_id = clean_opt_str(query.target_device_id.as_deref(), 256);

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
        client_has_aec: query.aec.unwrap_or(false),
        origin_device_id,
        origin_device_name,
        origin_platform,
        initial_target_device_id,
    };
    let mesh_opt = mesh.map(|e| e.0);

    Ok(ws.on_upgrade(move |socket| async move {
        handle_voice_session(socket, state, mesh_opt, cfg).await;
    }))
}

pub(super) fn send_json(out_tx: &mpsc::UnboundedSender<OutboundWs>, val: Value) {
    let _ = out_tx.send(OutboundWs::Text(val.to_string()));
}

/// Seeds per-connection `turn_id` from Unix epoch milliseconds so reconnecting to a freshly
/// restarted server NEVER emits a `turn_id` lower than a mobile client's cached `activeWsTurnServerId`.
pub(super) fn initial_monotonic_turn_id() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1)
        .max(1)
}

pub(super) fn resolve_voice_session_omni_url() -> Option<String> {
    // Only bypass `intelligence-hub` (LLM + memory + tools) into raw MiniCPM-o full-duplex when
    // explicitly opted in via `ASTMORA_VOICE_SESSION_USE_OMNI=1`. By default, continuous voice
    // sessions use MiniCPM-o for local ASR + streaming TTS while keeping `intelligence-hub` as
    // the brain so full memory, persona, and tool calling always work.
    let flag = std::env::var("ASTMORA_VOICE_SESSION_USE_OMNI").ok()?;
    let lower = flag.trim().to_ascii_lowercase();
    if matches!(lower.as_str(), "1" | "true" | "on" | "yes") {
        Some(
            std::env::var("ASTMORA_MINICPM_OMNI_URL")
                .or_else(|_| std::env::var("ASTMORA_LOCAL_OMNI_URL"))
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "ws://127.0.0.1:11441/backend".to_owned()),
        )
    } else {
        None
    }
}

