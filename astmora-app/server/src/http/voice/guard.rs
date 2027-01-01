#![allow(unused_imports)]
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

use super::*;

/// Session-scoped voice device routing state: decouples the speaking client (`origin_device`)
/// from the sticky execution target (`active_target_device`) while tracking all devices touched
/// in this voice session so cross-device Confirm Pills follow the speaker.
#[derive(Clone, Debug)]
pub(super) struct VoiceDeviceFocus {
    pub(super) origin_device_id: Option<String>,
    pub(super) origin_device_name: Option<String>,
    pub(super) origin_platform: Option<String>,
    pub(super) active_target_device_id: String,
    pub(super) active_target_device_name: String,
    pub(super) local_node_id: Option<String>,
    pub(super) active_target_is_local: bool,
    pub(super) tracked_target_ids: Vec<String>,
}

impl VoiceDeviceFocus {
    pub(super) fn new(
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

    pub(super) fn track_id(&mut self, id: &str) {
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
    pub(super) fn set_active_target(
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

    pub(super) fn tracks_device(&self, device_id: &str) -> bool {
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

    pub(super) fn to_turn_origin_device(&self) -> Option<TurnOriginDevice> {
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

pub(super) fn clean_opt_str(raw: Option<&str>, max_len: usize) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= max_len)
        .map(ToOwned::to_owned)
}

pub(super) fn header_opt_str(headers: &HeaderMap, key: &str, max_len: usize) -> Option<String> {
    headers
        .get(key)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= max_len)
        .map(ToOwned::to_owned)
}

/// Echo-tail grace window after loudspeaker playback finishes so PipeWire/ALSA ring buffers
/// and room reverberation fully decay before mic audio resumes flowing into ASR.
pub(super) const ECHO_TAIL_GRACE_MS: u64 = 750;
pub(super) const RECENT_TTS_RETENTION_SECS: u64 = 25;
pub(super) const RECENT_TTS_MAX_ITEMS: usize = 24;

#[derive(Debug)]
pub(super) struct VoiceEchoGuard {
    pub(super) client_has_aec: bool,
    pub(super) client_speaking: bool,
    pub(super) server_playback_until: Option<Instant>,
    pub(super) echo_tail_until: Option<Instant>,
    pub(super) recent_tts: VecDeque<(Instant, String)>,
}

impl VoiceEchoGuard {
    pub(super) fn new(client_has_aec: bool) -> Self {
        Self {
            client_has_aec,
            client_speaking: false,
            server_playback_until: None,
            echo_tail_until: None,
            recent_tts: VecDeque::new(),
        }
    }

    pub(super) fn note_tts_text(&mut self, text: &str, now: Instant) {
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

    pub(super) fn note_tts_audio_chunk(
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

    pub(super) fn set_client_speaking(&mut self, speaking: bool, now: Instant) {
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

    pub(super) fn clear_playback(&mut self) {
        self.client_speaking = false;
        self.server_playback_until = None;
        self.echo_tail_until = None;
    }

    pub(super) fn is_pcm_gated(&self, now: Instant) -> bool {
        if self.client_has_aec {
            return false;
        }
        self.client_speaking
            || self.server_playback_until.is_some_and(|t| now < t)
            || self.echo_tail_until.is_some_and(|t| now < t)
    }

    pub(super) fn is_during_or_near_tts(&self, now: Instant, extra_window: Duration) -> bool {
        self.client_speaking
            || self
                .server_playback_until
                .is_some_and(|t| now < t + extra_window)
            || self.echo_tail_until.is_some_and(|t| now < t + extra_window)
    }

    pub(super) fn recent_tts_texts(&mut self, now: Instant, max_age: Duration) -> Vec<String> {
        self.prune_recent(now);
        self.recent_tts
            .iter()
            .filter(|(ts, _)| now.saturating_duration_since(*ts) <= max_age)
            .map(|(_, s)| s.clone())
            .collect()
    }

    pub(super) fn prune_recent(&mut self, now: Instant) {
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

pub(super) fn estimate_tts_chunk_duration_ms(byte_len: usize, mime: &str, sample_rate: u32) -> u64 {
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
pub(super) enum EchoFilterResult {
    Keep(String),
    DropEcho,
}

pub(super) fn normalize_echo_chars(raw: &str) -> Vec<char> {
    raw.chars()
        .filter(|c| c.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(c))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

pub(super) fn is_protected_short_user_reply(norm: &str) -> bool {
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

pub(super) fn lcs_len(a: &[char], b: &[char]) -> usize {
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
pub(super) fn tts_echo_similarity(asr_chars: &[char], recent_tts_chars: &[Vec<char>]) -> f32 {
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

pub(super) fn is_tts_substring(asr_norm: &str, recent_tts_norms: &[String]) -> bool {
    !asr_norm.is_empty() && recent_tts_norms.iter().any(|t| t.contains(asr_norm))
}

/// Filters or strips acoustic TTS self-echo from `asr_text` using the rolling buffer of
/// recently spoken assistant utterances:
/// 1. Strips leading clauses that echo recent TTS when real user speech follows (e.g.
///    `"好，嗯，俺就在这儿，随叫随到。今天天气怎么样？"` -> `"今天天气怎么样？"`).
/// 2. Drops pure self-echo utterances (verbatim substring or high sliding-window overlap)
///    while preserving short genuine user confirmations/commands outside active playback.
pub(super) fn filter_tts_self_echo(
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


pub(super) fn normalize_proactive_dedupe_text(raw: &str) -> String {
    let stripped = raw.trim().strip_prefix("[主动来电]").unwrap_or(raw).trim();
    stripped
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

pub(super) fn proactive_opening_already_recorded(existing: &str, candidate: &str) -> bool {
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

pub(super) async fn persist_proactive_opening_to_session(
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

pub(super) const VOICE_ASR_SHORT_PROMPT: &str = "Astmora,阿斯莫拉,莫拉,小墨,小柠";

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


pub(super) fn is_pet_local_ui_command(raw: &str) -> bool {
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
pub(super) enum VoiceEmergencyStopScope {
    /// Stop all online controlled devices and pending confirmations.
    All,
    /// Stop the current sticky target device (also stops local when active target is local).
    ActiveTarget,
}

pub(super) fn classify_voice_emergency_stop(raw: &str) -> Option<VoiceEmergencyStopScope> {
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
pub(super) fn classify_voice_confirm_utterance(raw: &str) -> Option<bool> {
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

pub(super) fn build_voice_cross_device_context(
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

pub(super) fn strip_voice_target_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("[→ ") {
        if let Some(idx) = rest.find("] ") {
            return rest[idx + 2..].trim();
        }
    }
    trimmed
}

