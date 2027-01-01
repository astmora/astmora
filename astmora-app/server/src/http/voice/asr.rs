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

pub(super) const HTTP_ASR_MAX_PCM_BYTES: usize = 16_000 * 2 * 120; // 120s @ 16kHz mono PCM16

pub(super) fn open_http_asr_handle(
    asr_cfg: crate::http::audio::AsrConfig,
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

pub(super) fn open_omni_asr_handle(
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

pub(super) async fn open_upstream_asr(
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

