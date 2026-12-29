use std::{net::IpAddr, process::Stdio, sync::OnceLock, time::{Duration, Instant}};

use axum::{
    body::Body,
    extract::{
        ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade},
        FromRequest, Multipart, Path, Query, Request, State,
    },
    http::{
        header::{HeaderName, HeaderValue, CONTENT_TYPE},
        StatusCode,
    },
    response::{IntoResponse, Response},
    Json,
};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{
    io::AsyncWriteExt,
    process::Command,
    sync::{mpsc, Mutex as TokioMutex},
};
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest, http::HeaderValue as WsHeaderValue, Message as UpstreamWsMsg,
};

use crate::{
    config::UpsertConfigItem,
    devices::live_realtime::{
        f32_le_b64_to_pcm16_le_bytes, minicpm_omni_health_and_host, pcm16_le_bytes_to_f32_le_b64,
        resolve_local_minicpm_omni_ws_url,
    },
};
use super::{
    robot_voice_dsp::{process_wav_pcm16_if_valid, CuteRobotVoicePreset, CuteRobotVoiceProcessor},
    ApiError, AppState,
};

pub const MAX_AUDIO_UPLOAD_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_TTS_INPUT_CHARS: usize = 4096;
const DEFAULT_ASR_MODEL: &str = "qwen3-asr-1.7b";
const DEFAULT_TTS_MODEL: &str = "qwen3-tts-1.7b";
const DEFAULT_TTS_VOICE: &str = "Vivian";
pub(crate) const LOCAL_OMNI_MODEL: &str = "MiniCPM-o-4.5";
pub(crate) const LOCAL_OMNI_VOICE_ID: &str = "minicpm_default";
const ASR_REQUEST_TIMEOUT_SECS: u64 = 120;
const TTS_REQUEST_TIMEOUT_SECS: u64 = 90;
const ASR_PROBE_TIMEOUT_SECS: u64 = 3;
const CLOUD_METADATA_HOSTS: [&str; 2] = ["metadata.google.internal", "metadata.goog"];

static LOCAL_OMNI_UNARY_LOCK: OnceLock<TokioMutex<()>> = OnceLock::new();

/// Resolve the caller's IP for access logs without needing a `ConnectInfo` extractor
/// (the HTTP server is not wired with `into_make_service_with_connect_info`).
/// Order: first `X-Forwarded-For` hop -> `X-Real-IP` -> `unknown`.
fn client_ip_from_headers(headers: &axum::http::HeaderMap) -> String {
    if let Some(xff) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
    {
        if let Some(first) = xff.split(',').map(str::trim).find(|s| !s.is_empty()) {
            return first.to_owned();
        }
    }
    headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| "unknown".to_owned())
}

pub(crate) fn resolve_local_omni_audio(state: &AppState) -> Option<(String, String, String)> {
    if is_voice_master_disabled(state) {
        return None;
    }
    let ws_url = resolve_local_minicpm_omni_ws_url()?;
    let (health_url, host) = minicpm_omni_health_and_host(&ws_url);
    Some((ws_url, health_url, host))
}

pub(crate) fn wrap_pcm16_as_wav(pcm16: &[u8], sample_rate: u32) -> Vec<u8> {
    let data_len = pcm16.len() as u32;
    let file_size = 36u32.saturating_add(data_len);
    let byte_rate = sample_rate * 2;
    let mut wav = Vec::with_capacity(44 + pcm16.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&file_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm16);
    wav
}

/// Fast-path extracts raw 16kHz mono signed 16-bit PCM from a standard WAV container; returns None if conversion is needed.
fn try_extract_16k_mono_pcm16_from_wav(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut off = 12usize;
    let mut fmt_ok = false;
    while off + 8 <= bytes.len() {
        let id = &bytes[off..off + 4];
        let sz = u32::from_le_bytes([
            bytes[off + 4],
            bytes[off + 5],
            bytes[off + 6],
            bytes[off + 7],
        ]) as usize;
        let data_start = off + 8;
        let data_end = data_start.saturating_add(sz).min(bytes.len());
        if id == b"fmt " && sz >= 16 && data_start + 16 <= bytes.len() {
            let fmt_tag = u16::from_le_bytes([bytes[data_start], bytes[data_start + 1]]);
            let channels = u16::from_le_bytes([bytes[data_start + 2], bytes[data_start + 3]]);
            let sr = u32::from_le_bytes([
                bytes[data_start + 4],
                bytes[data_start + 5],
                bytes[data_start + 6],
                bytes[data_start + 7],
            ]);
            let bps = u16::from_le_bytes([bytes[data_start + 14], bytes[data_start + 15]]);
            fmt_ok = fmt_tag == 1 && channels == 1 && sr == 16000 && bps == 16;
        } else if id == b"data" && fmt_ok {
            return Some(bytes[data_start..data_end].to_vec());
        }
        off = data_start.saturating_add(sz + (sz & 1));
    }
    None
}

async fn decode_audio_bytes_to_16k_pcm16(audio_bytes: &[u8]) -> Result<Vec<u8>, ApiError> {
    if let Some(pcm) = try_extract_16k_mono_pcm16_from_wav(audio_bytes) {
        return Ok(pcm);
    }
    let mut child = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            "pipe:0",
            "-f",
            "s16le",
            "-acodec",
            "pcm_s16le",
            "-ac",
            "1",
            "-ar",
            "16000",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("audio_decode_failed: 启动 ffmpeg 转码失败 ({e})"),
            )
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(audio_bytes).await;
        let _ = stdin.shutdown().await;
    }
    let out = child.wait_with_output().await.map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("audio_decode_failed: ffmpeg 转码等待失败 ({e})"),
        )
    })?;
    if !out.status.success() || out.stdout.is_empty() {
        let err_msg = String::from_utf8_lossy(&out.stderr);
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("audio_decode_failed: 无法解码上传音频 ({})", err_msg.trim()),
        ));
    }
    Ok(out.stdout)
}

fn omni_tts_max_new_tokens(trimmed: &str) -> usize {
    trimmed
        .chars()
        .count()
        .saturating_mul(2)
        .saturating_add(32)
        .clamp(48, 512)
}

async fn close_and_drain_omni_ws<S>(ws: &mut S)
where
    S: futures::Sink<UpstreamWsMsg> + futures::Stream<Item = Result<UpstreamWsMsg, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let _ = ws.send(UpstreamWsMsg::Close(None)).await;
    let _ = tokio::time::timeout(Duration::from_millis(200), async {
        while let Some(msg) = ws.next().await {
            match msg {
                Ok(UpstreamWsMsg::Close(_)) | Err(_) => break,
                _ => {}
            }
        }
    })
    .await;
}

/// Streams 24kHz mono signed 16-bit PCM chunks from local `llama.cpp-omni` (`turn_based` mode)
/// as soon as each Token2Wav window arrives (~450ms TTFA) instead of buffering until `response.done`.
/// Dropping the returned receiver immediately cancels the upstream WS session and releases the lock.
pub(crate) async fn omni_synthesize_pcm16_stream(
    ws_url: &str,
    text: &str,
) -> Result<mpsc::Receiver<Result<Vec<u8>, ApiError>>, ApiError> {
    let trimmed = text.trim().to_owned();
    if trimmed.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "tts_empty_input: 语音合成文本不能为空",
        ));
    }
    if trimmed.chars().count() > MAX_TTS_INPUT_CHARS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("tts_input_too_long: 单次合成文本不能超过 {MAX_TTS_INPUT_CHARS} 字"),
        ));
    }
    let _ = ws_url.into_client_request().map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("omni_tts_bad_url: {e}"),
        )
    })?;
    let ws_url_owned = ws_url.to_owned();

    let (tx, rx) = mpsc::channel::<Result<Vec<u8>, ApiError>>(32);
    tokio::spawn(async move {
        let _guard = tokio::select! {
            biased;
            _ = tx.closed() => return,
            guard = LOCAL_OMNI_UNARY_LOCK.get_or_init(|| TokioMutex::new(())).lock() => guard,
        };
        if tx.is_closed() {
            return;
        }

        let mut ws_opt = None;
        let mut last_init_err: Option<ApiError> = None;
        for attempt in 0..5 {
            if tx.is_closed() {
                return;
            }
            let req = match ws_url_owned.clone().into_client_request() {
                Ok(r) => r,
                Err(e) => {
                    let _ = tx
                        .send(Err(ApiError::new(
                            StatusCode::BAD_GATEWAY,
                            format!("omni_tts_bad_url: {e}"),
                        )))
                        .await;
                    return;
                }
            };
            let ws_res = tokio::select! {
                biased;
                _ = tx.closed() => return,
                res = tokio::time::timeout(
                    Duration::from_secs(10),
                    tokio_tungstenite::connect_async(req),
                ) => res,
            };
            let mut ws = match ws_res {
                Ok(Ok((ws, _))) => ws,
                Ok(Err(e)) => {
                    last_init_err = Some(ApiError::new(
                        StatusCode::BAD_GATEWAY,
                        format!("omni_tts_connect_failed: 无法连接本地 MiniCPM-o 服务 ({e})"),
                    ));
                    break;
                }
                Err(_) => {
                    last_init_err = Some(ApiError::new(
                        StatusCode::GATEWAY_TIMEOUT,
                        "omni_tts_connect_timeout",
                    ));
                    break;
                }
            };

            if let Err(e) = ws
                .send(UpstreamWsMsg::Text(
                    json!({
                        "type": "session.init",
                        "payload": {
                            "mode": "turn_based",
                            "use_tts": true,
                            "config": { "temperature": 0.1 }
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await
            {
                last_init_err = Some(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    format!("omni_tts_init_send: {e}"),
                ));
                break;
            }

            let init_res = tokio::select! {
                biased;
                _ = tx.closed() => {
                    close_and_drain_omni_ws(&mut ws).await;
                    return;
                }
                res = tokio::time::timeout(Duration::from_secs(30), async {
                    while let Some(msg) = ws.next().await {
                        match msg {
                            Ok(UpstreamWsMsg::Text(raw)) => {
                                if let Ok(v) = serde_json::from_str::<Value>(&raw) {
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
                                return Err("upstream closed before session.created".to_owned());
                            }
                            _ => {}
                        }
                    }
                    Err("upstream EOF before session.created".to_owned())
                }) => res,
            };
            match init_res {
                Ok(Ok(())) => {
                    ws_opt = Some(ws);
                    break;
                }
                Ok(Err(reason)) => {
                    close_and_drain_omni_ws(&mut ws).await;
                    last_init_err = Some(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        format!("omni_tts_busy_or_failed: {reason}"),
                    ));
                    if attempt < 4 {
                        tokio::select! {
                            biased;
                            _ = tx.closed() => return,
                            _ = tokio::time::sleep(Duration::from_millis(80 * (attempt as u64 + 1))) => {}
                        }
                        continue;
                    }
                }
                Err(_) => {
                    close_and_drain_omni_ws(&mut ws).await;
                    last_init_err = Some(ApiError::new(
                        StatusCode::GATEWAY_TIMEOUT,
                        "omni_tts_init_timeout",
                    ));
                    break;
                }
            }
        }

        let Some(mut ws) = ws_opt else {
            if let Some(err) = last_init_err {
                let _ = tx.send(Err(err)).await;
            }
            return;
        };

        let max_new_tokens = omni_tts_max_new_tokens(&trimmed);
        let prompt = format!("请直接原样朗读下面这段话，不要添加、删改或解释任何字：\n{trimmed}");
        if let Err(e) = ws
            .send(UpstreamWsMsg::Text(
                json!({
                    "type": "input.append",
                    "input": {
                        "streaming": true,
                        "use_tts_template": true,
                        "generation": { "max_new_tokens": max_new_tokens },
                        "messages": [{ "role": "user", "content": prompt }]
                    }
                })
                .to_string()
                .into(),
            ))
            .await
        {
            close_and_drain_omni_ws(&mut ws).await;
            let _ = tx
                .send(Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    format!("omni_tts_input_send: {e}"),
                )))
                .await;
            return;
        }

        let deadline = tokio::time::Instant::now() + Duration::from_secs(TTS_REQUEST_TIMEOUT_SECS);
        let mut emitted_any = false;
        let mut sent_error = false;
        let mut cancelled = false;

        loop {
            let next_msg = tokio::select! {
                biased;
                _ = tx.closed() => {
                    cancelled = true;
                    break;
                }
                _ = tokio::time::sleep_until(deadline) => {
                    let _ = tx
                        .send(Err(ApiError::new(
                            StatusCode::GATEWAY_TIMEOUT,
                            "omni_tts_timeout",
                        )))
                        .await;
                    sent_error = true;
                    break;
                }
                msg = ws.next() => msg,
            };
            match next_msg {
                Some(Ok(UpstreamWsMsg::Text(raw))) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                        match v.get("type").and_then(Value::as_str).unwrap_or("") {
                            "response.output.delta"
                                if v.get("kind").and_then(Value::as_str) == Some("audio") =>
                            {
                                if let Some(chunk) = v
                                    .get("audio")
                                    .and_then(Value::as_str)
                                    .and_then(f32_le_b64_to_pcm16_le_bytes)
                                {
                                    if !chunk.is_empty() {
                                        emitted_any = true;
                                        if tx.send(Ok(chunk)).await.is_err() {
                                            cancelled = true;
                                            break;
                                        }
                                    }
                                }
                            }
                            "response.done" => {
                                if !emitted_any {
                                    if let Some(chunk) = v
                                        .get("audio")
                                        .and_then(Value::as_str)
                                        .and_then(f32_le_b64_to_pcm16_le_bytes)
                                    {
                                        if !chunk.is_empty() {
                                            emitted_any = true;
                                            let _ = tx.send(Ok(chunk)).await;
                                        }
                                    }
                                }
                                break;
                            }
                            "session.closed" => {
                                let reason = v
                                    .pointer("/diagnostic/message")
                                    .or_else(|| v.get("reason"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("session closed")
                                    .to_owned();
                                let _ = tx
                                    .send(Err(ApiError::new(
                                        StatusCode::BAD_GATEWAY,
                                        format!("omni_tts_failed: {reason}"),
                                    )))
                                    .await;
                                sent_error = true;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
                Some(Ok(UpstreamWsMsg::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            }
        }

        close_and_drain_omni_ws(&mut ws).await;
        if !cancelled && !sent_error && !emitted_any {
            let _ = tx
                .send(Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "omni_tts_empty: 本地 MiniCPM-o 未返回语音数据",
                )))
                .await;
        }
    });

    Ok(rx)
}

/// Synthesizes text to 24kHz mono signed 16-bit PCM via local `llama.cpp-omni` (`turn_based` mode).
pub(crate) async fn omni_synthesize_pcm16(ws_url: &str, text: &str) -> Result<Vec<u8>, ApiError> {
    let mut rx = omni_synthesize_pcm16_stream(ws_url, text).await?;
    let mut pcm16 = Vec::<u8>::new();
    while let Some(item) = rx.recv().await {
        let chunk = item?;
        pcm16.extend_from_slice(&chunk);
    }
    if pcm16.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "omni_tts_empty: 本地 MiniCPM-o 未返回语音数据",
        ));
    }
    Ok(pcm16)
}

fn clean_omni_asr_transcript(raw: &str) -> String {
    let mut s = raw.trim();
    if s.is_empty() || s.contains("<|SOA|>") || s.contains("<|EOA|>") {
        return String::new();
    }
    const PREFIXES: &[&str] = &[
        "the text of the given speech is:",
        "the transcription is:",
        "transcription:",
        "transcript:",
        "the speech says:",
        "answer:",
        "转写结果：",
        "转写结果:",
        "语音内容：",
        "语音内容:",
        "识别结果：",
        "识别结果:",
    ];
    loop {
        let lower = s.to_ascii_lowercase();
        let mut matched = false;
        for prefix in PREFIXES {
            if lower.starts_with(prefix) {
                s = s[prefix.len()..].trim();
                matched = true;
                break;
            }
        }
        if !matched {
            break;
        }
    }
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        s = s[1..s.len() - 1].trim();
    } else if let Some(inner) = s.strip_prefix('“').and_then(|t| t.strip_suffix('”')) {
        s = inner.trim();
    }
    if s.contains("<|SOA|>") || s.contains("<|EOA|>") {
        return String::new();
    }
    s.to_owned()
}

/// Transcribes 16kHz mono signed 16-bit PCM verbatim via local `llama.cpp-omni` (`turn_based` mode).
pub(crate) async fn omni_transcribe_pcm16_16k(
    ws_url: &str,
    pcm16_bytes: &[u8],
) -> Result<String, ApiError> {
    if pcm16_bytes.len() < 320 {
        return Ok(String::new());
    }
    let _guard = LOCAL_OMNI_UNARY_LOCK
        .get_or_init(|| TokioMutex::new(()))
        .lock()
        .await;

    let mut ws_opt = None;
    let mut last_err: Option<ApiError> = None;
    for attempt in 0..5 {
        let req = ws_url.into_client_request().map_err(|e| {
            ApiError::new(StatusCode::BAD_GATEWAY, format!("omni_asr_bad_url: {e}"))
        })?;
        let (mut ws, _) = tokio::time::timeout(
            Duration::from_secs(10),
            tokio_tungstenite::connect_async(req),
        )
        .await
        .map_err(|_| ApiError::new(StatusCode::GATEWAY_TIMEOUT, "omni_asr_connect_timeout"))?
        .map_err(|e| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                format!("omni_asr_connect_failed: 无法连接本地 MiniCPM-o 服务 ({e})"),
            )
        })?;

        ws.send(UpstreamWsMsg::Text(
            json!({
                "type": "session.init",
                "payload": {
                    "mode": "turn_based",
                    "use_tts": true,
                    "config": { "temperature": 0.1 }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("omni_asr_init_send: {e}")))?;

        let init_ok = tokio::time::timeout(Duration::from_secs(30), async {
            while let Some(msg) = ws.next().await {
                match msg {
                    Ok(UpstreamWsMsg::Text(raw)) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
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
                        return Err("upstream closed before session.created".to_owned());
                    }
                    _ => {}
                }
            }
            Err("upstream EOF before session.created".to_owned())
        })
        .await
        .map_err(|_| ApiError::new(StatusCode::GATEWAY_TIMEOUT, "omni_asr_init_timeout"))?;
        match init_ok {
            Ok(()) => {
                ws_opt = Some(ws);
                break;
            }
            Err(reason) => {
                close_and_drain_omni_ws(&mut ws).await;
                last_err = Some(ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    format!("omni_asr_busy_or_failed: {reason}"),
                ));
                if attempt < 4 {
                    tokio::time::sleep(Duration::from_millis(80 * (attempt as u64 + 1))).await;
                    continue;
                }
            }
        }
    }
    let mut ws = match ws_opt {
        Some(ws) => ws,
        None => {
            return Err(last_err.unwrap_or_else(|| {
                ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "omni_asr_busy_or_failed")
            }));
        }
    };

    let aud_b64 = pcm16_le_bytes_to_f32_le_b64(pcm16_bytes);
    ws.send(UpstreamWsMsg::Text(
        json!({
            "type": "input.append",
            "input": {
                "streaming": false,
                "use_tts_template": false,
                "generation": { "max_new_tokens": 256 },
                "messages": [
                    {
                        "role": "user",
                        "content": [
                            { "type": "text", "text": "Please listen to the audio snippet carefully and transcribe the content." },
                            { "type": "audio", "data": aud_b64 }
                        ]
                    }
                ]
            }
        })
        .to_string()
        .into(),
    ))
    .await
    .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("omni_asr_input_send: {e}")))?;

    let mut transcript = String::new();
    let res = tokio::time::timeout(Duration::from_secs(ASR_REQUEST_TIMEOUT_SECS), async {
        while let Some(msg) = ws.next().await {
            match msg {
                Ok(UpstreamWsMsg::Text(raw)) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                        match v.get("type").and_then(Value::as_str).unwrap_or("") {
                            "response.done" => {
                                if let Some(t) = v.get("text").and_then(Value::as_str) {
                                    transcript = clean_omni_asr_transcript(t);
                                }
                                return Ok(());
                            }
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
                Ok(UpstreamWsMsg::Close(_)) | Err(_) => break,
                _ => {}
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| ApiError::new(StatusCode::GATEWAY_TIMEOUT, "omni_asr_timeout"))?;
    close_and_drain_omni_ws(&mut ws).await;
    if let Err(reason) = res {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("omni_asr_failed: {reason}"),
        ));
    }
    Ok(transcript)
}

#[derive(Debug, Default, Deserialize)]
pub struct AudioStatusQuery {
    #[serde(default)]
    pub probe: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct TranscribeQuery {
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct StreamQuery {
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub continuous: Option<String>,
    #[serde(default)]
    pub speaker_verify: Option<String>,
    #[serde(default)]
    pub speaker_threshold: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SpeechRequest {
    pub input: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub response_format: Option<String>,
    #[serde(default)]
    pub speed: Option<f32>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub stream: bool,
}

pub(crate) struct SynthesizedAudioStream {
    pub(crate) content_type: String,
    pub(crate) sample_rate: Option<u32>,
    pub(crate) response: reqwest::Response,
}

#[derive(Clone, Debug)]
pub(crate) struct AsrConfig {
    pub(crate) transcriptions_url: String,
    pub(crate) stream_ws_url: String,
    pub(crate) health_url: String,
    pub(crate) endpoint_host: String,
    pub(crate) model: String,
    pub(crate) api_key: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct TtsConfig {
    pub(crate) speech_url: String,
    pub(crate) voices_url: String,
    pub(crate) health_url: String,
    pub(crate) endpoint_host: String,
    pub(crate) model: String,
    pub(crate) voice: String,
    pub(crate) api_key: Option<String>,
    pub(crate) robot_dsp: Option<CuteRobotVoicePreset>,
}

#[derive(Clone, Debug)]
pub(crate) struct SynthesizedAudio {
    pub(crate) bytes: Vec<u8>,
    pub(crate) content_type: String,
    pub(crate) sample_rate: Option<u32>,
}

fn is_forbidden_ipv4(ip: std::net::Ipv4Addr) -> bool {
    ip.is_unspecified() || ip.is_link_local() || ip.is_broadcast() || ip.is_multicast()
}

fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        IpAddr::V6(v6) => {
            if v6.is_unspecified() || v6.is_multicast() {
                return true;
            }
            if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                return true;
            }
            v6.to_ipv4_mapped().is_some_and(is_forbidden_ipv4)
        }
    }
}

pub(crate) fn normalize_asr_endpoint(
    raw: &str,
) -> Result<(String, String, String, String), ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "ASR endpoint is empty",
        ));
    }
    if trimmed
        .chars()
        .any(|c| (c as u32) < 0x20 || c as u32 == 0x7f || c.is_whitespace())
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "ASTMORA_ASR_ENDPOINT must not contain control characters or whitespace",
        ));
    }
    let url = reqwest::Url::parse(trimmed).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("ASTMORA_ASR_ENDPOINT is not a valid URL: {e}"),
        )
    })?;
    let scheme = url.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "ASTMORA_ASR_ENDPOINT must use http or https",
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "ASTMORA_ASR_ENDPOINT must not embed credentials",
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "ASTMORA_ASR_ENDPOINT must not contain query or fragment",
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "ASTMORA_ASR_ENDPOINT missing host"))?;
    let host_for_ip = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = host_for_ip.parse::<IpAddr>() {
        if is_forbidden_ip(ip) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "ASTMORA_ASR_ENDPOINT must not target a reserved or link-local address",
            ));
        }
    } else {
        let normalized = host.trim_end_matches('.').to_ascii_lowercase();
        if CLOUD_METADATA_HOSTS.contains(&normalized.as_str()) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "ASTMORA_ASR_ENDPOINT must not target a cloud metadata endpoint",
            ));
        }
    }

    let base_clean = url.as_str().trim_end_matches('/');
    let transcriptions_url = if base_clean.ends_with("/audio/transcriptions") {
        base_clean.to_owned()
    } else if base_clean.ends_with("/v1") {
        format!("{base_clean}/audio/transcriptions")
    } else {
        format!("{base_clean}/v1/audio/transcriptions")
    };

    let ws_scheme = if scheme == "https" { "wss" } else { "ws" };
    let ws_base = format!(
        "{ws_scheme}://{}",
        transcriptions_url
            .strip_prefix("https://")
            .or_else(|| transcriptions_url.strip_prefix("http://"))
            .unwrap_or(&transcriptions_url)
    );
    let stream_ws_url = ws_base
        .strip_suffix("/audio/transcriptions")
        .map(|prefix| format!("{prefix}/audio/stream"))
        .unwrap_or_else(|| format!("{ws_base}/audio/stream"));

    let origin = match url.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    };
    let health_url = format!("{origin}/health");
    let endpoint_host = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };

    Ok((transcriptions_url, stream_ws_url, health_url, endpoint_host))
}

fn validate_audio_url(raw: &str, env_key: &str) -> Result<reqwest::Url, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("{env_key} is empty"),
        ));
    }
    if trimmed
        .chars()
        .any(|c| (c as u32) < 0x20 || c as u32 == 0x7f || c.is_whitespace())
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("{env_key} must not contain control characters or whitespace"),
        ));
    }
    let url = reqwest::Url::parse(trimmed).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("{env_key} is not a valid URL: {e}"),
        )
    })?;
    let scheme = url.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("{env_key} must use http or https"),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("{env_key} must not embed credentials"),
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("{env_key} must not contain query or fragment"),
        ));
    }
    let host = url.host_str().ok_or_else(|| {
        ApiError::new(StatusCode::BAD_REQUEST, format!("{env_key} missing host"))
    })?;
    let host_for_ip = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = host_for_ip.parse::<IpAddr>() {
        if is_forbidden_ip(ip) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("{env_key} must not target a reserved or link-local address"),
            ));
        }
    } else {
        let normalized = host.trim_end_matches('.').to_ascii_lowercase();
        if CLOUD_METADATA_HOSTS.contains(&normalized.as_str()) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("{env_key} must not target a cloud metadata endpoint"),
            ));
        }
    }
    Ok(url)
}

pub(crate) fn normalize_tts_endpoint(
    raw: &str,
) -> Result<(String, String, String, String), ApiError> {
    let url = validate_audio_url(raw, "ASTMORA_TTS_ENDPOINT")?;
    let scheme = url.scheme();
    let host = url
        .host_str()
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "ASTMORA_TTS_ENDPOINT missing host"))?;
    let base_clean = url.as_str().trim_end_matches('/');
    let speech_url = if base_clean.ends_with("/audio/speech") {
        base_clean.to_owned()
    } else if base_clean.ends_with("/v1") {
        format!("{base_clean}/audio/speech")
    } else {
        format!("{base_clean}/v1/audio/speech")
    };
    let voices_url = speech_url
        .strip_suffix("/audio/speech")
        .map(|prefix| format!("{prefix}/audio/voices"))
        .unwrap_or_else(|| format!("{base_clean}/v1/audio/voices"));
    let origin = match url.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    };
    let health_url = format!("{origin}/health");
    let endpoint_host = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    Ok((speech_url, voices_url, health_url, endpoint_host))
}

fn read_effective_config(state: &AppState, key: &str) -> Option<String> {
    state
        .config
        .get_enabled_value(key)
        .or_else(|| {
            std::env::var(key)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        })
}

pub(crate) const DEFAULT_VOICEPRINT_THRESHOLD: f32 = 0.58;

pub(crate) fn resolve_voiceprint_settings(state: &AppState) -> (bool, f32) {
    let enabled = read_effective_config(state, "ASTMORA_VOICEPRINT_ENABLED")
        .map(|v| {
            let low = v.trim().to_ascii_lowercase();
            !(low == "0" || low == "false" || low == "off" || low == "no")
        })
        .unwrap_or(true);
    let threshold = read_effective_config(state, "ASTMORA_VOICEPRINT_THRESHOLD")
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.25, 0.90))
        .unwrap_or(DEFAULT_VOICEPRINT_THRESHOLD);
    (enabled, threshold)
}

fn voiceprint_base_url(cfg: &AsrConfig) -> String {
    if let Some(prefix) = cfg.transcriptions_url.strip_suffix("/audio/transcriptions") {
        format!("{prefix}/audio/voiceprint")
    } else if let Some(origin) = cfg.health_url.strip_suffix("/health") {
        format!("{origin}/v1/audio/voiceprint")
    } else {
        format!("{}/v1/audio/voiceprint", cfg.health_url.trim_end_matches('/'))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AsrTransportMode {
    Auto,
    StreamWs,
    Http,
}

impl AsrTransportMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::StreamWs => "stream_ws",
            Self::Http => "http",
        }
    }

    pub(crate) fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "http" | "openai" | "rest" | "batch" => Self::Http,
            "ws" | "stream" | "stream_ws" | "websocket" => Self::StreamWs,
            _ => Self::Auto,
        }
    }
}

pub(crate) fn is_local_or_private_endpoint(raw_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw_url.trim()) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let host_lower = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if host_lower == "localhost"
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".lan")
        || host_lower.ends_with(".internal")
    {
        return true;
    }
    if let Ok(ip) = host_lower.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
            IpAddr::V6(v6) => {
                v6.is_loopback()
                    || (v6.segments()[0] & 0xfe00) == 0xfc00
                    || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback() || v4.is_private())
            }
        };
    }
    false
}

fn build_audio_http_client(url: &str, timeout: Duration) -> Result<reqwest::Client, ApiError> {
    let mut builder = reqwest::Client::builder().timeout(timeout);
    if is_local_or_private_endpoint(url) {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub(crate) fn is_voice_master_disabled(state: &AppState) -> bool {
    read_effective_config(state, "ASTMORA_VOICE_ENABLED").is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no" | "disabled"
        )
    })
}

pub(crate) fn resolve_asr_transport_mode(state: &AppState) -> AsrTransportMode {
    read_effective_config(state, "ASTMORA_ASR_MODE")
        .map(|v| AsrTransportMode::parse(&v))
        .unwrap_or(AsrTransportMode::Auto)
}

pub(crate) fn encode_pcm16_le_to_wav(pcm16_le: &[u8], sample_rate: u32, channels: u16) -> Vec<u8> {
    let sr = sample_rate.max(8_000);
    let ch = channels.max(1);
    let usable_len = pcm16_le.len() - (pcm16_le.len() % 2);
    let data_len = usable_len as u32;
    let byte_rate = sr.saturating_mul(u32::from(ch)).saturating_mul(2);
    let block_align = ch.saturating_mul(2);
    let riff_chunk_size = 36u32.saturating_add(data_len);

    let mut wav = Vec::with_capacity(44 + usable_len);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_chunk_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&ch.to_le_bytes());
    wav.extend_from_slice(&sr.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(&pcm16_le[..usable_len]);
    wav
}

/// Calls any standard OpenAI-compatible `POST /v1/audio/transcriptions` HTTP endpoint with
/// raw 16kHz mono PCM16 audio (wrapped into WAV), returning `(text, detected_language)`.
pub(crate) async fn transcribe_pcm16_http_upstream(
    cfg: &AsrConfig,
    pcm16_le: &[u8],
    sample_rate: u32,
    language: Option<&str>,
    prompt: Option<&str>,
) -> Result<(String, String), String> {
    if pcm16_le.len() < 3_200 {
        return Ok((String::new(), language.unwrap_or("").to_owned()));
    }
    let wav_bytes = encode_pcm16_le_to_wav(pcm16_le, sample_rate, 1);
    let file_part = reqwest::multipart::Part::bytes(wav_bytes)
        .file_name("utterance.wav")
        .mime_str("audio/wav")
        .map_err(|e| format!("构造 WAV 表单失败: {e}"))?;

    let mut form = reqwest::multipart::Form::new()
        .part("file", file_part)
        .text("model", cfg.model.clone())
        .text("response_format", "json");
    if let Some(lang) = language.map(str::trim).filter(|s| !s.is_empty()) {
        form = form.text("language", lang.to_owned());
    }
    if let Some(p) = prompt.map(str::trim).filter(|s| !s.is_empty()) {
        form = form.text("prompt", p.to_owned());
    }

    let client = build_audio_http_client(
        &cfg.transcriptions_url,
        Duration::from_secs(ASR_REQUEST_TIMEOUT_SECS),
    )
    .map_err(|e| e.message)?;

    let mut req = client.post(&cfg.transcriptions_url).multipart(form);
    if let Some(key) = cfg.api_key.as_deref().filter(|s| !s.is_empty()) {
        req = req.bearer_auth(key);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("语音识别服务连接失败: {e}"))?;
    let status = resp.status();
    let body_text = resp
        .text()
        .await
        .map_err(|e| format!("读取语音识别响应失败: {e}"))?;
    if !status.is_success() {
        let preview: String = body_text.trim().chars().take(240).collect();
        return Err(format!(
            "语音识别接口返回错误 (HTTP {}): {preview}",
            status.as_u16()
        ));
    }

    if let Ok(parsed) = serde_json::from_str::<Value>(&body_text) {
        let text = parsed
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let detected_lang = parsed
            .get("language")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| language.unwrap_or(""))
            .to_owned();
        Ok((text, detected_lang))
    } else {
        Ok((body_text.trim().to_owned(), language.unwrap_or("").to_owned()))
    }
}

pub(crate) fn resolve_asr_config(state: &AppState) -> Result<Option<AsrConfig>, ApiError> {
    if is_voice_master_disabled(state) {
        return Ok(None);
    }
    let Some(raw_endpoint) = read_effective_config(state, "ASTMORA_ASR_ENDPOINT") else {
        return Ok(None);
    };
    let (transcriptions_url, stream_ws_url, health_url, endpoint_host) =
        normalize_asr_endpoint(&raw_endpoint)?;
    let model = read_effective_config(state, "ASTMORA_ASR_MODEL")
        .unwrap_or_else(|| DEFAULT_ASR_MODEL.to_owned());
    let api_key = read_effective_config(state, "ASTMORA_ASR_API_KEY");
    Ok(Some(AsrConfig {
        transcriptions_url,
        stream_ws_url,
        health_url,
        endpoint_host,
        model,
        api_key,
    }))
}

pub(crate) fn normalize_robot_persona(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
        "girl" | "female" | "f" | "cat" | "ning" => "girl",
        _ => "boy",
    }
}

pub(crate) fn normalize_robot_voice_style(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
        "natural" | "raw" | "plain" | "off" => "natural",
        _ => "cute_robot",
    }
}

pub(crate) fn apply_robot_dsp_to_audio(
    bytes: Vec<u8>,
    content_type: &str,
    sample_rate: u32,
    preset: CuteRobotVoicePreset,
) -> Vec<u8> {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("pcm") {
        let mut dsp = CuteRobotVoiceProcessor::new(preset, sample_rate);
        let mut out = dsp.process_pcm16_le(&bytes);
        out.extend_from_slice(&dsp.finish_pcm16_le());
        out
    } else if ct.contains("wav") {
        process_wav_pcm16_if_valid(bytes, preset)
    } else {
        bytes
    }
}

pub(crate) fn read_robot_profile_json(state: &AppState) -> Value {
    let persona_raw = read_effective_config(state, "ASTMORA_ROBOT_PERSONA");
    let persona = normalize_robot_persona(persona_raw.as_deref());
    let sfx_enabled = read_effective_config(state, "ASTMORA_ROBOT_SFX_ENABLED")
        .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
        .unwrap_or(true);
    let omni_only = resolve_tts_config(state).ok().flatten().is_none()
        && resolve_local_omni_audio(state).is_some();
    let voice_style_raw = read_effective_config(state, "ASTMORA_ROBOT_VOICE_STYLE");
    let voice_style = if omni_only && voice_style_raw.is_none() {
        "natural"
    } else {
        normalize_robot_voice_style(voice_style_raw.as_deref())
    };
    let tts_voice = if omni_only {
        LOCAL_OMNI_VOICE_ID.to_owned()
    } else {
        read_effective_config(state, "ASTMORA_TTS_VOICE").unwrap_or_else(|| {
            if persona == "girl" {
                "Serena".to_owned()
            } else {
                "Dylan".to_owned()
            }
        })
    };
    let (accent_hex, label) = if persona == "girl" {
        ("#FB7185", "小柠 · 女款猫耳")
    } else {
        ("#38BDF8", "小墨 · 男款冰蓝")
    };
    json!({
        "persona": persona,
        "sfx_enabled": sfx_enabled,
        "voice_style": voice_style,
        "tts_voice": tts_voice,
        "accent_hex": accent_hex,
        "label": label,
    })
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateRobotProfileRequest {
    #[serde(default)]
    pub persona: Option<String>,
    #[serde(default)]
    pub sfx_enabled: Option<bool>,
    #[serde(default)]
    pub voice_style: Option<String>,
    #[serde(default)]
    pub tts_voice: Option<String>,
    #[serde(default)]
    pub sync_voice: Option<bool>,
}

/// `GET /api/robot/profile` — returns the synced multi-device robot companion persona,
/// cute SFX toggle, voice style, and active TTS speaker.
pub async fn get_robot_profile(State(state): State<AppState>) -> Json<Value> {
    Json(read_robot_profile_json(&state))
}

/// `POST /api/robot/profile` — persists companion persona (`boy` / `girl`), cute robot SFX
/// toggle, and TTS voice style, syncing `ASTMORA_TTS_VOICE` and broadcasting live to all devices.
pub async fn set_robot_profile(
    State(state): State<AppState>,
    Json(payload): Json<UpdateRobotProfileRequest>,
) -> Result<Json<Value>, ApiError> {
    let save_kv = |key: &str, value: String| -> Result<(), ApiError> {
        state
            .config
            .upsert_item(crate::config::UpsertConfigItem {
                key: key.to_owned(),
                value,
                category: Some("llm".to_owned()),
                description: None,
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .map(|_| ())
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
    };

    let mut target_persona: Option<&'static str> = None;
    if let Some(ref raw_p) = payload.persona {
        let p = normalize_robot_persona(Some(raw_p));
        save_kv("ASTMORA_ROBOT_PERSONA", p.to_owned())?;
        target_persona = Some(p);
    }
    if let Some(sfx) = payload.sfx_enabled {
        save_kv(
            "ASTMORA_ROBOT_SFX_ENABLED",
            if sfx { "true" } else { "false" }.to_owned(),
        )?;
    }
    if let Some(ref raw_style) = payload.voice_style {
        let st = normalize_robot_voice_style(Some(raw_style));
        save_kv("ASTMORA_ROBOT_VOICE_STYLE", st.to_owned())?;
    }
    let omni_only = resolve_tts_config(&state).ok().flatten().is_none()
        && resolve_local_omni_audio(&state).is_some();
    if let Some(ref explicit_voice) = payload.tts_voice {
        let clean = explicit_voice.trim();
        if !clean.is_empty() && !omni_only {
            save_kv("ASTMORA_TTS_VOICE", clean.to_owned())?;
        }
    } else if let Some(p) = target_persona {
        if !omni_only && payload.sync_voice.unwrap_or(true) {
            let default_speaker = if p == "girl" { "Serena" } else { "Dylan" };
            save_kv("ASTMORA_TTS_VOICE", default_speaker.to_owned())?;
        }
    }

    let profile = read_robot_profile_json(&state);
    state.bus.emit_robot_profile(profile.clone());
    Ok(Json(json!({
        "ok": true,
        "profile": profile,
    })))
}

pub(crate) fn resolve_tts_config(state: &AppState) -> Result<Option<TtsConfig>, ApiError> {
    if is_voice_master_disabled(state) {
        return Ok(None);
    }
    let Some(raw_endpoint) = read_effective_config(state, "ASTMORA_TTS_ENDPOINT") else {
        return Ok(None);
    };
    let (speech_url, voices_url, health_url, endpoint_host) =
        normalize_tts_endpoint(&raw_endpoint)?;
    let model = read_effective_config(state, "ASTMORA_TTS_MODEL")
        .unwrap_or_else(|| DEFAULT_TTS_MODEL.to_owned());
    let persona_raw = read_effective_config(state, "ASTMORA_ROBOT_PERSONA");
    let persona = normalize_robot_persona(persona_raw.as_deref());
    let voice_style_raw = read_effective_config(state, "ASTMORA_ROBOT_VOICE_STYLE");
    let voice_style = normalize_robot_voice_style(voice_style_raw.as_deref());
    let voice = read_effective_config(state, "ASTMORA_TTS_VOICE")
        .unwrap_or_else(|| DEFAULT_TTS_VOICE.to_owned());
    let api_key = read_effective_config(state, "ASTMORA_TTS_API_KEY");
    let robot_dsp = if voice_style == "cute_robot" {
        Some(CuteRobotVoicePreset::for_persona(persona))
    } else {
        None
    };
    Ok(Some(TtsConfig {
        speech_url,
        voices_url,
        health_url,
        endpoint_host,
        model,
        voice,
        api_key,
        robot_dsp,
    }))
}

fn sanitize_filename(raw: Option<&str>, content_type: &str) -> String {
    let cleaned = raw
        .unwrap_or("")
        .trim()
        .replace(['/', '\\', '\0', '"', '\r', '\n'], "_");
    if !cleaned.is_empty() && cleaned != "." && cleaned != ".." {
        return cleaned;
    }
    let lower = content_type.to_ascii_lowercase();
    let ext = if lower.contains("wav") {
        "wav"
    } else if lower.contains("mpeg") || lower.contains("mp3") {
        "mp3"
    } else if lower.contains("ogg") || lower.contains("opus") {
        "ogg"
    } else if lower.contains("webm") {
        "webm"
    } else if lower.contains("flac") {
        "flac"
    } else if lower.contains("amr") {
        "amr"
    } else {
        "m4a"
    };
    format!("voice.{ext}")
}

async fn probe_health_endpoint(
    health_url: &str,
    api_key: Option<&str>,
) -> (bool, Option<String>, Option<Value>) {
    let is_local = is_local_or_private_endpoint(health_url);
    let client = match build_audio_http_client(health_url, Duration::from_secs(ASR_PROBE_TIMEOUT_SECS)) {
        Ok(c) => c,
        Err(e) => return (false, Some(e.message), None),
    };
    let mut req = client.get(health_url);
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            let body = resp.json::<Value>().await.ok();
            (true, None, body)
        }
        // Public cloud OpenAI-compatible gateways (OpenAI / Groq / SiliconFlow / etc.) do not
        // expose a custom `/health` route and reply 401/403/404/405 when reachable.
        Ok(resp)
            if !is_local
                && matches!(resp.status().as_u16(), 400 | 401 | 403 | 404 | 405) =>
        {
            (true, None, None)
        }
        Ok(resp) => (false, Some(format!("HTTP {}", resp.status().as_u16())), None),
        Err(err) => (false, Some(err.to_string()), None),
    }
}

/// `GET /api/audio/status` — reports whether server-side ASR & TTS are configured (and optionally probes health).
/// Keeps top-level ASR keys (`configured`/`available`/`model`/`endpoint_host`/`probe_error`) for backward compatibility.
pub async fn status(
    State(state): State<AppState>,
    Query(query): Query<AudioStatusQuery>,
) -> Result<Json<Value>, ApiError> {
    let (vp_enabled, vp_threshold) = resolve_voiceprint_settings(&state);
    let local_omni = resolve_local_omni_audio(&state);
    let omni_probe = if let Some((_, ref health_url, _)) = local_omni {
        if query.probe {
            let (avail, perr, _) = probe_health_endpoint(health_url, None).await;
            Some((avail, perr))
        } else {
            Some((true, None))
        }
    } else {
        None
    };

    let mut asr_via_omni = false;
    let (
        asr_configured,
        asr_available,
        asr_model,
        asr_host,
        asr_probe_error,
        asr_error,
        asr_streaming,
        asr_vad,
        asr_voiceprint,
    ) = match resolve_asr_config(&state) {
        Ok(Some(cfg)) => {
            let (avail, perr, health_json) = if query.probe {
                probe_health_endpoint(&cfg.health_url, cfg.api_key.as_deref()).await
            } else {
                (true, None, None)
            };
            let streaming = health_json
                .as_ref()
                .and_then(|v| v.get("streaming"))
                .and_then(Value::as_bool);
            let vad = health_json
                .as_ref()
                .and_then(|v| v.get("vad"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let vp = health_json
                .as_ref()
                .and_then(|v| v.get("voiceprint"))
                .cloned()
                .map(|mut obj| {
                    if let Some(map) = obj.as_object_mut() {
                        map.insert("enabled".to_owned(), json!(vp_enabled));
                        map.insert("threshold".to_owned(), json!(vp_threshold));
                    }
                    obj
                });
            (
                true,
                avail,
                Some(cfg.model),
                Some(cfg.endpoint_host),
                perr,
                None,
                streaming,
                vad,
                vp,
            )
        }
        Ok(None) => {
            if let (Some((_, _, host)), Some((avail, perr))) = (&local_omni, &omni_probe) {
                asr_via_omni = true;
                (
                    true,
                    *avail,
                    Some(LOCAL_OMNI_MODEL.to_owned()),
                    Some(host.clone()),
                    perr.clone(),
                    None,
                    Some(true),
                    Some("omni_duplex".to_owned()),
                    None,
                )
            } else {
                (false, false, None, None, None, None, None, None, None)
            }
        }
        Err(err) => (
            false,
            false,
            None,
            None,
            None,
            Some(err.message),
            None,
            None,
            None,
        ),
    };

    let (tts_configured, tts_available, tts_model, tts_voice, tts_host, tts_probe_error, tts_error, tts_voices, tts_streaming) =
        match resolve_tts_config(&state) {
            Ok(Some(cfg)) => {
                let (avail, perr, health_json) = if query.probe {
                    probe_health_endpoint(&cfg.health_url, cfg.api_key.as_deref()).await
                } else {
                    (true, None, None)
                };
                let voices = health_json
                    .as_ref()
                    .and_then(|v| v.get("voices"))
                    .cloned();
                let streaming = health_json
                    .as_ref()
                    .and_then(|v| v.get("streaming"))
                    .and_then(Value::as_bool);
                (
                    true,
                    avail,
                    Some(cfg.model),
                    Some(cfg.voice),
                    Some(cfg.endpoint_host),
                    perr,
                    None,
                    voices,
                    streaming,
                )
            }
            Ok(None) => {
                if let (Some((_, _, host)), Some((avail, perr))) = (&local_omni, &omni_probe) {
                    (
                        true,
                        *avail,
                        Some(LOCAL_OMNI_MODEL.to_owned()),
                        Some(LOCAL_OMNI_VOICE_ID.to_owned()),
                        Some(host.clone()),
                        perr.clone(),
                        None,
                        Some(json!([LOCAL_OMNI_VOICE_ID])),
                        Some(true),
                    )
                } else {
                    (false, false, None, None, None, None, None, None, None)
                }
            }
            Err(err) => (false, false, None, None, None, None, Some(err.message), None, None),
        };

    let asr_mode = resolve_asr_transport_mode(&state);
    let voice_enabled = !is_voice_master_disabled(&state);
    let asr_transport = if asr_via_omni {
        "omni_duplex"
    } else {
        match asr_mode {
            AsrTransportMode::Http => "http",
            AsrTransportMode::StreamWs => "stream_ws",
            AsrTransportMode::Auto => {
                if asr_streaming == Some(true)
                    || asr_vad.is_some()
                    || resolve_asr_config(&state)
                        .ok()
                        .flatten()
                        .is_some_and(|c| is_local_or_private_endpoint(&c.transcriptions_url))
                        && asr_streaming != Some(false)
                {
                    "stream_ws"
                } else {
                    "http"
                }
            }
        }
    };

    let mut payload = json!({
        // Backward-compatible top-level ASR fields
        "configured": asr_configured,
        "available": asr_available,
        "model": asr_model,
        "endpoint_host": asr_host,
        "probe_error": asr_probe_error,
        // Unified voice readiness & structured sub-objects
        "enabled": voice_enabled,
        "asr_mode": asr_mode.as_str(),
        "voice_ready": voice_enabled && asr_available && tts_available,
        "asr": {
            "configured": asr_configured,
            "available": asr_available,
            "model": asr_model,
            "endpoint_host": asr_host,
            "streaming": asr_streaming,
            "transport": if asr_configured { Some(asr_transport) } else { None },
            "vad": asr_vad,
            "voiceprint": asr_voiceprint,
            "probe_error": asr_probe_error,
            "error": asr_error,
        },
        "tts": {
            "configured": tts_configured,
            "available": tts_available,
            "model": tts_model,
            "voice": tts_voice,
            "endpoint_host": tts_host,
            "streaming": tts_streaming,
            "voices": tts_voices,
            "probe_error": tts_probe_error,
            "error": tts_error,
        },
    });
    if let (Some((ws_url, _, host)), Some((avail, perr))) = (local_omni, omni_probe) {
        payload["omni"] = json!({
            "configured": true,
            "available": avail,
            "model": LOCAL_OMNI_MODEL,
            "voice": LOCAL_OMNI_VOICE_ID,
            "endpoint_host": host,
            "ws_url": ws_url,
            "probe_error": perr,
        });
    }
    if let Some(err) = asr_error {
        payload["error"] = Value::String(err);
    }
    Ok(Json(payload))
}

pub(crate) async fn synthesize_speech_stream_upstream(
    cfg: &TtsConfig,
    req: &SpeechRequest,
) -> Result<SynthesizedAudioStream, ApiError> {
    let text = req.input.trim();
    if text.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "tts_empty_input: 语音合成文本不能为空",
        ));
    }
    if text.chars().count() > MAX_TTS_INPUT_CHARS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("tts_input_too_long: 单次合成文本不能超过 {MAX_TTS_INPUT_CHARS} 字"),
        ));
    }

    let effective_model = req
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&cfg.model);
    let effective_voice = req
        .voice
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&cfg.voice);
    let effective_format = req
        .response_format
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("pcm");

    let mut body = json!({
        "model": effective_model,
        "input": text,
        "voice": effective_voice,
        "response_format": effective_format,
        "stream": req.stream,
    });
    if let Some(speed) = req.speed {
        if speed.is_finite() && (0.25..=4.0).contains(&speed) {
            body["speed"] = json!(speed);
        }
    }
    if is_local_or_private_endpoint(&cfg.speech_url) {
        if let Some(lang) = req
            .language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            body["language"] = json!(lang);
        }
    }
    if let Some(instr) = req
        .instructions
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body["instructions"] = json!(instr);
    }

    let client = build_audio_http_client(&cfg.speech_url, Duration::from_secs(TTS_REQUEST_TIMEOUT_SECS))?;

    let mut upstream_req = client.post(&cfg.speech_url).json(&body);
    if let Some(key) = cfg.api_key.as_deref() {
        upstream_req = upstream_req.bearer_auth(key);
    }

    let resp = upstream_req.send().await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("tts_upstream_unreachable: 语音合成服务连接失败 ({e})"),
        )
    })?;

    let status = resp.status();
    if !status.is_success() {
        let bytes = resp.bytes().await.unwrap_or_default();
        let preview: String = String::from_utf8_lossy(&bytes)
            .trim()
            .chars()
            .take(240)
            .collect();
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("tts_upstream_error (HTTP {}): {preview}", status.as_u16()),
        ));
    }

    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or(match effective_format {
            "mp3" => "audio/mpeg",
            "ogg" | "opus" => "audio/ogg",
            "pcm" => "audio/pcm",
            _ => "audio/wav",
        })
        .to_owned();
    let sample_rate = resp
        .headers()
        .get("x-audio-sample-rate")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u32>().ok());

    Ok(SynthesizedAudioStream {
        content_type,
        sample_rate,
        response: resp,
    })
}

pub(crate) async fn synthesize_speech_upstream(
    cfg: &TtsConfig,
    req: &SpeechRequest,
) -> Result<SynthesizedAudio, ApiError> {
    let text = req.input.trim();
    if text.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "tts_empty_input: 语音合成文本不能为空",
        ));
    }
    if text.chars().count() > MAX_TTS_INPUT_CHARS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("tts_input_too_long: 单次合成文本不能超过 {MAX_TTS_INPUT_CHARS} 字"),
        ));
    }

    let effective_model = req
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&cfg.model);
    let effective_voice = req
        .voice
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&cfg.voice);
    let effective_format = req
        .response_format
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("wav");

    let mut body = json!({
        "model": effective_model,
        "input": text,
        "voice": effective_voice,
        "response_format": effective_format,
    });
    if let Some(speed) = req.speed {
        if speed.is_finite() && (0.25..=4.0).contains(&speed) {
            body["speed"] = json!(speed);
        }
    }
    if is_local_or_private_endpoint(&cfg.speech_url) {
        if let Some(lang) = req
            .language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            body["language"] = json!(lang);
        }
    }
    if let Some(instr) = req
        .instructions
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body["instructions"] = json!(instr);
    }

    let client = build_audio_http_client(&cfg.speech_url, Duration::from_secs(TTS_REQUEST_TIMEOUT_SECS))?;

    let mut upstream_req = client.post(&cfg.speech_url).json(&body);
    if let Some(key) = cfg.api_key.as_deref() {
        upstream_req = upstream_req.bearer_auth(key);
    }

    let resp = upstream_req.send().await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("tts_upstream_unreachable: 语音合成服务连接失败 ({e})"),
        )
    })?;

    let status = resp.status();
    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or(match effective_format {
            "mp3" => "audio/mpeg",
            "ogg" | "opus" => "audio/ogg",
            "pcm" => "audio/pcm",
            _ => "audio/wav",
        })
        .to_owned();
    let sample_rate = resp
        .headers()
        .get("x-audio-sample-rate")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u32>().ok());

    let bytes = resp.bytes().await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("tts_upstream_read_failed: {e}"),
        )
    })?;

    if !status.is_success() {
        let preview: String = String::from_utf8_lossy(&bytes)
            .trim()
            .chars()
            .take(240)
            .collect();
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("tts_upstream_error (HTTP {}): {preview}", status.as_u16()),
        ));
    }

    Ok(SynthesizedAudio {
        bytes: bytes.to_vec(),
        content_type,
        sample_rate,
    })
}

/// `POST /api/audio/speech` — OpenAI-compatible TTS proxy backed by `ASTMORA_TTS_ENDPOINT`.
/// Honors `stream: true` by piping upstream PCM/audio chunks directly with zero full-body buffering.
pub async fn speech(
    State(state): State<AppState>,
    Json(payload): Json<SpeechRequest>,
) -> Result<Response, ApiError> {
    let Some(cfg) = resolve_tts_config(&state)? else {
        if let Some((omni_ws_url, _, _)) = resolve_local_omni_audio(&state) {
            let want_pcm = payload
                .response_format
                .as_deref()
                .is_some_and(|f| f.trim().eq_ignore_ascii_case("pcm"));
            if payload.stream && want_pcm {
                let mut rx = omni_synthesize_pcm16_stream(&omni_ws_url, &payload.input).await?;
                let first_chunk = match rx.recv().await {
                    Some(Ok(bytes)) => bytes,
                    Some(Err(err)) => return Err(err),
                    None => {
                        return Err(ApiError::new(
                            StatusCode::BAD_GATEWAY,
                            "omni_tts_empty: 本地 MiniCPM-o 未返回语音数据",
                        ));
                    }
                };
                let body_stream = futures::stream::unfold(
                    (Some(first_chunk), rx),
                    |(first_opt, mut rx)| async move {
                        if let Some(first) = first_opt {
                            return Some((Ok::<Vec<u8>, std::io::Error>(first), (None, rx)));
                        }
                        match rx.recv().await {
                            Some(Ok(chunk)) => Some((Ok(chunk), (None, rx))),
                            Some(Err(err)) => {
                                Some((Err(std::io::Error::other(err.message)), (None, rx)))
                            }
                            None => None,
                        }
                    },
                );
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_TYPE, "audio/pcm")
                    .header(
                        HeaderName::from_static("x-audio-sample-rate"),
                        HeaderValue::from_static("24000"),
                    )
                    .body(Body::from_stream(body_stream))
                    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
            }
            let pcm16 = omni_synthesize_pcm16(&omni_ws_url, &payload.input).await?;
            let (content_type, out_bytes) = if want_pcm {
                ("audio/pcm", pcm16)
            } else {
                ("audio/wav", wrap_pcm16_as_wav(&pcm16, 24000))
            };
            return Response::builder()
                .status(StatusCode::OK)
                .header(CONTENT_TYPE, content_type)
                .header(
                    HeaderName::from_static("x-audio-sample-rate"),
                    HeaderValue::from_static("24000"),
                )
                .body(Body::from(out_bytes))
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
        }
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "tts_not_configured: 服务端尚未配置语音合成地址 (ASTMORA_TTS_ENDPOINT)",
        ));
    };
    if payload.stream {
        let stream = synthesize_speech_stream_upstream(&cfg, &payload).await?;
        let sr = stream.sample_rate.unwrap_or(24000);
        let is_pcm = stream.content_type.to_ascii_lowercase().contains("pcm");
        let mut resp = Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, stream.content_type);
        if let Some(sr_hdr) = stream.sample_rate {
            resp = resp.header(
                HeaderName::from_static("x-audio-sample-rate"),
                HeaderValue::from_str(&sr_hdr.to_string())
                    .unwrap_or_else(|_| HeaderValue::from_static("24000")),
            );
        }
        if let (true, Some(preset)) = (is_pcm, cfg.robot_dsp) {
            let raw_stream = stream.response.bytes_stream();
            let dsp = CuteRobotVoiceProcessor::new(preset, sr);
            let transformed = futures::stream::unfold(
                (raw_stream, dsp, false),
                |(mut upstream, mut dsp, finished)| async move {
                    if finished {
                        return None;
                    }
                    loop {
                        match upstream.next().await {
                            Some(Ok(chunk)) => {
                                let out = dsp.process_pcm16_le(&chunk);
                                if !out.is_empty() {
                                    return Some((Ok::<Vec<u8>, reqwest::Error>(out), (upstream, dsp, false)));
                                }
                            }
                            Some(Err(e)) => {
                                return Some((Err(e), (upstream, dsp, true)));
                            }
                            None => {
                                let tail = dsp.finish_pcm16_le();
                                if !tail.is_empty() {
                                    return Some((Ok::<Vec<u8>, reqwest::Error>(tail), (upstream, dsp, true)));
                                }
                                return None;
                            }
                        }
                    }
                },
            );
            return resp
                .body(Body::from_stream(transformed))
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
        }
        return resp
            .body(Body::from_stream(stream.response.bytes_stream()))
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
    }
    let synth = synthesize_speech_upstream(&cfg, &payload).await?;
    let sr = synth.sample_rate.unwrap_or(24000);
    let out_bytes = if let Some(preset) = cfg.robot_dsp {
        apply_robot_dsp_to_audio(synth.bytes, &synth.content_type, sr, preset)
    } else {
        synth.bytes
    };
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, synth.content_type);
    if let Some(sr_hdr) = synth.sample_rate {
        resp = resp.header(
            HeaderName::from_static("x-audio-sample-rate"),
            HeaderValue::from_str(&sr_hdr.to_string()).unwrap_or_else(|_| HeaderValue::from_static("24000")),
        );
    }
    resp.body(Body::from(out_bytes))
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// `GET /api/audio/voices` — lists selectable TTS voices from the upstream TTS server (or local MiniCPM-o).
pub async fn voices(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let Some(cfg) = resolve_tts_config(&state)? else {
        if resolve_local_omni_audio(&state).is_some() {
            return Ok(Json(json!({
                "configured": true,
                "default_voice": LOCAL_OMNI_VOICE_ID,
                "voices": [
                    {
                        "id": LOCAL_OMNI_VOICE_ID,
                        "name": "MiniCPM-o 4.5 · 原生全双工女声（本地默认）",
                        "language": "zh",
                        "description": "本机 MiniCPM-o 4.5 端到端全模态原生语音（中英双语）"
                    }
                ],
            })));
        }
        return Ok(Json(json!({
            "configured": false,
            "default_voice": DEFAULT_TTS_VOICE,
            "voices": [],
        })));
    };
    let client = build_audio_http_client(&cfg.voices_url, Duration::from_secs(ASR_PROBE_TIMEOUT_SECS))?;
    let mut req = client.get(&cfg.voices_url);
    if let Some(key) = cfg.api_key.as_deref() {
        req = req.bearer_auth(key);
    }
    if let Ok(resp) = req.send().await {
        if resp.status().is_success() {
            if let Ok(mut parsed) = resp.json::<Value>().await {
                if let Some(obj) = parsed.as_object_mut() {
                    obj.entry("configured").or_insert(json!(true));
                    obj.insert("default_voice".to_owned(), json!(cfg.voice));
                }
                return Ok(Json(parsed));
            }
        }
    }
    Ok(Json(json!({
        "configured": true,
        "default_voice": cfg.voice,
        "voices": [
            { "id": cfg.voice, "name": cfg.voice, "language": "zh" }
        ],
    })))
}

/// `POST /api/audio/transcriptions` — proxies audio transcription to the configured OpenAI-compatible
/// local/remote ASR engine (`ASTMORA_ASR_ENDPOINT`).
///
/// Accepts either:
/// - `multipart/form-data` with fields `file` (required), `model`, `language`, `prompt`
/// - raw binary audio body (`audio/*` or `application/octet-stream`) with optional query params
///   `filename`, `model`, `language`, `prompt`.
pub async fn transcribe(
    State(state): State<AppState>,
    Query(query): Query<TranscribeQuery>,
    req: Request<Body>,
) -> Result<Json<Value>, ApiError> {
    let client_ip = client_ip_from_headers(req.headers());
    let entry_content_type = req
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    tracing::info!(
        client_ip = %client_ip,
        path = "/api/audio/transcriptions",
        content_type = %entry_content_type,
        has_filename = query.filename.is_some(),
        has_language = query.language.is_some(),
        "audio request"
    );
    let asr_cfg_opt = resolve_asr_config(&state)?;
    let local_omni_opt = if asr_cfg_opt.is_none() {
        resolve_local_omni_audio(&state)
    } else {
        None
    };
    if asr_cfg_opt.is_none() && local_omni_opt.is_none() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "asr_not_configured: 服务端尚未配置语音识别地址 (ASTMORA_ASR_ENDPOINT)",
        ));
    }

    let content_type = req
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();

    let mut audio_bytes: Vec<u8> = Vec::new();
    let mut filename: Option<String> = query.filename.clone();
    let mut file_mime: String = if content_type.is_empty()
        || content_type
            .to_ascii_lowercase()
            .starts_with("multipart/form-data")
    {
        "audio/mp4".to_owned()
    } else {
        content_type
            .split(';')
            .next()
            .unwrap_or("audio/mp4")
            .trim()
            .to_owned()
    };
    let mut model = query.model.clone();
    let mut language = query.language.clone();
    let mut prompt = query.prompt.clone();

    if content_type
        .to_ascii_lowercase()
        .starts_with("multipart/form-data")
    {
        let mut multipart = Multipart::from_request(req, &state)
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid multipart: {e}")))?;
        while let Some(field) = multipart
            .next_field()
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("multipart read error: {e}")))?
        {
            let name = field.name().unwrap_or("").to_owned();
            match name.as_str() {
                "file" | "audio" => {
                    if let Some(fname) = field.file_name() {
                        if !fname.trim().is_empty() {
                            filename = Some(fname.to_owned());
                        }
                    }
                    if let Some(ct) = field.content_type() {
                        if !ct.trim().is_empty() {
                            file_mime = ct.to_owned();
                        }
                    }
                    let data = field.bytes().await.map_err(|e| {
                        ApiError::new(StatusCode::BAD_REQUEST, format!("failed to read audio: {e}"))
                    })?;
                    if data.len() > MAX_AUDIO_UPLOAD_BYTES {
                        return Err(ApiError::new(
                            StatusCode::PAYLOAD_TOO_LARGE,
                            "audio_too_large: 单段音频不能超过 32 MB",
                        ));
                    }
                    audio_bytes = data.to_vec();
                }
                "model" => {
                    if let Ok(v) = field.text().await {
                        if !v.trim().is_empty() {
                            model = Some(v.trim().to_owned());
                        }
                    }
                }
                "language" => {
                    if let Ok(v) = field.text().await {
                        if !v.trim().is_empty() {
                            language = Some(v.trim().to_owned());
                        }
                    }
                }
                "prompt" => {
                    if let Ok(v) = field.text().await {
                        if !v.trim().is_empty() {
                            prompt = Some(v.trim().to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
    } else {
        let data = axum::body::to_bytes(req.into_body(), MAX_AUDIO_UPLOAD_BYTES + 1)
            .await
            .map_err(|e| ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, format!("audio body error: {e}")))?;
        if data.len() > MAX_AUDIO_UPLOAD_BYTES {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "audio_too_large: 单段音频不能超过 32 MB",
            ));
        }
        audio_bytes = data.to_vec();
    }

    if audio_bytes.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "audio_empty: 音频内容为空",
        ));
    }

    let is_multipart = content_type
        .to_ascii_lowercase()
        .starts_with("multipart/form-data");
    let upstream_label = match local_omni_opt.as_ref() {
        Some((omni_ws_url, _, _)) => omni_ws_url.clone(),
        None => asr_cfg_opt
            .as_ref()
            .map(|cfg| cfg.endpoint_host.clone())
            .unwrap_or_else(|| "unknown".to_owned()),
    };
    tracing::info!(
        client_ip = %client_ip,
        path = "/api/audio/transcriptions",
        bytes = audio_bytes.len(),
        upstream = %upstream_label,
        multipart = is_multipart,
        "audio transcribe dispatch"
    );

    if let Some((omni_ws_url, _, _)) = local_omni_opt {
        let t0 = Instant::now();
        let pcm16 = decode_audio_bytes_to_16k_pcm16(&audio_bytes).await?;
        let duration = (pcm16.len() as f64) / 32000.0;
        let text = match omni_transcribe_pcm16_16k(&omni_ws_url, &pcm16).await {
            Ok(text) => text,
            Err(err) => {
                let err_message = err.message.clone();
                let upstream_for_log = omni_ws_url.clone();
                tracing::warn!(
                    upstream = %upstream_for_log,
                    error = %err_message,
                    "audio transcribe omni failed"
                );
                return Err(err);
            }
        };
        let elapsed_seconds = t0.elapsed().as_secs_f64();
        return Ok(Json(json!({
            "ok": true,
            "text": text,
            "language": language.unwrap_or_else(|| "zh".to_owned()),
            "duration": duration,
            "model": LOCAL_OMNI_MODEL,
            "elapsed_seconds": elapsed_seconds,
        })));
    }
    let cfg = asr_cfg_opt.expect("asr_cfg_opt checked above");

    let safe_name = sanitize_filename(filename.as_deref(), &file_mime);
    let effective_model = model
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cfg.model.clone());

    let safe_mime = if reqwest::multipart::Part::bytes(Vec::new())
        .mime_str(&file_mime)
        .is_ok()
    {
        file_mime.as_str()
    } else {
        "audio/mp4"
    };
    let file_part = reqwest::multipart::Part::bytes(audio_bytes)
        .file_name(safe_name)
        .mime_str(safe_mime)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let mut form = reqwest::multipart::Form::new()
        .part("file", file_part)
        .text("model", effective_model.clone())
        .text("response_format", "verbose_json");

    if let Some(lang) = language.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
        form = form.text("language", lang);
    }
    if let Some(p) = prompt.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
        form = form.text("prompt", p);
    }

    let client = build_audio_http_client(
        &cfg.transcriptions_url,
        Duration::from_secs(ASR_REQUEST_TIMEOUT_SECS),
    )?;

    let mut upstream_req = client.post(&cfg.transcriptions_url).multipart(form);
    if let Some(key) = cfg.api_key.as_deref() {
        upstream_req = upstream_req.bearer_auth(key);
    }

    let resp = upstream_req.send().await.map_err(|e| {
        let err_text = e.to_string();
        let upstream_for_log = cfg.endpoint_host.clone();
        tracing::warn!(
            upstream = %upstream_for_log,
            error = %err_text,
            "audio transcribe upstream unreachable"
        );
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("asr_upstream_unreachable: 语音识别服务连接失败 ({e})"),
        )
    })?;

    let status = resp.status();
    let body_text = resp.text().await.map_err(|e| {
        let err_text = e.to_string();
        let upstream_for_log = cfg.endpoint_host.clone();
        tracing::warn!(
            upstream = %upstream_for_log,
            error = %err_text,
            "audio transcribe upstream read failed"
        );
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("asr_upstream_read_failed: {e}"),
        )
    })?;

    if !status.is_success() {
        let preview: String = body_text.trim().chars().take(240).collect();
        let upstream_for_log = cfg.endpoint_host.clone();
        tracing::warn!(
            upstream = %upstream_for_log,
            status = status.as_u16(),
            error = %preview,
            "audio transcribe upstream error"
        );
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("asr_upstream_error (HTTP {}): {preview}", status.as_u16()),
        ));
    }

    if let Ok(parsed) = serde_json::from_str::<Value>(&body_text) {
        let text = parsed
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let detected_language = parsed
            .get("language")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let duration = parsed.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
        let elapsed_seconds = parsed
            .get("elapsed_seconds")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let resp_model = parsed
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&effective_model)
            .to_owned();

        return Ok(Json(json!({
            "ok": true,
            "text": text,
            "language": detected_language,
            "duration": duration,
            "model": resp_model,
            "elapsed_seconds": elapsed_seconds,
        })));
    }

    Ok(Json(json!({
        "ok": true,
        "text": body_text.trim(),
        "language": "",
        "duration": 0.0,
        "model": effective_model,
        "elapsed_seconds": 0.0,
    })))
}

/// `GET /api/audio/stream` — WebSocket bridge for real-time PCM16 streaming ASR.
/// Forwards binary 16kHz mono PCM frames & control messages (`{"type":"finish"}` / `{"type":"cancel"}`)
/// to upstream `<asr_ws>/v1/audio/stream` and relays `ready`/`partial`/`segment`/`final`/`error` JSON frames.
pub async fn stream(
    State(state): State<AppState>,
    Query(query): Query<StreamQuery>,
    headers: axum::http::HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, ApiError> {
    let client_ip = client_ip_from_headers(&headers);
    let has_language = query.language.is_some();
    let has_continuous = query.continuous.is_some();
    let has_speaker_verify = query.speaker_verify.is_some();
    let Some(cfg) = resolve_asr_config(&state)? else {
        if let Some((omni_ws_url, _, _)) = resolve_local_omni_audio(&state) {
            let upstream_for_log = omni_ws_url.clone();
            tracing::info!(
                client_ip = %client_ip,
                path = "/api/audio/stream",
                upstream = %upstream_for_log,
                has_language = has_language,
                has_continuous = has_continuous,
                has_speaker_verify = has_speaker_verify,
                "audio stream request"
            );
            return Ok(ws.on_upgrade(move |client_socket| async move {
                omni_audio_stream_ws(client_socket, omni_ws_url).await;
            }));
        }
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "asr_not_configured: 服务端尚未配置语音识别地址 (ASTMORA_ASR_ENDPOINT)",
        ));
    };

    let mut upstream_url = reqwest::Url::parse(&cfg.stream_ws_url)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid ASR WS URL: {e}")))?;
    {
        let mut pairs = upstream_url.query_pairs_mut();
        if let Some(lang) = query
            .language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            pairs.append_pair("language", lang);
        }
        if let Some(prompt) = query
            .prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            pairs.append_pair("prompt", prompt);
        }
        if let Some(cont) = query
            .continuous
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            pairs.append_pair("continuous", cont);
        }
        if let Some(sv) = query
            .speaker_verify
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            pairs.append_pair("speaker_verify", sv);
        }
        if let Some(st) = query
            .speaker_threshold
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            pairs.append_pair("speaker_threshold", st);
        }
    }
    let upstream_url_str = upstream_url.to_string();
    let api_key = cfg.api_key.clone();
    let upstream_for_log = cfg.stream_ws_url.clone();
    tracing::info!(
        client_ip = %client_ip,
        path = "/api/audio/stream",
        upstream = %upstream_for_log,
        has_language = has_language,
        has_continuous = has_continuous,
        has_speaker_verify = has_speaker_verify,
        "audio stream request"
    );

    Ok(ws.on_upgrade(move |client_socket| async move {
        proxy_audio_stream_ws(client_socket, upstream_url_str, api_key).await;
    }))
}

async fn omni_audio_stream_ws(mut client_socket: WebSocket, omni_ws_url: String) {
    let _ = client_socket
        .send(AxumWsMsg::Text(
            json!({
                "type": "ready",
                "streaming": true,
                "model": LOCAL_OMNI_MODEL,
            })
            .to_string()
            .into(),
        ))
        .await;

    let mut pcm16_buf: Vec<u8> = Vec::with_capacity(64_000);
    while let Some(msg) = client_socket.next().await {
        match msg {
            Ok(AxumWsMsg::Binary(bytes)) => {
                if pcm16_buf.len().saturating_add(bytes.len()) <= MAX_AUDIO_UPLOAD_BYTES {
                    pcm16_buf.extend_from_slice(&bytes);
                }
            }
            Ok(AxumWsMsg::Text(raw)) => {
                let Ok(v) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                match v.get("type").and_then(Value::as_str).unwrap_or("") {
                    "cancel" => {
                        let upstream_for_log = omni_ws_url.clone();
                        tracing::info!(
                            frame = "cancel",
                            upstream = %upstream_for_log,
                            "audio stream control frame"
                        );
                        pcm16_buf.clear();
                    }
                    "finish" => {
                        let audio = std::mem::take(&mut pcm16_buf);
                        let upstream_for_log = omni_ws_url.clone();
                        tracing::info!(
                            frame = "finish",
                            upstream = %upstream_for_log,
                            bytes = audio.len(),
                            "audio stream control frame"
                        );
                        match omni_transcribe_pcm16_16k(&omni_ws_url, &audio).await {
                            Ok(text) => {
                                let _ = client_socket
                                    .send(AxumWsMsg::Text(
                                        json!({
                                            "type": "final",
                                            "text": text,
                                            "model": LOCAL_OMNI_MODEL,
                                        })
                                        .to_string()
                                        .into(),
                                    ))
                                    .await;
                            }
                            Err(err) => {
                                let err_message = err.message.clone();
                                let upstream_for_log = omni_ws_url.clone();
                                tracing::warn!(
                                    upstream = %upstream_for_log,
                                    error = %err_message,
                                    "audio stream omni failed"
                                );
                                let _ = client_socket
                                    .send(AxumWsMsg::Text(
                                        json!({
                                            "type": "error",
                                            "code": "omni_asr_failed",
                                            "message": err.message,
                                        })
                                        .to_string()
                                        .into(),
                                    ))
                                    .await;
                            }
                        }
                        break;
                    }
                    _ => {}
                }
            }
            Ok(AxumWsMsg::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }
    let _ = client_socket.close().await;
}

async fn proxy_audio_stream_ws(
    mut client_socket: WebSocket,
    upstream_url: String,
    api_key: Option<String>,
) {
    let mut req = match upstream_url.as_str().into_client_request() {
        Ok(r) => r,
        Err(err) => {
            let _ = client_socket
                .send(AxumWsMsg::Text(
                    json!({"type": "error", "message": format!("ASR 流式地址无效: {err}")})
                        .to_string()
                        .into(),
                ))
                .await;
            let _ = client_socket.close().await;
            return;
        }
    };
    if let Some(key) = api_key.as_deref().filter(|s| !s.is_empty()) {
        if let Ok(val) = WsHeaderValue::from_str(&format!("Bearer {key}")) {
            req.headers_mut().insert("authorization", val);
        }
    }

    let upstream_ws = match tokio::time::timeout(
        Duration::from_secs(10),
        tokio_tungstenite::connect_async(req),
    )
    .await
    {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(err)) => {
            let err_text = err.to_string();
            let upstream_for_log = upstream_url.clone();
            tracing::warn!(
                upstream = %upstream_for_log,
                error = %err_text,
                "audio stream upstream unreachable"
            );
            let _ = client_socket
                .send(AxumWsMsg::Text(
                    json!({"type": "error", "message": format!("asr_upstream_unreachable: {err}")})
                        .to_string()
                        .into(),
                ))
                .await;
            let _ = client_socket.close().await;
            return;
        }
        Err(_) => {
            let upstream_for_log = upstream_url.clone();
            tracing::warn!(
                upstream = %upstream_for_log,
                error = "connect timeout after 10s",
                "audio stream upstream timeout"
            );
            let _ = client_socket
                .send(AxumWsMsg::Text(
                    json!({"type": "error", "message": "asr_upstream_timeout: 流式语音服务连接超时"})
                        .to_string()
                        .into(),
                ))
                .await;
            let _ = client_socket.close().await;
            return;
        }
    };

    let (mut client_tx, mut client_rx) = client_socket.split();
    let (mut upstream_tx, mut upstream_rx) = upstream_ws.split();

    loop {
        tokio::select! {
            client_msg = client_rx.next() => {
                match client_msg {
                    Some(Ok(AxumWsMsg::Binary(data))) => {
                        if upstream_tx.send(UpstreamWsMsg::Binary(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(AxumWsMsg::Text(text))) => {
                        if let Ok(v) = serde_json::from_str::<Value>(text.as_str()) {
                            let frame = v.get("type").and_then(Value::as_str).unwrap_or("");
                            if frame == "finish" || frame == "cancel" {
                                let frame_for_log = frame.to_owned();
                                let upstream_for_log = upstream_url.clone();
                                tracing::info!(
                                    frame = %frame_for_log,
                                    upstream = %upstream_for_log,
                                    "audio stream control frame"
                                );
                            }
                        }
                        if upstream_tx.send(UpstreamWsMsg::Text(text.as_str().to_owned().into())).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(AxumWsMsg::Ping(data))) => {
                        let _ = upstream_tx.send(UpstreamWsMsg::Ping(data)).await;
                    }
                    Some(Ok(AxumWsMsg::Pong(data))) => {
                        let _ = upstream_tx.send(UpstreamWsMsg::Pong(data)).await;
                    }
                    Some(Ok(AxumWsMsg::Close(_))) | None => {
                        let _ = upstream_tx.send(UpstreamWsMsg::Close(None)).await;
                        break;
                    }
                    Some(Err(_)) => break,
                }
            }
            upstream_msg = upstream_rx.next() => {
                match upstream_msg {
                    Some(Ok(UpstreamWsMsg::Text(text))) => {
                        if client_tx.send(AxumWsMsg::Text(text.as_str().to_owned().into())).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(UpstreamWsMsg::Binary(data))) => {
                        if client_tx.send(AxumWsMsg::Binary(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(UpstreamWsMsg::Ping(data))) => {
                        let _ = client_tx.send(AxumWsMsg::Ping(data)).await;
                    }
                    Some(Ok(UpstreamWsMsg::Pong(data))) => {
                        let _ = client_tx.send(AxumWsMsg::Pong(data)).await;
                    }
                    Some(Ok(UpstreamWsMsg::Close(_))) | None => {
                        let upstream_for_log = upstream_url.clone();
                        tracing::warn!(
                            upstream = %upstream_for_log,
                            error = "upstream closed",
                            "audio stream upstream closed"
                        );
                        let _ = client_tx.send(AxumWsMsg::Close(None)).await;
                        break;
                    }
                    Some(Ok(UpstreamWsMsg::Frame(_))) => {}
                    Some(Err(err)) => {
                        let err_text = err.to_string();
                        let upstream_for_log = upstream_url.clone();
                        tracing::warn!(
                            upstream = %upstream_for_log,
                            error = %err_text,
                            "audio stream upstream error"
                        );
                        break;
                    }
                }
            }
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct VoiceprintSettingsBody {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub threshold: Option<f32>,
}

/// `GET /api/audio/voiceprint` — Fetch enrolled voiceprint profiles and verification settings.
pub async fn voiceprint_status(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let (enabled, threshold) = resolve_voiceprint_settings(&state);
    let Some(cfg) = resolve_asr_config(&state)? else {
        return Ok(Json(json!({
            "available": false,
            "enrolled": false,
            "enabled": enabled,
            "threshold": threshold,
            "profiles_count": 0,
            "profiles": [],
            "error": "asr_not_configured",
        })));
    };
    let url = format!("{}/status", voiceprint_base_url(&cfg));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(ASR_PROBE_TIMEOUT_SECS + 3))
        .no_proxy()
        .build()
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut req = client.get(&url);
    if let Some(key) = cfg.api_key.as_deref() {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("voiceprint_upstream_unreachable: 声纹服务不可达 ({e})"),
        )
    })?;
    let status = resp.status();
    let mut body: Value = resp
        .json()
        .await
        .unwrap_or_else(|_| json!({ "available": false }));
    if !status.is_success() {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("voiceprint status HTTP {}", status.as_u16()),
        ));
    }
    if let Some(map) = body.as_object_mut() {
        map.insert("enabled".to_owned(), json!(enabled));
        map.insert("threshold".to_owned(), json!(threshold));
    }
    Ok(Json(body))
}

async fn proxy_voiceprint_multipart(
    state: &AppState,
    subpath: &str,
    mut multipart: Multipart,
) -> Result<Json<Value>, ApiError> {
    let Some(cfg) = resolve_asr_config(state)? else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "asr_not_configured: 服务端尚未配置语音识别服务",
        ));
    };

    let mut form = reqwest::multipart::Form::new();
    let mut has_file = false;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("multipart 读取失败: {e}")))?
    {
        let field_name = field.name().unwrap_or("").to_owned();
        if field_name.is_empty() {
            continue;
        }
        let file_name = field.file_name().map(str::to_owned);
        let content_type = field.content_type().map(str::to_owned);
        let bytes = field
            .bytes()
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("音频读取失败: {e}")))?;
        if field_name == "file" || file_name.is_some() {
            has_file = true;
            let fname = file_name.unwrap_or_else(|| "voiceprint.wav".to_owned());
            let raw_vec = bytes.to_vec();
            let part = match content_type.as_deref() {
                Some(ct) => reqwest::multipart::Part::bytes(raw_vec.clone())
                    .file_name(fname.clone())
                    .mime_str(ct)
                    .unwrap_or_else(|_| reqwest::multipart::Part::bytes(raw_vec).file_name(fname)),
                None => reqwest::multipart::Part::bytes(raw_vec).file_name(fname),
            };
            form = form.part("file", part);
        } else {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            form = form.text(field_name, text);
        }
    }
    if !has_file {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "voiceprint_missing_file: 缺少音频文件字段 file",
        ));
    }

    let url = format!("{}/{subpath}", voiceprint_base_url(&cfg));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .no_proxy()
        .build()
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut req = client.post(&url).multipart(form);
    if let Some(key) = cfg.api_key.as_deref() {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("voiceprint_upstream_unreachable: 声纹服务连接失败 ({e})"),
        )
    })?;
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .unwrap_or_else(|_| json!({ "detail": "invalid response" }));
    if !status.is_success() {
        let msg = body
            .get("detail")
            .and_then(Value::as_str)
            .unwrap_or("声纹处理失败");
        let code = if status.is_client_error() {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::BAD_GATEWAY
        };
        return Err(ApiError::new(code, msg.to_owned()));
    }
    Ok(Json(body))
}

/// `POST /api/audio/voiceprint/enroll` — Enroll or append a speaker voiceprint sample.
pub async fn voiceprint_enroll(
    State(state): State<AppState>,
    multipart: Multipart,
) -> Result<Json<Value>, ApiError> {
    let mut res = proxy_voiceprint_multipart(&state, "enroll", multipart).await?;
    let (enabled, threshold) = resolve_voiceprint_settings(&state);
    if let Some(map) = res.0.as_object_mut() {
        map.insert("enabled".to_owned(), json!(enabled));
        map.insert("threshold".to_owned(), json!(threshold));
    }
    Ok(res)
}

/// `POST /api/audio/voiceprint/verify` — Verify an audio sample against enrolled voiceprints.
pub async fn voiceprint_verify(
    State(state): State<AppState>,
    multipart: Multipart,
) -> Result<Json<Value>, ApiError> {
    proxy_voiceprint_multipart(&state, "verify", multipart).await
}

/// `DELETE /api/audio/voiceprint/{profile_id}` — Remove an enrolled voiceprint profile (or `all`).
pub async fn voiceprint_delete(
    State(state): State<AppState>,
    Path(profile_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let Some(cfg) = resolve_asr_config(&state)? else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "asr_not_configured",
        ));
    };
    let clean_id: String = profile_id
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if clean_id.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid voiceprint profile_id",
        ));
    }
    let url = format!("{}/{}", voiceprint_base_url(&cfg), clean_id);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .no_proxy()
        .build()
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut req = client.delete(&url);
    if let Some(key) = cfg.api_key.as_deref() {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("voiceprint delete failed: {e}"),
        )
    })?;
    let body: Value = resp
        .json()
        .await
        .unwrap_or_else(|_| json!({ "ok": true }));
    Ok(Json(body))
}

/// `PUT /api/audio/voiceprint/settings` — Update voiceprint gate enabled state / similarity threshold.
pub async fn voiceprint_update_settings(
    State(state): State<AppState>,
    Json(body): Json<VoiceprintSettingsBody>,
) -> Result<Json<Value>, ApiError> {
    if let Some(enabled) = body.enabled {
        state.config.upsert_item(UpsertConfigItem {
            key: "ASTMORA_VOICEPRINT_ENABLED".to_owned(),
            value: if enabled { "true" } else { "false" }.to_owned(),
            category: Some("llm".to_owned()),
            description: Some("语音通话是否开启主人声纹过滤（过滤旁人/电视声）".to_owned()),
            is_secret: Some(false),
            inject_env: Some(true),
            enabled: Some(true),
            preserve_secret_if_empty: false,
        })?;
    }
    if let Some(threshold) = body.threshold {
        if threshold.is_finite() {
            let clamped = threshold.clamp(0.25, 0.90);
            state.config.upsert_item(UpsertConfigItem {
                key: "ASTMORA_VOICEPRINT_THRESHOLD".to_owned(),
                value: format!("{clamped:.2}"),
                category: Some("llm".to_owned()),
                description: Some("主人声纹匹配余弦相似度阈值 (0.25~0.90)".to_owned()),
                is_secret: Some(false),
                inject_env: Some(true),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })?;
        }
    }
    let (enabled, threshold) = resolve_voiceprint_settings(&state);
    Ok(Json(json!({
        "ok": true,
        "enabled": enabled,
        "threshold": threshold,
    })))
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, sync::Arc};

    use async_trait::async_trait;
    use axum::{routing::post, Router};
    use tempfile::tempdir;
    use tokio::sync::watch;
    use tower::ServiceExt;

    use super::*;
    use crate::{
        bus::AttentionBus,
        capability::CapabilityRegistry,
        config::{ConfigStore, UpsertConfigItem},
        devices::DeviceHub,
        domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
        llm::{
            AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
            LlmError, LlmHub, LlmStore,
        },
        memory::MemoryStore,
        runtime::{CompactPolicy, Runtime},
    };

    struct EchoLlm;

    #[async_trait]
    impl LlmClient for EchoLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Ok(CompletionResponse {
                id: "echo".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    fn test_state(dir: &tempfile::TempDir) -> AppState {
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
            Arc::new(EchoLlm),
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
        AppState {
            llm,
            runtime,
            workspace_root: dir.path().to_path_buf(),
            bus: AttentionBus::in_memory().unwrap(),
            devices: DeviceHub::in_memory().unwrap(),
            shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
            config: ConfigStore::in_memory().unwrap(),
        }
    }

    #[test]
    fn normalize_endpoint_handles_base_v1_and_full_paths() {
        let (u1, ws1, h1, host1) = normalize_asr_endpoint("http://127.0.0.1:11436").ok().unwrap();
        assert_eq!(u1, "http://127.0.0.1:11436/v1/audio/transcriptions");
        assert_eq!(ws1, "ws://127.0.0.1:11436/v1/audio/stream");
        assert_eq!(h1, "http://127.0.0.1:11436/health");
        assert_eq!(host1, "127.0.0.1:11436");

        let (u2, ws2, _, _) = normalize_asr_endpoint("http://192.168.31.104:11436/v1/")
            .ok()
            .unwrap();
        assert_eq!(u2, "http://192.168.31.104:11436/v1/audio/transcriptions");
        assert_eq!(ws2, "ws://192.168.31.104:11436/v1/audio/stream");

        let (u3, ws3, _, _) =
            normalize_asr_endpoint("https://asr.example.com/v1/audio/transcriptions")
                .ok()
                .unwrap();
        assert_eq!(u3, "https://asr.example.com/v1/audio/transcriptions");
        assert_eq!(ws3, "wss://asr.example.com/v1/audio/stream");

        assert!(normalize_asr_endpoint("http://169.254.169.254/latest").is_err());
        assert!(normalize_asr_endpoint("http://user:pass@127.0.0.1:11436").is_err());
        assert!(normalize_asr_endpoint("ftp://127.0.0.1:11436").is_err());
    }

    #[tokio::test]
    async fn returns_503_when_asr_not_configured() {
        let dir = tempdir().unwrap();
        let state = test_state(&dir);
        // Ensure env doesn't leak into unit test
        if std::env::var("ASTMORA_ASR_ENDPOINT").is_ok() {
            return;
        }
        let app = Router::new()
            .route("/api/audio/transcriptions", post(transcribe))
            .with_state(state);

        let req = Request::builder()
            .method("POST")
            .uri("/api/audio/transcriptions?filename=test.m4a")
            .header("content-type", "audio/mp4")
            .body(Body::from(vec![1u8, 2, 3, 4]))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(body["error"]
            .as_str()
            .unwrap_or("")
            .contains("asr_not_configured"));
    }

    #[tokio::test]
    async fn proxies_raw_binary_and_multipart_to_upstream_asr() {
        let mock_upstream = Router::new().route(
            "/v1/audio/transcriptions",
            post(|mut mp: Multipart| async move {
                let mut got_file = false;
                let mut got_name = String::new();
                let mut got_lang = String::new();
                while let Some(field) = mp.next_field().await.unwrap() {
                    match field.name().unwrap_or("") {
                        "file" => {
                            got_name = field.file_name().unwrap_or("").to_owned();
                            let bytes = field.bytes().await.unwrap();
                            got_file = !bytes.is_empty();
                        }
                        "language" => {
                            got_lang = field.text().await.unwrap_or_default();
                        }
                        _ => {}
                    }
                }
                assert!(got_file);
                Json(json!({
                    "text": format!("识别成功:{got_name}:{got_lang}"),
                    "language": "Chinese",
                    "duration": 2.5,
                    "model": "qwen3-asr-1.7b",
                    "elapsed_seconds": 0.42
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, mock_upstream).await.unwrap();
        });

        let dir = tempdir().unwrap();
        let state = test_state(&dir);
        state
            .config
            .upsert_item(UpsertConfigItem {
                key: "ASTMORA_ASR_ENDPOINT".to_owned(),
                value: format!("http://{addr}"),
                category: Some("llm".to_owned()),
                description: None,
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .unwrap();

        let app = Router::new()
            .route("/api/audio/transcriptions", post(transcribe))
            .with_state(state);

        // 1. Raw binary upload with query params
        let req = Request::builder()
            .method("POST")
            .uri("/api/audio/transcriptions?filename=clip.m4a&language=zh")
            .header("content-type", "audio/mp4")
            .body(Body::from(b"FAKE_AUDIO_BYTES".to_vec()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["ok"], json!(true));
        assert_eq!(body["text"], json!("识别成功:clip.m4a:zh"));
        assert_eq!(body["language"], json!("Chinese"));

        // 2. Standard OpenAI multipart/form-data upload
        let boundary = "----AstmoraTestBoundary";
        let multipart_body = format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"note.wav\"\r\n\
             Content-Type: audio/wav\r\n\r\n\
             RIFFDATA\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"language\"\r\n\r\n\
             en\r\n\
             --{boundary}--\r\n"
        );
        let req2 = Request::builder()
            .method("POST")
            .uri("/api/audio/transcriptions")
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(multipart_body))
            .unwrap();
        let resp2 = app.oneshot(req2).await.unwrap();
        assert_eq!(resp2.status(), StatusCode::OK);
        let bytes2 = axum::body::to_bytes(resp2.into_body(), 4096).await.unwrap();
        let body2: Value = serde_json::from_slice(&bytes2).unwrap();
        assert_eq!(body2["text"], json!("识别成功:note.wav:en"));
    }

    #[tokio::test]
    async fn proxies_websocket_audio_stream_to_upstream() {
        use axum::routing::get;

        let mock_upstream = Router::new().route(
            "/v1/audio/stream",
            get(|ws: WebSocketUpgrade| async move {
                ws.on_upgrade(|mut sock| async move {
                    let _ = sock
                        .send(AxumWsMsg::Text(
                            json!({"type":"ready","refine_model":"qwen3-asr-1.7b"})
                                .to_string()
                                .into(),
                        ))
                        .await;
                    let mut pcm_bytes = 0usize;
                    while let Some(Ok(msg)) = sock.next().await {
                        match msg {
                            AxumWsMsg::Binary(b) => {
                                pcm_bytes += b.len();
                                let _ = sock
                                    .send(AxumWsMsg::Text(
                                        json!({"type":"partial","text":format!("流式{pcm_bytes}")})
                                            .to_string()
                                            .into(),
                                    ))
                                    .await;
                            }
                            AxumWsMsg::Text(t) if t.contains("finish") => {
                                let _ = sock
                                    .send(AxumWsMsg::Text(
                                        json!({"type":"final","text":format!("最终{pcm_bytes}")})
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
        );
        let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_addr = up_listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(up_listener, mock_upstream).await.unwrap();
        });

        let dir = tempdir().unwrap();
        let state = test_state(&dir);
        state
            .config
            .upsert_item(UpsertConfigItem {
                key: "ASTMORA_ASR_ENDPOINT".to_owned(),
                value: format!("http://{up_addr}/v1/audio/transcriptions"),
                category: Some("llm".to_owned()),
                description: None,
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .unwrap();

        let proxy_app = Router::new()
            .route("/api/audio/stream", get(stream))
            .with_state(state);
        let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(proxy_listener, proxy_app).await.unwrap();
        });

        let (mut ws, _) =
            tokio_tungstenite::connect_async(format!("ws://{proxy_addr}/api/audio/stream?language=zh"))
                .await
                .unwrap();

        let ready = ws.next().await.unwrap().unwrap().into_text().unwrap();
        assert!(ready.contains("\"type\":\"ready\""));

        ws.send(UpstreamWsMsg::Binary(vec![0u8; 3200].into()))
            .await
            .unwrap();
        let partial = ws.next().await.unwrap().unwrap().into_text().unwrap();
        assert!(partial.contains("流式3200"));

        ws.send(UpstreamWsMsg::Text("{\"type\":\"finish\"}".into()))
            .await
            .unwrap();
        let final_msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
        assert!(final_msg.contains("最终3200"));
    }

    #[test]
    fn normalize_tts_endpoint_handles_base_v1_and_full_paths() {
        let (s1, v1, h1, host1) = normalize_tts_endpoint("http://192.168.31.104:11437")
            .ok()
            .unwrap();
        assert_eq!(s1, "http://192.168.31.104:11437/v1/audio/speech");
        assert_eq!(v1, "http://192.168.31.104:11437/v1/audio/voices");
        assert_eq!(h1, "http://192.168.31.104:11437/health");
        assert_eq!(host1, "192.168.31.104:11437");

        let (s2, v2, _, _) = normalize_tts_endpoint("http://127.0.0.1:11437/v1/")
            .ok()
            .unwrap();
        assert_eq!(s2, "http://127.0.0.1:11437/v1/audio/speech");
        assert_eq!(v2, "http://127.0.0.1:11437/v1/audio/voices");

        let (s3, v3, _, _) = normalize_tts_endpoint("https://tts.example.com/v1/audio/speech")
            .ok()
            .unwrap();
        assert_eq!(s3, "https://tts.example.com/v1/audio/speech");
        assert_eq!(v3, "https://tts.example.com/v1/audio/voices");

        assert!(normalize_tts_endpoint("http://169.254.169.254/latest").is_err());
    }

    #[tokio::test]
    async fn proxies_tts_speech_to_upstream() {
        let mock_upstream = Router::new().route(
            "/v1/audio/speech",
            post(|Json(body): Json<Value>| async move {
                let text = body["input"].as_str().unwrap_or("");
                let voice = body["voice"].as_str().unwrap_or("");
                let wav_bytes = format!("RIFF:{voice}:{text}").into_bytes();
                Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_TYPE, "audio/wav")
                    .header("x-audio-sample-rate", "24000")
                    .body(Body::from(wav_bytes))
                    .unwrap()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, mock_upstream).await.unwrap();
        });

        let dir = tempdir().unwrap();
        let state = test_state(&dir);
        state
            .config
            .upsert_item(UpsertConfigItem {
                key: "ASTMORA_TTS_ENDPOINT".to_owned(),
                value: format!("http://{addr}"),
                category: Some("llm".to_owned()),
                description: None,
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .unwrap();

        let app = Router::new()
            .route("/api/audio/speech", post(speech))
            .with_state(state);

        let req = Request::builder()
            .method("POST")
            .uri("/api/audio/speech")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"input":"你好智能中枢","voice":"Vivian"}"#))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get("x-audio-sample-rate")
                .and_then(|v| v.to_str().ok()),
            Some("24000")
        );
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        assert_eq!(bytes.as_ref(), b"RIFF:Vivian:\xe4\xbd\xa0\xe5\xa5\xbd\xe6\x99\xba\xe8\x83\xbd\xe4\xb8\xad\xe6\x9e\xa2");
    }

    #[tokio::test]
    async fn cute_robot_style_uses_deterministic_pcm_dsp_without_stochastic_instructions() {
        use std::sync::{Arc, Mutex};

        let captured_instructions: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_clone = captured_instructions.clone();

        let sr = 24_000u32;
        let sample_count = 4_800usize; // 200ms
        let mut raw_pcm = Vec::with_capacity(sample_count * 2);
        for i in 0..sample_count {
            let s = (2.0 * std::f64::consts::PI * 300.0 * (i as f64) / (sr as f64)).sin() * 0.5;
            let q = (s * 32767.0).round() as i16;
            raw_pcm.extend_from_slice(&q.to_le_bytes());
        }
        let raw_pcm_resp = raw_pcm.clone();

        let mock_upstream = Router::new().route(
            "/v1/audio/speech",
            post(move |Json(body): Json<Value>| {
                let captured = captured_clone.clone();
                let pcm = raw_pcm_resp.clone();
                async move {
                    let instr = body
                        .get("instructions")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    captured.lock().unwrap().push(instr);
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_TYPE, "audio/pcm")
                        .header("x-audio-sample-rate", "24000")
                        .body(Body::from(pcm))
                        .unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, mock_upstream).await.unwrap();
        });

        let dir = tempdir().unwrap();
        let state = test_state(&dir);
        for (k, v) in [
            ("ASTMORA_TTS_ENDPOINT", format!("http://{addr}")),
            ("ASTMORA_ROBOT_PERSONA", "girl".to_owned()),
            ("ASTMORA_ROBOT_VOICE_STYLE", "cute_robot".to_owned()),
        ] {
            state
                .config
                .upsert_item(UpsertConfigItem {
                    key: k.to_owned(),
                    value: v,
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
            .route("/api/audio/speech", post(speech))
            .with_state(state.clone());

        // 1. cute_robot mode: no hidden instructions sent upstream, PCM is deterministically shaped
        let req_cute = Request::builder()
            .method("POST")
            .uri("/api/audio/speech")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"input":"晚上好呀，今天辛苦啦","response_format":"pcm","stream":true}"#,
            ))
            .unwrap();
        let resp_cute = app.clone().oneshot(req_cute).await.unwrap();
        assert_eq!(resp_cute.status(), StatusCode::OK);
        let cute_bytes = axum::body::to_bytes(resp_cute.into_body(), 65536).await.unwrap();
        assert!(!cute_bytes.is_empty());
        assert_eq!(cute_bytes.len() % 2, 0);
        assert_ne!(cute_bytes.as_ref(), raw_pcm.as_slice(), "cute_robot must shape PCM audio");

        // 2. natural mode: PCM passes through bit-for-bit untouched
        state
            .config
            .upsert_item(UpsertConfigItem {
                key: "ASTMORA_ROBOT_VOICE_STYLE".to_owned(),
                value: "natural".to_owned(),
                category: Some("llm".to_owned()),
                description: None,
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .unwrap();
        let req_nat = Request::builder()
            .method("POST")
            .uri("/api/audio/speech")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"input":"晚上好呀，今天辛苦啦","response_format":"pcm","stream":true}"#,
            ))
            .unwrap();
        let resp_nat = app.oneshot(req_nat).await.unwrap();
        assert_eq!(resp_nat.status(), StatusCode::OK);
        let nat_bytes = axum::body::to_bytes(resp_nat.into_body(), 65536).await.unwrap();
        assert_eq!(nat_bytes.as_ref(), raw_pcm.as_slice(), "natural mode must pass PCM untouched");

        let seen = captured_instructions.lock().unwrap().clone();
        assert_eq!(seen, vec![None, None], "must never inject unstable hidden TTS instructions");
    }

    #[test]
    fn clean_omni_asr_transcript_strips_wrappers_and_dataset_leaks() {
        assert_eq!(
            clean_omni_asr_transcript("The text of the given speech is: 帮我看看现在几点了"),
            "帮我看看现在几点了"
        );
        assert_eq!(
            clean_omni_asr_transcript("The transcription is: \"好的知道了\""),
            "好的知道了"
        );
        assert_eq!(
            clean_omni_asr_transcript("Answer: 外卖还没到呢。"),
            "外卖还没到呢。"
        );
        assert_eq!(
            clean_omni_asr_transcript("Answer: <|SOA|>10_aidatatang_200zh<|EOA|>"),
            ""
        );
    }

    #[test]
    fn client_ip_from_headers_prefers_forwarded_for_then_real_ip() {
        let mut headers = axum::http::HeaderMap::new();
        assert_eq!(client_ip_from_headers(&headers), "unknown");
        headers.insert(
            "x-real-ip",
            axum::http::HeaderValue::from_static("10.0.0.9"),
        );
        assert_eq!(client_ip_from_headers(&headers), "10.0.0.9");
        headers.insert(
            "x-forwarded-for",
            axum::http::HeaderValue::from_static("203.0.113.7, 10.0.0.1"),
        );
        assert_eq!(client_ip_from_headers(&headers), "203.0.113.7");
    }
}
