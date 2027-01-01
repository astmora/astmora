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

pub(super) fn emit_instant_voice_reply(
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


/// Enqueues an already-complete reply string for TTS.
/// Short/medium replies (<= 110 chars without code blocks) are synthesized in ONE single
/// upstream TTS call so prosody stays 100% consistent without any mid-reply tone shift.
pub(super) fn enqueue_complete_voice_text(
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

pub(super) fn emit_chunked_voice_reply(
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
pub(super) async fn run_unified_voice_turn(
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

        let (primary, _) = crate::http::live_control::resolve_device_aliases(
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


#[allow(clippy::too_many_arguments)]
pub(super) async fn run_hub_voice_turn(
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
            || crate::http::classify_hub_front_desk_route(&spoken_text, !images.is_empty())
                == crate::http::HubChatRoute::SingleBrainP0);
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
            crate::http::mirror_single_brain_exchange_to_tab(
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
                crate::http::spawn_live_branch_squash_merge(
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

