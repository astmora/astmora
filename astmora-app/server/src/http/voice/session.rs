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

pub(super) struct VoiceSessionLoop {
    pub(super) state: AppState,
    pub(super) mesh: Option<MeshManager>,
    pub(super) out_tx: mpsc::UnboundedSender<OutboundWs>,
    pub(super) prefer_http_asr: bool,
    pub(super) use_omni_asr: bool,
    pub(super) client_has_aec: bool,
    pub(super) device_focus: Arc<StdMutex<VoiceDeviceFocus>>,
    pub(super) echo_guard: Arc<StdMutex<VoiceEchoGuard>>,
    pub(super) cfg: Arc<Mutex<VoiceRuntimeConfig>>,
    pub(super) active_turn_gen: Arc<AtomicU64>,
    pub(super) gen_tx: watch::Sender<u64>,
    pub(super) tts_tx: mpsc::UnboundedSender<TtsJob>,
    pub(super) internal_tx: mpsc::UnboundedSender<InternalEvent>,
    pub(super) pending_confirms: Vec<ConfirmRequest>,
    pub(super) asr_gen_counter: u64,
    pub(super) active_asr: Option<ActiveAsrHandle>,
    pub(super) active_turn_task: Option<tokio::task::JoinHandle<()>>,
    pub(super) session_had_user_turn: bool,
    pub(super) has_proactive_opening: bool,
    pub(super) last_was_bare_wake: bool,
    pub(super) asr_was_echo_gated: bool,
}

pub(super) async fn handle_voice_session(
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
    let pending_confirms: Vec<ConfirmRequest> = {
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

    let asr_gen_counter: u64 = 0;
    let active_asr: Option<ActiveAsrHandle> = None;
    let active_turn_task: Option<tokio::task::JoinHandle<()>> = None;
    let session_had_user_turn = false;
    let mut has_proactive_opening = false;
    let mut last_was_bare_wake = false;
    let asr_was_echo_gated = false;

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

    let mut sess = VoiceSessionLoop {
        state,
        mesh,
        out_tx,
        prefer_http_asr,
        use_omni_asr,
        client_has_aec,
        device_focus,
        echo_guard,
        cfg,
        active_turn_gen,
        gen_tx,
        tts_tx,
        internal_tx,
        pending_confirms,
        asr_gen_counter,
        active_asr,
        active_turn_task,
        session_had_user_turn,
        has_proactive_opening,
        last_was_bare_wake,
        asr_was_echo_gated,
    };

    loop {
        tokio::select! {
            client_frame = ws_rx.next() => {
                if !sess.handle_client_frame(client_frame).await {
                    break;
                }
            }
            ev = internal_rx.recv() => {
                if !sess.handle_internal_event(ev).await {
                    break;
                }
            }
            req_ev = confirm_req_rx.recv() => {
                if let Ok(req) = req_ev {
                    let matched = sess.device_focus
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .tracks_device(&req.device_id);
                    if matched {
                        sess.pending_confirms.retain(|c| c.confirm_id != req.confirm_id);
                        sess.pending_confirms.push(req.clone());
                        if sess.pending_confirms.len() > 16 {
                            sess.pending_confirms.remove(0);
                        }
                        send_json(&sess.out_tx, json!({
                            "type": "confirm_requested",
                            "confirm": req,
                        }));
                    }
                }
            }
            res_ev = confirm_res_rx.recv() => {
                if let Ok(ev) = res_ev {
                    let had_pending = sess.pending_confirms.iter().any(|c| c.confirm_id == ev.confirm_id);
                    sess.pending_confirms.retain(|c| c.confirm_id != ev.confirm_id);
                    let matched = had_pending
                        || sess.device_focus
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .tracks_device(&ev.device_id);
                    if matched {
                        send_json(&sess.out_tx, json!({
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
    let final_gen = sess.active_turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = sess.gen_tx.send(final_gen);
    if let Some(asr) = sess.active_asr.take() {
        asr.cancel();
    }
    if let Some(handle) = sess.active_turn_task.take() {
        handle.abort();
    }
    drop(sess.tts_tx);
    tts_worker.abort();
    drop(sess.out_tx);
    writer_task.abort();
}


