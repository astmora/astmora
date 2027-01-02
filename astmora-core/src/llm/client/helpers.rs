#![allow(unused_imports)]
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use arc_swap::ArcSwap;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use crate::llm::{
    error::{is_network_connect_text, is_quota_billing_text, is_router_error_text, transport_message, LlmError},
    oauth::{OpenAiOAuthEndpoints, OpenAiOAuthManager},
    protocol::{build_upstream_payload_with_format, SseDecoder},
    store::{is_vendor_auth_rejected_text, AutoModelHealthSnapshot, LlmStore},
    transport::{
        is_cancelled, is_retryable_http_body, llm_max_retries, llm_stream_retries, llm_timeout,
        parse_retry_after_secs, probe_gateway_reachable, retry_backoff_delay_with_jitter,
        send_for_stream_with_timeouts, sleep_with_cancel, stream_stall_timeout,
        streaming_http_client, wait_cancel, HEADER_TIMEOUT, MAX_HEADER_STALL_RETRIES,
    },
    types::{
        CallLogEntry, CompletionRequest, CompletionResponse, FallbackPolicy, LlmMessage,
        LlmStreamEvent, ModelConfig, ModelGroupConfig, ModelRoute, Protocol, ProviderConfig,
        ResponseFormat,
    },
    vendor::Vendor,
};

use super::*;

/// Derive a deterministic UUID-shaped sticky conversation ID (`x-grok-conv-id`)
/// from a session window ID so xAI/Grok routes pin multi-round turns onto the same
/// KV prefix cache shard.
pub(super) fn format_grok_conv_id(window_id: &str) -> Option<String> {
    let raw = window_id.trim();
    if raw.is_empty() {
        return None;
    }
    // Map concurrent `bg-live-*` multi-window clones onto `brain-ops`'s sticky KV shard.
    let trimmed = if crate::domain::is_live_branch_session_id(raw) {
        crate::domain::BRAIN_OPS_SESSION_ID
    } else {
        raw
    };
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for (i, b) in trimmed.as_bytes().iter().enumerate() {
        h1 ^= (*b as u64).wrapping_add(i as u64);
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= (*b as u64).wrapping_mul(31).wrapping_add((i as u64) << 3);
        h2 = h2.wrapping_mul(0x100000001b3);
    }
    // Stamp RFC-4122 v4/variant nibbles so strict UUID validators accept it.
    let bytes = [
        ((h1 >> 56) & 0xff) as u8,
        ((h1 >> 48) & 0xff) as u8,
        ((h1 >> 40) & 0xff) as u8,
        ((h1 >> 32) & 0xff) as u8,
        ((h1 >> 24) & 0xff) as u8,
        ((h1 >> 16) & 0xff) as u8,
        ((((h1 >> 8) & 0x0f) as u8) | 0x40),
        (h1 & 0xff) as u8,
        ((((h2 >> 56) & 0x3f) as u8) | 0x80),
        ((h2 >> 48) & 0xff) as u8,
        ((h2 >> 40) & 0xff) as u8,
        ((h2 >> 32) & 0xff) as u8,
        ((h2 >> 24) & 0xff) as u8,
        ((h2 >> 16) & 0xff) as u8,
        ((h2 >> 8) & 0xff) as u8,
        (h2 & 0xff) as u8,
    ];
    Some(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    ))
}

/// Returns `true` when `route` targets an xAI/Grok model — either directly (`Vendor::Grok`)
/// or proxied through a custom/router gateway (e.g. `hub.astmora.ai`) where `upstream_model`
/// or `model_id` carries a `grok` model leaf.
pub(super) fn is_grok_model_route(route: &ModelRoute) -> bool {
    if route.vendor == Vendor::Grok {
        return true;
    }
    let upstream_leaf = route
        .upstream_model
        .rsplit('/')
        .next()
        .unwrap_or(&route.upstream_model)
        .trim()
        .to_ascii_lowercase();
    let model_leaf = route
        .model_id
        .rsplit('/')
        .next()
        .unwrap_or(&route.model_id)
        .trim()
        .to_ascii_lowercase();
    upstream_leaf.starts_with("grok") || model_leaf.starts_with("grok")
}

pub(super) fn apply_route_auth_and_headers(
    mut req: reqwest::RequestBuilder,
    route: &ModelRoute,
    protocol: Protocol,
    grok_conv_id: Option<&str>,
) -> reqwest::RequestBuilder {
    let key = route.api_key.trim();
    if !key.is_empty() {
        if protocol == Protocol::AnthropicMessages {
            req = req.header("x-api-key", key);
        } else {
            req = req.bearer_auth(key);
        }
    }
    let mut has_anthropic_version = false;
    let mut has_grok_conv_id = false;
    if let Some(headers) = route.extra_headers.as_object() {
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("anthropic-version") {
                has_anthropic_version = true;
            }
            if k.eq_ignore_ascii_case("x-grok-conv-id") {
                has_grok_conv_id = true;
            }
            if let Some(val) = v.as_str() {
                req = req.header(k, val);
            }
        }
    }
    if protocol == Protocol::AnthropicMessages && !has_anthropic_version {
        req = req.header("anthropic-version", "2023-06-01");
    }
    if is_grok_model_route(route) && !has_grok_conv_id {
        if let Some(conv_id) = grok_conv_id {
            req = req.header("x-grok-conv-id", conv_id);
        }
    }
    req
}

pub(super) const MAX_LOG_BODY_BYTES: usize = 64 * 1024;

pub(crate) fn sanitize_log_payload(val: &Value) -> Value {
    let scrubbed = scrub_base64_in_value(val);
    let serialized = serde_json::to_string(&scrubbed).unwrap_or_default();
    if serialized.len() <= MAX_LOG_BODY_BYTES {
        return scrubbed;
    }
    let preview: String = serialized.chars().take(2048).collect();
    json!({
        "_truncated": true,
        "original_bytes": serialized.len(),
        "preview": preview,
    })
}

pub(super) fn scrub_base64_in_value(val: &Value) -> Value {
    match val {
        Value::String(s) => {
            if s.starts_with("data:image/") && s.contains(";base64,") {
                Value::String(format!("[base64_image_omitted:{}B]", s.len()))
            } else {
                Value::String(s.clone())
            }
        }
        Value::Array(arr) => Value::Array(arr.iter().map(scrub_base64_in_value).collect()),
        Value::Object(map) => {
            let is_base64_source = map.get("type").and_then(Value::as_str) == Some("base64")
                && map.contains_key("data");
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if is_base64_source && k == "data" {
                    if let Some(s) = v.as_str() {
                        out.insert(
                            k.clone(),
                            Value::String(format!("[base64_image_omitted:{}B]", s.len())),
                        );
                        continue;
                    }
                }
                out.insert(k.clone(), scrub_base64_in_value(v));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

pub(super) fn first_env(keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

pub(super) fn infer_protocol_from_url(endpoint: &str) -> Protocol {
    let trimmed = endpoint.trim_end_matches('/');
    if trimmed.ends_with("/responses") {
        Protocol::OpenAiResponses
    } else if trimmed.ends_with("/messages") {
        Protocol::AnthropicMessages
    } else {
        Protocol::OpenAiChat
    }
}

pub(super) fn split_endpoint_url(endpoint: &str) -> (String, Option<String>) {
    let trimmed = endpoint.trim().trim_end_matches('/');
    for suffix in ["/v1/chat/completions", "/v1/responses", "/v1/messages"] {
        if let Some(base) = trimmed.strip_suffix(suffix) {
            return (
                base.trim_end_matches('/').to_owned(),
                Some(suffix.to_owned()),
            );
        }
    }
    for suffix in ["/chat/completions", "/responses", "/messages"] {
        if let Some(base) = trimmed.strip_suffix(suffix) {
            return (
                base.trim_end_matches('/').to_owned(),
                Some(suffix.to_owned()),
            );
        }
    }
    (trimmed.to_owned(), None)
}

pub(super) fn is_compute_share_proxy_endpoint(ep: &ProviderConfig) -> bool {
    ep.id.trim().starts_with("share.")
        || ep
            .base_url
            .to_ascii_lowercase()
            .contains("/api/compute-share/proxy/")
}

pub(super) fn upstream_models_url(base_url: &str) -> Option<String> {
    let trimmed = base_url
        .trim()
        .trim_end_matches('/')
        .trim_end_matches("/chat/completions")
        .trim_end_matches("/responses")
        .trim_end_matches("/messages")
        .trim_end_matches('/');
    if trimmed.is_empty() || (!trimmed.starts_with("http://") && !trimmed.starts_with("https://")) {
        return None;
    }
    if trimmed.ends_with("/models") {
        return Some(trimmed.to_owned());
    }
    let last_segment = trimmed.rsplit('/').next().unwrap_or("");
    if last_segment.starts_with('v')
        && last_segment.len() >= 2
        && last_segment[1..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    {
        Some(format!("{trimmed}/models"))
    } else {
        Some(format!("{trimmed}/v1/models"))
    }
}

pub(super) fn apply_provider_auth_and_headers(
    mut req: reqwest::RequestBuilder,
    ep: &ProviderConfig,
) -> reqwest::RequestBuilder {
    let key = ep.api_key.trim();
    if !key.is_empty() {
        if ep.default_protocol == Protocol::AnthropicMessages {
            req = req.header("x-api-key", key);
        } else {
            req = req.bearer_auth(key);
        }
    }
    let mut has_anthropic_version = false;
    if let Some(headers) = ep.extra_headers.as_object() {
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("anthropic-version") {
                has_anthropic_version = true;
            }
            if let Some(val) = v.as_str() {
                req = req.header(k, val);
            }
        }
    }
    if ep.default_protocol == Protocol::AnthropicMessages && !has_anthropic_version {
        req = req.header("anthropic-version", "2023-06-01");
    }
    req
}

/// Extract plain text from a Responses API message item's `content` (either string or array of
/// `{type: "input_text" | "text", text: "..."}` parts).
pub(super) fn extract_responses_item_text(item: &Value) -> String {
    match item.get("content") {
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| {
                p.get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// OpenAI "Sign in with ChatGPT" (`chatgpt.tokens.use.direct`) enforces a narrower
/// `/v1/responses` contract than API-key billing:
/// - `store: false` and `stream: true` are mandatory
/// - top-level `instructions` is required (system messages inside `input[]` are hoisted out)
/// - fields such as `max_output_tokens`, `temperature`, `prompt_cache_key`, etc. are rejected
///   with HTTP 400 Unsupported parameter.
pub fn sanitize_openai_oauth_responses_payload(payload: &mut Value) {
    let Some(map) = payload.as_object_mut() else {
        return;
    };
    map.insert("stream".into(), json!(true));
    map.insert("store".into(), json!(false));

    let mut instruction_parts: Vec<String> = Vec::new();
    if let Some(existing) = map
        .get("instructions")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        instruction_parts.push(existing.to_owned());
    }

    if let Some(Value::Array(items)) = map.get_mut("input") {
        let mut kept = Vec::with_capacity(items.len());
        for mut item in items.drain(..) {
            let is_system = item
                .get("role")
                .and_then(Value::as_str)
                .is_some_and(|r| r.eq_ignore_ascii_case("system"));
            if is_system {
                let text = extract_responses_item_text(&item);
                if !text.is_empty() {
                    instruction_parts.push(text);
                }
                continue;
            }
            let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
            if item_type == "reasoning" {
                let has_encrypted = item
                    .get("encrypted_content")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());
                let valid_openai_id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.starts_with("rs"));
                if !has_encrypted || !valid_openai_id {
                    continue;
                }
            } else if item_type == "message" {
                if let Some(obj) = item.as_object_mut() {
                    obj.remove("id");
                }
            } else if item_type == "function_call" {
                if let Some(obj) = item.as_object_mut() {
                    let missing_call_id = obj
                        .get("call_id")
                        .and_then(Value::as_str)
                        .is_none_or(|s| s.trim().is_empty());
                    if missing_call_id {
                        if let Some(id_val) = obj.get("id").cloned() {
                            obj.insert("call_id".into(), id_val);
                        }
                    }
                    obj.remove("id");
                }
            }
            kept.push(item);
        }
        if kept.is_empty() {
            kept.push(json!({
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": "." }],
            }));
        }
        *items = kept;
    }

    let instructions = if instruction_parts.is_empty() {
        "You are a helpful assistant.".to_owned()
    } else {
        instruction_parts.join("\n\n")
    };
    map.insert("instructions".into(), json!(instructions));

    for unsupported in [
        "max_output_tokens",
        "temperature",
        "prompt_cache_key",
        "prompt_cache_retention",
        "safety_identifier",
        "user",
        "background",
        "conversation",
        "max_tool_calls",
        "metadata",
        "moderation",
        "multi_agent",
        "prompt",
        "top_logprobs",
        "top_p",
        "truncation",
        "previous_response_id",
        "service_tier",
        "stream_options",
    ] {
        map.remove(unsupported);
    }
}

/// Detects OpenAI Responses API HTTP 400 errors caused by replayed item IDs or cross-provider /
/// cross-organization `encrypted_content` in `input[]` (e.g. `Invalid 'input[0].id': '..._rs'.
/// Expected an ID that begins with 'rs'.` or unverifiable `encrypted_content`).
pub(super) fn is_responses_replay_artifact_400(snippet: &str) -> bool {
    let lower = snippet.to_ascii_lowercase();
    if lower.contains("encrypted_content") {
        return true;
    }
    lower.contains("input[")
        && (lower.contains(".id")
            || lower.contains("expected an id")
            || lower.contains("not found")
            || lower.contains("invalid"))
}

/// Strips replayed `reasoning` items and item-level `id` fields (preserving `call_id` on
/// `function_call` items) from a Responses API `input[]` array so a rejected stateful replay can
/// cleanly fall back to stateless input. Returns `true` if the payload was modified.
pub(super) fn strip_responses_replay_artifacts(payload: &mut Value) -> bool {
    let Some(items) = payload
        .as_object_mut()
        .and_then(|m| m.get_mut("input"))
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let mut changed = false;
    let mut kept = Vec::with_capacity(items.len());
    for mut item in items.drain(..) {
        let is_reasoning = item.get("type").and_then(Value::as_str) == Some("reasoning");
        if is_reasoning {
            changed = true;
            continue;
        }
        let is_function_call = item.get("type").and_then(Value::as_str) == Some("function_call");
        if let Some(obj) = item.as_object_mut() {
            if is_function_call {
                let missing_call_id = obj
                    .get("call_id")
                    .and_then(Value::as_str)
                    .is_none_or(|s| s.trim().is_empty());
                if missing_call_id {
                    if let Some(id_val) = obj.get("id").cloned() {
                        obj.insert("call_id".into(), id_val);
                    }
                }
            }
            if obj.remove("id").is_some() {
                changed = true;
            }
        }
        kept.push(item);
    }
    if kept.is_empty() {
        return false;
    }
    *items = kept;
    changed
}

pub(super) fn extract_upstream_model_ids(body: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let list = body
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| body.get("models").and_then(Value::as_array));
    if let Some(items) = list {
        for item in items {
            if let Some(visibility) = item.get("visibility").and_then(Value::as_str) {
                if !visibility.eq_ignore_ascii_case("list") {
                    continue;
                }
            }
            let id = item
                .as_str()
                .or_else(|| item.get("id").and_then(Value::as_str))
                .or_else(|| item.get("slug").and_then(Value::as_str))
                .or_else(|| item.get("name").and_then(Value::as_str))
                .map(str::trim)
                .unwrap_or("");
            if !id.is_empty() && !id.contains('*') && seen.insert(id.to_owned()) {
                out.push(id.to_owned());
            }
        }
    }
    out.sort();
    out
}

pub(super) fn pick_probe_model(model_ids: &[String]) -> Option<String> {
    const NON_CHAT_TOKENS: &[&str] = &[
        "embedding",
        "embed-",
        "whisper",
        "tts",
        "dall-e",
        "moderation",
        "rerank",
        "babbage",
        "davinci",
        "transcribe",
        "realtime",
        "sora",
        "image-",
        "audio-",
        "video-",
        "speech",
    ];
    model_ids
        .iter()
        .find(|id| {
            let lower = id.to_ascii_lowercase();
            !NON_CHAT_TOKENS.iter().any(|tok| lower.contains(tok))
        })
        .or_else(|| model_ids.first())
        .cloned()
}

pub(super) fn summarize_http_error_body(body_text: &str) -> String {
    let trimmed = body_text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(msg) = extract_json_error_message(&val) {
            return truncate_preview(&msg).unwrap_or(msg);
        }
    }
    truncate_preview(trimmed).unwrap_or_default()
}

pub(super) fn extract_json_error_message(val: &Value) -> Option<String> {
    if let Some(err) = val.get("error") {
        if let Some(msg) = err.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(msg.to_owned());
        }
        if let Some(msg) = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(msg.to_owned());
        }
    }
    if let Some(detail) = val.get("detail") {
        if let Some(msg) = detail.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(msg.to_owned());
        }
        if let Some(msg) = detail
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(msg.to_owned());
        }
    }
    val.get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub(super) fn extract_json_reply_preview(val: &Value) -> Option<String> {
    if let Some(text) = val
        .get("output_text")
        .and_then(Value::as_str)
        .and_then(truncate_preview)
    {
        return Some(text);
    }
    if let Some(choices) = val.get("choices").and_then(Value::as_array) {
        for choice in choices {
            if let Some(content) = choice
                .pointer("/message/content")
                .and_then(Value::as_str)
                .and_then(truncate_preview)
            {
                return Some(content);
            }
        }
    }
    if let Some(outputs) = val.get("output").and_then(Value::as_array) {
        for item in outputs {
            if let Some(blocks) = item.get("content").and_then(Value::as_array) {
                for block in blocks {
                    if let Some(text) = block
                        .get("text")
                        .and_then(Value::as_str)
                        .and_then(truncate_preview)
                    {
                        return Some(text);
                    }
                }
            }
        }
    }
    if let Some(blocks) = val.get("content").and_then(Value::as_array) {
        for block in blocks {
            if let Some(text) = block
                .get("text")
                .and_then(Value::as_str)
                .and_then(truncate_preview)
            {
                return Some(text);
            }
        }
    }
    None
}

pub(super) fn truncate_preview(raw: &str) -> Option<String> {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(160).collect();
    if chars.next().is_some() {
        Some(format!("{head}…"))
    } else {
        Some(head)
    }
}

pub(super) async fn fetch_upstream_model_ids(
    http: &reqwest::Client,
    url: &str,
    ep: &ProviderConfig,
) -> Result<Vec<String>, u16> {
    let req = apply_provider_auth_and_headers(
        http.get(url)
            .header("Accept", "application/json")
            .timeout(UPSTREAM_MODEL_SCAN_TIMEOUT),
        ep,
    );
    let Ok(resp) = req.send().await else {
        return Err(0);
    };
    if !resp.status().is_success() {
        return Err(resp.status().as_u16());
    }
    let Ok(body) = resp.json::<Value>().await else {
        return Ok(Vec::new());
    };
    Ok(extract_upstream_model_ids(&body))
}

