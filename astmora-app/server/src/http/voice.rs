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

use super::{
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
    client_has_aec: bool,
    origin_device_id: Option<String>,
    origin_device_name: Option<String>,
    origin_platform: Option<String>,
    initial_target_device_id: Option<String>,
}

/// Session-scoped voice device routing state: decouples the speaking client (`origin_device`)
/// from the sticky execution target (`active_target_device`) while tracking all devices touched
/// in this voice session so cross-device Confirm Pills follow the speaker.
#[derive(Clone, Debug)]
struct VoiceDeviceFocus {
    origin_device_id: Option<String>,
    origin_device_name: Option<String>,
    origin_platform: Option<String>,
    active_target_device_id: String,
    active_target_device_name: String,
    local_node_id: Option<String>,
    active_target_is_local: bool,
    tracked_target_ids: Vec<String>,
}

impl VoiceDeviceFocus {
    fn new(
        origin_device_id: Option<String>,
        origin_device_name: Option<String>,
        origin_platform: Option<String>,
        active_target_device_id: String,
        active_target_device_name: String,
        local_node_id: Option<String>,
        active_target_is_local: bool,
    ) -> Self {
        let mut tracked = Vec::new();
        for id in [
            Some(active_target_device_id.as_str()),
            origin_device_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            let t = id.trim();
            if !t.is_empty() && !tracked.iter().any(|x| x == t) {
                tracked.push(t.to_owned());
            }
        }
        Self {
            origin_device_id,
            origin_device_name,
            origin_platform,
            active_target_device_id,
            active_target_device_name,
            local_node_id,
            active_target_is_local,
            tracked_target_ids: tracked,
        }
    }

    fn track_id(&mut self, id: &str) {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return;
        }
        if !self.tracked_target_ids.iter().any(|x| x == trimmed) {
            self.tracked_target_ids.push(trimmed.to_owned());
            if self.tracked_target_ids.len() > 16 {
                self.tracked_target_ids.remove(0);
            }
        }
    }

    /// Updates the sticky active target device. Returns `true` if the target actually changed.
    fn set_active_target(
        &mut self,
        device_id: String,
        device_name: String,
        node_id: Option<&str>,
        is_local: bool,
    ) -> bool {
        let changed = self.active_target_device_id != device_id;
        self.active_target_device_id = device_id.clone();
        self.active_target_device_name = if device_name.trim().is_empty() {
            device_id.clone()
        } else {
            device_name
        };
        self.active_target_is_local = is_local;
        self.track_id(&device_id);
        if let Some(nid) = node_id {
            self.track_id(nid);
        }
        changed
    }

    fn tracks_device(&self, device_id: &str) -> bool {
        let clean = device_id.trim();
        if clean.is_empty() {
            return false;
        }
        if clean == self.active_target_device_id
            || self.tracked_target_ids.iter().any(|id| id == clean)
            || self.origin_device_id.as_deref() == Some(clean)
        {
            return true;
        }
        if self.active_target_is_local {
            if clean.eq_ignore_ascii_case("local") || clean.eq_ignore_ascii_case("self") {
                return true;
            }
            if let Some(ref local_nid) = self.local_node_id {
                if clean == local_nid {
                    return true;
                }
            }
        }
        false
    }

    fn to_turn_origin_device(&self) -> Option<TurnOriginDevice> {
        let id = self.origin_device_id.as_deref()?.trim();
        if id.is_empty() {
            return None;
        }
        Some(TurnOriginDevice {
            device_id: id.to_owned(),
            device_name: self.origin_device_name.clone(),
            platform: self.origin_platform.clone(),
        })
    }
}

fn clean_opt_str(raw: Option<&str>, max_len: usize) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= max_len)
        .map(ToOwned::to_owned)
}

fn header_opt_str(headers: &HeaderMap, key: &str, max_len: usize) -> Option<String> {
    headers
        .get(key)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= max_len)
        .map(ToOwned::to_owned)
}

/// Echo-tail grace window after loudspeaker playback finishes so PipeWire/ALSA ring buffers
/// and room reverberation fully decay before mic audio resumes flowing into ASR.
const ECHO_TAIL_GRACE_MS: u64 = 750;
const RECENT_TTS_RETENTION_SECS: u64 = 25;
const RECENT_TTS_MAX_ITEMS: usize = 24;

#[derive(Debug)]
struct VoiceEchoGuard {
    client_has_aec: bool,
    client_speaking: bool,
    server_playback_until: Option<Instant>,
    echo_tail_until: Option<Instant>,
    recent_tts: VecDeque<(Instant, String)>,
}

impl VoiceEchoGuard {
    fn new(client_has_aec: bool) -> Self {
        Self {
            client_has_aec,
            client_speaking: false,
            server_playback_until: None,
            echo_tail_until: None,
            recent_tts: VecDeque::new(),
        }
    }

    fn note_tts_text(&mut self, text: &str, now: Instant) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        self.prune_recent(now);
        if self
            .recent_tts
            .back()
            .is_some_and(|(_, prev)| prev == trimmed)
        {
            return;
        }
        self.recent_tts.push_back((now, trimmed.to_owned()));
        while self.recent_tts.len() > RECENT_TTS_MAX_ITEMS {
            self.recent_tts.pop_front();
        }
    }

    fn note_tts_audio_chunk(
        &mut self,
        byte_len: usize,
        mime: &str,
        sample_rate: u32,
        now: Instant,
    ) {
        let dur_ms = estimate_tts_chunk_duration_ms(byte_len, mime, sample_rate);
        let base = self
            .server_playback_until
            .filter(|t| *t > now)
            .unwrap_or(now);
        let end = base + Duration::from_millis(dur_ms);
        self.server_playback_until = Some(end);
        self.echo_tail_until = Some(end + Duration::from_millis(ECHO_TAIL_GRACE_MS));
    }

    fn set_client_speaking(&mut self, speaking: bool, now: Instant) {
        self.client_speaking = speaking;
        if speaking {
            // Keep `echo_tail_until` cleared while actively speaking so it starts fresh on stop.
            self.echo_tail_until = None;
        } else {
            // Client confirmed loudspeaker finished; hold room-reverb grace window and release
            // conservative server-side estimate once the tail expires.
            let tail = now + Duration::from_millis(ECHO_TAIL_GRACE_MS);
            self.echo_tail_until = Some(tail);
            self.server_playback_until = None;
        }
    }

    fn clear_playback(&mut self) {
        self.client_speaking = false;
        self.server_playback_until = None;
        self.echo_tail_until = None;
    }

    fn is_pcm_gated(&self, now: Instant) -> bool {
        if self.client_has_aec {
            return false;
        }
        self.client_speaking
            || self.server_playback_until.is_some_and(|t| now < t)
            || self.echo_tail_until.is_some_and(|t| now < t)
    }

    fn is_during_or_near_tts(&self, now: Instant, extra_window: Duration) -> bool {
        self.client_speaking
            || self
                .server_playback_until
                .is_some_and(|t| now < t + extra_window)
            || self.echo_tail_until.is_some_and(|t| now < t + extra_window)
    }

    fn recent_tts_texts(&mut self, now: Instant, max_age: Duration) -> Vec<String> {
        self.prune_recent(now);
        self.recent_tts
            .iter()
            .filter(|(ts, _)| now.saturating_duration_since(*ts) <= max_age)
            .map(|(_, s)| s.clone())
            .collect()
    }

    fn prune_recent(&mut self, now: Instant) {
        let cutoff = Duration::from_secs(RECENT_TTS_RETENTION_SECS);
        while self
            .recent_tts
            .front()
            .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) > cutoff)
        {
            self.recent_tts.pop_front();
        }
    }
}

fn estimate_tts_chunk_duration_ms(byte_len: usize, mime: &str, sample_rate: u32) -> u64 {
    let lower = mime.to_ascii_lowercase();
    if lower.contains("pcm") || lower.contains("wav") {
        let data_bytes = if lower.contains("wav") {
            byte_len.saturating_sub(44)
        } else {
            byte_len
        };
        let bytes_per_sec = (sample_rate.max(8_000) as u64) * 2;
        ((data_bytes as u64).saturating_mul(1000) / bytes_per_sec).clamp(120, 20_000)
    } else {
        // Conservative bitrate estimate for compressed audio (mp3/ogg ~64kbps = 8000 B/s)
        ((byte_len as u64).saturating_mul(1000) / 8_000).clamp(250, 20_000)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum EchoFilterResult {
    Keep(String),
    DropEcho,
}

fn normalize_echo_chars(raw: &str) -> Vec<char> {
    raw.chars()
        .filter(|c| c.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(c))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_protected_short_user_reply(norm: &str) -> bool {
    matches!(
        norm,
        "好" | "好的"
            | "好啊"
            | "好呀"
            | "行"
            | "可以"
            | "是"
            | "是的"
            | "对"
            | "嗯"
            | "不要"
            | "不用"
            | "不是"
            | "停"
            | "停下"
            | "急停"
            | "继续"
            | "批准"
            | "同意"
            | "确认"
            | "取消"
            | "退下"
            | "挂断"
            | "拜拜"
            | "再见"
            | "在吗"
            | "你好"
            | "喂猫"
    )
}

fn lcs_len(a: &[char], b: &[char]) -> usize {
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    let mut prev = vec![0usize; b.len() + 1];
    let mut curr = vec![0usize; b.len() + 1];
    for &ca in a {
        for (j, &cb) in b.iter().enumerate() {
            curr[j + 1] = if ca == cb {
                prev[j] + 1
            } else {
                prev[j + 1].max(curr[j])
            };
        }
        std::mem::swap(&mut prev, &mut curr);
        curr.fill(0);
    }
    prev[b.len()]
}

/// Computes the best sliding-window character-order similarity of `asr_chars` against any
/// recently spoken assistant TTS utterance. Using a bounded window (`asr_chars.len() + 2`)
/// prevents scattered coincidental characters across a long sentence from falsely matching.
fn tts_echo_similarity(asr_chars: &[char], recent_tts_chars: &[Vec<char>]) -> f32 {
    if asr_chars.is_empty() {
        return 0.0;
    }
    let mut best = 0.0f32;
    let alen = asr_chars.len();
    for tts in recent_tts_chars {
        if tts.is_empty() {
            continue;
        }
        let win = (alen + 2).min(tts.len());
        if tts.len() <= win {
            let score = lcs_len(asr_chars, tts) as f32 / alen as f32;
            best = best.max(score);
        } else {
            for start in 0..=(tts.len() - win) {
                let score = lcs_len(asr_chars, &tts[start..start + win]) as f32 / alen as f32;
                if score > best {
                    best = score;
                    if best >= 0.999 {
                        return 1.0;
                    }
                }
            }
        }
    }
    best
}

fn is_tts_substring(asr_norm: &str, recent_tts_norms: &[String]) -> bool {
    !asr_norm.is_empty() && recent_tts_norms.iter().any(|t| t.contains(asr_norm))
}

/// Filters or strips acoustic TTS self-echo from `asr_text` using the rolling buffer of
/// recently spoken assistant utterances:
/// 1. Strips leading clauses that echo recent TTS when real user speech follows (e.g.
///    `"好，嗯，俺就在这儿，随叫随到。今天天气怎么样？"` -> `"今天天气怎么样？"`).
/// 2. Drops pure self-echo utterances (verbatim substring or high sliding-window overlap)
///    while preserving short genuine user confirmations/commands outside active playback.
fn filter_tts_self_echo(
    asr_text: &str,
    recent_tts: &[String],
    during_or_just_after_tts: bool,
) -> EchoFilterResult {
    let trimmed = asr_text.trim();
    if trimmed.is_empty() {
        return EchoFilterResult::DropEcho;
    }
    if recent_tts.is_empty() {
        return EchoFilterResult::Keep(trimmed.to_owned());
    }

    let recent_tts_chars: Vec<Vec<char>> = recent_tts
        .iter()
        .map(|s| normalize_echo_chars(s))
        .filter(|v| !v.is_empty())
        .collect();
    if recent_tts_chars.is_empty() {
        return EchoFilterResult::Keep(trimmed.to_owned());
    }
    let recent_tts_norms: Vec<String> = recent_tts_chars
        .iter()
        .map(|v| v.iter().collect())
        .collect();
    // Also concatenate consecutive recent TTS sentences so echoes spanning sentence boundaries match.
    let combined_chars: Vec<char> = recent_tts_chars.iter().flatten().copied().collect();
    let combined_norm: String = combined_chars.iter().collect();
    let mut all_chars = recent_tts_chars;
    let mut all_norms = recent_tts_norms;
    if all_chars.len() > 1 {
        all_chars.push(combined_chars);
        all_norms.push(combined_norm);
    }

    // Step 1: Greedily advance `cursor` across leading echoed clauses without letting an
    // earlier echoed clause subsidize subsequent genuine user speech.
    let mut boundaries: Vec<usize> = Vec::new();
    for (idx, ch) in trimmed.char_indices() {
        if matches!(ch, '。' | '！' | '？' | '!' | '?' | '，' | ',' | '.' | '\n') {
            boundaries.push(idx + ch.len_utf8());
        }
    }
    let mut cursor: usize = 0;
    loop {
        let mut advanced = false;
        // Scan up to 3 clause boundaries ahead from `cursor` (handles short 1-2 char filler
        // clauses like "好，嗯，" preceding the echoed clause, without ever spanning across
        // an entire echoed paragraph into new user speech).
        let mut checked = 0usize;
        for &end in boundaries.iter().filter(|&&b| b > cursor) {
            checked += 1;
            if checked > 3 {
                break;
            }
            let slice = &trimmed[cursor..end];
            let mut p_chars = normalize_echo_chars(slice);
            if p_chars.len() >= 5 && matches!(p_chars[0], '好' | '嗯' | '啊' | '哦' | '呃') {
                let without_filler = &p_chars[1..];
                let sim_full = tts_echo_similarity(&p_chars, &all_chars);
                let sim_trim = tts_echo_similarity(without_filler, &all_chars);
                if sim_trim > sim_full {
                    p_chars = without_filler.to_vec();
                }
            }
            let p_str: String = p_chars.iter().collect();
            let is_echo_clause = if p_chars.len() >= 4 {
                is_tts_substring(&p_str, &all_norms)
                    || tts_echo_similarity(&p_chars, &all_chars) >= 0.72
            } else if cursor > 0 && p_chars.len() >= 2 {
                is_tts_substring(&p_str, &all_norms)
            } else {
                false
            };
            if is_echo_clause {
                cursor = end;
                advanced = true;
                break;
            }
        }
        if !advanced {
            break;
        }
    }

    let candidate = if cursor > 0 {
        trimmed[cursor..].trim_start_matches(|c: char| {
            c.is_whitespace()
                || matches!(c, '，' | ',' | '。' | '.' | '！' | '!' | '？' | '?' | '、')
        })
    } else {
        trimmed
    };
    if candidate.is_empty() {
        return EchoFilterResult::DropEcho;
    }

    // Step 2: Check whether the remaining candidate itself is a pure TTS self-echo.
    let cand_chars = normalize_echo_chars(candidate);
    if cand_chars.is_empty() {
        return EchoFilterResult::DropEcho;
    }
    let cand_norm: String = cand_chars.iter().collect();
    if is_protected_short_user_reply(&cand_norm) && !during_or_just_after_tts {
        return EchoFilterResult::Keep(candidate.to_owned());
    }

    if cand_chars.len() >= 3 && is_tts_substring(&cand_norm, &all_norms) {
        return EchoFilterResult::DropEcho;
    }
    if cand_chars.len() == 2 && during_or_just_after_tts && is_tts_substring(&cand_norm, &all_norms)
    {
        return EchoFilterResult::DropEcho;
    }

    let fuzzy_threshold = if during_or_just_after_tts { 0.72 } else { 0.75 };
    if cand_chars.len() >= 4 {
        let sim = tts_echo_similarity(&cand_chars, &all_chars);
        if sim >= fuzzy_threshold {
            return EchoFilterResult::DropEcho;
        }
        if cand_chars.len() >= 5 && matches!(cand_chars[0], '好' | '嗯' | '啊' | '哦' | '呃') {
            let sim_trim = tts_echo_similarity(&cand_chars[1..], &all_chars);
            if sim_trim >= fuzzy_threshold {
                return EchoFilterResult::DropEcho;
            }
        }
    }

    EchoFilterResult::Keep(candidate.to_owned())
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

fn send_json(out_tx: &mpsc::UnboundedSender<OutboundWs>, val: Value) {
    let _ = out_tx.send(OutboundWs::Text(val.to_string()));
}

/// Seeds per-connection `turn_id` from Unix epoch milliseconds so reconnecting to a freshly
/// restarted server NEVER emits a `turn_id` lower than a mobile client's cached `activeWsTurnServerId`.
fn initial_monotonic_turn_id() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1)
        .max(1)
}

fn resolve_voice_session_omni_url() -> Option<String> {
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

/// Bridges `/api/voice/session?continuous=true` (Android launcher minus-one screen & mobile/web
/// continuous voice calls) directly to the local `llama.cpp-omni` (`MiniCPM-o 4.5`) full-duplex
/// WebSocket without requiring the legacy ASR -> LLM -> TTS cascade.
async fn handle_omni_voice_session(
    socket: WebSocket,
    state: AppState,
    initial_cfg: VoiceRuntimeConfig,
    omni_url: String,
) {
    let _external_voice_guard =
        (!initial_cfg.is_pet_client).then(|| state.bus.enter_external_voice_session());
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<OutboundWs>();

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

    if let Some(ref cid) = initial_cfg.call_id {
        let _ = state.bus.respond_voice_call(
            cid,
            VoiceCallStatus::Answered,
            Some("voice_session_omni".to_owned()),
        );
    }

    let req = match omni_url.clone().into_client_request() {
        Ok(r) => r,
        Err(err) => {
            send_json(
                &out_tx,
                json!({
                    "type": "error",
                    "code": "omni_connect_failed",
                    "message": format!("构造本地 Omni 连接失败: {err}"),
                }),
            );
            drop(out_tx);
            let _ = writer_task.await;
            return;
        }
    };

    let up_stream = match tokio::time::timeout(
        Duration::from_secs(UPSTREAM_ASR_CONNECT_TIMEOUT_SECS),
        tokio_tungstenite::connect_async(req),
    )
    .await
    {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(err)) => {
            send_json(
                &out_tx,
                json!({
                    "type": "error",
                    "code": "omni_connect_failed",
                    "message": format!("无法连接本地 MiniCPM-o 服务: {err}"),
                }),
            );
            drop(out_tx);
            let _ = writer_task.await;
            return;
        }
        Err(_) => {
            send_json(
                &out_tx,
                json!({
                    "type": "error",
                    "code": "omni_connect_failed",
                    "message": "连接本地 MiniCPM-o 服务超时",
                }),
            );
            drop(out_tx);
            let _ = writer_task.await;
            return;
        }
    };

    let (mut up_tx, mut up_rx) = up_stream.split();
    let init_frame = build_minicpm_omni_session_init("");
    if up_tx
        .send(UpstreamWsMsg::Text(init_frame.to_string().into()))
        .await
        .is_err()
    {
        send_json(
            &out_tx,
            json!({
                "type": "error",
                "code": "omni_init_failed",
                "message": "初始化本地 MiniCPM-o 会话失败",
            }),
        );
        drop(out_tx);
        let _ = writer_task.await;
        return;
    }

    let created_ok = match tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(msg) = up_rx.next().await {
            match msg {
                Ok(UpstreamWsMsg::Text(txt)) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                        match v.get("type").and_then(Value::as_str).unwrap_or("") {
                            "session.created" => return Ok(()),
                            "session.closed" => {
                                return Err(v
                                    .pointer("/diagnostic/message")
                                    .or_else(|| v.get("reason"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("session closed")
                                    .to_owned());
                            }
                            _ => {}
                        }
                    }
                }
                Ok(UpstreamWsMsg::Close(_)) | Err(_) => {
                    return Err("本地 Omni 连接提前关闭".to_owned());
                }
                _ => {}
            }
        }
        Err("本地 Omni 未返回 session.created".to_owned())
    })
    .await
    {
        Ok(res) => res,
        Err(_) => Err("本地 Omni 会话初始化超时".to_owned()),
    };

    if let Err(err) = created_ok {
        send_json(
            &out_tx,
            json!({
                "type": "error",
                "code": "omni_init_failed",
                "message": format!("MiniCPM-o 会话启动失败: {err}"),
            }),
        );
        drop(out_tx);
        let _ = writer_task.await;
        return;
    }

    let target_id = initial_cfg
        .initial_target_device_id
        .clone()
        .or_else(|| initial_cfg.origin_device_id.clone())
        .unwrap_or_else(|| "local".to_owned());
    let target_name = initial_cfg
        .origin_device_name
        .clone()
        .unwrap_or_else(|| "本机".to_owned());

    tracing::info!(
        origin_device = ?initial_cfg.origin_device_name,
        origin_platform = ?initial_cfg.origin_platform,
        is_pet = initial_cfg.is_pet_client,
        omni_url = %omni_url,
        "voice/session bridged to local MiniCPM-o 4.5 full-duplex"
    );

    send_json(
        &out_tx,
        json!({
            "type": "ready",
            "agent_id": initial_cfg.agent_id,
            "session_id": initial_cfg.session_id,
            "asr_configured": true,
            "tts_configured": true,
            "voice": LOCAL_OMNI_VOICE_ID,
            "tts_format": "pcm",
            "vad_mode": "silero_server",
            "asr_transport": "omni_duplex",
            "voiceprint_enabled": false,
            "voiceprint_threshold": initial_cfg.voiceprint_threshold,
            "origin_device_id": initial_cfg.origin_device_id,
            "origin_device_name": initial_cfg.origin_device_name,
            "active_target_device_id": target_id,
            "active_target_device_name": target_name,
        }),
    );
    send_json(
        &out_tx,
        json!({ "type": "state", "state": "listening", "turn_id": 0 }),
    );

    let (up_out_tx, mut up_out_rx) = mpsc::unbounded_channel::<UpstreamWsMsg>();
    let up_writer = tokio::spawn(async move {
        while let Some(m) = up_out_rx.recv().await {
            if up_tx.send(m).await.is_err() {
                break;
            }
        }
        let _ = up_tx.close().await;
    });

    let mut pcm16_buf: Vec<u8> = Vec::with_capacity(MINICPM_DUPLEX_UNIT_PCM16_BYTES * 2);
    let mut tts_enabled = initial_cfg.tts_enabled;
    let mut force_listen_units: u8 = 0;
    let mut turn_id: u64 = initial_monotonic_turn_id();
    let mut turns_spoken: u64 = 0;
    let mut audio_units_sent: u64 = 0;
    let mut in_response = false;
    let mut response_text = String::new();
    let mut emitted_audio = false;
    let mut finalize_deadline: Option<tokio::time::Instant> = None;

    loop {
        let deadline_copy = finalize_deadline;
        let sleep_fut = async move {
            match deadline_copy {
                Some(dl) => tokio::time::sleep_until(dl).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::pin!(sleep_fut);

        tokio::select! {
            biased;
            _ = &mut sleep_fut => {
                finalize_deadline = None;
                if in_response {
                    in_response = false;
                    let full = std::mem::take(&mut response_text);
                    let had_audio = emitted_audio;
                    emitted_audio = false;
                    if !full.trim().is_empty() {
                        send_json(
                            &out_tx,
                            json!({
                                "type": "assistant_done",
                                "text": full.trim(),
                                "turn_id": turn_id,
                            }),
                        );
                    }
                    if had_audio {
                        send_json(
                            &out_tx,
                            json!({
                                "type": "tts_done",
                                "turn_id": turn_id,
                            }),
                        );
                    }
                    send_json(
                        &out_tx,
                        json!({
                            "type": "state",
                            "state": "listening",
                            "turn_id": turn_id,
                        }),
                    );
                }
            }
            up_msg = up_rx.next() => {
                match up_msg {
                    Some(Ok(UpstreamWsMsg::Text(txt))) => {
                        let Ok(val) = serde_json::from_str::<Value>(&txt) else {
                            continue;
                        };
                        match val.get("type").and_then(Value::as_str).unwrap_or("") {
                            "response.output.delta" => {
                                match val.get("kind").and_then(Value::as_str).unwrap_or("") {
                                    "text" => {
                                        if let Some(t) = val.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                            if !in_response {
                                                in_response = true;
                                                turn_id += 1;
                                                turns_spoken += 1;
                                                response_text.clear();
                                                emitted_audio = false;
                                                send_json(
                                                    &out_tx,
                                                    json!({
                                                        "type": "state",
                                                        "state": "speaking",
                                                        "turn_id": turn_id,
                                                    }),
                                                );
                                            }
                                            response_text.push_str(t);
                                            finalize_deadline = Some(
                                                tokio::time::Instant::now() + Duration::from_millis(2400),
                                            );
                                            send_json(
                                                &out_tx,
                                                json!({
                                                    "type": "assistant_delta",
                                                    "text": t,
                                                    "turn_id": turn_id,
                                                }),
                                            );
                                        }
                                    }
                                    "audio" => {
                                        if let Some(pcm_bytes) = val
                                            .get("audio")
                                            .and_then(Value::as_str)
                                            .and_then(f32_le_b64_to_pcm16_le_bytes)
                                        {
                                            if !in_response {
                                                in_response = true;
                                                turn_id += 1;
                                                turns_spoken += 1;
                                                response_text.clear();
                                                emitted_audio = false;
                                                send_json(
                                                    &out_tx,
                                                    json!({
                                                        "type": "state",
                                                        "state": "speaking",
                                                        "turn_id": turn_id,
                                                    }),
                                                );
                                            }
                                            finalize_deadline = Some(
                                                tokio::time::Instant::now() + Duration::from_millis(2400),
                                            );
                                            if tts_enabled {
                                                emitted_audio = true;
                                                let meta = json!({
                                                    "type": "tts_chunk_meta",
                                                    "turn_id": turn_id,
                                                    "sample_rate": 24000,
                                                    "mime": "audio/pcm",
                                                })
                                                .to_string();
                                                let _ = out_tx.send(OutboundWs::AudioChunk {
                                                    meta,
                                                    bytes: pcm_bytes,
                                                });
                                            }
                                        }
                                    }
                                    "listen" => {
                                        if in_response {
                                            // Drain any in-flight Token2Wav audio chunk (~450ms) before closing the turn.
                                            let drain_at = tokio::time::Instant::now()
                                                + Duration::from_millis(450);
                                            finalize_deadline = Some(match finalize_deadline {
                                                Some(cur) if cur < drain_at => cur,
                                                _ => drain_at,
                                            });
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            "session.closed" => break,
                            _ => {}
                        }
                    }
                    Some(Ok(UpstreamWsMsg::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
            cli_msg = ws_rx.next() => {
                match cli_msg {
                    Some(Ok(AxumWsMsg::Binary(pcm_bytes))) => {
                        pcm16_buf.extend_from_slice(&pcm_bytes);
                        while pcm16_buf.len() >= MINICPM_DUPLEX_UNIT_PCM16_BYTES {
                            let unit: Vec<u8> = pcm16_buf
                                .drain(..MINICPM_DUPLEX_UNIT_PCM16_BYTES)
                                .collect();
                            let force_listen = if force_listen_units > 0 {
                                force_listen_units -= 1;
                                true
                            } else {
                                false
                            };
                            let f32_b64 = pcm16_le_bytes_to_f32_le_b64(&unit);
                            let frame = build_minicpm_omni_input_append(&f32_b64, None, force_listen);
                            audio_units_sent += 1;
                            if up_out_tx
                                .send(UpstreamWsMsg::Text(frame.to_string().into()))
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                    Some(Ok(AxumWsMsg::Text(raw))) => {
                        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
                            continue;
                        };
                        match val.get("type").and_then(Value::as_str).unwrap_or("") {
                            "barge_in" => {
                                turn_id += 1;
                                in_response = false;
                                response_text.clear();
                                emitted_audio = false;
                                finalize_deadline = None;
                                force_listen_units = 1;
                                send_json(
                                    &out_tx,
                                    json!({
                                        "type": "state",
                                        "state": "interrupted",
                                        "turn_id": turn_id,
                                    }),
                                );
                            }
                            "set_config" => {
                                if let Some(en) = val.get("tts_enabled").and_then(Value::as_bool) {
                                    tts_enabled = en;
                                }
                            }
                            "cancel_listening" | "stop_listening" => {
                                pcm16_buf.clear();
                            }
                            "ping" => {
                                send_json(&out_tx, json!({ "type": "pong" }));
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(AxumWsMsg::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }

    tracing::info!(
        audio_units_sent,
        turns_spoken,
        "voice/session MiniCPM-o full-duplex ended"
    );
    drop(up_out_tx);
    up_writer.abort();
    drop(out_tx);
    let _ = writer_task.await;
}

async fn handle_voice_session(
    socket: WebSocket,
    state: AppState,
    mesh: Option<MeshManager>,
    initial_cfg: VoiceRuntimeConfig,
) {
    if initial_cfg.continuous {
        if let Some(omni_url) = resolve_voice_session_omni_url() {
            handle_omni_voice_session(socket, state, initial_cfg, omni_url).await;
            return;
        }
    }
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

    let asr_cfg_init = resolve_asr_config(&state).ok().flatten();
    let local_omni_available = resolve_local_omni_audio(&state).is_some();
    let asr_configured = asr_cfg_init.is_some() || local_omni_available;
    let asr_transport_mode = resolve_asr_transport_mode(&state);
    let prefer_http_asr = match asr_transport_mode {
        AsrTransportMode::Http => true,
        AsrTransportMode::StreamWs => false,
        AsrTransportMode::Auto => asr_cfg_init
            .as_ref()
            .is_some_and(|c| !is_local_or_private_endpoint(&c.transcriptions_url)),
    };
    let use_omni_asr = asr_cfg_init.is_none() && local_omni_available;
    let mut initial_cfg = initial_cfg;
    if prefer_http_asr || use_omni_asr {
        // Turn-based HTTP or local MiniCPM-o ASR has no server-side Silero VAD stream;
        // negotiate `vad_mode: "client"` so the client's built-in VAD / push-to-talk frames turns
        // while keeping full `intelligence-hub` LLM + tool calling + MiniCPM-o streaming TTS.
        initial_cfg.continuous = false;
    }
    let tts_cfg_init = resolve_tts_config(&state).ok().flatten();
    let tts_configured = tts_cfg_init.is_some() || local_omni_available;
    let effective_voice = initial_cfg
        .voice
        .clone()
        .or_else(|| tts_cfg_init.as_ref().map(|c| c.voice.clone()))
        .unwrap_or_else(|| {
            if local_omni_available {
                LOCAL_OMNI_VOICE_ID.to_owned()
            } else {
                "Vivian".to_owned()
            }
        });

    // Resolve initial speaking device (`origin_device`) and sticky target device (`active_target_device`).
    let local_node_id = match mesh.as_ref() {
        Some(m) => {
            let (nid, _) = m.local_device_identity().await;
            let trimmed = nid.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        None => None,
    };
    let init_provider = DeviceControlToolProvider::new(state.devices.clone(), mesh.clone());
    let requested_init_target = initial_cfg
        .initial_target_device_id
        .as_deref()
        .or(initial_cfg.origin_device_id.as_deref());
    let (init_target_id, init_target_name, init_target_is_local) =
        if let Some(req_id) = requested_init_target {
            if let Some(resolved) = init_provider.resolve_device_identity(Some(req_id)).await {
                (resolved.id, resolved.name, resolved.is_local)
            } else {
                let is_local = req_id.eq_ignore_ascii_case("local")
                    || req_id.eq_ignore_ascii_case("self")
                    || local_node_id.as_deref() == Some(req_id);
                let fallback_name = if initial_cfg.initial_target_device_id.is_none() {
                    initial_cfg
                        .origin_device_name
                        .clone()
                        .unwrap_or_else(|| req_id.to_owned())
                } else {
                    req_id.to_owned()
                };
                (req_id.to_owned(), fallback_name, is_local)
            }
        } else if let Some(resolved) = init_provider.resolve_device_identity(Some("local")).await {
            (resolved.id, resolved.name, resolved.is_local)
        } else {
            (
                local_node_id.clone().unwrap_or_else(|| "local".to_owned()),
                "本机".to_owned(),
                true,
            )
        };

    let init_focus = VoiceDeviceFocus::new(
        initial_cfg.origin_device_id.clone(),
        initial_cfg.origin_device_name.clone(),
        initial_cfg.origin_platform.clone(),
        init_target_id.clone(),
        init_target_name.clone(),
        local_node_id,
        init_target_is_local,
    );
    if let Some(origin) = init_focus.to_turn_origin_device() {
        state.runtime.set_session_origin_device(
            &initial_cfg.agent_id,
            &initial_cfg.session_id,
            Some(origin),
        );
    }
    let device_focus = Arc::new(StdMutex::new(init_focus));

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
            "asr_transport": if use_omni_asr { "omni_asr" } else if prefer_http_asr { "http" } else { "stream_ws" },
            "voiceprint_enabled": initial_cfg.voiceprint_enabled,
            "voiceprint_threshold": initial_cfg.voiceprint_threshold,
            "origin_device_id": initial_cfg.origin_device_id,
            "origin_device_name": initial_cfg.origin_device_name,
            "active_target_device_id": init_target_id,
            "active_target_device_name": init_target_name,
        }),
    );
    send_json(
        &out_tx,
        json!({ "type": "state", "state": "idle", "turn_id": 0 }),
    );

    let client_has_aec = initial_cfg.client_has_aec;
    let echo_guard = Arc::new(StdMutex::new(VoiceEchoGuard::new(client_has_aec)));
    let cfg = Arc::new(Mutex::new(initial_cfg));
    let initial_turn_seed = initial_monotonic_turn_id();
    let active_turn_gen = Arc::new(AtomicU64::new(initial_turn_seed));
    let (gen_tx, gen_rx) = watch::channel(initial_turn_seed);
    let (tts_tx, tts_rx) = mpsc::unbounded_channel::<TtsJob>();
    let (internal_tx, mut internal_rx) = mpsc::unbounded_channel::<InternalEvent>();
    let mut confirm_req_rx = LiveConfirmBroker::global().subscribe_requests();
    let mut confirm_res_rx = LiveConfirmBroker::global().subscribe_resolutions();
    let mut pending_confirms: Vec<ConfirmRequest> = {
        let focus_guard = device_focus
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        LiveConfirmBroker::global()
            .list_pending(None)
            .into_iter()
            .filter(|req| focus_guard.tracks_device(&req.device_id))
            .collect()
    };
    for req in &pending_confirms {
        send_json(
            &out_tx,
            json!({
                "type": "confirm_requested",
                "confirm": req,
            }),
        );
    }

    // Dedicated sequential TTS worker: synthesizes sentences back-to-back in FIFO order and
    // cancels instantly when `active_turn_gen` advances on barge-in or a new turn.
    let tts_worker = tokio::spawn(run_tts_worker(
        state.clone(),
        tts_rx,
        out_tx.clone(),
        internal_tx.clone(),
        echo_guard.clone(),
        active_turn_gen.clone(),
        gen_rx,
    ));

    let mut asr_gen_counter: u64 = 0;
    let mut active_asr: Option<ActiveAsrHandle> = None;
    let mut active_turn_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut session_had_user_turn = false;
    let mut has_proactive_opening = false;
    let mut last_was_bare_wake = false;
    let mut asr_was_echo_gated = false;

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
            enqueue_complete_voice_text(&snap, opening_turn, &opening, &tts_tx);
        }
    }

    loop {
        tokio::select! {
            client_frame = ws_rx.next() => {
                match client_frame {
                    Some(Ok(AxumWsMsg::Binary(pcm_bytes))) => {
                        let now = Instant::now();
                        let pcm_gated = echo_guard
                            .lock()
                            .expect("voice echo_guard poisoned")
                            .is_pcm_gated(now);
                        if pcm_gated {
                            if !asr_was_echo_gated {
                                asr_was_echo_gated = true;
                                if let Some(asr) = active_asr.as_ref() {
                                    let _ = asr.tx.send(UpstreamWsMsg::Text(
                                        r#"{"type":"assistant_state","speaking":true}"#.into(),
                                    ));
                                    if cfg.lock().await.continuous {
                                        let _ = asr
                                            .tx
                                            .send(UpstreamWsMsg::Text(r#"{"type":"cancel"}"#.into()));
                                    }
                                }
                            }
                            continue;
                        }
                        if asr_was_echo_gated {
                            asr_was_echo_gated = false;
                            if let Some(asr) = active_asr.as_ref() {
                                let _ = asr.tx.send(UpstreamWsMsg::Text(
                                    r#"{"type":"assistant_state","speaking":false}"#.into(),
                                ));
                            }
                        }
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
                                {
                                    let mut guard = echo_guard
                                        .lock()
                                        .expect("voice echo_guard poisoned");
                                    guard.set_client_speaking(speaking, Instant::now());
                                }
                                if speaking {
                                    asr_was_echo_gated = !client_has_aec;
                                }
                                if let Some(asr) = active_asr.as_ref() {
                                    let msg = json!({
                                        "type": "assistant_state",
                                        "speaking": speaking,
                                    })
                                    .to_string();
                                    let _ = asr.tx.send(UpstreamWsMsg::Text(msg.into()));
                                    if speaking && !client_has_aec && cfg.lock().await.continuous {
                                        let _ = asr
                                            .tx
                                            .send(UpstreamWsMsg::Text(r#"{"type":"cancel"}"#.into()));
                                    }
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
                                {
                                    let mut guard = echo_guard
                                        .lock()
                                        .expect("voice echo_guard poisoned");
                                    guard.clear_playback();
                                }
                                asr_was_echo_gated = false;
                                if let Some(asr) = active_asr.as_ref() {
                                    let _ = asr.tx.send(UpstreamWsMsg::Text(
                                        r#"{"type":"assistant_state","speaking":false}"#.into(),
                                    ));
                                }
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
                                    enqueue_complete_voice_text(&snap, new_gen, &text, &tts_tx);
                                }
                            }
                            "set_target_device" => {
                                let requested = parsed
                                    .get("device_id")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty());
                                let req_name = parsed
                                    .get("device_name")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(ToOwned::to_owned);
                                if let Some(dev_id) = requested {
                                    let provider = DeviceControlToolProvider::new(
                                        state.devices.clone(),
                                        mesh.clone(),
                                    );
                                    let (resolved_id, resolved_name, resolved_node_id, is_local) =
                                        if let Some(entry) =
                                            provider.resolve_device_identity(Some(dev_id)).await
                                        {
                                            (
                                                entry.id,
                                                entry.name,
                                                Some(entry.node_id),
                                                entry.is_local,
                                            )
                                        } else {
                                            let is_local = dev_id.eq_ignore_ascii_case("local")
                                                || dev_id.eq_ignore_ascii_case("self");
                                            (
                                                dev_id.to_owned(),
                                                req_name.unwrap_or_else(|| dev_id.to_owned()),
                                                None,
                                                is_local,
                                            )
                                        };
                                    let (switched, origin_id) = {
                                        let mut focus = device_focus
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        let sw = focus.set_active_target(
                                            resolved_id.clone(),
                                            resolved_name.clone(),
                                            resolved_node_id.as_deref(),
                                            is_local,
                                        );
                                        (sw, focus.origin_device_id.clone())
                                    };
                                    send_json(
                                        &out_tx,
                                        json!({
                                            "type": "target_device_changed",
                                            "device_id": resolved_id,
                                            "device_name": resolved_name,
                                            "origin_device_id": origin_id,
                                            "switched": switched,
                                        }),
                                    );
                                }
                            }
                            "resolve_confirm" => {
                                let cid = parsed
                                    .get("confirm_id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .trim()
                                    .to_owned();
                                // Fail-closed default: `allow` defaults to false if missing.
                                let allow = parsed
                                    .get("allow")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                let reason = parsed
                                    .get("reason")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(if allow {
                                        "语音端用户确认执行"
                                    } else {
                                        "语音端用户取消操作"
                                    });
                                if cid.is_empty() {
                                    send_json(
                                        &out_tx,
                                        json!({
                                            "type": "confirm_action_ack",
                                            "ok": false,
                                            "error": "confirm_id 不能为空",
                                        }),
                                    );
                                    continue;
                                }
                                match LiveConfirmBroker::global().resolve(&cid, allow, reason) {
                                    Ok(req) => {
                                        pending_confirms.retain(|c| c.confirm_id != req.confirm_id);
                                        send_json(
                                            &out_tx,
                                            json!({
                                                "type": "confirm_action_ack",
                                                "ok": true,
                                                "confirm_id": req.confirm_id,
                                                "device_id": req.device_id,
                                                "approved": allow,
                                            }),
                                        );
                                    }
                                    Err(err) => {
                                        pending_confirms.retain(|c| c.confirm_id != cid);
                                        send_json(
                                            &out_tx,
                                            json!({
                                                "type": "confirm_action_ack",
                                                "ok": false,
                                                "confirm_id": cid,
                                                "error": err,
                                            }),
                                        );
                                    }
                                }
                            }
                            "text_input" => {
                                let raw_text = parsed
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .trim()
                                    .to_owned();
                                let images: Vec<ImageAttachment> = parsed
                                    .get("images")
                                    .and_then(Value::as_array)
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(|item| {
                                                let mime = item
                                                    .get("mime_type")
                                                    .or_else(|| item.get("media_type"))
                                                    .and_then(Value::as_str)
                                                    .map(str::trim)
                                                    .filter(|s| s.starts_with("image/"))
                                                    .unwrap_or("image/png");
                                                let b64 = item
                                                    .get("data_base64")
                                                    .or_else(|| item.get("data"))
                                                    .and_then(Value::as_str)
                                                    .map(str::trim)
                                                    .filter(|s| !s.is_empty() && s.len() <= 12 * 1024 * 1024)?;
                                                Some(ImageAttachment {
                                                    mime_type: mime.to_owned(),
                                                    data_base64: b64.to_owned(),
                                                })
                                            })
                                            .take(4)
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                if raw_text.is_empty() && images.is_empty() {
                                    continue;
                                }
                                let text = if raw_text.is_empty() {
                                    "请看看这张截图".to_owned()
                                } else {
                                    raw_text
                                };
                                // Handle pending confirm resolution WITHOUT aborting an active
                                // turn that is currently awaiting the confirmation result.
                                if !pending_confirms.is_empty() {
                                    if let Some(allow) = classify_voice_confirm_utterance(&text) {
                                        if let Some(latest) = pending_confirms.pop() {
                                            let reason = if allow {
                                                "用户在语音会话确认执行"
                                            } else {
                                                "用户在语音会话取消执行"
                                            };
                                            let cur_tid = active_turn_gen.load(Ordering::SeqCst);
                                            let snap = cfg.lock().await.clone();
                                            send_json(&out_tx, json!({
                                                "type": "asr_final",
                                                "text": text,
                                                "language": snap.language.clone().unwrap_or_default(),
                                                "turn_id": cur_tid,
                                            }));
                                            let resolved_ok = LiveConfirmBroker::global()
                                                .resolve(&latest.confirm_id, allow, reason)
                                                .is_ok();
                                            send_json(&out_tx, json!({
                                                "type": "confirm_action_ack",
                                                "ok": resolved_ok,
                                                "confirm_id": latest.confirm_id,
                                                "device_id": latest.device_id,
                                                "approved": allow,
                                            }));
                                            let turn_busy = active_turn_task
                                                .as_ref()
                                                .is_some_and(|h| !h.is_finished());
                                            if !turn_busy {
                                                let reply = if allow {
                                                    "已确认执行。"
                                                } else {
                                                    "已取消刚才的待确认操作。"
                                                };
                                                emit_chunked_voice_reply(
                                                    &snap,
                                                    cur_tid,
                                                    reply,
                                                    &out_tx,
                                                    &tts_tx,
                                                );
                                            }
                                            continue;
                                        }
                                    }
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
                                    device_focus.clone(),
                                    new_gen,
                                    text,
                                    images,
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
                    Some(InternalEvent::TtsStarted { _turn_id: _ }) => {
                        if !client_has_aec {
                            asr_was_echo_gated = true;
                            if let Some(asr) = active_asr.as_ref() {
                                let _ = asr.tx.send(UpstreamWsMsg::Text(
                                    r#"{"type":"assistant_state","speaking":true}"#.into(),
                                ));
                                if cfg.lock().await.continuous {
                                    let _ = asr
                                        .tx
                                        .send(UpstreamWsMsg::Text(r#"{"type":"cancel"}"#.into()));
                                }
                            }
                        }
                    }
                    Some(InternalEvent::SpeechStart { _asr_gen: _, barge_in }) => {
                        if barge_in
                            && echo_guard
                                .lock()
                                .expect("voice echo_guard poisoned")
                                .is_pcm_gated(Instant::now())
                        {
                            tracing::debug!(
                                "ignored acoustic barge_in while server TTS echo guard is active"
                            );
                            continue;
                        }
                        if barge_in {
                            {
                                let mut guard = echo_guard
                                    .lock()
                                    .expect("voice echo_guard poisoned");
                                guard.clear_playback();
                            }
                            asr_was_echo_gated = false;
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
                        if is_asr_prompt_hallucination(&trimmed) {
                            tracing::warn!(
                                text = %trimmed,
                                "dropped ASR hotword-prompt hallucination echo"
                            );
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
                        let trimmed = {
                            let now = Instant::now();
                            let (recent_tts, near_tts) = {
                                let mut guard = echo_guard
                                    .lock()
                                    .expect("voice echo_guard poisoned");
                                let recent = guard.recent_tts_texts(now, Duration::from_secs(20));
                                let near = guard.is_during_or_near_tts(now, Duration::from_secs(3));
                                (recent, near)
                            };
                            match filter_tts_self_echo(&trimmed, &recent_tts, near_tts) {
                                EchoFilterResult::DropEcho => {
                                    tracing::warn!(
                                        text = %trimmed,
                                        "dropped TTS acoustic self-echo transcript"
                                    );
                                    let tid = active_turn_gen.load(Ordering::SeqCst);
                                    send_json(&out_tx, json!({
                                        "type": "asr_final",
                                        "text": trimmed,
                                        "ignored": true,
                                        "reason": "tts_echo",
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
                                EchoFilterResult::Keep(cleaned) => {
                                    if cleaned != trimmed {
                                        tracing::info!(
                                            raw = %trimmed,
                                            cleaned = %cleaned,
                                            "stripped leading TTS self-echo prefix from ASR transcript"
                                        );
                                    }
                                    cleaned
                                }
                            }
                        };
                        let snap = cfg.lock().await.clone();

                        // Resolve pending high-risk confirm phrases BEFORE noise filtering or
                        // aborting `active_turn_task`, because the active turn may be blocked
                        // waiting for this exact approval/cancellation.
                        if !pending_confirms.is_empty() {
                            if let Some(allow) = classify_voice_confirm_utterance(&trimmed) {
                                let cur_tid = active_turn_gen.load(Ordering::SeqCst);
                                let mut final_ev = json!({
                                    "type": "asr_final",
                                    "text": trimmed,
                                    "language": language,
                                    "turn_id": cur_tid,
                                });
                                if let Some(v) = speaker_verified {
                                    final_ev["speaker_verified"] = json!(v);
                                }
                                if let Some(s) = speaker_score {
                                    final_ev["speaker_score"] = json!(s);
                                }
                                if let Some(ref n) = speaker_name {
                                    final_ev["speaker_name"] = json!(n);
                                }
                                send_json(&out_tx, final_ev);

                                // Fail-closed voiceprint guard: spoken approval is refused unless
                                // voiceprint verification explicitly passed (or is disabled).
                                if allow
                                    && snap.voiceprint_enabled
                                    && speaker_verified != Some(true)
                                {
                                    let cid = pending_confirms
                                        .last()
                                        .map(|c| c.confirm_id.clone())
                                        .unwrap_or_default();
                                    let msg = "声纹未验证通过，不能口头批准高危操作，请在屏幕上点击确认按钮。";
                                    send_json(
                                        &out_tx,
                                        json!({
                                            "type": "confirm_voice_blocked",
                                            "confirm_id": cid,
                                            "reason": "voiceprint_unverified",
                                            "message": msg,
                                            "turn_id": cur_tid,
                                        }),
                                    );
                                    let turn_busy = active_turn_task
                                        .as_ref()
                                        .is_some_and(|h| !h.is_finished());
                                    if !turn_busy {
                                        emit_chunked_voice_reply(
                                            &snap,
                                            cur_tid,
                                            msg,
                                            &out_tx,
                                            &tts_tx,
                                        );
                                    }
                                    continue;
                                }

                                if let Some(latest) = pending_confirms.pop() {
                                    let reason = if allow {
                                        "用户语音确认执行"
                                    } else {
                                        "用户语音取消执行"
                                    };
                                    let resolved_ok = LiveConfirmBroker::global()
                                        .resolve(&latest.confirm_id, allow, reason)
                                        .is_ok();
                                    send_json(
                                        &out_tx,
                                        json!({
                                            "type": "confirm_action_ack",
                                            "ok": resolved_ok,
                                            "confirm_id": latest.confirm_id,
                                            "device_id": latest.device_id,
                                            "approved": allow,
                                        }),
                                    );
                                    let turn_busy = active_turn_task
                                        .as_ref()
                                        .is_some_and(|h| !h.is_finished());
                                    if !turn_busy {
                                        let reply = if allow {
                                            "已确认执行。"
                                        } else {
                                            "已取消刚才的待确认操作。"
                                        };
                                        emit_chunked_voice_reply(
                                            &snap,
                                            cur_tid,
                                            reply,
                                            &out_tx,
                                            &tts_tx,
                                        );
                                    }
                                    continue;
                                }
                            }
                        }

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
                            device_focus.clone(),
                            new_gen,
                            trimmed,
                            Vec::new(),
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
            req_ev = confirm_req_rx.recv() => {
                if let Ok(req) = req_ev {
                    let matched = device_focus
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .tracks_device(&req.device_id);
                    if matched {
                        pending_confirms.retain(|c| c.confirm_id != req.confirm_id);
                        pending_confirms.push(req.clone());
                        if pending_confirms.len() > 16 {
                            pending_confirms.remove(0);
                        }
                        send_json(&out_tx, json!({
                            "type": "confirm_requested",
                            "confirm": req,
                        }));
                    }
                }
            }
            res_ev = confirm_res_rx.recv() => {
                if let Ok(ev) = res_ev {
                    let had_pending = pending_confirms.iter().any(|c| c.confirm_id == ev.confirm_id);
                    pending_confirms.retain(|c| c.confirm_id != ev.confirm_id);
                    let matched = had_pending
                        || device_focus
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .tracks_device(&ev.device_id);
                    if matched {
                        send_json(&out_tx, json!({
                            "type": "confirm_resolved",
                            "confirm_id": ev.confirm_id,
                            "device_id": ev.device_id,
                            "approved": ev.approved,
                            "reason": ev.reason,
                        }));
                    }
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

const VOICE_ASR_SHORT_PROMPT: &str = "Astmora,阿斯莫拉,莫拉,小墨,小柠";

/// Detects ASR prompt-regurgitation hallucinations where `qwen3-asr` / Whisper echoes the
/// comma-separated hotword bias prompt verbatim during silence or ambient breath noise.
pub(crate) fn is_asr_prompt_hallucination(raw: &str) -> bool {
    let trimmed = raw.trim().trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '。' | '.' | '!' | '！' | ',' | '，')
    });
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    // Direct signature pairs from current & historical ASR hotword prompts
    const SIGNATURES: &[&str] = &[
        "打开微信,打开浏览器",
        "打开浏览器,打开百度",
        "关闭唤醒,关闭主动对话",
        "libreoffice,workstation",
        "网易云音乐,飞书",
        "淘宝,京东,b站",
        "往下滚,往上滚",
        "小牛,傻妞",
        "astmora,阿斯莫拉",
        "阿斯莫拉,莫拉",
        "莫拉,小墨",
        "小墨,小柠",
    ];
    if SIGNATURES.iter().any(|sig| lower.contains(sig)) {
        return true;
    }
    // Generic comma-separated hotword list echo: >= 3 comma-separated items where >= 3 items
    // belong to the known hotword vocabulary.
    let parts: Vec<&str> = trimmed
        .split([',', '，', '、'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() >= 3 {
        const VOCAB: &[&str] = &[
            "astmora", "阿斯莫拉", "莫拉", "小墨", "小柠", "智能中枢", "小牛", "傻妞",
            "打开微信", "打开浏览器", "打开百度", "搜索", "点击", "往下滚", "往上滚",
            "刷新", "关闭标签页", "急停", "继续", "恢复", "交还ai", "闭麦", "关闭唤醒",
            "关闭主动对话", "确认", "取消", "隔离屏", "淘宝", "京东", "b站", "知乎",
            "抖音", "小红书", "网易云音乐", "飞书", "libreoffice", "workstation",
        ];
        let hits = parts
            .iter()
            .filter(|p| {
                let pl = p.to_ascii_lowercase();
                VOCAB.iter().any(|v| *v == pl)
            })
            .count();
        if hits >= 3 && hits * 2 >= parts.len() {
            return true;
        }
    }
    false
}

const HTTP_ASR_MAX_PCM_BYTES: usize = 16_000 * 2 * 120; // 120s @ 16kHz mono PCM16

fn open_http_asr_handle(
    asr_cfg: super::audio::AsrConfig,
    asr_gen: u64,
    language: Option<String>,
    internal_tx: mpsc::UnboundedSender<InternalEvent>,
) -> ActiveAsrHandle {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<UpstreamWsMsg>();
    let reader_task = tokio::spawn(async move {
        let mut pcm_buf: Vec<u8> = Vec::with_capacity(64_000);
        let mut emitted_final = false;
        while let Some(msg) = cmd_rx.recv().await {
            match msg {
                UpstreamWsMsg::Binary(bytes) => {
                    if pcm_buf.len() < HTTP_ASR_MAX_PCM_BYTES {
                        let remaining = HTTP_ASR_MAX_PCM_BYTES - pcm_buf.len();
                        let take = bytes.len().min(remaining);
                        pcm_buf.extend_from_slice(&bytes[..take]);
                    }
                }
                UpstreamWsMsg::Text(raw) => {
                    let kind = serde_json::from_str::<Value>(raw.as_str())
                        .ok()
                        .and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_owned))
                        .unwrap_or_default();
                    match kind.as_str() {
                        "cancel" => {
                            pcm_buf.clear();
                        }
                        "finish" => {
                            let audio = std::mem::take(&mut pcm_buf);
                            match transcribe_pcm16_http_upstream(
                                &asr_cfg,
                                &audio,
                                16_000,
                                language.as_deref(),
                                Some(VOICE_ASR_SHORT_PROMPT),
                            )
                            .await
                            {
                                Ok((text, detected_lang)) => {
                                    emitted_final = true;
                                    let _ = internal_tx.send(InternalEvent::AsrFinal {
                                        asr_gen,
                                        text,
                                        language: detected_lang,
                                        speaker_verified: None,
                                        speaker_score: None,
                                        speaker_name: None,
                                    });
                                }
                                Err(err) => {
                                    let _ = internal_tx.send(InternalEvent::AsrClosed {
                                        asr_gen,
                                        error: Some(err),
                                    });
                                    return;
                                }
                            }
                            break;
                        }
                        _ => {}
                    }
                }
                UpstreamWsMsg::Close(_) => break,
                _ => {}
            }
        }
        if !emitted_final {
            let _ = internal_tx.send(InternalEvent::AsrClosed {
                asr_gen,
                error: None,
            });
        }
    });
    ActiveAsrHandle {
        asr_gen,
        tx: cmd_tx,
        reader_task,
    }
}

fn open_omni_asr_handle(
    omni_ws_url: String,
    asr_gen: u64,
    language: Option<String>,
    internal_tx: mpsc::UnboundedSender<InternalEvent>,
) -> ActiveAsrHandle {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<UpstreamWsMsg>();
    let reader_task = tokio::spawn(async move {
        let mut pcm_buf: Vec<u8> = Vec::with_capacity(64_000);
        let mut emitted_final = false;
        while let Some(msg) = cmd_rx.recv().await {
            match msg {
                UpstreamWsMsg::Binary(bytes) => {
                    if pcm_buf.len() < HTTP_ASR_MAX_PCM_BYTES {
                        let remaining = HTTP_ASR_MAX_PCM_BYTES - pcm_buf.len();
                        let take = bytes.len().min(remaining);
                        pcm_buf.extend_from_slice(&bytes[..take]);
                    }
                }
                UpstreamWsMsg::Text(raw) => {
                    let kind = serde_json::from_str::<Value>(raw.as_str())
                        .ok()
                        .and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_owned))
                        .unwrap_or_default();
                    match kind.as_str() {
                        "cancel" => {
                            pcm_buf.clear();
                        }
                        "finish" => {
                            let audio = std::mem::take(&mut pcm_buf);
                            match omni_transcribe_pcm16_16k(&omni_ws_url, &audio).await {
                                Ok(text) => {
                                    emitted_final = true;
                                    let _ = internal_tx.send(InternalEvent::AsrFinal {
                                        asr_gen,
                                        text,
                                        language: language.unwrap_or_else(|| "zh".to_owned()),
                                        speaker_verified: None,
                                        speaker_score: None,
                                        speaker_name: None,
                                    });
                                }
                                Err(err) => {
                                    let _ = internal_tx.send(InternalEvent::AsrClosed {
                                        asr_gen,
                                        error: Some(err.message),
                                    });
                                    return;
                                }
                            }
                            break;
                        }
                        _ => {}
                    }
                }
                UpstreamWsMsg::Close(_) => break,
                _ => {}
            }
        }
        if !emitted_final {
            let _ = internal_tx.send(InternalEvent::AsrClosed {
                asr_gen,
                error: None,
            });
        }
    });
    ActiveAsrHandle {
        asr_gen,
        tx: cmd_tx,
        reader_task,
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
    let Some(asr_cfg) = resolve_asr_config(state).map_err(|e| e.message)? else {
        if let Some((omni_ws_url, _, _)) = resolve_local_omni_audio(state) {
            return Ok(open_omni_asr_handle(
                omni_ws_url,
                asr_gen,
                language,
                internal_tx,
            ));
        }
        return Err("服务端尚未配置语音识别地址 (ASTMORA_ASR_ENDPOINT)".to_owned());
    };

    let transport_mode = resolve_asr_transport_mode(state);
    let force_http = match transport_mode {
        AsrTransportMode::Http => true,
        AsrTransportMode::StreamWs => false,
        AsrTransportMode::Auto => !is_local_or_private_endpoint(&asr_cfg.transcriptions_url),
    };
    if force_http {
        return Ok(open_http_asr_handle(asr_cfg, asr_gen, language, internal_tx));
    }

    let mut upstream_url = reqwest::Url::parse(&asr_cfg.stream_ws_url)
        .map_err(|e| format!("ASR 流式地址无效: {e}"))?;
    if let Some(lang) = language.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        upstream_url.query_pairs_mut().append_pair("language", lang);
    }
    if continuous {
        upstream_url.query_pairs_mut().append_pair("continuous", "1");
    }
    upstream_url
        .query_pairs_mut()
        .append_pair("prompt", VOICE_ASR_SHORT_PROMPT);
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

    let connect_res = tokio::time::timeout(
        Duration::from_secs(UPSTREAM_ASR_CONNECT_TIMEOUT_SECS),
        tokio_tungstenite::connect_async(req),
    )
    .await
    .map_err(|_| "流式语音识别服务连接超时".to_owned())?;

    let (upstream_ws, _) = match connect_res {
        Ok(pair) => pair,
        Err(e) => {
            if transport_mode == AsrTransportMode::Auto {
                let err_str = e.to_string();
                let is_http_upgrade_unsupported = err_str.contains("404")
                    || err_str.contains("405")
                    || err_str.contains("400")
                    || err_str.contains("426")
                    || err_str.contains("HTTP error");
                if is_http_upgrade_unsupported {
                    tracing::info!(
                        error = %err_str,
                        "upstream ASR does not expose WebSocket /v1/audio/stream; falling back to OpenAI HTTP transcriptions"
                    );
                    return Ok(open_http_asr_handle(asr_cfg, asr_gen, language, internal_tx));
                }
            }
            return Err(format!("流式语音识别服务连接失败: {e}"));
        }
    };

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VoiceEmergencyStopScope {
    /// Stop all online controlled devices and pending confirmations.
    All,
    /// Stop the current sticky target device (also stops local when active target is local).
    ActiveTarget,
}

fn classify_voice_emergency_stop(raw: &str) -> Option<VoiceEmergencyStopScope> {
    let clean = raw
        .trim()
        .trim_matches(|c: char| {
            c.is_whitespace()
                || matches!(c, '.' | '。' | '!' | '！' | ',' | '，' | '?' | '？')
        })
        .to_ascii_lowercase();
    match clean.as_str() {
        "全部急停"
        | "全部停止"
        | "全部停下"
        | "都停下"
        | "所有设备急停"
        | "所有设备停止"
        | "全网急停"
        | "emergency stop all" => Some(VoiceEmergencyStopScope::All),
        "急停"
        | "紧急停止"
        | "立刻停止"
        | "马上停止"
        | "停止操作"
        | "别动了"
        | "停下来"
        | "停下"
        | "松手"
        | "放开鼠标"
        | "emergency stop" => Some(VoiceEmergencyStopScope::ActiveTarget),
        _ => None,
    }
}

/// Classifies explicit voice responses to a pending high-risk Confirm Pill.
/// Approving requires an explicit action phrase ("确认执行" / "批准执行"), never casual "好/嗯".
fn classify_voice_confirm_utterance(raw: &str) -> Option<bool> {
    let clean = raw
        .trim()
        .trim_matches(|c: char| {
            c.is_whitespace()
                || matches!(c, '.' | '。' | '!' | '！' | ',' | '，' | '?' | '？')
        })
        .to_ascii_lowercase();
    match clean.as_str() {
        "取消"
        | "取消执行"
        | "取消操作"
        | "拒绝"
        | "拒绝执行"
        | "不要执行"
        | "别执行"
        | "不要点"
        | "别点"
        | "算了"
        | "算了别做了"
        | "不批准"
        | "不同意"
        | "cancel"
        | "reject"
        | "deny" => Some(false),
        "确认执行"
        | "确定执行"
        | "批准执行"
        | "允许执行"
        | "同意执行"
        | "确认操作"
        | "确认放行"
        | "批准操作"
        | "approve"
        | "confirm" => Some(true),
        _ => None,
    }
}

fn build_voice_cross_device_context(
    focus: &VoiceDeviceFocus,
    online_devices: &[OnlineControlDevice],
    is_multi_device_collab: bool,
) -> Option<String> {
    let has_distinct_target = focus
        .origin_device_id
        .as_deref()
        .is_some_and(|oid| oid != focus.active_target_device_id);
    if !is_multi_device_collab && !has_distinct_target {
        return None;
    }

    let mut lines = Vec::new();
    lines.push("[语音跨设备协同上下文]".to_owned());
    if let Some(ref oid) = focus.origin_device_id {
        let oname = focus.origin_device_name.as_deref().unwrap_or(oid.as_str());
        let plat = focus.origin_platform.as_deref().unwrap_or("unknown");
        lines.push(format!("- 发声设备(origin): {oname} (id={oid}, platform={plat})"));
    }
    lines.push(format!(
        "- 当前语音焦点设备(active_target): {} (id={})",
        focus.active_target_device_name, focus.active_target_device_id
    ));
    if !online_devices.is_empty() {
        let roster = online_devices
            .iter()
            .filter(|d| d.online)
            .take(8)
            .map(|d| format!("{} [id={}, {}, {}]", d.name, d.id, d.kind, d.host_platform))
            .collect::<Vec<_>>()
            .join("; ");
        if !roster.is_empty() {
            lines.push(format!("- 在线可控设备: {roster}"));
        }
    }
    let recent = crate::devices::live_smart::format_recent_cross_device_turns(4);
    if !recent.is_empty() {
        lines.push(recent);
    }
    if is_multi_device_collab {
        lines.push(
            "- 协同规则: 这是跨多设备协同指令，请按步骤依次协调源设备与目标设备（优先使用 device_control / mesh_agent / URL与剪贴板/文件直传，减少无谓GUI点击），并用适合语音播报的简明中文回报结果。"
                .to_owned(),
        );
    }
    Some(lines.join("\n"))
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

/// Enqueues an already-complete reply string for TTS.
/// Short/medium replies (<= 110 chars without code blocks) are synthesized in ONE single
/// upstream TTS call so prosody stays 100% consistent without any mid-reply tone shift.
fn enqueue_complete_voice_text(
    cfg: &VoiceRuntimeConfig,
    turn_id: u64,
    raw_text: &str,
    tts_tx: &mpsc::UnboundedSender<TtsJob>,
) -> bool {
    let trimmed = raw_text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let has_code_or_table = trimmed.contains("```") || trimmed.lines().any(|l| l.trim_start().starts_with('|'));
    if !has_code_or_table {
        let single_clean = trimmed
            .lines()
            .map(sanitize_markdown_for_speech)
            .filter(|s| has_speakable_content(s))
            .collect::<Vec<_>>()
            .join(" ");
        if !single_clean.is_empty() && single_clean.chars().count() <= 110 {
            let _ = tts_tx.send(TtsJob {
                turn_id,
                seq: 0,
                text: single_clean,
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
            return true;
        }
    }

    let mut chunker = SpeechChunker::new();
    let mut seq: u32 = 0;
    let mut queued = false;
    for sentence in chunker.push_delta(trimmed) {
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
    }
    queued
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
    if cfg.tts_enabled && enqueue_complete_voice_text(cfg, turn_id, clean, tts_tx) {
        return;
    }
    send_json(out_tx, json!({ "type": "tts_done", "turn_id": turn_id }));
    send_json(
        out_tx,
        json!({ "type": "state", "state": "idle", "turn_id": turn_id }),
    );
}

/// Unified voice turn router shared by BOTH desktop pet (`小牛`) and Workbench `VoiceCallDialog`.
/// Desktop/browser/screen-inspect/mode-switch commands hit the low-latency `live_smart` fast-lane
/// directly on the server (with sticky target tracking, live progress updates, barge-in cancellation,
/// streaming TTS, and main-session sync), while multi-device collaboration & general conversation
/// run full streaming `intelligence-hub/main` with `TurnOriginDevice` and cross-device context.
#[allow(clippy::too_many_arguments)]
async fn run_unified_voice_turn(
    state: AppState,
    mesh: Option<MeshManager>,
    cfg: VoiceRuntimeConfig,
    device_focus: Arc<StdMutex<VoiceDeviceFocus>>,
    turn_id: u64,
    spoken_text: String,
    images: Vec<ImageAttachment>,
    out_tx: mpsc::UnboundedSender<OutboundWs>,
    tts_tx: mpsc::UnboundedSender<TtsJob>,
    active_turn_gen: Arc<AtomicU64>,
    mut gen_rx: watch::Receiver<u64>,
) {
    if active_turn_gen.load(Ordering::SeqCst) != turn_id {
        return;
    }

    let focus_snap = device_focus
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    // 1. 0ms voice emergency stop (scoped to active target or global across all devices).
    if let Some(stop_scope) = classify_voice_emergency_stop(&spoken_text) {
        let _ = MotorEpisodeRegistry::global().stop_all();
        let reply = match stop_scope {
            VoiceEmergencyStopScope::All => {
                let _ = LiveConfirmBroker::global().cancel_all(None, "用户语音全网急停");
                let _ = DeviceTakeoverArbiter::global()
                    .emergency_stop(None, Some("用户语音全网急停".to_owned()));
                "已触发全网急停并释放全部设备键鼠。说「继续」可恢复任务；要交还控制权请说「交还AI」。".to_owned()
            }
            VoiceEmergencyStopScope::ActiveTarget => {
                if focus_snap.active_target_is_local {
                    let _ = LiveConfirmBroker::global().cancel_all(None, "用户语音急停");
                    let _ = DeviceTakeoverArbiter::global()
                        .emergency_stop(None, Some("用户语音急停".to_owned()));
                    "已急停并释放全部键鼠。说「继续」可恢复任务；要交还控制权请说「交还AI」。"
                        .to_owned()
                } else {
                    let target_id = focus_snap.active_target_device_id.as_str();
                    let target_name = focus_snap.active_target_device_name.as_str();
                    let _ =
                        LiveConfirmBroker::global().cancel_all(Some(target_id), "用户语音急停");
                    let _ = DeviceTakeoverArbiter::global()
                        .emergency_stop(Some(target_id), Some("用户语音急停".to_owned()));
                    format!(
                        "已急停设备「{target_name}」并释放键鼠。说「全部急停」可停止全部设备；要交还控制权请说「交还AI」。"
                    )
                }
            }
        };
        emit_chunked_voice_reply(&cfg, turn_id, &reply, &out_tx, &tts_tx);
        return;
    }

    // 1b. 0ms exact local clock/date reply so simple time queries never wait seconds for an LLM
    // (nor guess stale session timestamps).
    if let Some(local_reply) = try_instant_local_voice_reply(&spoken_text) {
        let started_at = Utc::now();
        emit_chunked_voice_reply(&cfg, turn_id, &local_reply, &out_tx, &tts_tx);
        let state_bg = state.clone();
        let aid = cfg.agent_id.clone();
        let sid = cfg.session_id.clone();
        let user_line = spoken_text.clone();
        tokio::spawn(async move {
            persist_voice_turn_to_session(
                &state_bg,
                &aid,
                &sid,
                &user_line,
                &local_reply,
                started_at,
            )
            .await;
        });
        return;
    }

    let provider = Arc::new(DeviceControlToolProvider::with_bus(
        state.devices.clone(),
        mesh.clone(),
        Some(state.bus.clone()),
    ));
    let online_devices = provider.list_online_control_devices().await;
    let is_multi_device_collab = cfg.agent_id == HUB_AGENT_ID
        && crate::devices::live_smart::is_multi_device_collab_utterance(
            &spoken_text,
            &online_devices,
        );

    // 2. Unified fast-lane for single-device desktop/screen/browser/mode-switch actions.
    //    Multi-device collaboration utterances intentionally bypass single-device `live_smart`
    //    and go to full `intelligence-hub` orchestration below.
    if cfg.agent_id == HUB_AGENT_ID
        && !cfg.defer_actions
        && !is_multi_device_collab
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
            Some(focus_snap.active_target_device_id.as_str()),
            &state.devices,
            mesh.as_ref(),
        )
        .await;
        let eff_display = if DeviceTakeoverArbiter::global()
            .snapshot(&primary)
            .control_mode
            == ControlMode::Background
        {
            Some("@virtual".to_owned())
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

        let focus_cb = device_focus.clone();
        let out_cb = out_tx.clone();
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
            move |resolved| {
                let (changed, origin_id) = {
                    let mut guard = focus_cb.lock().unwrap_or_else(|e| e.into_inner());
                    let sw = guard.set_active_target(
                        resolved.id.clone(),
                        resolved.name.clone(),
                        Some(resolved.node_id.as_str()),
                        resolved.is_local,
                    );
                    (sw, guard.origin_device_id.clone())
                };
                if changed {
                    send_json(
                        &out_cb,
                        json!({
                            "type": "target_device_changed",
                            "device_id": resolved.id,
                            "device_name": resolved.name,
                            "origin_device_id": origin_id,
                            "switched": true,
                        }),
                    );
                }
            },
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

    // 3. General conversation / multi-device hub orchestration turn (streaming LLM + streaming TTS).
    let cross_device_ctx = if is_multi_device_collab || voice_utterance_needs_tools(&spoken_text) {
        build_voice_cross_device_context(&focus_snap, &online_devices, is_multi_device_collab)
    } else {
        None
    };
    run_hub_voice_turn(
        state,
        cfg,
        focus_snap.to_turn_origin_device(),
        cross_device_ctx,
        is_multi_device_collab,
        turn_id,
        spoken_text,
        images,
        out_tx,
        tts_tx,
        active_turn_gen,
        gen_rx,
    )
    .await;
}

fn try_instant_local_voice_reply(raw: &str) -> Option<String> {
    let stripped: String = raw
        .trim()
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '，' | ',' | '。' | '.' | '？' | '?' | '！' | '!' | '、' | '~' | '～'
                )
        })
        .collect();
    if stripped.is_empty() || stripped.chars().count() > 16 {
        return None;
    }
    let normalized = stripped
        .trim_start_matches("你好")
        .trim_start_matches("请问")
        .trim_start_matches("帮我看下")
        .trim_start_matches("帮我看一下")
        .trim_start_matches("告诉我")
        .trim_end_matches("简短回答")
        .trim_end_matches("简短说")
        .trim_end_matches("啊")
        .trim_end_matches("呀")
        .trim_end_matches("呢")
        .trim_end_matches("嘛")
        .trim_end_matches("了");

    let now = Local::now();
    if matches!(
        normalized,
        "现在几点" | "几点" | "几点钟" | "现在几点钟" | "现在时间" | "当前时间" | "报时" | "现在是什么时间"
    ) {
        return Some(format!(
            "现在是 {}点{:02}分。",
            now.hour(),
            now.minute()
        ));
    }
    if matches!(
        normalized,
        "今天几号" | "今天是几号" | "今天日期" | "今天星期几" | "今天是星期几" | "今天周几" | "今天是周几" | "今天礼拜几"
    ) {
        let weekday = match now.weekday() {
            chrono::Weekday::Mon => "星期一",
            chrono::Weekday::Tue => "星期二",
            chrono::Weekday::Wed => "星期三",
            chrono::Weekday::Thu => "星期四",
            chrono::Weekday::Fri => "星期五",
            chrono::Weekday::Sat => "星期六",
            chrono::Weekday::Sun => "星期日",
        };
        return Some(format!(
            "今天是 {}月{}日，{}。",
            now.month(),
            now.day(),
            weekday
        ));
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VoiceFastLaneMode {
    Off,
    GreetingOnly,
    Chat,
}

impl VoiceFastLaneMode {
    fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "0" | "false" | "off" | "no" | "disabled" => Self::Off,
            "1" | "true" | "on" | "yes" | "chat" | "all" => Self::Chat,
            "greeting" | "greeting_only" | "greetings" => Self::GreetingOnly,
            _ => Self::GreetingOnly,
        }
    }
}

fn read_voice_setting(state: &AppState, key: &str) -> Option<String> {
    state.config.get_enabled_value(key).or_else(|| {
        std::env::var(key)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    })
}

fn resolve_voice_fast_lane_mode(state: &AppState) -> VoiceFastLaneMode {
    read_voice_setting(state, "ASTMORA_VOICE_FAST_LANE")
        .map(|v| VoiceFastLaneMode::parse(&v))
        .unwrap_or(VoiceFastLaneMode::GreetingOnly)
}

fn resolve_voice_fast_model(state: &AppState) -> Option<String> {
    if resolve_voice_fast_lane_mode(state) == VoiceFastLaneMode::Off {
        return None;
    }
    for key in [
        "ASTMORA_VOICE_FAST_MODEL",
        "ASTMORA_CHAT_FAST_MODEL",
        "ASTMORA_PLAN_SCOUT_MODEL",
    ] {
        if let Some(v) = read_voice_setting(state, key) {
            return Some(v);
        }
    }
    None
}

fn resolve_voice_fast_reasoning_effort(state: &AppState, is_greeting: bool) -> Option<String> {
    if is_greeting {
        return Some("none".to_owned());
    }
    let configured = read_voice_setting(state, "ASTMORA_VOICE_REASONING_EFFORT")
        .map(|v| v.to_ascii_lowercase())
        .unwrap_or_else(|| "low".to_owned());
    if matches!(configured.as_str(), "inherit" | "default" | "auto") {
        Some("low".to_owned())
    } else {
        Some(configured)
    }
}

fn is_pure_voice_greeting(raw: &str) -> bool {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '，' | ','
                        | '。'
                        | '.'
                        | '？'
                        | '?'
                        | '！'
                        | '!'
                        | '、'
                        | '~'
                        | '～'
                        | '呀'
                        | '啊'
                        | '哈'
                        | '哦'
                        | '呐'
                        | '嘛'
                        | '啦'
                        | '呢'
                        | '吧'
                )
        })
        .collect::<String>()
        .to_ascii_lowercase();
    matches!(
        cleaned.as_str(),
        "你好"
            | "您好"
            | "hello"
            | "hi"
            | "hey"
            | "哈喽"
            | "哈咯"
            | "嗨"
            | "喂"
            | "喂喂"
            | "喂喂喂"
            | "在吗"
            | "在么"
            | "在不在"
            | "听得到吗"
            | "能听到吗"
            | "听得见吗"
            | "早上好"
            | "早安"
            | "早"
            | "上午好"
            | "中午好"
            | "下午好"
            | "晚上好"
            | "晚安"
            | "谢谢"
            | "谢谢你"
            | "多谢"
            | "感谢"
            | "辛苦了"
            | "拜拜"
            | "再见"
            | "傻妞"
            | "小牛"
            | "你好傻妞"
            | "傻妞你好"
            | "嗨傻妞"
            | "傻妞在吗"
    )
}

fn voice_utterance_needs_tools(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 160 {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("/plan")
        || lower.starts_with("/quick")
        || lower.contains("http://")
        || lower.contains("https://")
    {
        return true;
    }
    const TOOL_OR_ACTION_KEYWORDS: &[&str] = &[
        "项目", "进度", "代码", "源码", "文件", "目录", "日志", "报错", "错误", "bug",
        "git", "分支", "提交", "编译", "构建", "部署", "发布", "测试", "单测", "重启",
        "天气", "气温", "温度", "下雨", "穿什么", "预报",
        "新闻", "热搜", "搜索", "搜一下", "搜一搜", "查一下", "帮我查", "查查", "查询", "联网",
        "看看", "看下", "巡检", "简报", "状态", "配额", "账单", "用量", "监控", "余额", "价格",
        "任务", "队列", "排期", "日程", "提醒", "闹钟", "定时", "调度", "派给", "派单", "委派", "专家", "授权",
        "记住", "记一下", "写进记忆", "写入记忆", "备忘", "忘掉",
        "打开", "关闭", "关掉", "点击", "滑动", "滚动", "截图", "屏幕", "隔离屏", "电脑", "手机",
        "微信", "浏览器", "邮件", "发消息", "发给", "下载", "安装", "删除", "修改", "改一下", "写一个", "运行", "执行",
        "插件", "米家", "智能家居", "设备", "喂食", "喂猫", "喂狗", "出粮",
        "开灯", "关灯", "空调", "扫地", "加湿", "窗帘", "插座", "电视", "音箱",
        "播放", "暂停", "停止", "取消", "批准", "同意", "确认", "继续",
        "你去", "帮我", "替我", "去查", "去问", "去喂", "去开", "去关",
        "连上", "接上", "接入", "控制", "启动", "开关",
        "能不能", "可不可以", "有没有",
        "昨天我们", "刚才那个", "之前那个", "上次那个",
    ];
    TOOL_OR_ACTION_KEYWORDS
        .iter()
        .any(|kw| lower.contains(kw))
}

async fn confirm_voice_chat_with_systemone(
    state: &AppState,
    session: &HotSession,
    spoken_text: &str,
    has_active_dag: bool,
    plan_phase: SessionPlanPhase,
) -> bool {
    let router = state.runtime.decision_router();
    let cfg = router.config();
    if !cfg.is_endpoint_configured() {
        return true;
    }

    let recent_turns: Vec<RecentTurnDigest> = session
        .entries
        .iter()
        .rev()
        .filter(|e| {
            matches!(e.role, MessageRole::User | MessageRole::Assistant)
                && !e.content.trim().is_empty()
        })
        .take(3)
        .map(|e| RecentTurnDigest {
            role: match e.role {
                MessageRole::User => "user".to_owned(),
                MessageRole::Assistant => "assistant".to_owned(),
                _ => "other".to_owned(),
            },
            summary: e.content.chars().take(240).collect(),
        })
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();

    let input = DecisionRouteInput {
        user_message: format!("[语音] {spoken_text}"),
        recent_turns,
        has_active_dag,
        plan_phase,
        is_voice: true,
        has_workspace: state.runtime.workspace_root().is_dir(),
        has_images: false,
    };

    let Some(decision) = router.classify(&input).await else {
        return false;
    };
    if decision.route != IntentRoute::Chat
        || !decision.recommended_tool_groups.is_empty()
        || decision.high_risk_flagged
    {
        return false;
    }
    let p_chat = decision
        .route_probabilities
        .get("chat")
        .copied()
        .unwrap_or(decision.confidence);
    p_chat >= cfg.chat_threshold
}

async fn persist_voice_turn_to_session(
    state: &AppState,
    agent_id: &str,
    session_id: &str,
    spoken_text: &str,
    assistant_reply: &str,
    started_at: DateTime<Utc>,
) {
    let reply = assistant_reply.trim();
    let user_msg = spoken_text.trim();
    if user_msg.is_empty() || reply.is_empty() {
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
    let finished_at = Utc::now().max(started_at);
    let user_content = format!("[语音] {user_msg}");
    let mut new_entries = Vec::with_capacity(2);
    if let Ok(seq) = state.runtime.archive().append_with_origin(
        &NewHistoryEntry {
            agent_id,
            session_id: &session.id,
            session_kind: session.kind,
            role: MessageRole::User,
            content: &user_content,
            thinking: None,
            tool_calls: &[],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            created_at: started_at,
        },
        Some("voice_fast"),
    ) {
        new_entries.push(SessionEntry {
            seq,
            role: MessageRole::User,
            content: user_content,
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: started_at,
        });
    }
    if let Ok(seq) = state.runtime.archive().append_with_origin(
        &NewHistoryEntry {
            agent_id,
            session_id: &session.id,
            session_kind: session.kind,
            role: MessageRole::Assistant,
            content: reply,
            thinking: None,
            tool_calls: &[],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            created_at: finished_at,
        },
        Some("voice_fast"),
    ) {
        new_entries.push(SessionEntry {
            seq,
            role: MessageRole::Assistant,
            content: reply.to_owned(),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: finished_at,
        });
    }
    if !new_entries.is_empty() {
        let _ = state
            .runtime
            .sessions()
            .append_out_of_band_entries(agent_id, &session.id, new_entries)
            .await;
    }
    if session.id != crate::domain::BRAIN_OPS_SESSION_ID
        && state.runtime.runtime_policy().split_front_back_planes
    {
        let _ = state
            .runtime
            .append_exchange_serialized(
                agent_id,
                crate::domain::BRAIN_OPS_SESSION_ID,
                &format!("[语音] {user_msg}"),
                reply,
                "voice_fast_mirror",
                started_at,
            )
            .await;
    }
}

/// Ultra-low-latency direct streaming path for pure conversational voice turns:
/// skips 30k-token main-session prompt assembly, tool schemas, and hidden chain-of-thought
/// (`reasoning_effort = "none"`), streaming directly into `SpeechChunker` -> 24kHz PCM TTS
/// while persisting the turn back into the agent's session asynchronously.
///
/// Returns `true` if the turn was handled (or cancelled by barge-in); returns `false` if the
/// caller should fall back transparently to full `Runtime::run_turn`.
#[allow(clippy::too_many_arguments)]
async fn try_run_voice_chat_fast_lane(
    state: &AppState,
    cfg: &VoiceRuntimeConfig,
    turn_id: u64,
    spoken_text: &str,
    out_tx: &mpsc::UnboundedSender<OutboundWs>,
    tts_tx: &mpsc::UnboundedSender<TtsJob>,
    active_turn_gen: &Arc<AtomicU64>,
    mut gen_rx: watch::Receiver<u64>,
) -> bool {
    let turn_started_at = Utc::now();
    let fast_lane_mode = resolve_voice_fast_lane_mode(state);
    if fast_lane_mode == VoiceFastLaneMode::Off {
        return false;
    }
    let is_greeting = is_pure_voice_greeting(spoken_text);
    if fast_lane_mode == VoiceFastLaneMode::GreetingOnly && !is_greeting {
        return false;
    }
    let Some(fast_model) = resolve_voice_fast_model(state) else {
        return false;
    };
    if voice_utterance_needs_tools(spoken_text) {
        return false;
    }

    let session_res = if cfg.session_id == MAIN_SESSION_ID {
        state
            .runtime
            .sessions()
            .load_or_create_main(&cfg.agent_id)
            .await
    } else {
        state
            .runtime
            .sessions()
            .get(&cfg.agent_id, &cfg.session_id)
            .await
    };
    let Ok(session) = session_res else {
        return false;
    };

    // Never intercept when the session has an unanswered non-voice user / background callback
    // entry at the tail (a stale aborted `[语音]` entry from barge-in should NOT poison future
    // voice fast-lane turns), or when an active DAG / Plan Mode session is in flight.
    if session.entries.last().is_some_and(|e| {
        e.role == MessageRole::User && {
            let t = e.content.trim_start();
            !t.starts_with("[语音]")
                || t.contains("<background-callback>")
                || t.contains("[后台回调]")
                || t.contains("<subagent")
        }
    }) {
        return false;
    }
    let has_active_dag = state
        .runtime
        .board()
        .list_dags(Some(&cfg.agent_id), Some(DagStatus::Active), 4)
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    let plan_state = state
        .runtime
        .board()
        .get_plan_state(&cfg.agent_id, &session.id)
        .unwrap_or_else(|_| SessionPlanState::inactive(&cfg.agent_id, &session.id));
    if has_active_dag || plan_state.phase.is_active() {
        return false;
    }

    // Only pure short greetings bypass SystemOne (0ms); all other utterances — including short
    // Chinese commands like "喂猫" / "开灯" / "不是有插件可以喂吗" — must be confirmed as pure
    // conversational chat with full recent-turn context.
    if !is_greeting
        && !confirm_voice_chat_with_systemone(
            state,
            &session,
            spoken_text,
            has_active_dag,
            plan_state.phase,
        )
        .await
    {
        return false;
    }
    if active_turn_gen.load(Ordering::SeqCst) != turn_id {
        return true;
    }

    let agent_name = state
        .runtime
        .agents()
        .get(&cfg.agent_id)
        .map(|a| a.display_name().to_owned())
        .unwrap_or_else(|_| "Astmora 智能中枢".to_owned());
    let now = Local::now();
    let weekday = match now.weekday() {
        chrono::Weekday::Mon => "星期一",
        chrono::Weekday::Tue => "星期二",
        chrono::Weekday::Wed => "星期三",
        chrono::Weekday::Thu => "星期四",
        chrono::Weekday::Fri => "星期五",
        chrono::Weekday::Sat => "星期六",
        chrono::Weekday::Sun => "星期日",
    };
    let guide_excerpt = astmora_core::runtime::guide::load_agent_guide(
        state.runtime.workspace_root(),
        &cfg.agent_id,
        false,
    )
    .map(|g| g.content.chars().take(1200).collect::<String>())
    .unwrap_or_default();
    let companion_excerpt = if cfg.agent_id == HUB_AGENT_ID {
        let raw = crate::autonomy::companion::read_companion_memory(state.runtime.workspace_root());
        raw.trim().chars().take(800).collect::<String>()
    } else {
        String::new()
    };

    let mut system_prompt = format!(
        "你是 {agent_name}（Astmora 实时语音智能中枢）。当前本地时间：{:04}-{:02}-{:02} {:02}:{:02} {weekday}。\n\
         当前正在进行实时全双工语音对话：\n\
         1. 保持你一贯的人格、称呼习惯与记忆连续性，自然口语回复，温暖、利落、有分寸，绝不端客服腔；\n\
         2. 优先简洁清晰：日常回复 1~3 句先给核心结论，方便语音实时播报；\n\
         3. 严禁使用 Markdown 标题、加粗星号、列表符号、表格或代码块；\n\
         4. 不编造未获取的实时外部数据，也绝不断言自己没有某项插件、工具或设备连接；遇到需查证、查设备或执行操作的事项，简短说明需要核实，不要凭空否定能力。",
        now.year(),
        now.month(),
        now.day(),
        now.hour(),
        now.minute()
    );
    if !guide_excerpt.trim().is_empty() {
        system_prompt.push_str("\n\n## 角色风格参考\n");
        system_prompt.push_str(guide_excerpt.trim());
    }
    if !companion_excerpt.trim().is_empty() {
        system_prompt.push_str("\n\n## 陪伴记忆摘要\n");
        system_prompt.push_str(companion_excerpt.trim());
    }

    let mut messages = Vec::with_capacity(14);
    messages.push(LlmMessage::system(system_prompt));

    // Attach up to 12 recent user/assistant turns for natural multi-turn continuity.
    let mut recent: Vec<(MessageRole, String)> = session
        .entries
        .iter()
        .rev()
        .filter(|e| {
            matches!(e.role, MessageRole::User | MessageRole::Assistant)
                && !e.content.trim().is_empty()
        })
        .take(12)
        .map(|e| {
            let text: String = e.content.trim().chars().take(400).collect();
            (e.role, text)
        })
        .collect();
    recent.reverse();
    for (role, text) in recent {
        match role {
            MessageRole::User => messages.push(LlmMessage::user(text)),
            MessageRole::Assistant => messages.push(LlmMessage::assistant(text)),
            _ => {}
        }
    }
    messages.push(LlmMessage::user(spoken_text.to_owned()));

    let req = CompletionRequest {
        model: fast_model,
        messages,
        tools: Vec::new(),
        tool_choice: None,
        max_output_tokens: Some(360),
        temperature: Some(0.65),
        reasoning_effort: resolve_voice_fast_reasoning_effort(state, is_greeting),
        agent_id: Some(cfg.agent_id.clone()),
        window_id: Some(format!("{}:voice-fast", cfg.session_id)),
    };

    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    let cancel_guard_gen = active_turn_gen.clone();
    let cancel_watcher = tokio::spawn(async move {
        loop {
            if cancel_guard_gen.load(Ordering::SeqCst) != turn_id {
                let _ = cancel_tx.send(true);
                break;
            }
            if gen_rx.changed().await.is_err() {
                break;
            }
        }
    });

    let (llm_tx, mut llm_rx) = mpsc::unbounded_channel::<LlmStreamEvent>();
    let api = state.llm.api().clone();
    let llm_handle =
        tokio::spawn(async move { api.complete(req, Some(llm_tx), Some(&mut cancel_rx)).await });

    let mut chunker = SpeechChunker::new();
    let mut seq: u32 = 0;
    let mut full_reply = String::new();
    let mut queued_any_tts = false;

    while let Some(ev) = llm_rx.recv().await {
        if active_turn_gen.load(Ordering::SeqCst) != turn_id {
            break;
        }
        if let LlmStreamEvent::ContentDelta(delta) = ev {
            if delta.is_empty() {
                continue;
            }
            full_reply.push_str(&delta);
            send_json(
                out_tx,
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
    }

    let llm_res = llm_handle.await;
    cancel_watcher.abort();

    if active_turn_gen.load(Ordering::SeqCst) != turn_id {
        return true;
    }

    match llm_res {
        Ok(Ok(resp)) => {
            if full_reply.trim().is_empty() && !resp.content.trim().is_empty() {
                full_reply = resp.content.trim().to_owned();
                send_json(
                    out_tx,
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
        }
        _ => {
            // If fast-lane failed before emitting anything, seamlessly fall back to full runtime.
            if full_reply.trim().is_empty() {
                return false;
            }
        }
    }

    if full_reply.trim().is_empty() {
        return false;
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
        out_tx,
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

    // Persist voice turn into session history in the background (zero latency impact).
    let state_bg = state.clone();
    let aid = cfg.agent_id.clone();
    let sid = cfg.session_id.clone();
    let user_line = spoken_text.to_owned();
    let reply_line = full_reply;
    tokio::spawn(async move {
        persist_voice_turn_to_session(
            &state_bg,
            &aid,
            &sid,
            &user_line,
            &reply_line,
            turn_started_at,
        )
        .await;
    });

    true
}

#[allow(clippy::too_many_arguments)]
async fn run_hub_voice_turn(
    state: AppState,
    cfg: VoiceRuntimeConfig,
    origin_device: Option<TurnOriginDevice>,
    cross_device_context: Option<String>,
    force_tools_orchestration: bool,
    turn_id: u64,
    spoken_text: String,
    images: Vec<ImageAttachment>,
    out_tx: mpsc::UnboundedSender<OutboundWs>,
    tts_tx: mpsc::UnboundedSender<TtsJob>,
    active_turn_gen: Arc<AtomicU64>,
    gen_rx: watch::Receiver<u64>,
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

    if let Some(ref origin) = origin_device {
        state
            .runtime
            .set_session_origin_device(&cfg.agent_id, &cfg.session_id, Some(origin.clone()));
    }

    if !force_tools_orchestration
        && images.is_empty()
        && try_run_voice_chat_fast_lane(
            &state,
            &cfg,
            turn_id,
            &spoken_text,
            &out_tx,
            &tts_tx,
            &active_turn_gen,
            gen_rx,
        )
        .await
    {
        return;
    }

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RuntimeEvent>();
    let message = match cross_device_context
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(ctx) => format!("[语音] {spoken_text}\n\n{ctx}"),
        None => format!("[语音] {spoken_text}"),
    };
    let voice_started_at = Utc::now();
    let is_voice_front_tab =
        cfg.session_id == MAIN_SESSION_ID || cfg.session_id.starts_with("chat-");
    let route_voice_to_single_brain = is_voice_front_tab
        && state.runtime.runtime_policy().split_front_back_planes
        && (cfg.agent_id != HUB_AGENT_ID
            || force_tools_orchestration
            || super::classify_hub_front_desk_route(&spoken_text, !images.is_empty())
                == super::HubChatRoute::SingleBrainP0);
    let (effective_session_id, voice_is_auto_fork) = if route_voice_to_single_brain {
        let brain_busy = state
            .runtime
            .is_session_active(&cfg.agent_id, crate::domain::BRAIN_OPS_SESSION_ID);
        let (target_sid, auto_fork) = if brain_busy {
            let branch_sid = format!(
                "{}{}",
                astmora_core::domain::LIVE_BRANCH_PREFIX,
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            );
            if state
                .runtime
                .create_live_branch_session(&cfg.agent_id, &branch_sid)
                .await
                .is_ok()
            {
                (branch_sid, true)
            } else {
                let _ = state
                    .runtime
                    .sessions()
                    .load_or_create_hub_mind(&cfg.agent_id, crate::domain::BRAIN_OPS_SESSION_ID)
                    .await;
                (crate::domain::BRAIN_OPS_SESSION_ID.to_owned(), false)
            }
        } else {
            let _ = state
                .runtime
                .sessions()
                .load_or_create_hub_mind(&cfg.agent_id, crate::domain::BRAIN_OPS_SESSION_ID)
                .await;
            (crate::domain::BRAIN_OPS_SESSION_ID.to_owned(), false)
        };
        if let Some(origin) = origin_device.clone() {
            state
                .runtime
                .set_session_origin_device(&cfg.agent_id, &target_sid, Some(origin));
        }
        (target_sid, auto_fork)
    } else {
        (cfg.session_id.clone(), false)
    };
    let req = TurnRequest {
        agent_id: cfg.agent_id.clone(),
        session_id: effective_session_id.clone(),
        message: message.clone(),
        images,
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

    if route_voice_to_single_brain && !full_reply.trim().is_empty() {
        let rt_mirror = state.runtime.clone();
        let aid_mirror = cfg.agent_id.clone();
        let tab_sid = cfg.session_id.clone();
        let user_line = message.clone();
        let reply_line = full_reply.clone();
        let exec_sid_cleanup = effective_session_id.clone();
        tokio::spawn(async move {
            super::mirror_single_brain_exchange_to_tab(
                &rt_mirror,
                &aid_mirror,
                &tab_sid,
                &user_line,
                &reply_line,
                voice_started_at,
            )
            .await;
            if voice_is_auto_fork {
                let _ = rt_mirror.close_session(&aid_mirror, &exec_sid_cleanup).await;
                let _ = rt_mirror
                    .sessions()
                    .close_and_remove(&aid_mirror, &exec_sid_cleanup)
                    .await;
                super::spawn_live_branch_squash_merge(
                    rt_mirror,
                    aid_mirror,
                    tab_sid,
                    exec_sid_cleanup,
                    user_line,
                    reply_line,
                    voice_started_at,
                );
            }
        });
    } else if !route_voice_to_single_brain
        && cfg.agent_id == HUB_AGENT_ID
        && state.runtime.runtime_policy().split_front_back_planes
        && !full_reply.trim().is_empty()
    {
        let rt_mirror = state.runtime.clone();
        let user_line = message.clone();
        let reply_line = full_reply.clone();
        tokio::spawn(async move {
            let _ = rt_mirror
                .append_exchange_serialized(
                    HUB_AGENT_ID,
                    crate::domain::BRAIN_OPS_SESSION_ID,
                    &user_line,
                    &reply_line,
                    "voice_front_desk_mirror",
                    voice_started_at,
                )
                .await;
        });
    } else if voice_is_auto_fork {
        let rt_cleanup = state.runtime.clone();
        let aid_cleanup = cfg.agent_id.clone();
        let exec_sid_cleanup = effective_session_id.clone();
        tokio::spawn(async move {
            let _ = rt_cleanup.close_session(&aid_cleanup, &exec_sid_cleanup).await;
            let _ = rt_cleanup
                .sessions()
                .close_and_remove(&aid_cleanup, &exec_sid_cleanup)
                .await;
        });
    }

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
    internal_tx: mpsc::UnboundedSender<InternalEvent>,
    echo_guard: Arc<StdMutex<VoiceEchoGuard>>,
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

        {
            let mut guard = echo_guard.lock().expect("voice echo_guard poisoned");
            guard.note_tts_text(&job.text, Instant::now());
        }

        let tts_cfg = match resolve_tts_config(&state) {
            Ok(Some(c)) => c,
            Ok(None) => {
                if let Some((omni_ws_url, _, _)) = resolve_local_omni_audio(&state) {
                    let want_pcm = job.response_format.eq_ignore_ascii_case("pcm");
                    if want_pcm {
                        match omni_synthesize_pcm16_stream(&omni_ws_url, &job.text).await {
                            Ok(mut rx) => {
                                let mut sub_seq: u32 = 0;
                                loop {
                                    let next_item = tokio::select! {
                                        item = rx.recv() => Some(item),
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
                                        Some(Ok(raw_pcm)) => {
                                            let mut offset = 0usize;
                                            while offset < raw_pcm.len() {
                                                if active_turn_gen.load(Ordering::SeqCst) != job.turn_id {
                                                    speaking_turn_id = None;
                                                    break;
                                                }
                                                let frame_size = if job.seq == 0 && sub_seq == 0 {
                                                    4800
                                                } else {
                                                    9600
                                                };
                                                let end = (offset + frame_size).min(raw_pcm.len());
                                                let out_bytes = raw_pcm[offset..end].to_vec();
                                                offset = end;
                                                if out_bytes.is_empty() {
                                                    continue;
                                                }
                                                {
                                                    let mut guard = echo_guard
                                                        .lock()
                                                        .expect("voice echo_guard poisoned");
                                                    guard.note_tts_audio_chunk(
                                                        out_bytes.len(),
                                                        "audio/pcm",
                                                        24000,
                                                        Instant::now(),
                                                    );
                                                }
                                                if speaking_turn_id != Some(job.turn_id) {
                                                    speaking_turn_id = Some(job.turn_id);
                                                    let _ = internal_tx.send(
                                                        InternalEvent::TtsStarted {
                                                            _turn_id: job.turn_id,
                                                        },
                                                    );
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
                                                    "mime": "audio/pcm",
                                                    "sample_rate": 24000,
                                                })
                                                .to_string();
                                                sub_seq = sub_seq.saturating_add(1);
                                                let _ = out_tx.send(OutboundWs::AudioChunk {
                                                    meta,
                                                    bytes: out_bytes,
                                                });
                                            }
                                        }
                                        Some(Err(err)) => {
                                            send_json(
                                                &out_tx,
                                                json!({
                                                    "type": "error",
                                                    "code": "tts_synthesis_failed",
                                                    "message": err.message,
                                                    "turn_id": job.turn_id,
                                                }),
                                            );
                                            break;
                                        }
                                        None => break,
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
                    let synth_res = tokio::select! {
                        res = omni_synthesize_pcm16(&omni_ws_url, &job.text) => Some(res),
                        _ = wait_until_generation_changes(&mut gen_rx, job.turn_id) => None,
                    };
                    let Some(res) = synth_res else {
                        speaking_turn_id = None;
                        continue;
                    };
                    if active_turn_gen.load(Ordering::SeqCst) != job.turn_id {
                        speaking_turn_id = None;
                        continue;
                    }
                    match res {
                        Ok(pcm16) => {
                            let out_bytes = wrap_pcm16_as_wav(&pcm16, 24000);
                            {
                                let mut guard = echo_guard
                                    .lock()
                                    .expect("voice echo_guard poisoned");
                                guard.note_tts_audio_chunk(
                                    out_bytes.len(),
                                    "audio/wav",
                                    24000,
                                    Instant::now(),
                                );
                            }
                            if speaking_turn_id != Some(job.turn_id) {
                                speaking_turn_id = Some(job.turn_id);
                                let _ = internal_tx.send(InternalEvent::TtsStarted {
                                    _turn_id: job.turn_id,
                                });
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
                                "seq": job.seq * 1000,
                                "text": job.text.as_str(),
                                "mime": "audio/wav",
                                "sample_rate": 24000,
                            })
                            .to_string();
                            let _ = out_tx.send(OutboundWs::AudioChunk {
                                meta,
                                bytes: out_bytes,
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
                    continue;
                }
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
                        let mut dsp = tts_cfg
                            .robot_dsp
                            .map(|preset| CuteRobotVoiceProcessor::new(preset, sr));
                        let mut pending: Vec<u8> = Vec::with_capacity(19200);
                        let mut sub_seq: u32 = 0;
                        // Flush the very first audio packet at 100ms (4800B @ 24kHz PCM16) for
                        // snappy Time-To-First-Audio, then stream smooth 200ms (9600B) chunks.
                        const FIRST_PCM_FLUSH_BYTES: usize = 4800;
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
                                    if let Some(ref mut proc) = dsp {
                                        let shaped = proc.process_pcm16_le(&chunk);
                                        pending.extend_from_slice(&shaped);
                                    } else {
                                        pending.extend_from_slice(&chunk);
                                    }
                                    let flush_threshold = if job.seq == 0 && sub_seq == 0 {
                                        FIRST_PCM_FLUSH_BYTES
                                    } else {
                                        PCM_FLUSH_BYTES
                                    };
                                    if pending.len() >= flush_threshold {
                                        let usable = pending.len() - (pending.len() % 2);
                                        if usable > 0 {
                                            let out_bytes: Vec<u8> = pending.drain(..usable).collect();
                                            {
                                                let mut guard = echo_guard
                                                    .lock()
                                                    .expect("voice echo_guard poisoned");
                                                guard.note_tts_audio_chunk(
                                                    out_bytes.len(),
                                                    &mime,
                                                    sr,
                                                    Instant::now(),
                                                );
                                            }
                                            if speaking_turn_id != Some(job.turn_id) {
                                                speaking_turn_id = Some(job.turn_id);
                                                let _ = internal_tx.send(
                                                    InternalEvent::TtsStarted {
                                                        _turn_id: job.turn_id,
                                                    },
                                                );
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
                                    if let Some(ref mut proc) = dsp {
                                        let tail = proc.finish_pcm16_le();
                                        pending.extend_from_slice(&tail);
                                    }
                                    let usable = pending.len() - (pending.len() % 2);
                                    if usable > 0 && active_turn_gen.load(Ordering::SeqCst) == job.turn_id {
                                        let out_bytes: Vec<u8> = pending.drain(..usable).collect();
                                        {
                                            let mut guard = echo_guard
                                                .lock()
                                                .expect("voice echo_guard poisoned");
                                            guard.note_tts_audio_chunk(
                                                out_bytes.len(),
                                                &mime,
                                                sr,
                                                Instant::now(),
                                            );
                                        }
                                        if speaking_turn_id != Some(job.turn_id) {
                                            speaking_turn_id = Some(job.turn_id);
                                            let _ = internal_tx.send(InternalEvent::TtsStarted {
                                                _turn_id: job.turn_id,
                                            });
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
                            let shaped_bytes = if let Some(preset) = tts_cfg.robot_dsp {
                                apply_robot_dsp_to_audio(bytes.to_vec(), &mime, sr, preset)
                            } else {
                                bytes.to_vec()
                            };
                            {
                                let mut guard = echo_guard
                                    .lock()
                                    .expect("voice echo_guard poisoned");
                                guard.note_tts_audio_chunk(
                                    shaped_bytes.len(),
                                    &mime,
                                    sr,
                                    Instant::now(),
                                );
                            }
                            if speaking_turn_id != Some(job.turn_id) {
                                speaking_turn_id = Some(job.turn_id);
                                let _ = internal_tx.send(InternalEvent::TtsStarted {
                                    _turn_id: job.turn_id,
                                });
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
                                bytes: shaped_bytes,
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
                let sr = audio.sample_rate.unwrap_or(24000);
                let out_bytes = if let Some(preset) = tts_cfg.robot_dsp {
                    apply_robot_dsp_to_audio(audio.bytes, &audio.content_type, sr, preset)
                } else {
                    audio.bytes
                };
                {
                    let mut guard = echo_guard.lock().expect("voice echo_guard poisoned");
                    guard.note_tts_audio_chunk(
                        out_bytes.len(),
                        &audio.content_type,
                        sr,
                        Instant::now(),
                    );
                }
                if speaking_turn_id != Some(job.turn_id) {
                    speaking_turn_id = Some(job.turn_id);
                    let _ = internal_tx.send(InternalEvent::TtsStarted {
                        _turn_id: job.turn_id,
                    });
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
                    "sample_rate": sr,
                })
                .to_string();
                let _ = out_tx.send(OutboundWs::AudioChunk {
                    meta,
                    bytes: out_bytes,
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
        "device_control" => "正在跨设备操控",
        "mesh_agent" => "正在协同远端智能体",
        "browser_control" => "正在操作浏览器",
        "hub_overview" => "正在盘点全局态势",
        "hub_briefing" => "正在获取全局简报",
        "dispatch_work" => "正在派发并行任务",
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
        // Flush intra-line sentences when a prosody-safe boundary is reached (skip while inside
        // code fence or while typing the opening ``` fence or a markdown table).
        while !self.in_code_block
            && !self.raw_line.trim_start().starts_with("```")
            && !self.raw_line.trim_start().starts_with('|')
        {
            let Some(split_byte) =
                find_inline_flush_boundary(&self.raw_line, self.emitted_count == 0)
            else {
                break;
            };
            let head = self.raw_line[..split_byte].to_owned();
            let tail = self.raw_line[split_byte..].to_owned();
            self.raw_line = tail;
            self.append_cleaned_fragment(&head);
            self.drain_ready_sentences(&mut ready, true);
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

/// Finds a prosody-preserving split boundary for streaming TTS.
///
/// Autoregressive local TTS models (e.g. `qwen3-tts-1.7b`) sample fresh prosody on each
/// independent HTTP request; splitting at short 7-char commas causes audible mid-sentence
/// tone shifts. Instead we prefer complete sentence boundaries (`。！？!?；;`), and only
/// fall back to soft commas when a single run-on clause grows long (>= 52/64 chars).
fn find_chunk_split(text: &str, is_first: bool) -> Option<usize> {
    let min_strong = if is_first { 8 } else { 10 };
    let min_soft = 24usize;
    let soft_trigger = if is_first { 52 } else { 64 };
    let hard_cap = if is_first { 88 } else { 110 };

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
        }
        if char_count >= hard_cap && cap_byte.is_none() {
            cap_byte = Some(end);
            break;
        }
    }

    if char_count >= soft_trigger {
        if let Some(soft_end) = last_soft {
            return Some(soft_end);
        }
    }
    cap_byte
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
    fn speech_chunker_keeps_whole_sentences_intact_and_skips_code_blocks() {
        let mut chunker = SpeechChunker::new();
        let mut all = Vec::new();
        // Should NOT split mid-sentence at a comma — wait for full sentence end to prevent TTS tone drift
        all.extend(chunker.push_delta("好的，我已经帮你看完了全局状态，"));
        assert!(all.is_empty(), "must not split mid-sentence on short comma");

        all.extend(chunker.push_delta("目前一切正常。\n```rust\nfn main() {}\n```\n接下来你可以直接测试。"));
        assert_eq!(
            all,
            vec![
                "好的，我已经帮你看完了全局状态，目前一切正常。".to_owned(),
                "接下来你可以直接测试。".to_owned(),
            ]
        );

        if let Some(tail) = chunker.finish() {
            all.push(tail);
        }
        assert_eq!(all.len(), 2);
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

    #[test]
    fn instant_local_clock_and_tool_intent_guard_route_accurately() {
        let now_reply = try_instant_local_voice_reply("你好，现在几点了？").expect("time reply");
        assert!(now_reply.contains("现在是") && now_reply.contains("分"));
        let date_reply = try_instant_local_voice_reply("今天星期几").expect("date reply");
        assert!(date_reply.contains("今天是") && date_reply.contains("星期"));
        assert!(try_instant_local_voice_reply("现在几点下班合适").is_none());
        assert!(try_instant_local_voice_reply("今天几号发版本").is_none());

        assert!(voice_utterance_needs_tools("现在项目进度怎么样"));
        assert!(voice_utterance_needs_tools("帮我查一下明天深圳天气"));
        assert!(voice_utterance_needs_tools("打开微信发个消息"));
        assert!(voice_utterance_needs_tools("/plan 重构认证"));
        assert!(voice_utterance_needs_tools("喂猫"));
        assert!(voice_utterance_needs_tools("不是有插件可以喂吗？"));
        assert!(voice_utterance_needs_tools("喂完，你去喂。"));
        assert!(voice_utterance_needs_tools("把客厅空调关一下"));
        assert!(voice_utterance_needs_tools("批准"));
        assert!(!voice_utterance_needs_tools("今天好累啊，陪我聊两句"));
        assert!(!voice_utterance_needs_tools("给我讲个简短冷笑话"));
        assert!(!voice_utterance_needs_tools("什么是量子纠缠"));

        assert!(is_pure_voice_greeting("你好"));
        assert!(is_pure_voice_greeting("Hello。"));
        assert!(is_pure_voice_greeting("晚安呀"));
        assert!(!is_pure_voice_greeting("喂猫"));
        assert!(!is_pure_voice_greeting("好的"));
        assert!(!is_pure_voice_greeting("批准"));
        assert!(!is_pure_voice_greeting("开灯"));

        // Must keep short comma clauses unified until sentence end (no mid-sentence TTS tone drift)
        let mut chunker = SpeechChunker::new();
        assert!(chunker.push_delta("晚上好呀老板，辛苦了一天").is_empty());
        let flushed = chunker.push_delta("，今天想聊点什么呢？");
        assert_eq!(flushed, vec!["晚上好呀老板，辛苦了一天，今天想聊点什么呢？".to_owned()]);

        // Very long run-on comma clause (> 52 chars) still falls back cleanly to latest comma
        let mut long_chunker = SpeechChunker::new();
        let long_chunks = long_chunker.push_delta(
            "今天一共完成了后端并发测试、移动端界面微调、以及整个本地语音管线的音色一致性修复，目前所有指标都很稳定并且延迟保持在毫秒级"
        );
        assert_eq!(long_chunks.len(), 1);
        assert!(long_chunks[0].ends_with('，'));

        // ASR prompt-regurgitation hallucination guard must drop verbatim hotword echoes
        assert!(is_asr_prompt_hallucination(
            "打开微信,打开浏览器,打开百度,搜索,点击,往下滚,往上滚,刷新,关闭标签页,急停,继续,恢复,交还AI,闭麦,关闭唤醒,关闭主动对话,确认,取消,隔离屏,淘宝,京东,B站,知乎,抖音,小红书,网易云音乐,飞书,LibreOffice,workstation"
        ));
        assert!(is_asr_prompt_hallucination(
            "小牛,傻妞,打开微信,打开浏览器,打开百度,搜索,点击,往下滚,往上滚,刷新,关闭标签页,急停,继续,恢复,交还AI,隔离屏,淘宝,京东,B站,知乎,抖音,小红书,网易云音乐,飞书,LibreOffice,workstation。"
        ));
        assert!(is_asr_prompt_hallucination("Astmora,阿斯莫拉,莫拉,小墨,小柠"));
        assert!(!is_asr_prompt_hallucination("打开微信"));
        assert!(!is_asr_prompt_hallucination("打开浏览器帮我搜一下百度"));
        assert!(!is_asr_prompt_hallucination("淘宝和京东哪个便宜"));
    }

    #[test]
    fn tts_self_echo_filter_drops_echoes_strips_prefixes_and_preserves_user_speech() {
        let recent = vec![
            "哈哈，中，那咱不种了。老板你忙啥呢，说给俺听听，俺也好帮你分担点。".to_owned(),
            "哈哈，俺嘴笨，老板别笑话。有啥事儿你尽管交代，俺听着呢。".to_owned(),
            "哟，这话听着怪暖的。俺也在这儿呢，老板想聊啥俺都陪着。".to_owned(),
            "嗯，俺就在这儿，随叫随到。老板要是闲着，咱就随便唠唠。".to_owned(),
            "老板，查好啦：深圳今儿个晴，十一二度，风有点儿大，体感就七度多。".to_owned(),
            "我这边没接任何喂猫的插件，喂不了。".to_owned(),
        ];

        // Exact & substring self-echoes captured from loudspeaker
        assert_eq!(
            filter_tts_self_echo("有啥事儿你？", &recent, false),
            EchoFilterResult::DropEcho
        );
        assert_eq!(
            filter_tts_self_echo("在这儿呢。", &recent, false),
            EchoFilterResult::DropEcho
        );
        assert_eq!(
            filter_tts_self_echo("十一二度。", &recent, false),
            EchoFilterResult::DropEcho
        );
        // Fuzzy ASR mishearing of own TTS ("接任何微" vs "接任何喂")
        assert_eq!(
            filter_tts_self_echo("接任何微。", &recent, true),
            EchoFilterResult::DropEcho
        );

        // Leading echoed TTS followed by real user speech -> strip only the echo prefix!
        assert_eq!(
            filter_tts_self_echo(
                "好，嗯，俺就在这儿，随叫随到。老板要是闲着，咱就随便唠唠。今天天气怎么样？我想外出。",
                &recent,
                false,
            ),
            EchoFilterResult::Keep("今天天气怎么样？我想外出。".to_owned())
        );

        // Real user speech and protected short replies must NOT be dropped
        assert_eq!(
            filter_tts_self_echo("今天天气怎么样？我想外出。", &recent, false),
            EchoFilterResult::Keep("今天天气怎么样？我想外出。".to_owned())
        );
        assert_eq!(
            filter_tts_self_echo("喂猫", &recent, false),
            EchoFilterResult::Keep("喂猫".to_owned())
        );
        assert_eq!(
            filter_tts_self_echo("好的", &recent, false),
            EchoFilterResult::Keep("好的".to_owned())
        );

        // VoiceEchoGuard PCM gating lifecycle (non-AEC desktop vs AEC client)
        let now = Instant::now();
        let mut guard = VoiceEchoGuard::new(false);
        assert!(!guard.is_pcm_gated(now));
        guard.note_tts_audio_chunk(48_000, "audio/pcm", 24_000, now); // 1000ms PCM
        assert!(guard.is_pcm_gated(now + Duration::from_millis(500)));
        assert!(guard.is_pcm_gated(now + Duration::from_millis(1200))); // inside 750ms tail
        assert!(!guard.is_pcm_gated(now + Duration::from_millis(1800))); // after playback + tail

        guard.set_client_speaking(true, now);
        assert!(guard.is_pcm_gated(now + Duration::from_secs(5)));
        guard.set_client_speaking(false, now + Duration::from_secs(5));
        assert!(guard.is_pcm_gated(now + Duration::from_secs(5) + Duration::from_millis(400)));
        assert!(!guard.is_pcm_gated(now + Duration::from_secs(5) + Duration::from_millis(800)));

        guard.set_client_speaking(true, now);
        guard.clear_playback(); // manual barge-in clears gate immediately
        assert!(!guard.is_pcm_gated(now));

        let mut aec_guard = VoiceEchoGuard::new(true);
        aec_guard.set_client_speaking(true, now);
        assert!(!aec_guard.is_pcm_gated(now));
    }

    #[test]
    fn voice_fast_lane_mode_and_wav_encoding_behave_accurately() {
        assert_eq!(VoiceFastLaneMode::parse("greeting_only"), VoiceFastLaneMode::GreetingOnly);
        assert_eq!(VoiceFastLaneMode::parse("off"), VoiceFastLaneMode::Off);
        assert_eq!(VoiceFastLaneMode::parse("false"), VoiceFastLaneMode::Off);
        assert_eq!(VoiceFastLaneMode::parse("chat"), VoiceFastLaneMode::Chat);
        assert_eq!(VoiceFastLaneMode::parse("true"), VoiceFastLaneMode::Chat);
        assert_eq!(VoiceFastLaneMode::parse("unknown"), VoiceFastLaneMode::GreetingOnly);

        let pcm = vec![0u8; 3200];
        let wav = super::super::audio::encode_pcm16_le_to_wav(&pcm, 16_000, 1);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(wav.len(), 44 + 3200);
        assert_eq!(u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]), 16_000);
        assert_eq!(u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]), 3200);
    }

    #[tokio::test]
    async fn voice_session_supports_http_openai_asr_fallback() {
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

        struct HttpFallbackReplyLlm;

        #[async_trait]
        impl LlmClient for HttpFallbackReplyLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                let text = "收到，标准云端语音通道一切正常。";
                if let Some(tx) = events {
                    let _ = tx.send(LlmStreamEvent::ContentDelta(text.into()));
                }
                Ok(CompletionResponse {
                    id: "voice-http-test".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: text.into(),
                    ..Default::default()
                })
            }
        }

        // Mock standard OpenAI-compatible HTTP-only ASR + TTS (NO WebSocket /v1/audio/stream!)
        let mock_up = Router::new()
            .route(
                "/v1/audio/transcriptions",
                post(|| async move {
                    Json(json!({
                        "text": "帮我看看今天的工作安排",
                        "language": "zh",
                    }))
                }),
            )
            .route(
                "/v1/audio/speech",
                post(|Json(body): Json<Value>| async move {
                    let spoken = body["input"].as_str().unwrap_or("");
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_TYPE, "audio/wav")
                        .body(Body::from(format!("WAV:{spoken}").into_bytes()))
                        .unwrap()
                }),
            );
        let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_addr = up_listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(up_listener, mock_up).await.unwrap();
        });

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
            Arc::new(HttpFallbackReplyLlm),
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
            shared_db: std::sync::Arc::new(std::sync::Mutex::new(
                rusqlite::Connection::open_in_memory().unwrap(),
            )),
            config: ConfigStore::in_memory().unwrap(),
        };
        for (key, value) in [
            ("ASTMORA_ASR_ENDPOINT", format!("http://{up_addr}/v1/audio/transcriptions")),
            ("ASTMORA_ASR_MODE", "http".to_owned()),
            ("ASTMORA_TTS_ENDPOINT", format!("http://{up_addr}/v1/audio/speech")),
            ("ASTMORA_VOICE_FAST_LANE", "off".to_owned()),
        ] {
            state
                .config
                .upsert_item(UpsertConfigItem {
                    key: key.to_owned(),
                    value,
                    category: Some("capabilities".to_owned()),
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

        let (mut ws, _) = tokio_tungstenite::connect_async(format!(
            "ws://{addr}/api/voice/session?agent_id=intelligence-hub&session_id=main&continuous=true"
        ))
        .await
        .unwrap();

        let first = ws.next().await.unwrap().unwrap().into_text().unwrap();
        assert!(first.contains("\"vad_mode\":\"client\""), "HTTP ASR must negotiate client VAD: {first}");
        assert!(first.contains("\"asr_transport\":\"http\""), "missing asr_transport=http: {first}");

        // Send >= 3200 bytes PCM16 + commit_utterance
        ws.send(UpstreamWsMsg::Binary(vec![1u8; 4096].into()))
            .await
            .unwrap();
        ws.send(UpstreamWsMsg::Text(r#"{"type":"commit_utterance"}"#.into()))
            .await
            .unwrap();

        let mut saw_asr_final = false;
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
                            assert_eq!(v["text"].as_str(), Some("帮我看看今天的工作安排"));
                            saw_asr_final = true;
                        }
                        "tts_done" => saw_tts_done = true,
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
        assert!(saw_asr_final, "missing HTTP asr_final");
        assert!(saw_tts_audio, "missing synthesized TTS audio frame");
        assert!(saw_tts_done, "missing tts_done");
    }

    #[test]
    fn classifies_voice_emergency_stop_and_confirm_utterances_safely() {
        assert_eq!(
            classify_voice_emergency_stop("急停"),
            Some(VoiceEmergencyStopScope::ActiveTarget)
        );
        assert_eq!(
            classify_voice_emergency_stop("停下！"),
            Some(VoiceEmergencyStopScope::ActiveTarget)
        );
        assert_eq!(
            classify_voice_emergency_stop("全部急停"),
            Some(VoiceEmergencyStopScope::All)
        );
        assert_eq!(
            classify_voice_emergency_stop("所有设备停止。"),
            Some(VoiceEmergencyStopScope::All)
        );
        assert_eq!(classify_voice_emergency_stop("继续"), None);

        // Explicit action confirmation phrases only; casual "好/嗯" must never approve high-risk actions.
        assert_eq!(classify_voice_confirm_utterance("确认执行！"), Some(true));
        assert_eq!(classify_voice_confirm_utterance("批准执行"), Some(true));
        assert_eq!(classify_voice_confirm_utterance("取消"), Some(false));
        assert_eq!(classify_voice_confirm_utterance("不要执行。"), Some(false));
        assert_eq!(classify_voice_confirm_utterance("好的"), None);
        assert_eq!(classify_voice_confirm_utterance("嗯嗯"), None);
    }

    #[tokio::test]
    async fn voice_session_tracks_origin_sticky_target_multi_device_route_and_confirm_relay() {
        use std::path::PathBuf;
        use async_trait::async_trait;
        use axum::{routing::get, Router};
        use tempfile::tempdir;

        use crate::{
            bus::AttentionBus,
            capability::CapabilityRegistry,
            config::ConfigStore,
            devices::DeviceHub,
            domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
            llm::{
                AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink,
                LlmClient, LlmError, LlmHub, LlmStore, LlmStreamEvent,
            },
            memory::MemoryStore,
            runtime::{CompactPolicy, Runtime},
        };

        let captured_prompts = Arc::new(StdMutex::new(Vec::<String>::new()));

        struct CapturingHubLlm {
            prompts: Arc<StdMutex<Vec<String>>>,
        }

        #[async_trait]
        impl LlmClient for CapturingHubLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                if let Some(last_user) = req
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role == MessageRole::User)
                {
                    self.prompts.lock().unwrap().push(last_user.content.clone());
                }
                let text = "收到，正在协调手机和电脑把网页传过去。";
                if let Some(tx) = events {
                    let _ = tx.send(LlmStreamEvent::ContentDelta(text.into()));
                }
                Ok(CompletionResponse {
                    id: "collab-test".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: text.into(),
                    ..Default::default()
                })
            }
        }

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
            Arc::new(CapturingHubLlm {
                prompts: captured_prompts.clone(),
            }),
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
            shared_db: Arc::new(StdMutex::new(
                rusqlite::Connection::open_in_memory().unwrap(),
            )),
            config: ConfigStore::in_memory().unwrap(),
        };

        let app = Router::new()
            .route("/api/voice/session", get(session))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let (mut ws, _) = tokio_tungstenite::connect_async(format!(
            "ws://{addr}/api/voice/session?agent_id=intelligence-hub&session_id=main&origin_device_id=android-phone-1&origin_device_name=Xiaomi12S&origin_platform=android"
        ))
        .await
        .unwrap();

        // 1. Handshake reflects speaking device identity and initial target defaulting to origin.
        let first: Value = serde_json::from_str(
            ws.next().await.unwrap().unwrap().into_text().unwrap().as_str(),
        )
        .unwrap();
        assert_eq!(first["type"], "ready");
        assert_eq!(first["origin_device_id"], "android-phone-1");
        assert_eq!(first["origin_device_name"], "Xiaomi12S");
        assert_eq!(first["active_target_device_id"], "android-phone-1");

        // 2. Switching sticky target device broadcasts `target_device_changed`.
        ws.send(UpstreamWsMsg::Text(
            json!({
                "type": "set_target_device",
                "device_id": "workstation-01",
                "device_name": "workstation"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        let mut saw_switched = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline && !saw_switched {
            let txt = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let v: Value = serde_json::from_str(&txt).unwrap();
            if v["type"] == "target_device_changed" {
                assert_eq!(v["device_id"], "workstation-01");
                assert_eq!(v["device_name"], "workstation");
                assert_eq!(v["origin_device_id"], "android-phone-1");
                assert_eq!(v["switched"], true);
                saw_switched = true;
            }
        }
        assert!(saw_switched, "expected target_device_changed");

        // 3. Cross-device Confirm Pill raised on `workstation-01` mirrors to the phone voice WS
        //    and can be resolved directly from the voice WS (`resolve_confirm`).
        let confirm_id = format!("cfm-voice-collab-{}", Utc::now().timestamp_nanos_opt().unwrap_or(1));
        let confirm_req = ConfirmRequest {
            confirm_id: confirm_id.clone(),
            device_id: "workstation-01".to_owned(),
            display_id: 0,
            category: "destructive_hotkey".to_owned(),
            summary: "关闭 workstation 当前窗口".to_owned(),
            command: "key alt+f4".to_owned(),
            timeout_secs: 15,
            expires_at_ms: Utc::now().timestamp_millis() + 15_000,
            x: None,
            y: None,
        };
        let confirm_wait = tokio::spawn(async move {
            LiveConfirmBroker::global()
                .request_confirmation(confirm_req)
                .await
        });

        let mut saw_confirm_req = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline && !saw_confirm_req {
            let txt = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let v: Value = serde_json::from_str(&txt).unwrap();
            if v["type"] == "confirm_requested"
                && v["confirm"]["confirm_id"].as_str() == Some(confirm_id.as_str())
            {
                assert_eq!(v["confirm"]["device_id"], "workstation-01");
                saw_confirm_req = true;
            }
        }
        assert!(saw_confirm_req, "expected mirrored confirm_requested on voice WS");

        ws.send(UpstreamWsMsg::Text(
            json!({
                "type": "resolve_confirm",
                "confirm_id": confirm_id,
                "allow": true,
                "reason": "手机语音端点击确认"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

        let approved = tokio::time::timeout(Duration::from_secs(5), confirm_wait)
            .await
            .unwrap()
            .unwrap();
        assert!(approved, "expected LiveConfirmBroker to resolve approved=true");

        // 4. Multi-device transfer utterance bypasses single-device live_smart and reaches Hub
        //    with `[语音跨设备协同上下文]` carrying both origin and sticky target!
        ws.send(UpstreamWsMsg::Text(
            json!({
                "type": "text_input",
                "text": "把电脑当前这个网页发到我手机上接着看"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

        let mut saw_assistant_done = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline && !saw_assistant_done {
            let txt = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let v: Value = serde_json::from_str(&txt).unwrap();
            if v["type"] == "assistant_done" {
                saw_assistant_done = true;
            }
        }
        assert!(saw_assistant_done, "expected hub assistant_done for multi-device utterance");

        let prompts = captured_prompts.lock().unwrap().clone();
        assert!(
            prompts.iter().any(|p| p.contains("[语音跨设备协同上下文]")
                && p.contains("android-phone-1")
                && p.contains("workstation-01")),
            "expected Hub prompt to carry cross-device voice context, got: {prompts:?}"
        );
    }
}
