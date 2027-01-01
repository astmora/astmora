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
    pub(super) async fn handle_client_frame(&mut self, client_frame: Option<Result<AxumWsMsg, axum::Error>>) -> bool {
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
        let mut asr_gen_counter = self.asr_gen_counter;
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
                    break 'arm;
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
                            break 'arm;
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
                    Err(_) => break 'arm,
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
                            break 'arm;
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
                            break 'arm;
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
                            break 'arm;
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
                            break 'arm;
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
                                    break 'arm;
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
                keep_going = false;
            }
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
