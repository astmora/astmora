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
use super::session::VoiceSessionLoop;

impl VoiceSessionLoop {
    pub(super) async fn handle_internal_event(&mut self, ev: Option<InternalEvent>) -> bool {
        let state = &self.state;
        let mesh = &self.mesh;
        let out_tx = &self.out_tx;
        let prefer_http_asr = self.prefer_http_asr;
        let use_omni_asr = self.use_omni_asr;
        let client_has_aec = self.client_has_aec;
        let device_focus = &self.device_focus;
        let echo_guard = &self.echo_guard;
        let cfg = &self.cfg;
        let active_turn_gen = &self.active_turn_gen;
        let gen_tx = &self.gen_tx;
        let tts_tx = &self.tts_tx;
        let internal_tx = &self.internal_tx;
        let pending_confirms = &mut self.pending_confirms;
        let asr_gen_counter = self.asr_gen_counter;
        let mut active_asr = self.active_asr.take();
        let mut active_turn_task = self.active_turn_task.take();
        let mut session_had_user_turn = self.session_had_user_turn;
        let has_proactive_opening = self.has_proactive_opening;
        let mut last_was_bare_wake = self.last_was_bare_wake;
        let mut asr_was_echo_gated = self.asr_was_echo_gated;
        let _ = (
            state, mesh, out_tx, prefer_http_asr, use_omni_asr, client_has_aec, device_focus,
            echo_guard, cfg, active_turn_gen, gen_tx, tts_tx, internal_tx, &pending_confirms,
            asr_gen_counter, &active_asr, &active_turn_task, session_had_user_turn,
            has_proactive_opening, last_was_bare_wake, asr_was_echo_gated,
        );
        let mut keep_going = true;
        'arm: {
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
                    break 'arm;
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
                    break 'arm;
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
                    break 'arm;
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
                            break 'arm;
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
                            break 'arm;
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
                            break 'arm;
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
                    break 'arm;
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
                    break 'arm;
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
                    break 'arm;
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
                    break 'arm;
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
                    break 'arm;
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
            None => { keep_going = false; }
        }

        }

        self.asr_gen_counter = asr_gen_counter;
        self.active_asr = active_asr;
        self.active_turn_task = active_turn_task;
        self.session_had_user_turn = session_had_user_turn;
        self.has_proactive_opening = has_proactive_opening;
        self.last_was_bare_wake = last_was_bare_wake;
        self.asr_was_echo_gated = asr_was_echo_gated;
        keep_going
    }
}
