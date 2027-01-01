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

/// Bridges `/api/voice/session?continuous=true` (Android launcher minus-one screen & mobile/web
/// continuous voice calls) directly to the local `llama.cpp-omni` (`MiniCPM-o 4.5`) full-duplex
/// WebSocket without requiring the legacy ASR -> LLM -> TTS cascade.
pub(super) async fn handle_omni_voice_session(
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

