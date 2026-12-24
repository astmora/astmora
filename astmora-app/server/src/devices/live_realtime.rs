//! Astmora Live Phase 3 Full-Duplex Realtime Multimodal Brain (`live_realtime`).
//!
//! Bridges bidirectional PCM16 audio + adaptive screen frames to:
//! - Google Gemini Live (`BidiGenerateContent` WebSocket)
//! - OpenAI Realtime (`v1/realtime` WebSocket)
//! - Qwen-Omni-Realtime (DashScope / local OpenAI-compatible realtime WebSocket with video frames)
//! with native Barge-in interruption and 6 live tools (`act`, `find`, `draw`, `say`, `task`, `motor`).

use std::{future::Future, sync::Arc, time::Duration};

use axum::extract::ws::{Message as ClientWsMsg, WebSocket as ClientWebSocket};
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest, http::HeaderValue, Message as UpstreamWsMsg,
};

use crate::{
    devices::{
        control_tool::DeviceControlToolProvider,
        live_control::{execute_live_input, overlay_event_from_params, LiveConfirmBroker},
        live_motor::{
            run_motor_episode, LocalMotorClient, MotorEpisodeRegistry, MotorRunOptions,
        },
        live_vision::{LiveFrameRing, PointerLaneClient},
        super_control::{extract_image_from_capture, find_cached_mark_by_label},
        takeover::DeviceTakeoverArbiter,
        DeviceHub,
    },
    domain::{HUB_AGENT_ID, MAIN_SESSION_ID},
    llm::ApiLlmClient,
    mesh::MeshManager,
    runtime::{Runtime, RuntimeEvent, TurnRequest},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RealtimeVendor {
    GeminiLive,
    OpenAiRealtime,
    QwenOmniRealtime,
}

impl RealtimeVendor {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "gemini" | "gemini-live" | "gemini_live" | "google" => Some(Self::GeminiLive),
            "openai" | "openai-realtime" | "openai_realtime" => Some(Self::OpenAiRealtime),
            "qwen" | "qwen-omni" | "qwen_omni" | "qwen-omni-realtime" | "qwen_omni_realtime" | "dashscope" => {
                Some(Self::QwenOmniRealtime)
            }
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::GeminiLive => "gemini_live",
            Self::OpenAiRealtime => "openai_realtime",
            Self::QwenOmniRealtime => "qwen_omni_realtime",
        }
    }

    pub fn supports_video_stream(&self) -> bool {
        matches!(self, Self::GeminiLive | Self::QwenOmniRealtime)
    }
}

#[derive(Clone, Debug)]
pub struct RealtimeSessionConfig {
    pub vendor: RealtimeVendor,
    pub model: String,
    pub api_key: String,
    pub ws_url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RealtimeDownstreamEvent {
    AudioDelta { audio_b64: String, mime: String },
    TextDelta { text: String },
    Interrupted,
    ToolCall { id: String, name: String, args: Value },
    TurnComplete,
}

pub fn live_tool_declarations() -> Vec<Value> {
    vec![
        json!({
            "name": "act",
            "description": "Execute one or more Astmora Live DSL lines or instant commands on the user's screen (respecting dry_run / background / drive / guide modes).",
            "parameters": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Live DSL line(s), e.g. 'press #3' or 'scroll down'." }
                },
                "required": ["text"]
            }
        }),
        json!({
            "name": "find",
            "description": "Locate a UI target by semantic label or visual description using cached SoM marks or Pointer Lane.",
            "parameters": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Target button, field, or UI description." }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "draw",
            "description": "Draw visual annotations on the transparent screen overlay without touching mouse/keyboard (point, circle, arrow, highlight, clear).",
            "parameters": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["point", "circle", "arrow", "highlight", "clear"] },
                    "x": { "type": "number" },
                    "y": { "type": "number" },
                    "x2": { "type": "number" },
                    "y2": { "type": "number" },
                    "radius": { "type": "number" },
                    "width": { "type": "number" },
                    "height": { "type": "number" },
                    "label": { "type": "string" }
                },
                "required": ["kind"]
            }
        }),
        json!({
            "name": "say",
            "description": "Display a concise live caption/status bubble in the HUD.",
            "parameters": {
                "type": "object",
                "properties": {
                    "text": { "type": "string" }
                },
                "required": ["text"]
            }
        }),
        json!({
            "name": "task",
            "description": "Delegate complex multi-step coding, shell, file, browser CDP, or MCP workflows to the background Astmora Hub Agent without blocking live voice.",
            "parameters": {
                "type": "object",
                "properties": {
                    "goal": { "type": "string", "description": "Full task description for the background Astmora agent." }
                },
                "required": ["goal"]
            }
        }),
        json!({
            "name": "motor",
            "description": "Delegate continuous visual mouse/keyboard control (such as dragging sliders, timelines, canvas strokes, or visual navigation on non-accessible UI) to the local real-time OpenSkydive-9B motor engine.",
            "parameters": {
                "type": "object",
                "properties": {
                    "objective": { "type": "string", "description": "Concise visual-motor goal, e.g. 'Drag the timeline playhead to the middle'." },
                    "hint": { "type": "string", "description": "Optional short spatial or next-step hint." },
                    "max_steps": { "type": "integer", "description": "Maximum 200ms motor chunks (default 20)." },
                    "action_only": { "type": "boolean", "description": "True for fastest reflex mode without reasoning." }
                },
                "required": ["objective"]
            }
        }),
    ]
}

pub fn build_gemini_setup_frame(model: &str, system_prompt: &str, tools: &[Value]) -> Value {
    let qualified_model = if model.starts_with("models/") {
        model.to_owned()
    } else {
        format!("models/{model}")
    };
    json!({
        "setup": {
            "model": qualified_model,
            "generationConfig": {
                "responseModalities": ["AUDIO", "TEXT"],
            },
            "systemInstruction": {
                "parts": [{ "text": system_prompt }]
            },
            "tools": [{
                "functionDeclarations": tools
            }]
        }
    })
}

pub fn build_gemini_audio_chunk(pcm16_b64: &str) -> Value {
    json!({
        "realtimeInput": {
            "mediaChunks": [{
                "mimeType": "audio/pcm;rate=16000",
                "data": pcm16_b64,
            }]
        }
    })
}

pub fn build_gemini_video_chunk(jpeg_b64: &str) -> Value {
    json!({
        "realtimeInput": {
            "mediaChunks": [{
                "mimeType": "image/jpeg",
                "data": jpeg_b64,
            }]
        }
    })
}

pub fn build_gemini_text_turn(text: &str) -> Value {
    json!({
        "clientContent": {
            "turns": [{
                "role": "user",
                "parts": [{ "text": text }]
            }],
            "turnComplete": true
        }
    })
}

pub fn build_gemini_tool_response(call_id: &str, name: &str, result: Value) -> Value {
    json!({
        "toolResponse": {
            "functionResponses": [{
                "id": call_id,
                "name": name,
                "response": result,
            }]
        }
    })
}

pub fn parse_gemini_server_message(raw_json: &str) -> Vec<RealtimeDownstreamEvent> {
    let Ok(val) = serde_json::from_str::<Value>(raw_json) else {
        return Vec::new();
    };
    let mut events = Vec::new();

    if let Some(sc) = val.get("serverContent") {
        if sc.get("interrupted").and_then(Value::as_bool) == Some(true) {
            events.push(RealtimeDownstreamEvent::Interrupted);
        }
        if let Some(parts) = sc
            .get("modelTurn")
            .and_then(|m| m.get("parts"))
            .and_then(Value::as_array)
        {
            for p in parts {
                if let Some(txt) = p.get("text").and_then(Value::as_str) {
                    if !txt.is_empty() {
                        events.push(RealtimeDownstreamEvent::TextDelta {
                            text: txt.to_owned(),
                        });
                    }
                }
                if let Some(inline) = p.get("inlineData") {
                    let mime = inline
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or("audio/pcm")
                        .to_owned();
                    if let Some(data) = inline.get("data").and_then(Value::as_str) {
                        if !data.is_empty() && mime.starts_with("audio/") {
                            events.push(RealtimeDownstreamEvent::AudioDelta {
                                audio_b64: data.to_owned(),
                                mime,
                            });
                        }
                    }
                }
            }
        }
        if sc.get("turnComplete").and_then(Value::as_bool) == Some(true) {
            events.push(RealtimeDownstreamEvent::TurnComplete);
        }
    }

    if let Some(calls) = val
        .get("toolCall")
        .and_then(|t| t.get("functionCalls"))
        .and_then(Value::as_array)
    {
        for call in calls {
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let name = call
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let args = call.get("args").cloned().unwrap_or_else(|| json!({}));
            if !name.is_empty() {
                events.push(RealtimeDownstreamEvent::ToolCall { id, name, args });
            }
        }
    }

    events
}

pub fn build_openai_session_update(system_prompt: &str, tools: &[Value]) -> Value {
    let oa_tools: Vec<Value> = tools
        .iter()
        .map(|t| {
            json!({
                "type": "function",
                "name": t["name"],
                "description": t["description"],
                "parameters": t["parameters"],
            })
        })
        .collect();
    json!({
        "type": "session.update",
        "session": {
            "modalities": ["audio", "text"],
            "instructions": system_prompt,
            "input_audio_format": "pcm16",
            "output_audio_format": "pcm16",
            "turn_detection": {
                "type": "server_vad",
                "silence_duration_ms": 500,
                "interrupt_response": true,
            },
            "tools": oa_tools,
            "tool_choice": "auto",
        }
    })
}

pub fn build_openai_audio_append(pcm16_b64: &str) -> Value {
    json!({
        "type": "input_audio_buffer.append",
        "audio": pcm16_b64,
    })
}

pub fn build_qwen_omni_session_update(system_prompt: &str, tools: &[Value]) -> Value {
    let qwen_tools: Vec<Value> = tools
        .iter()
        .map(|t| {
            json!({
                "type": "function",
                "name": t["name"],
                "description": t["description"],
                "parameters": t["parameters"],
            })
        })
        .collect();
    json!({
        "type": "session.update",
        "session": {
            "modalities": ["text", "audio"],
            "instructions": system_prompt,
            "input_audio_format": "pcm16",
            "output_audio_format": "pcm16",
            "turn_detection": {
                "type": "semantic_vad",
                "silence_duration_ms": 500,
                "interrupt_response": true,
            },
            "tools": qwen_tools,
            "tool_choice": "auto",
        }
    })
}

pub fn build_qwen_omni_video_append(jpeg_b64: &str) -> Value {
    json!({
        "type": "input_image_buffer.append",
        "image": jpeg_b64,
    })
}

pub fn build_openai_text_item(text: &str) -> Vec<Value> {
    vec![
        json!({
            "type": "conversation.item.create",
            "item": {
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": text }]
            }
        }),
        json!({ "type": "response.create" }),
    ]
}

pub fn build_openai_tool_output(call_id: &str, output: Value) -> Vec<Value> {
    vec![
        json!({
            "type": "conversation.item.create",
            "item": {
                "type": "function_call_output",
                "call_id": call_id,
                "output": output.to_string(),
            }
        }),
        json!({ "type": "response.create" }),
    ]
}

pub fn parse_openai_server_message(raw_json: &str) -> Vec<RealtimeDownstreamEvent> {
    let Ok(val) = serde_json::from_str::<Value>(raw_json) else {
        return Vec::new();
    };
    let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "input_audio_buffer.speech_started" => vec![RealtimeDownstreamEvent::Interrupted],
        "response.audio.delta" => val
            .get("delta")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|d| {
                vec![RealtimeDownstreamEvent::AudioDelta {
                    audio_b64: d.to_owned(),
                    mime: "audio/pcm;rate=24000".to_owned(),
                }]
            })
            .unwrap_or_default(),
        "response.audio_transcript.delta" | "response.text.delta" => val
            .get("delta")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|d| vec![RealtimeDownstreamEvent::TextDelta { text: d.to_owned() }])
            .unwrap_or_default(),
        "response.function_call_arguments.done" => {
            let id = val
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let name = val
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let args_str = val.get("arguments").and_then(Value::as_str).unwrap_or("{}");
            let args = serde_json::from_str::<Value>(args_str).unwrap_or_else(|_| json!({}));
            if name.is_empty() {
                Vec::new()
            } else {
                vec![RealtimeDownstreamEvent::ToolCall { id, name, args }]
            }
        }
        "response.done" => vec![RealtimeDownstreamEvent::TurnComplete],
        _ => Vec::new(),
    }
}

pub fn resolve_realtime_config(
    vendor_hint: Option<&str>,
    model_hint: Option<&str>,
    llm: Option<&ApiLlmClient>,
) -> Result<RealtimeSessionConfig, String> {
    let env_vendor = std::env::var("ASTMORA_LIVE_REALTIME_PROVIDER").ok();
    let raw_vendor = vendor_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| env_vendor.as_deref().map(str::trim).filter(|s| !s.is_empty()));

    let mut gemini_key = std::env::var("GEMINI_API_KEY")
        .or_else(|_| std::env::var("GOOGLE_API_KEY"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let mut openai_key = std::env::var("OPENAI_API_KEY")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let mut qwen_key = std::env::var("DASHSCOPE_API_KEY")
        .or_else(|_| std::env::var("QWEN_API_KEY"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    if let Some(client) = llm {
        for p in client.local_providers() {
            if !p.enabled || p.api_key.trim().is_empty() {
                continue;
            }
            let v = p.vendor.to_ascii_lowercase();
            let u = p.base_url.to_ascii_lowercase();
            if gemini_key.is_none() && (v.contains("gemini") || v.contains("google") || u.contains("generativelanguage.googleapis.com")) {
                gemini_key = Some(p.api_key.trim().to_owned());
            } else if qwen_key.is_none()
                && (v.contains("qwen") || v.contains("dashscope") || u.contains("dashscope.aliyuncs.com"))
            {
                qwen_key = Some(p.api_key.trim().to_owned());
            } else if openai_key.is_none() && (v.contains("openai") || u.contains("api.openai.com")) {
                openai_key = Some(p.api_key.trim().to_owned());
            }
        }
    }

    let custom_qwen_url = std::env::var("ASTMORA_QWEN_REALTIME_URL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let vendor = if let Some(rv) = raw_vendor {
        RealtimeVendor::parse(rv).ok_or_else(|| {
            format!("不支持的实时多模态供应商 `{rv}`（可选：gemini_live / openai_realtime / qwen_omni_realtime）")
        })?
    } else if custom_qwen_url.is_some() || qwen_key.is_some() {
        RealtimeVendor::QwenOmniRealtime
    } else if gemini_key.is_some() {
        RealtimeVendor::GeminiLive
    } else if openai_key.is_some() {
        RealtimeVendor::OpenAiRealtime
    } else {
        return Err("未检测到 DASHSCOPE_API_KEY / GEMINI_API_KEY / OPENAI_API_KEY（可在环境变量或工作台凭证中添加）".to_owned());
    };

    match vendor {
        RealtimeVendor::GeminiLive => {
            let api_key = gemini_key.ok_or_else(|| {
                "Gemini Live 缺少 GEMINI_API_KEY（或未配置 Google 提供商凭证）".to_owned()
            })?;
            let model = model_hint
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("gemini-2.5-flash-native-audio-preview-12-2025")
                .to_owned();
            let ws_url = format!(
                "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key={api_key}"
            );
            Ok(RealtimeSessionConfig {
                vendor,
                model,
                api_key,
                ws_url,
            })
        }
        RealtimeVendor::OpenAiRealtime => {
            let api_key = openai_key.ok_or_else(|| {
                "OpenAI Realtime 缺少 OPENAI_API_KEY（或未配置 OpenAI 提供商凭证）".to_owned()
            })?;
            let model = model_hint
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("gpt-4o-realtime-preview")
                .to_owned();
            let ws_url = format!("wss://api.openai.com/v1/realtime?model={model}");
            Ok(RealtimeSessionConfig {
                vendor,
                model,
                api_key,
                ws_url,
            })
        }
        RealtimeVendor::QwenOmniRealtime => {
            let model = model_hint
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("qwen3.8-omni-flash-realtime")
                .to_owned();
            let (api_key, ws_url) = if let Some(url) = custom_qwen_url {
                (qwen_key.unwrap_or_default(), url)
            } else {
                let key = qwen_key.ok_or_else(|| {
                    "Qwen-Omni-Realtime 缺少 DASHSCOPE_API_KEY（或设置 ASTMORA_QWEN_REALTIME_URL 指向本地实时服务）".to_owned()
                })?;
                (
                    key,
                    format!("wss://dashscope.aliyuncs.com/api-ws/v1/realtime?model={model}"),
                )
            };
            Ok(RealtimeSessionConfig {
                vendor,
                model,
                api_key,
                ws_url,
            })
        }
    }
}

/// Dispatches one of the 5 Live tools (`act`, `find`, `draw`, `say`, `task`).
#[allow(clippy::too_many_arguments)]
pub async fn dispatch_realtime_tool_call<F, Fut>(
    name: &str,
    args: &Value,
    device_id: &str,
    is_phone: bool,
    display_id: i32,
    runtime: Option<Runtime>,
    progress_tx: Option<mpsc::UnboundedSender<Value>>,
    invoke_raw: F,
) -> Result<Value, String>
where
    F: FnMut(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    match name.trim() {
        "act" => {
            let text = args
                .get("text")
                .or_else(|| args.get("command"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`act` 工具缺少 text 参数".to_owned())?;
            execute_live_input(device_id, is_phone, display_id, text, None, true, invoke_raw).await
        }
        "find" => {
            let query = args
                .get("query")
                .or_else(|| args.get("target"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`find` 工具缺少 query 参数".to_owned())?;
            if let Some(mark) = find_cached_mark_by_label(device_id, display_id, query) {
                return Ok(json!({
                    "ok": true,
                    "source": "som_cache",
                    "mark": mark,
                }));
            }
            if let (Some(ptr), Some(frame)) = (
                PointerLaneClient::from_env(),
                LiveFrameRing::global().latest_fresh_frame(
                    device_id,
                    display_id,
                    Duration::from_secs(10),
                ),
            ) {
                let hit = ptr
                    .locate(query, &frame.jpeg_b64, frame.width, frame.height)
                    .await?;
                return Ok(json!({
                    "ok": true,
                    "source": "pointer_lane",
                    "hit": hit,
                }));
            }
            Ok(json!({
                "ok": false,
                "error": format!("未找到匹配「{query}」的缓存控件"),
            }))
        }
        "draw" => {
            let ev = overlay_event_from_params(device_id, args, false)?;
            DeviceTakeoverArbiter::global().emit_overlay(ev.clone());
            Ok(json!({
                "ok": true,
                "overlay": ev,
            }))
        }
        "say" => {
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if let Some(ref tx) = progress_tx {
                let _ = tx.send(json!({
                    "type": "live_say",
                    "text": text,
                }));
            }
            Ok(json!({ "ok": true, "say": text }))
        }
        "task" => {
            let goal = args
                .get("goal")
                .or_else(|| args.get("text"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`task` 工具缺少 goal 参数".to_owned())?
                .to_owned();
            let Some(rt) = runtime else {
                return Err("当前上下文未绑定后台智能体运行时".to_owned());
            };
            let task_id = format!("task-{}", uuid::Uuid::new_v4().simple());
            if let Some(ref tx) = progress_tx {
                let _ = tx.send(json!({
                    "type": "live_task_started",
                    "task_id": task_id,
                    "goal": goal,
                }));
            }
            let tx_clone = progress_tx.clone();
            let tid_clone = task_id.clone();
            tokio::spawn(async move {
                let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RuntimeEvent>();
                let req = TurnRequest {
                    agent_id: HUB_AGENT_ID.to_owned(),
                    session_id: MAIN_SESSION_ID.to_owned(),
                    message: format!("[Astmora Live 后台委派任务] {goal}"),
                    images: Vec::new(),
                    model_override: None,
                };
                let handle = tokio::spawn(async move { rt.run_turn(req, Some(ev_tx)).await });
                let mut reply = String::new();
                while let Some(ev) = ev_rx.recv().await {
                    if let RuntimeEvent::ContentDelta { delta, .. } = ev {
                        reply.push_str(&delta);
                    }
                }
                let ok = handle.await.ok().is_some_and(|r| r.is_ok());
                if let Some(tx) = tx_clone {
                    let preview: String = reply.trim().chars().take(220).collect();
                    let _ = tx.send(json!({
                        "type": "live_task_done",
                        "task_id": tid_clone,
                        "ok": ok,
                        "summary": preview,
                    }));
                }
            });
            Ok(json!({
                "ok": true,
                "delegated": true,
                "task_id": task_id,
            }))
        }
        "motor" => {
            let objective = args
                .get("objective")
                .or_else(|| args.get("goal"))
                .or_else(|| args.get("text"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`motor` 工具缺少 objective 参数".to_owned())?
                .to_owned();
            let opts = MotorRunOptions {
                objective: objective.clone(),
                hint: args
                    .get("hint")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                display: None,
                display_id,
                max_steps: args
                    .get("max_steps")
                    .and_then(Value::as_u64)
                    .map(|v| (v as usize).clamp(1, 60))
                    .unwrap_or(20),
                max_seconds: 25,
                action_only: args
                    .get("action_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                slice_ms: 33,
                draw_cursor: true,
                fovea_zoom: true,
                pointer_x: None,
                pointer_y: None,
            };
            let client = LocalMotorClient::from_env();
            let report = run_motor_episode(&client, device_id, opts, None, invoke_raw).await?;
            if let Some(ref tx) = progress_tx {
                let _ = tx.send(json!({
                    "type": "live_motor_done",
                    "episode_id": report.episode_id,
                    "reason": report.reason,
                    "steps": report.steps,
                    "median_infer_ms": report.median_infer_ms,
                }));
            }
            serde_json::to_value(report).map_err(|e| e.to_string())
        }
        other => Err(format!("未知 Live 工具 `{other}`")),
    }
}

fn realtime_system_prompt(device_id: &str) -> String {
    let mode = DeviceTakeoverArbiter::global()
        .snapshot(device_id)
        .control_mode;
    format!(
        "你是 Astmora Live 全双工实时音视频桌面伴侣。\n\
         当前设备模式：`{}`。\n\
         - 用户可随时语音打断你，保持回答极简口语化。\n\
         - 当需要观察/查找按钮用 `find`；需要屏幕画框箭头教学用 `draw`；\n\
         - 需要短平快操作（点按/输入/滚屏）用 `act`（若在 guide 模式禁止调用 `act`，改用 `draw`+`say`）；\n\
         - 遇到多步骤编码、终端、文件批处理或长流程，立即调用 `task` 委派后台智能体并行执行。",
        mode.as_str()
    )
}

/// Bridges a client WebSocket (`/api/live-control/realtime/ws`) to Gemini Live or OpenAI Realtime.
#[allow(clippy::too_many_arguments)]
pub async fn run_realtime_bridge(
    socket: ClientWebSocket,
    devices: DeviceHub,
    mesh: Option<MeshManager>,
    runtime: Runtime,
    llm: Arc<ApiLlmClient>,
    device_id: String,
    is_phone: bool,
    display_id: i32,
    vendor_hint: Option<String>,
    model_hint: Option<String>,
) {
    let (mut cli_tx, mut cli_rx) = socket.split();
    let cfg = match resolve_realtime_config(
        vendor_hint.as_deref(),
        model_hint.as_deref(),
        Some(llm.as_ref()),
    ) {
        Ok(c) => c,
        Err(err) => {
            let _ = cli_tx
                .send(ClientWsMsg::Text(
                    json!({ "type": "realtime_error", "error": err })
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
    };

    let mut req = match cfg.ws_url.clone().into_client_request() {
        Ok(r) => r,
        Err(err) => {
            let _ = cli_tx
                .send(ClientWsMsg::Text(
                    json!({ "type": "realtime_error", "error": format!("构造实时连接失败: {err}") })
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
    };
    if cfg.vendor == RealtimeVendor::OpenAiRealtime {
        if let Ok(auth_v) = HeaderValue::from_str(&format!("Bearer {}", cfg.api_key)) {
            req.headers_mut().insert("Authorization", auth_v);
        }
        req.headers_mut()
            .insert("OpenAI-Beta", HeaderValue::from_static("realtime=v1"));
    } else if cfg.vendor == RealtimeVendor::QwenOmniRealtime && !cfg.api_key.is_empty() {
        if let Ok(auth_v) = HeaderValue::from_str(&format!("Bearer {}", cfg.api_key)) {
            req.headers_mut().insert("Authorization", auth_v);
        }
    }

    let up_stream = match tokio::time::timeout(
        Duration::from_secs(10),
        tokio_tungstenite::connect_async(req),
    )
    .await
    {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(err)) => {
            let _ = cli_tx
                .send(ClientWsMsg::Text(
                    json!({ "type": "realtime_error", "error": format!("连接实时服务失败: {err}") })
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
        Err(_) => {
            let _ = cli_tx
                .send(ClientWsMsg::Text(
                    json!({ "type": "realtime_error", "error": "连接实时服务超时" })
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
    };

    let (mut up_tx, mut up_rx) = up_stream.split();
    let tools = live_tool_declarations();
    let sys_prompt = realtime_system_prompt(&device_id);
    let init_frame = match cfg.vendor {
        RealtimeVendor::GeminiLive => build_gemini_setup_frame(&cfg.model, &sys_prompt, &tools),
        RealtimeVendor::OpenAiRealtime => build_openai_session_update(&sys_prompt, &tools),
        RealtimeVendor::QwenOmniRealtime => build_qwen_omni_session_update(&sys_prompt, &tools),
    };
    if up_tx
        .send(UpstreamWsMsg::Text(init_frame.to_string().into()))
        .await
        .is_err()
    {
        return;
    }

    let (cli_out_tx, mut cli_out_rx) = mpsc::unbounded_channel::<Value>();
    let (up_out_tx, mut up_out_rx) = mpsc::unbounded_channel::<UpstreamWsMsg>();
    let (_cancel_tx, cancel_rx) = watch::channel(false);

    let _ = cli_out_tx.send(json!({
        "type": "realtime_ready",
        "vendor": cfg.vendor.as_str(),
        "model": cfg.model,
        "device_id": device_id,
    }));

    let cli_writer = tokio::spawn(async move {
        while let Some(v) = cli_out_rx.recv().await {
            if cli_tx
                .send(ClientWsMsg::Text(v.to_string().into()))
                .await
                .is_err()
            {
                break;
            }
        }
    });

    let up_writer = tokio::spawn(async move {
        while let Some(m) = up_out_rx.recv().await {
            if up_tx.send(m).await.is_err() {
                break;
            }
        }
    });

    // Active adaptive screen feeder: keeps LiveFrameRing continuously fresh during a live
    // video-capable realtime session (idle ~1000ms, Action-Burst ~250ms right after actions).
    let (feeder_stop_tx, mut feeder_stop_rx) = watch::channel(false);
    let active_feeder = if cfg.vendor.supports_video_stream() {
        let dev_f = device_id.clone();
        let devices_f = devices.clone();
        let mesh_f = mesh.clone();
        Some(tokio::spawn(async move {
            let provider = DeviceControlToolProvider::new(devices_f, mesh_f);
            loop {
                let burst = LiveFrameRing::global().is_in_action_burst(&dev_f, display_id);
                let interval = if burst {
                    Duration::from_millis(250)
                } else {
                    Duration::from_millis(1000)
                };
                tokio::select! {
                    _ = feeder_stop_rx.changed() => {
                        if *feeder_stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = tokio::time::sleep(interval) => {
                        // Skip redundant RPC capture if another live stream already fed a fresher frame.
                        let stale_limit = if burst {
                            Duration::from_millis(200)
                        } else {
                            Duration::from_millis(850)
                        };
                        if LiveFrameRing::global()
                            .latest_fresh_frame(&dev_f, display_id, stale_limit)
                            .is_some()
                        {
                            continue;
                        }
                        let mut cap_params = json!({
                            "max_edge": 1280,
                            "quality": 76,
                        });
                        if display_id > 0 {
                            cap_params["display_id"] = json!(display_id);
                            cap_params["displayId"] = json!(display_id);
                        }
                        if let Ok(cap_val) = provider
                            .invoke_rpc_for_device_id(&dev_f, "screen.capture", cap_params, Some(5_000))
                            .await
                        {
                            if let Ok((raw_bytes, _, _)) = extract_image_from_capture(&cap_val) {
                                let min_diff = if burst { 0.4 } else { 1.2 };
                                let _ = LiveFrameRing::global().ingest_frame_bytes(
                                    &dev_f,
                                    display_id,
                                    &raw_bytes,
                                    min_diff,
                                    None,
                                    None,
                                    1280,
                                    76,
                                );
                            }
                        }
                    }
                }
            }
        }))
    } else {
        None
    };

    // Event-driven frame subscriber pushes newly arrived frames immediately to video-capable brains.
    let mut frame_rx = LiveFrameRing::global().subscribe();
    let mut last_sent_seq = 0u64;
    let mut frame_tick = tokio::time::interval(Duration::from_millis(800));
    frame_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            biased;
            notice = frame_rx.recv(), if cfg.vendor.supports_video_stream() => {
                if let Ok(n) = notice {
                    if n.device_id == device_id && n.display_id == display_id && n.seq > last_sent_seq {
                        if let Some(frame) = LiveFrameRing::global().latest_fresh_frame(&device_id, display_id, Duration::from_secs(5)) {
                            if frame.seq > last_sent_seq {
                                last_sent_seq = frame.seq;
                                let chunk = match cfg.vendor {
                                    RealtimeVendor::GeminiLive => build_gemini_video_chunk(&frame.jpeg_b64),
                                    RealtimeVendor::QwenOmniRealtime => build_qwen_omni_video_append(&frame.jpeg_b64),
                                    RealtimeVendor::OpenAiRealtime => continue,
                                };
                                let _ = up_out_tx.send(UpstreamWsMsg::Text(chunk.to_string().into()));
                            }
                        }
                    }
                }
            }
            _ = frame_tick.tick(), if cfg.vendor.supports_video_stream() => {
                if let Some(frame) = LiveFrameRing::global().latest_fresh_frame(&device_id, display_id, Duration::from_secs(5)) {
                    if frame.seq > last_sent_seq {
                        last_sent_seq = frame.seq;
                        let chunk = match cfg.vendor {
                            RealtimeVendor::GeminiLive => build_gemini_video_chunk(&frame.jpeg_b64),
                            RealtimeVendor::QwenOmniRealtime => build_qwen_omni_video_append(&frame.jpeg_b64),
                            RealtimeVendor::OpenAiRealtime => continue,
                        };
                        let _ = up_out_tx.send(UpstreamWsMsg::Text(chunk.to_string().into()));
                    }
                }
            }
            up_msg = up_rx.next() => {
                match up_msg {
                    Some(Ok(UpstreamWsMsg::Text(txt))) => {
                        let events = match cfg.vendor {
                            RealtimeVendor::GeminiLive => parse_gemini_server_message(&txt),
                            RealtimeVendor::OpenAiRealtime | RealtimeVendor::QwenOmniRealtime => {
                                parse_openai_server_message(&txt)
                            }
                        };
                        for ev in events {
                            match ev {
                                RealtimeDownstreamEvent::AudioDelta { audio_b64, mime } => {
                                    let _ = cli_out_tx.send(json!({
                                        "type": "audio_delta",
                                        "audio_b64": audio_b64,
                                        "mime": mime,
                                    }));
                                }
                                RealtimeDownstreamEvent::TextDelta { text } => {
                                    let _ = cli_out_tx.send(json!({
                                        "type": "text_delta",
                                        "text": text,
                                    }));
                                }
                                RealtimeDownstreamEvent::Interrupted => {
                                    MotorEpisodeRegistry::global().stop_device(&device_id);
                                    let _ = cli_out_tx.send(json!({ "type": "interrupted" }));
                                }
                                RealtimeDownstreamEvent::TurnComplete => {
                                    let _ = cli_out_tx.send(json!({ "type": "turn_complete" }));
                                }
                                RealtimeDownstreamEvent::ToolCall { id, name, args } => {
                                    let _ = cli_out_tx.send(json!({
                                        "type": "tool_call",
                                        "id": id,
                                        "name": name,
                                        "args": args,
                                    }));
                                    let devices_c = devices.clone();
                                    let mesh_c = mesh.clone();
                                    let rt_c = runtime.clone();
                                    let cli_tx_c = cli_out_tx.clone();
                                    let up_tx_c = up_out_tx.clone();
                                    let dev_c = device_id.clone();
                                    let vendor = cfg.vendor;
                                    tokio::spawn(async move {
                                        let provider = DeviceControlToolProvider::new(devices_c, mesh_c);
                                        let res = dispatch_realtime_tool_call(
                                            &name,
                                            &args,
                                            &dev_c,
                                            is_phone,
                                            display_id,
                                            Some(rt_c),
                                            Some(cli_tx_c.clone()),
                                            |sub_act, sub_params| {
                                                let p_ref = &provider;
                                                let d_ref = &dev_c;
                                                async move {
                                                    p_ref.invoke_rpc_for_device_id(d_ref, &sub_act, sub_params, None).await
                                                }
                                            },
                                        ).await;
                                        let payload = match res {
                                            Ok(v) => v,
                                            Err(err) => json!({ "ok": false, "error": err }),
                                        };
                                        let _ = cli_tx_c.send(json!({
                                            "type": "tool_result",
                                            "id": id,
                                            "name": name,
                                            "result": payload,
                                        }));
                                        match vendor {
                                            RealtimeVendor::GeminiLive => {
                                                let frame = build_gemini_tool_response(&id, &name, payload);
                                                let _ = up_tx_c.send(UpstreamWsMsg::Text(frame.to_string().into()));
                                            }
                                            RealtimeVendor::OpenAiRealtime
                                            | RealtimeVendor::QwenOmniRealtime => {
                                                for frame in build_openai_tool_output(&id, payload) {
                                                    let _ = up_tx_c.send(UpstreamWsMsg::Text(frame.to_string().into()));
                                                }
                                            }
                                        }
                                    });
                                }
                            }
                        }
                    }
                    Some(Ok(UpstreamWsMsg::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            cli_msg = cli_rx.next() => {
                match cli_msg {
                    Some(Ok(ClientWsMsg::Text(raw))) => {
                        if *cancel_rx.borrow() {
                            break;
                        }
                        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
                            continue;
                        };
                        match val.get("type").and_then(Value::as_str).unwrap_or("") {
                            "audio_chunk" => {
                                if let Some(b64) = val.get("audio_b64").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                    let frame = match cfg.vendor {
                                        RealtimeVendor::GeminiLive => build_gemini_audio_chunk(b64),
                                        RealtimeVendor::OpenAiRealtime
                                        | RealtimeVendor::QwenOmniRealtime => build_openai_audio_append(b64),
                                    };
                                    let _ = up_out_tx.send(UpstreamWsMsg::Text(frame.to_string().into()));
                                }
                            }
                            "frame" => {
                                if cfg.vendor.supports_video_stream() {
                                    if let Some(b64) = val.get("image_b64").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                        let frame = match cfg.vendor {
                                            RealtimeVendor::GeminiLive => build_gemini_video_chunk(b64),
                                            RealtimeVendor::QwenOmniRealtime => build_qwen_omni_video_append(b64),
                                            RealtimeVendor::OpenAiRealtime => continue,
                                        };
                                        let _ = up_out_tx.send(UpstreamWsMsg::Text(frame.to_string().into()));
                                    }
                                }
                            }
                            "text" => {
                                if let Some(txt) = val.get("text").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                                    match cfg.vendor {
                                        RealtimeVendor::GeminiLive => {
                                            let frame = build_gemini_text_turn(txt);
                                            let _ = up_out_tx.send(UpstreamWsMsg::Text(frame.to_string().into()));
                                        }
                                        RealtimeVendor::OpenAiRealtime
                                        | RealtimeVendor::QwenOmniRealtime => {
                                            for frame in build_openai_text_item(txt) {
                                                let _ = up_out_tx.send(UpstreamWsMsg::Text(frame.to_string().into()));
                                            }
                                        }
                                    }
                                }
                            }
                            "emergency_stop" => {
                                MotorEpisodeRegistry::global().stop_device(&device_id);
                                LiveConfirmBroker::global().cancel_all(Some(&device_id), "Realtime 急停");
                                let _ = DeviceTakeoverArbiter::global().emergency_stop(Some(&device_id), Some("Realtime 急停".to_owned()));
                                break;
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(ClientWsMsg::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }

    let _ = feeder_stop_tx.send(true);
    if let Some(h) = active_feeder {
        h.abort();
    }
    cli_writer.abort();
    up_writer.abort();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::takeover::ControlMode;

    #[test]
    fn gemini_live_framing_barge_in_and_tool_calls_parse_cleanly() {
        let tools = live_tool_declarations();
        assert_eq!(tools.len(), 6);
        assert!(tools.iter().any(|t| t["name"] == "motor"));
        let qwen_upd = build_qwen_omni_session_update("sys", &tools);
        assert_eq!(qwen_upd["session"]["turn_detection"]["type"], "semantic_vad");
        let qwen_img = build_qwen_omni_video_append("CCCC");
        assert_eq!(qwen_img["type"], "input_image_buffer.append");
        assert_eq!(RealtimeVendor::parse("qwen_omni_realtime"), Some(RealtimeVendor::QwenOmniRealtime));
        let setup = build_gemini_setup_frame("gemini-2.5-flash", "sys", &tools);
        assert_eq!(setup["setup"]["model"], "models/gemini-2.5-flash");
        assert_eq!(
            setup["setup"]["generationConfig"]["responseModalities"],
            json!(["AUDIO", "TEXT"])
        );

        let audio = build_gemini_audio_chunk("AAAA");
        assert_eq!(
            audio["realtimeInput"]["mediaChunks"][0]["mimeType"],
            "audio/pcm;rate=16000"
        );

        let video = build_gemini_video_chunk("BBBB");
        assert_eq!(
            video["realtimeInput"]["mediaChunks"][0]["mimeType"],
            "image/jpeg"
        );

        let barge_in = parse_gemini_server_message(
            &json!({ "serverContent": { "interrupted": true } }).to_string(),
        );
        assert_eq!(barge_in, vec![RealtimeDownstreamEvent::Interrupted]);

        let tool_and_audio = parse_gemini_server_message(
            &json!({
                "serverContent": {
                    "modelTurn": {
                        "parts": [
                            { "text": "好的" },
                            { "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": "U0ND" } }
                        ]
                    },
                    "turnComplete": true
                },
                "toolCall": {
                    "functionCalls": [
                        { "id": "call-1", "name": "draw", "args": { "kind": "point", "x": 100, "y": 200, "label": "这里" } }
                    ]
                }
            })
            .to_string(),
        );
        assert!(tool_and_audio.contains(&RealtimeDownstreamEvent::TextDelta {
            text: "好的".to_owned()
        }));
        assert!(tool_and_audio.contains(&RealtimeDownstreamEvent::AudioDelta {
            audio_b64: "U0ND".to_owned(),
            mime: "audio/pcm;rate=24000".to_owned()
        }));
        assert!(tool_and_audio.contains(&RealtimeDownstreamEvent::ToolCall {
            id: "call-1".to_owned(),
            name: "draw".to_owned(),
            args: json!({ "kind": "point", "x": 100, "y": 200, "label": "这里" })
        }));
        assert!(tool_and_audio.contains(&RealtimeDownstreamEvent::TurnComplete));

        let resp = build_gemini_tool_response("call-1", "draw", json!({ "ok": true }));
        assert_eq!(
            resp["toolResponse"]["functionResponses"][0]["id"],
            "call-1"
        );
    }

    #[test]
    fn openai_realtime_framing_barge_in_and_tool_outputs_parse_cleanly() {
        let tools = live_tool_declarations();
        let upd = build_openai_session_update("sys", &tools);
        assert_eq!(upd["type"], "session.update");
        assert_eq!(upd["session"]["input_audio_format"], "pcm16");

        let barge = parse_openai_server_message(
            &json!({ "type": "input_audio_buffer.speech_started" }).to_string(),
        );
        assert_eq!(barge, vec![RealtimeDownstreamEvent::Interrupted]);

        let call = parse_openai_server_message(
            &json!({
                "type": "response.function_call_arguments.done",
                "call_id": "fc_9",
                "name": "act",
                "arguments": "{\"text\":\"scroll down\"}"
            })
            .to_string(),
        );
        assert_eq!(
            call,
            vec![RealtimeDownstreamEvent::ToolCall {
                id: "fc_9".to_owned(),
                name: "act".to_owned(),
                args: json!({ "text": "scroll down" })
            }]
        );

        let frames = build_openai_tool_output("fc_9", json!({ "ok": true }));
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0]["item"]["call_id"], "fc_9");
        assert_eq!(frames[1]["type"], "response.create");
    }

    #[tokio::test]
    async fn realtime_tool_dispatcher_respects_guide_and_emits_overlays() {
        let dev = "rt-tool-dev";
        DeviceTakeoverArbiter::global().set_control_mode(dev, ControlMode::Guide);

        let (tx, mut rx) = mpsc::unbounded_channel();
        let draw_res = dispatch_realtime_tool_call(
            "draw",
            &json!({ "kind": "circle", "x": 300, "y": 200, "radius": 28, "label": "点这里" }),
            dev,
            false,
            0,
            None,
            Some(tx.clone()),
            |_a, _p| async { Ok(json!({ "ok": true })) },
        )
        .await
        .unwrap();
        assert_eq!(draw_res["ok"], true);
        assert_eq!(draw_res["overlay"]["kind"], "circle");

        let say_res = dispatch_realtime_tool_call(
            "say",
            &json!({ "text": "请看右上角" }),
            dev,
            false,
            0,
            None,
            Some(tx),
            |_a, _p| async { Ok(json!({ "ok": true })) },
        )
        .await
        .unwrap();
        assert_eq!(say_res["say"], "请看右上角");
        let ev = rx.recv().await.unwrap();
        assert_eq!(ev["type"], "live_say");

        let act_err = dispatch_realtime_tool_call(
            "act",
            &json!({ "text": "click 100 100" }),
            dev,
            false,
            0,
            None,
            None,
            |_a, _p| async { Ok(json!({ "ok": true })) },
        )
        .await
        .unwrap_err();
        assert!(act_err.contains("引导模式"));

        DeviceTakeoverArbiter::global().set_control_mode(dev, ControlMode::Drive);
    }
}
