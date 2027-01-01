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

pub(super) async fn run_tts_worker(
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

pub(super) async fn wait_until_generation_changes(gen_rx: &mut watch::Receiver<u64>, expected: u64) {
    loop {
        if *gen_rx.borrow() != expected {
            return;
        }
        if gen_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

