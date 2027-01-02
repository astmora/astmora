use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::llm::{
    types::{
        CompletionRequest, LlmMessage, MessageRole, ModelRoute, Protocol, ResponseFormat,
        ToolChoice,
    },
    vendor::Vendor,
};

/// Build the upstream JSON request body according to the route's effective protocol and vendor.
pub fn build_upstream_payload(route: &ModelRoute, req: &CompletionRequest) -> (Protocol, Value) {
    build_upstream_payload_with_format(route, req, None)
}

/// Build the upstream JSON request body with an optional structured-output `ResponseFormat`.
pub fn build_upstream_payload_with_format(
    route: &ModelRoute,
    req: &CompletionRequest,
    response_format: Option<&ResponseFormat>,
) -> (Protocol, Value) {
    let protocol = route.effective_protocol();
    match protocol {
        Protocol::OpenAiChat => (protocol, build_chat_payload(route, req, response_format)),
        Protocol::OpenAiResponses => (
            protocol,
            build_responses_payload(route, req, response_format),
        ),
        Protocol::AnthropicMessages => (
            protocol,
            build_anthropic_payload(route, req, response_format),
        ),
    }
}

pub fn build_chat_payload(
    route: &ModelRoute,
    req: &CompletionRequest,
    response_format: Option<&ResponseFormat>,
) -> Value {
    let mut messages = Vec::with_capacity(req.messages.len().max(1));
    let mut has_user = false;

    for msg in &req.messages {
        if msg.role == MessageRole::User {
            has_user = true;
        }
        messages.push(serialize_chat_message(msg));
    }

    // Some gateways reject requests containing only system messages with HTTP 400.
    if !has_user {
        messages.push(json!({
            "role": "user",
            "content": "."
        }));
    }

    let mut payload = Map::new();
    payload.insert("model".into(), json!(route.upstream_model));
    payload.insert("stream".into(), json!(true));
    payload.insert("stream_options".into(), json!({ "include_usage": true }));
    payload.insert("messages".into(), Value::Array(messages));

    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect();
        payload.insert("tools".into(), Value::Array(tools));
        // Explicitly encourage parallel tool calls on OpenAI-compatible Chat Completions routes
        // (matching `build_responses_payload`), preventing models from defaulting to serial 1-by-1 calls.
        payload.insert("parallel_tool_calls".into(), json!(true));
    }

    if let Some(fmt) = response_format {
        payload.insert(
            "response_format".into(),
            serialize_openai_response_format(fmt),
        );
    }

    route
        .vendor
        .adapt_chat_payload(&mut payload, req, &route.upstream_model);

    // Sticky KV-cache routing for Chat Completions (OpenAI / GLM accept `prompt_cache_key`;
    // verified upstream GLM returns HTTP 200). Inserted AFTER vendor adaptation so no vendor
    // adapter can drop it; unsupported vendors and requests without `window_id` send nothing.
    if vendor_supports_prompt_cache_key(route.vendor) {
        if let Some(cache_key) =
            format_prompt_cache_key(req.agent_id.as_deref(), req.window_id.as_deref())
        {
            payload.insert("prompt_cache_key".into(), json!(cache_key));
        }
    }

    Value::Object(payload)
}

/// Only OpenAI and GLM Chat Completions / Responses endpoints accept `prompt_cache_key`;
/// Kimi, VolcArk, DeepSeek, MiniMax and Anthropic must not receive it.
fn vendor_supports_prompt_cache_key(vendor: Vendor) -> bool {
    matches!(vendor, Vendor::OpenAi | Vendor::Glm)
}

fn serialize_chat_message(msg: &LlmMessage) -> Value {
    match msg.role {
        MessageRole::System => json!({
            "role": "system",
            "content": msg.content,
        }),
        MessageRole::User => {
            if msg.images.is_empty() {
                json!({
                    "role": "user",
                    "content": msg.content,
                })
            } else {
                let mut parts = Vec::with_capacity(msg.images.len() + 1);
                if !msg.content.is_empty() {
                    parts.push(json!({
                        "type": "text",
                        "text": msg.content,
                    }));
                }
                for image in &msg.images {
                    parts.push(json!({
                        "type": "image_url",
                        "image_url": {
                            "url": format!("data:{};base64,{}", image.mime_type, image.data_base64),
                        }
                    }));
                }
                json!({
                    "role": "user",
                    "content": parts,
                })
            }
        }
        MessageRole::Tool => json!({
            "role": "tool",
            "tool_call_id": msg.tool_call_id.as_deref().unwrap_or(""),
            "content": msg.content,
        }),
        MessageRole::Assistant => {
            let mut obj = Map::new();
            obj.insert("role".into(), json!("assistant"));
            obj.insert("content".into(), json!(msg.content));
            if let Some(ref reasoning) = msg.reasoning_content {
                if !reasoning.is_empty() {
                    obj.insert("reasoning_content".into(), json!(reasoning));
                }
            }
            if !msg.tool_calls.is_empty() {
                let calls: Vec<Value> = msg
                    .tool_calls
                    .iter()
                    .map(|c| {
                        let args_str = match &c.arguments {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        json!({
                            "id": c.id,
                            "type": "function",
                            "function": {
                                "name": c.name,
                                "arguments": args_str,
                            }
                        })
                    })
                    .collect();
                obj.insert("tool_calls".into(), Value::Array(calls));
            }
            Value::Object(obj)
        }
    }
}

fn format_prompt_cache_key(agent_id: Option<&str>, window_id: Option<&str>) -> Option<String> {
    let raw_win = window_id.map(str::trim).filter(|s| !s.is_empty())?;
    // Concurrent multi-window live branches (`bg-live-*`) clone `brain-ops`'s exact prefix;
    // route them to the same KV-cache shard so Round 1 hits `brain-ops`'s warm cache instead
    // of cold-starting. Normal task forks (`fork-*`) retain dedicated per-fork shards.
    let win = if crate::domain::is_live_branch_session_id(raw_win) {
        crate::domain::BRAIN_OPS_SESSION_ID
    } else {
        raw_win
    };
    let agent = agent_id.map(str::trim).filter(|s| !s.is_empty());
    let raw = match agent {
        Some(a) => format!("astmora:{a}:{win}"),
        None => format!("astmora:{win}"),
    };
    if raw.len() <= 64 {
        Some(raw)
    } else {
        let digest = Sha256::digest(raw.as_bytes());
        let hex48: String = digest[..24].iter().map(|b| format!("{b:02x}")).collect();
        Some(format!("astmora:{hex48}"))
    }
}

pub fn build_responses_payload(
    route: &ModelRoute,
    req: &CompletionRequest,
    response_format: Option<&ResponseFormat>,
) -> Value {
    let (instructions, rest_messages) = if route.vendor == Vendor::MiniMax {
        split_leading_system(&req.messages)
    } else {
        (None, req.messages.as_slice())
    };

    let mut input = Vec::new();
    let mut replayed_tool_messages = HashSet::new();

    for (message_index, msg) in rest_messages.iter().enumerate() {
        match msg.role {
            MessageRole::Tool if replayed_tool_messages.contains(&message_index) => {}
            MessageRole::Tool => {
                input.push(function_call_output(msg));
            }
            MessageRole::Assistant => {
                let tool_results = following_tool_results(rest_messages, message_index);
                if !msg.responses_output.is_empty() {
                    let has_kept_reasoning = msg.responses_output.iter().any(|item| {
                        item.get("type").and_then(Value::as_str) == Some("reasoning")
                            && should_replay_responses_reasoning(route, item)
                    });
                    if !has_kept_reasoning && route.vendor == Vendor::Kimi {
                        if let Some(ref text) = msg.reasoning_content {
                            if !text.is_empty() {
                                input.push(reasoning_item(text));
                            }
                        }
                    }
                    for item in &msg.responses_output {
                        let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
                        if item_type == "reasoning"
                            && !should_replay_responses_reasoning(route, item)
                        {
                            continue;
                        }
                        let sanitized = sanitize_replayed_responses_item(route, item);
                        let call_id = if item_type == "function_call" {
                            sanitized
                                .get("call_id")
                                .or_else(|| item.get("call_id"))
                                .or_else(|| item.get("id"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned()
                        } else {
                            String::new()
                        };
                        input.push(sanitized);
                        if item_type != "function_call" {
                            continue;
                        }
                        if let Some(result_index) = tool_results.get(call_id.as_str()) {
                            input.push(function_call_output(&rest_messages[*result_index]));
                            replayed_tool_messages.insert(*result_index);
                        }
                    }
                    continue;
                }

                if route.vendor == Vendor::Kimi {
                    if let Some(ref text) = msg.reasoning_content {
                        if !text.is_empty() {
                            input.push(reasoning_item(text));
                        }
                    }
                }
                if !msg.content.trim().is_empty() {
                    input.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": msg.content }],
                    }));
                }
                for call in &msg.tool_calls {
                    let args_str = match &call.arguments {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    input.push(json!({
                        "type": "function_call",
                        "call_id": call.id,
                        "name": call.name,
                        "arguments": args_str,
                    }));
                    if let Some(result_index) = tool_results.get(call.id.as_str()) {
                        input.push(function_call_output(&rest_messages[*result_index]));
                        replayed_tool_messages.insert(*result_index);
                    }
                }
            }
            MessageRole::System | MessageRole::User => {
                if msg.role == MessageRole::User && !msg.images.is_empty() {
                    let mut parts = Vec::with_capacity(msg.images.len() + 1);
                    if !msg.content.trim().is_empty() {
                        parts.push(json!({ "type": "input_text", "text": msg.content }));
                    }
                    for image in &msg.images {
                        parts.push(json!({
                            "type": "input_image",
                            "image_url": format!("data:{};base64,{}", image.mime_type, image.data_base64),
                        }));
                    }
                    input.push(json!({
                        "type": "message",
                        "role": "user",
                        "content": parts,
                    }));
                } else if !msg.content.trim().is_empty() {
                    input.push(json!({
                        "type": "message",
                        "role": msg.role.as_str(),
                        "content": [{ "type": "input_text", "text": msg.content }],
                    }));
                }
            }
        }
    }

    let mut payload = Map::new();
    payload.insert("model".into(), json!(route.upstream_model));
    payload.insert("input".into(), Value::Array(input));
    payload.insert("stream".into(), json!(true));
    payload.insert("store".into(), json!(false));

    if vendor_supports_prompt_cache_key(route.vendor) {
        if let Some(cache_key) =
            format_prompt_cache_key(req.agent_id.as_deref(), req.window_id.as_deref())
        {
            payload.insert("prompt_cache_key".into(), json!(cache_key));
        }
    }

    if let Some(inst) = instructions {
        payload.insert("instructions".into(), json!(inst));
    }

    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                })
            })
            .collect();
        payload.insert("tools".into(), Value::Array(tools));
        payload.insert("parallel_tool_calls".into(), json!(true));
    }

    if let Some(fmt) = response_format {
        payload.insert(
            "text".into(),
            json!({ "format": serialize_responses_response_format(fmt) }),
        );
    }

    route
        .vendor
        .adapt_responses_payload(&mut payload, req, &route.upstream_model);

    Value::Object(payload)
}

/// Build an Anthropic Messages (`/v1/messages`) payload with 3 ephemeral prompt-cache breakpoints
/// (system prompt, last tool definition, and last user message block) and strict user/assistant
/// message alternation.
pub fn build_anthropic_payload(
    route: &ModelRoute,
    req: &CompletionRequest,
    response_format: Option<&ResponseFormat>,
) -> Value {
    let (leading_system, rest_messages) = split_leading_system(&req.messages);

    let mut messages: Vec<Value> = Vec::new();
    for msg in rest_messages {
        match msg.role {
            MessageRole::System => {
                if !msg.content.trim().is_empty() {
                    push_anthropic_block(
                        &mut messages,
                        "user",
                        json!({ "type": "text", "text": msg.content }),
                    );
                }
            }
            MessageRole::User => {
                let mut pushed_any = false;
                if !msg.content.is_empty() {
                    push_anthropic_block(
                        &mut messages,
                        "user",
                        json!({ "type": "text", "text": msg.content }),
                    );
                    pushed_any = true;
                }
                for image in &msg.images {
                    push_anthropic_block(
                        &mut messages,
                        "user",
                        json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": image.mime_type,
                                "data": image.data_base64,
                            }
                        }),
                    );
                    pushed_any = true;
                }
                if !pushed_any {
                    push_anthropic_block(
                        &mut messages,
                        "user",
                        json!({ "type": "text", "text": "." }),
                    );
                }
            }
            MessageRole::Tool => {
                push_anthropic_block(
                    &mut messages,
                    "user",
                    json!({
                        "type": "tool_result",
                        "tool_use_id": msg.tool_call_id.as_deref().unwrap_or(""),
                        "content": msg.content,
                    }),
                );
            }
            MessageRole::Assistant => {
                if !msg.content.is_empty() {
                    push_anthropic_block(
                        &mut messages,
                        "assistant",
                        json!({ "type": "text", "text": msg.content }),
                    );
                }
                for call in &msg.tool_calls {
                    let input_val = match &call.arguments {
                        Value::Object(map) => Value::Object(map.clone()),
                        Value::String(s) => match serde_json::from_str::<Value>(s) {
                            Ok(Value::Object(map)) => Value::Object(map),
                            Ok(other) => json!({ "value": other }),
                            Err(_) => json!({ "raw": s }),
                        },
                        other => json!({ "value": other }),
                    };
                    push_anthropic_block(
                        &mut messages,
                        "assistant",
                        json!({
                            "type": "tool_use",
                            "id": call.id,
                            "name": call.name,
                            "input": input_val,
                        }),
                    );
                }
            }
        }
    }

    if messages.is_empty()
        || !messages
            .iter()
            .any(|m| m.get("role").and_then(Value::as_str) == Some("user"))
    {
        push_anthropic_block(
            &mut messages,
            "user",
            json!({ "type": "text", "text": "." }),
        );
    }

    // Breakpoint 3: attach ephemeral cache_control onto the last block of the last user message.
    if let Some(last_user) = messages
        .iter_mut()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
    {
        if let Some(last_block) = last_user
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .and_then(|arr| arr.last_mut())
            .and_then(Value::as_object_mut)
        {
            last_block.insert("cache_control".into(), json!({ "type": "ephemeral" }));
        }
    }

    let mut payload = Map::new();
    payload.insert("model".into(), json!(route.upstream_model));
    payload.insert(
        "max_tokens".into(),
        json!(req.max_output_tokens.unwrap_or(8192)),
    );
    payload.insert("stream".into(), json!(true));
    payload.insert("messages".into(), Value::Array(messages));

    // Breakpoint 1: system prompt block.
    if let Some(sys) = leading_system {
        payload.insert(
            "system".into(),
            json!([{
                "type": "text",
                "text": sys,
                "cache_control": { "type": "ephemeral" }
            }]),
        );
    }

    // Breakpoint 2: tool definitions (cache_control on the last tool).
    if !req.tools.is_empty() {
        let mut tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters,
                })
            })
            .collect();
        if let Some(last_tool) = tools.last_mut().and_then(Value::as_object_mut) {
            last_tool.insert("cache_control".into(), json!({ "type": "ephemeral" }));
        }
        payload.insert("tools".into(), Value::Array(tools));

        if let Some(ref choice) = req.tool_choice {
            let mapped = match choice {
                ToolChoice::Auto => json!({ "type": "auto" }),
                ToolChoice::Required => json!({ "type": "any" }),
                ToolChoice::Named(name) => json!({ "type": "tool", "name": name }),
            };
            payload.insert("tool_choice".into(), mapped);
        }
    }

    if let Some(temp) = req.temperature {
        payload.insert("temperature".into(), json!(temp));
    }

    if let Some(ResponseFormat::JsonSchema { schema, .. }) = response_format {
        payload.insert(
            "output_config".into(),
            json!({
                "format": {
                    "type": "json_schema",
                    "schema": schema,
                }
            }),
        );
    }

    Value::Object(payload)
}

fn push_anthropic_block(messages: &mut Vec<Value>, role: &str, block: Value) {
    if let Some(last) = messages.last_mut() {
        if last.get("role").and_then(Value::as_str) == Some(role) {
            if let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut) {
                arr.push(block);
                return;
            }
        }
    }
    messages.push(json!({
        "role": role,
        "content": [block],
    }));
}

fn serialize_openai_response_format(fmt: &ResponseFormat) -> Value {
    match fmt {
        ResponseFormat::Text => json!({ "type": "text" }),
        ResponseFormat::JsonObject => json!({ "type": "json_object" }),
        ResponseFormat::JsonSchema {
            name,
            description,
            schema,
            strict,
        } => {
            let mut inner = Map::new();
            inner.insert("name".into(), json!(name));
            if let Some(desc) = description.as_deref().filter(|s| !s.trim().is_empty()) {
                inner.insert("description".into(), json!(desc));
            }
            inner.insert("schema".into(), schema.clone());
            inner.insert("strict".into(), json!(strict));
            json!({
                "type": "json_schema",
                "json_schema": Value::Object(inner),
            })
        }
    }
}

fn serialize_responses_response_format(fmt: &ResponseFormat) -> Value {
    match fmt {
        ResponseFormat::Text => json!({ "type": "text" }),
        ResponseFormat::JsonObject => json!({ "type": "json_object" }),
        ResponseFormat::JsonSchema {
            name,
            description,
            schema,
            strict,
        } => {
            let mut obj = Map::new();
            obj.insert("type".into(), json!("json_schema"));
            obj.insert("name".into(), json!(name));
            if let Some(desc) = description.as_deref().filter(|s| !s.trim().is_empty()) {
                obj.insert("description".into(), json!(desc));
            }
            obj.insert("schema".into(), schema.clone());
            obj.insert("strict".into(), json!(strict));
            Value::Object(obj)
        }
    }
}

fn function_call_output(msg: &LlmMessage) -> Value {
    json!({
        "type": "function_call_output",
        "call_id": msg.tool_call_id.as_deref().unwrap_or(""),
        "output": msg.content,
    })
}

fn following_tool_results(messages: &[LlmMessage], assistant_index: usize) -> HashMap<&str, usize> {
    let mut results = HashMap::new();
    for (index, msg) in messages.iter().enumerate().skip(assistant_index + 1) {
        if msg.role != MessageRole::Tool {
            break;
        }
        if let Some(call_id) = msg.tool_call_id.as_deref().filter(|id| !id.is_empty()) {
            results.insert(call_id, index);
        }
    }
    results
}

fn split_leading_system(messages: &[LlmMessage]) -> (Option<String>, &[LlmMessage]) {
    let mut idx = 0;
    let mut parts = Vec::new();
    while idx < messages.len() && messages[idx].role == MessageRole::System {
        if !messages[idx].content.trim().is_empty() {
            parts.push(messages[idx].content.as_str());
        }
        idx += 1;
    }
    if parts.is_empty() || idx == messages.len() {
        (None, messages)
    } else {
        (Some(parts.join("\n\n")), &messages[idx..])
    }
}

fn reasoning_item(text: &str) -> Value {
    json!({
        "type": "reasoning",
        "summary": [{ "type": "summary_text", "text": text }],
        "status": "completed",
    })
}

fn is_openai_responses_model_leaf(model_lower: &str) -> bool {
    model_lower.starts_with("gpt-")
        || model_lower == "o1"
        || model_lower.starts_with("o1-")
        || model_lower == "o3"
        || model_lower.starts_with("o3-")
        || model_lower == "o4"
        || model_lower.starts_with("o4-")
        || model_lower.starts_with("codex")
        || model_lower.starts_with("chatgpt")
}

fn is_strict_openai_responses_route(route: &ModelRoute) -> bool {
    if let Ok(parsed) = reqwest::Url::parse(route.base_url.trim()) {
        if let Some(host) = parsed.host_str() {
            let host = host.to_ascii_lowercase();
            if host == "api.openai.com"
                || host.ends_with(".openai.com")
                || host == "chatgpt.com"
                || host.ends_with(".chatgpt.com")
            {
                return true;
            }
        }
    }
    let upstream_lower = route.upstream_model.trim().to_ascii_lowercase();
    let model_id_lower = route.model_id.trim().to_ascii_lowercase();
    let upstream_leaf = upstream_lower
        .rsplit(['/', '~', ':'])
        .next()
        .unwrap_or("");
    let model_id_leaf = model_id_lower
        .rsplit(['/', '~', ':'])
        .next()
        .unwrap_or("");

    // Compute-share and router-proxied OpenAI routes (e.g.
    // `share~<node>~openai~gpt-5.6-luna` or `openai/gpt-5.6-luna`) forward to OpenAI's
    // strict `/v1/responses` validator even when `base_url` is a local proxy or the
    // upstream/model identifier carries `~` / `:` routing prefixes.
    let tagged_openai_proxy = upstream_lower.contains("~openai~")
        || upstream_lower.contains("/openai/")
        || model_id_lower.contains("~openai~")
        || model_id_lower.contains("/openai/");
    if tagged_openai_proxy
        && (is_openai_responses_model_leaf(upstream_leaf)
            || is_openai_responses_model_leaf(model_id_leaf))
    {
        return true;
    }

    if route.vendor != Vendor::OpenAi {
        return false;
    }
    is_openai_responses_model_leaf(upstream_leaf) || is_openai_responses_model_leaf(model_id_leaf)
}

fn should_replay_responses_reasoning(route: &ModelRoute, item: &Value) -> bool {
    if item
        .get("encrypted_content")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
    {
        if is_strict_openai_responses_route(route) {
            // OpenAI's `/v1/responses` validator rejects reasoning items whose `id` does not
            // begin with `"rs"` (e.g. `<32hex>_rs` emitted by third-party Responses gateways),
            // and OpenAI cannot decrypt foreign `encrypted_content`.
            return item
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.starts_with("rs"));
        }
        return true;
    }
    route.vendor == Vendor::Kimi
}

fn sanitize_replayed_responses_item(route: &ModelRoute, item: &Value) -> Value {
    if !is_strict_openai_responses_route(route) {
        return item.clone();
    }
    let mut cloned = item.clone();
    let Some(obj) = cloned.as_object_mut() else {
        return cloned;
    };
    match obj.get("type").and_then(Value::as_str).unwrap_or("") {
        "message" => {
            // With `store: false`, `message.id` is optional and foreign IDs (e.g. `..._msg`)
            // fail OpenAI's strict prefix check (`Expected an ID that begins with 'msg'`).
            obj.remove("id");
        }
        "function_call" => {
            // Preserve `call_id` for pairing with `function_call_output`, then strip `id` so
            // foreign IDs (e.g. `..._fc`) never trigger `Expected an ID that begins with 'fc'`.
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
        _ => {}
    }
    cloned
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::types::{ImageAttachment, ToolCall, ToolChoice, ToolDefinition};

    fn route(vendor: Vendor, protocol: Protocol, upstream_model: &str) -> ModelRoute {
        ModelRoute {
            model_id: upstream_model.into(),
            provider_id: vendor.as_str().into(),
            vendor,
            protocol,
            upstream_model: upstream_model.into(),
            base_url: "https://example.com/v1".into(),
            endpoint_path: None,
            api_key: "secret".into(),
            extra_headers: json!({}),
            context_tokens: 128_000,
            strict_protocol: false,
        }
    }

    #[test]
    fn minimax_forces_chat_and_enables_reasoning_split() {
        let r = route(Vendor::MiniMax, Protocol::OpenAiResponses, "MiniMax-M3");
        let req = CompletionRequest {
            model: "MiniMax-M3".into(),
            messages: vec![LlmMessage::system("sys"), LlmMessage::user("hi")],
            tools: vec![ToolDefinition {
                name: "read".into(),
                description: "read".into(),
                parameters: json!({"type": "object"}),
            }],
            tool_choice: Some(ToolChoice::Named("read".into())),
            reasoning_effort: Some("high".into()),
            max_output_tokens: Some(4096),
            ..Default::default()
        };
        let (proto, payload) = build_upstream_payload(&r, &req);
        assert_eq!(proto, Protocol::OpenAiChat);
        assert_eq!(payload["reasoning_split"], true);
        assert_eq!(payload["reasoning_effort"], "high");
        assert_eq!(payload["max_completion_tokens"], 4096);
        assert_eq!(payload["tool_choice"]["function"]["name"], "read");
    }

    #[test]
    fn responses_interleaves_function_call_outputs_with_calls() {
        let r = route(Vendor::OpenAi, Protocol::OpenAiResponses, "gpt-5");
        let mut assistant = LlmMessage::assistant("");
        assistant.tool_calls = vec![
            ToolCall {
                id: "c1".into(),
                name: "write".into(),
                arguments: json!({"path": "a.txt"}),
            },
            ToolCall {
                id: "c2".into(),
                name: "write".into(),
                arguments: json!({"path": "b.txt"}),
            },
        ];
        let req = CompletionRequest {
            model: "gpt-5".into(),
            messages: vec![
                LlmMessage::system("sys"),
                LlmMessage::user("write"),
                assistant,
                LlmMessage::tool_result("c1", "ok a"),
                LlmMessage::tool_result("c2", "ok b"),
            ],
            ..Default::default()
        };
        let (_, payload) = build_upstream_payload(&r, &req);
        let types: Vec<&str> = payload["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i.get("type").and_then(Value::as_str))
            .collect();
        assert_eq!(
            types,
            vec![
                "message",
                "message",
                "function_call",
                "function_call_output",
                "function_call",
                "function_call_output"
            ]
        );
    }

    #[test]
    fn multimodal_images_serialize_for_both_chat_and_responses() {
        let img = ImageAttachment {
            mime_type: "image/png".into(),
            data_base64: "AAAA".into(),
        };
        let req = CompletionRequest {
            model: "gpt-4o".into(),
            messages: vec![LlmMessage::user_with_images("看图", vec![img])],
            ..Default::default()
        };
        let (_, chat) =
            build_upstream_payload(&route(Vendor::OpenAi, Protocol::OpenAiChat, "gpt-4o"), &req);
        assert_eq!(chat["messages"][0]["content"][1]["type"], "image_url");

        let (_, resp) = build_upstream_payload(
            &route(Vendor::OpenAi, Protocol::OpenAiResponses, "gpt-4o"),
            &req,
        );
        assert_eq!(resp["input"][0]["content"][1]["type"], "input_image");
    }

    #[test]
    fn anthropic_messages_payload_builds_cache_breakpoints_merges_roles_and_response_format() {
        let r = route(
            Vendor::Anthropic,
            Protocol::AnthropicMessages,
            "claude-sonnet-4-5",
        );
        let mut assistant = LlmMessage::assistant("Calling read");
        assistant.reasoning_content = Some("think first".into());
        assistant.tool_calls = vec![ToolCall {
            id: "toolu_1".into(),
            name: "read".into(),
            arguments: json!({"path": "Cargo.toml"}),
        }];
        let req = CompletionRequest {
            model: "claude-sonnet-4-5".into(),
            messages: vec![
                LlmMessage::system("system prompt"),
                LlmMessage::user("first user"),
                LlmMessage::user("second user merged"),
                assistant,
                LlmMessage::tool_result("toolu_1", "package = astmora"),
            ],
            tools: vec![ToolDefinition {
                name: "read".into(),
                description: "Read file".into(),
                parameters: json!({"type": "object"}),
            }],
            tool_choice: Some(ToolChoice::Required),
            ..Default::default()
        };

        let schema_fmt = ResponseFormat::JsonSchema {
            name: "answer".into(),
            description: Some("Structured answer".into()),
            schema: json!({"type": "object", "properties": {"ok": {"type": "boolean"}}}),
            strict: true,
        };
        let (_, payload) = build_upstream_payload_with_format(&r, &req, Some(&schema_fmt));
        assert_eq!(payload["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(payload["tools"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(payload["tool_choice"]["type"], "any");
        assert_eq!(payload["output_config"]["format"]["type"], "json_schema");
        assert_eq!(
            payload["output_config"]["format"]["schema"]["properties"]["ok"]["type"],
            "boolean"
        );

        let msgs = payload["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3, "adjacent user turns must merge");
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["content"].as_array().unwrap().len(), 2);
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[1]["content"][0]["type"], "text");
        assert_eq!(msgs[1]["content"][1]["type"], "tool_use");
        assert_eq!(msgs[2]["role"], "user");
        assert_eq!(msgs[2]["content"][0]["type"], "tool_result");
        assert_eq!(msgs[2]["content"][0]["cache_control"]["type"], "ephemeral");

        let chat_req = CompletionRequest {
            model: "gpt-4o".into(),
            messages: vec![LlmMessage::user("hi")],
            ..Default::default()
        };
        let (_, chat_payload) = build_upstream_payload_with_format(
            &route(Vendor::OpenAi, Protocol::OpenAiChat, "gpt-4o"),
            &chat_req,
            Some(&ResponseFormat::JsonObject),
        );
        assert_eq!(chat_payload["response_format"]["type"], "json_object");

        let resp_req = CompletionRequest {
            model: "gpt-5".into(),
            messages: vec![LlmMessage::user("hi")],
            ..Default::default()
        };
        let resp_fmt = ResponseFormat::JsonSchema {
            name: "out".into(),
            description: None,
            schema: json!({"type": "object"}),
            strict: true,
        };
        let (_, resp_payload) = build_upstream_payload_with_format(
            &route(Vendor::OpenAi, Protocol::OpenAiResponses, "gpt-5"),
            &resp_req,
            Some(&resp_fmt),
        );
        assert_eq!(resp_payload["text"]["format"]["type"], "json_schema");
        assert_eq!(resp_payload["text"]["format"]["name"], "out");
    }

    #[test]
    fn responses_omits_unencrypted_plaintext_reasoning_but_preserves_encrypted_and_kimi() {
        let mut assistant_plain = LlmMessage::assistant("");
        assistant_plain.reasoning_content = Some("huge plain scratchpad".into());
        assistant_plain.responses_output = vec![
            json!({
                "id": "rs_plain",
                "type": "reasoning",
                "summary": [{ "type": "summary_text", "text": "huge plain scratchpad" }]
            }),
            json!({
                "type": "function_call",
                "call_id": "call_1",
                "name": "read",
                "arguments": "{\"path\":\"a.rs\"}"
            }),
        ];
        let req_plain = CompletionRequest {
            model: "glm-5.3".into(),
            messages: vec![
                LlmMessage::system("sys"),
                LlmMessage::user("hi"),
                assistant_plain,
                LlmMessage::tool_result("call_1", "fn a() {}"),
            ],
            ..Default::default()
        };

        for vendor in [Vendor::Glm, Vendor::OpenAi] {
            let (_, payload) = build_upstream_payload(
                &route(vendor, Protocol::OpenAiResponses, "glm-5.3"),
                &req_plain,
            );
            let types: Vec<&str> = payload["input"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|i| i.get("type").and_then(Value::as_str))
                .collect();
            assert_eq!(
                types,
                vec![
                    "message",
                    "message",
                    "function_call",
                    "function_call_output"
                ],
                "unencrypted plaintext reasoning must be omitted for {vendor:?}: {types:?}"
            );
        }

        // Kimi still replays plaintext reasoning for interleaved thinking.
        let (_, kimi_payload) = build_upstream_payload(
            &route(Vendor::Kimi, Protocol::OpenAiResponses, "k3"),
            &req_plain,
        );
        let kimi_types: Vec<&str> = kimi_payload["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i.get("type").and_then(Value::as_str))
            .collect();
        assert_eq!(
            kimi_types,
            vec![
                "message",
                "message",
                "reasoning",
                "function_call",
                "function_call_output"
            ]
        );

        // OpenAI with encrypted_content keeps encrypted reasoning intact.
        let mut assistant_enc = LlmMessage::assistant("");
        assistant_enc.responses_output = vec![
            json!({
                "id": "rs_enc",
                "type": "reasoning",
                "encrypted_content": "gAAAAABencrypted_blob",
                "summary": []
            }),
            json!({
                "type": "function_call",
                "call_id": "call_2",
                "name": "read",
                "arguments": "{\"path\":\"b.rs\"}"
            }),
        ];
        let req_enc = CompletionRequest {
            model: "gpt-5".into(),
            messages: vec![
                LlmMessage::user("hi"),
                assistant_enc,
                LlmMessage::tool_result("call_2", "fn b() {}"),
            ],
            ..Default::default()
        };
        let (_, enc_payload) = build_upstream_payload(
            &route(Vendor::OpenAi, Protocol::OpenAiResponses, "gpt-5"),
            &req_enc,
        );
        let enc_types: Vec<&str> = enc_payload["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i.get("type").and_then(Value::as_str))
            .collect();
        assert_eq!(
            enc_types,
            vec![
                "message",
                "reasoning",
                "function_call",
                "function_call_output"
            ]
        );
    }

    #[test]
    fn responses_sanitizes_foreign_gateway_item_ids_for_openai_routes() {
        let mut assistant = LlmMessage::assistant("done");
        assistant.responses_output = vec![
            json!({
                "id": "076375cef9d29f45b99a31efc6fb3ea7_rs",
                "type": "reasoning",
                "encrypted_content": "foreign_gateway_blob",
                "summary": []
            }),
            json!({
                "id": "076375cef9d29f45b99a31efc6fb3ea7_msg",
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": "checking" }]
            }),
            json!({
                "id": "076375cef9d29f45b99a31efc6fb3ea7_fc",
                "type": "function_call",
                "call_id": "call_foreign_1",
                "name": "read",
                "arguments": "{\"path\":\"lib.rs\"}"
            }),
        ];
        let req = CompletionRequest {
            model: "gpt-5.6-luna".into(),
            messages: vec![
                LlmMessage::user("hi"),
                assistant,
                LlmMessage::tool_result("call_foreign_1", "ok"),
                LlmMessage::user("next"),
            ],
            ..Default::default()
        };

        // Strict OpenAI route drops foreign `<uuid>_rs` reasoning and strips `id` from
        // `message` and `function_call` while keeping `call_id` paired with tool output.
        let (_, openai_payload) = build_upstream_payload(
            &route(Vendor::OpenAi, Protocol::OpenAiResponses, "gpt-5.6-luna"),
            &req,
        );
        let openai_input = openai_payload["input"].as_array().unwrap();
        let openai_types: Vec<&str> = openai_input
            .iter()
            .filter_map(|i| i.get("type").and_then(Value::as_str))
            .collect();
        assert_eq!(
            openai_types,
            vec![
                "message",
                "message",
                "function_call",
                "function_call_output",
                "message",
            ]
        );
        assert!(openai_input[1].get("id").is_none());
        assert!(openai_input[2].get("id").is_none());
        assert_eq!(openai_input[2]["call_id"], json!("call_foreign_1"));
        assert_eq!(openai_input[3]["call_id"], json!("call_foreign_1"));

        // Non-OpenAI proxy route serving a non-OpenAI model preserves its own encrypted reasoning.
        let mut local_proxy_route =
            route(Vendor::OpenAi, Protocol::OpenAiResponses, "gemini-2.5-pro");
        local_proxy_route.base_url = "http://127.0.0.1:15721/v1".into();
        let (_, proxy_payload) = build_upstream_payload(&local_proxy_route, &req);
        let proxy_types: Vec<&str> = proxy_payload["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i.get("type").and_then(Value::as_str))
            .collect();
        assert_eq!(
            proxy_types,
            vec![
                "message",
                "reasoning",
                "message",
                "function_call",
                "function_call_output",
                "message",
            ]
        );
    }

    #[test]
    fn responses_sets_prompt_cache_key_for_openai_and_glm_sessions() {
        let base_req = CompletionRequest {
            model: "glm-5.3".into(),
            agent_id: Some("coder".into()),
            window_id: Some("chat-abc123".into()),
            messages: vec![LlmMessage::user("hi")],
            ..Default::default()
        };

        for vendor in [Vendor::OpenAi, Vendor::Glm] {
            let (_, payload) = build_upstream_payload(
                &route(vendor, Protocol::OpenAiResponses, "glm-5.3"),
                &base_req,
            );
            assert_eq!(
                payload["prompt_cache_key"],
                json!("astmora:coder:chat-abc123")
            );
        }

        // Long IDs hash deterministically down to <= 64 bytes.
        let long_req = CompletionRequest {
            agent_id: Some("agent_with_very_long_identifier_prefix".into()),
            window_id: Some("window_with_very_long_identifier_suffix_1234567890".into()),
            ..base_req.clone()
        };
        let (_, long_p1) = build_upstream_payload(
            &route(Vendor::OpenAi, Protocol::OpenAiResponses, "gpt-5"),
            &long_req,
        );
        let (_, long_p2) = build_upstream_payload(
            &route(Vendor::OpenAi, Protocol::OpenAiResponses, "gpt-5"),
            &long_req,
        );
        let key = long_p1["prompt_cache_key"].as_str().unwrap();
        assert!(key.starts_with("astmora:"));
        assert!(key.len() <= 64, "key too long: {}", key.len());
        assert_eq!(key, long_p2["prompt_cache_key"].as_str().unwrap());

        // Missing window_id omits prompt_cache_key.
        let no_win_req = CompletionRequest {
            window_id: None,
            ..base_req.clone()
        };
        let (_, no_win_payload) = build_upstream_payload(
            &route(Vendor::Glm, Protocol::OpenAiResponses, "glm-5.3"),
            &no_win_req,
        );
        assert!(no_win_payload.get("prompt_cache_key").is_none());

        // Unsupported Responses vendors (Kimi, VolcArk) omit prompt_cache_key.
        for vendor in [Vendor::Kimi, Vendor::VolcArk] {
            let (_, other_payload) =
                build_upstream_payload(&route(vendor, Protocol::OpenAiResponses, "k3"), &base_req);
            assert!(
                other_payload.get("prompt_cache_key").is_none(),
                "vendor {vendor:?} should not emit prompt_cache_key"
            );
        }
    }

    #[test]
    fn chat_sets_prompt_cache_key_for_openai_and_glm_and_omits_for_other_vendors() {
        let mut req = CompletionRequest {
            model: "m".into(),
            agent_id: Some("coder".into()),
            window_id: Some("chat-abc123".into()),
            messages: vec![LlmMessage::system("sys"), LlmMessage::user("hi")],
            ..Default::default()
        };
        for vendor in [Vendor::OpenAi, Vendor::Glm] {
            let r = route(vendor, Protocol::OpenAiChat, "upstream");
            let payload = build_chat_payload(&r, &req, None);
            assert_eq!(
                payload["prompt_cache_key"],
                json!("astmora:coder:chat-abc123"),
                "vendor {vendor:?} chat payload must carry prompt_cache_key"
            );
        }
        // Long ids are truncated so the key stays <= 64 chars.
        req.agent_id = Some("a".repeat(80));
        req.window_id = Some("w".repeat(80));
        let glm_route = route(Vendor::Glm, Protocol::OpenAiChat, "upstream");
        let long_key = build_chat_payload(&glm_route, &req, None)["prompt_cache_key"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            !long_key.is_empty() && long_key.len() <= 64,
            "key={long_key:?}"
        );
        // Missing window_id omits prompt_cache_key.
        req.window_id = None;
        assert!(build_chat_payload(&glm_route, &req, None)
            .get("prompt_cache_key")
            .is_none());
        // Vendors without documented prompt_cache_key support must not receive it.
        req.agent_id = Some("coder".into());
        req.window_id = Some("chat-abc123".into());
        for vendor in [
            Vendor::Kimi,
            Vendor::VolcArk,
            Vendor::DeepSeek,
            Vendor::MiniMax,
            Vendor::Anthropic,
        ] {
            let r = route(vendor, Protocol::OpenAiChat, "upstream");
            assert!(
                build_chat_payload(&r, &req, None)
                    .get("prompt_cache_key")
                    .is_none(),
                "vendor {vendor:?} should not emit prompt_cache_key"
            );
        }
    }

    #[test]
    fn responses_assigns_dedicated_prompt_cache_key_per_fork_window() {
        let fork_a = CompletionRequest {
            model: "gpt-5.6-sol".into(),
            agent_id: Some("coder".into()),
            window_id: Some("fork-1111aaaa".into()),
            messages: vec![LlmMessage::user("fix bug 1")],
            ..Default::default()
        };
        let fork_b = CompletionRequest {
            window_id: Some("fork-2222bbbb".into()),
            messages: vec![LlmMessage::user("fix bug 2")],
            ..fork_a.clone()
        };
        let (_, payload_a) = build_upstream_payload(
            &route(Vendor::OpenAi, Protocol::OpenAiResponses, "gpt-5.6-sol"),
            &fork_a,
        );
        let (_, payload_b) = build_upstream_payload(
            &route(Vendor::OpenAi, Protocol::OpenAiResponses, "gpt-5.6-sol"),
            &fork_b,
        );
        assert_eq!(
            payload_a["prompt_cache_key"],
            json!("astmora:coder:fork-1111aaaa")
        );
        assert_eq!(
            payload_b["prompt_cache_key"],
            json!("astmora:coder:fork-2222bbbb")
        );
        assert_ne!(payload_a["prompt_cache_key"], payload_b["prompt_cache_key"]);

        // Concurrent multi-window live branches (`bg-live-*`) share `brain-ops`'s KV shard.
        let brain_req = CompletionRequest {
            window_id: Some(crate::domain::BRAIN_OPS_SESSION_ID.into()),
            ..fork_a.clone()
        };
        let live_req = CompletionRequest {
            window_id: Some("bg-live-deadbeef".into()),
            ..fork_a
        };
        let r_openai = route(Vendor::OpenAi, Protocol::OpenAiChat, "gpt-6.3-astra");
        assert_eq!(
            build_chat_payload(&r_openai, &live_req, None)["prompt_cache_key"],
            build_chat_payload(&r_openai, &brain_req, None)["prompt_cache_key"]
        );
        assert_eq!(
            build_chat_payload(&r_openai, &live_req, None)["prompt_cache_key"],
            json!("astmora:coder:brain-ops")
        );
    }

    #[test]
    fn responses_sanitizes_foreign_ids_for_tilde_shared_openai_routes() {
        let mut assistant = LlmMessage::assistant("checked");
        assistant.responses_output = vec![
            json!({
                "type": "reasoning",
                "id": "077bccc6e4db1cc2f7a9a0f16854db06_rs",
                "encrypted_content": "foreign_encrypted_blob",
                "summary": []
            }),
            json!({
                "type": "message",
                "id": "077bccc6e4db1cc2f7a9a0f16854db06_msg",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": "checked" }]
            }),
            json!({
                "type": "function_call",
                "id": "077bccc6e4db1cc2f7a9a0f16854db06_fc",
                "call_id": "call_shared_1",
                "name": "read",
                "arguments": "{}"
            }),
        ];
        let req = CompletionRequest {
            model: "share~c5334b5dcb37a25ea89502be60865bc67a2aca2b22f66124dc7d9d919311ae18~openai~gpt-5.6-luna".into(),
            messages: vec![
                LlmMessage::user("start"),
                assistant,
                LlmMessage::tool_result("call_shared_1", "ok"),
                LlmMessage::user("continue"),
            ],
            ..Default::default()
        };

        // Case 1: tilde-delimited upstream_model via local compute-share proxy (even with non-OpenAi vendor tag)
        let mut tilde_upstream = route(
            Vendor::Glm,
            Protocol::OpenAiResponses,
            "share~c5334b5dcb37a25ea89502be60865bc67a2aca2b22f66124dc7d9d919311ae18~openai~gpt-5.6-luna",
        );
        tilde_upstream.base_url = "http://127.0.0.1:8000/api/compute-share/proxy/node1/openai".into();
        let (_, payload1) = build_upstream_payload(&tilde_upstream, &req);
        let items1 = payload1["input"].as_array().unwrap();
        assert!(
            items1.iter().all(|i| i["type"] != json!("reasoning")),
            "foreign `_rs` reasoning item must be dropped for tilde shared OpenAI route: {items1:?}"
        );
        assert!(items1[1].get("id").is_none(), "foreign `_msg` id must be stripped");
        assert!(items1[2].get("id").is_none(), "foreign `_fc` id must be stripped");
        assert_eq!(items1[2]["call_id"], json!("call_shared_1"));

        // Case 2: tilde-delimited model_id with bare upstream_model via local proxy
        let mut tilde_model_id = route(Vendor::OpenAi, Protocol::OpenAiResponses, "gpt-5.6-luna");
        tilde_model_id.model_id =
            "share~c5334b5dcb37a25ea89502be60865bc67a2aca2b22f66124dc7d9d919311ae18~openai~gpt-5.6-luna".into();
        tilde_model_id.base_url = "http://127.0.0.1:8000/api/compute-share/proxy/node1/openai".into();
        let (_, payload2) = build_upstream_payload(&tilde_model_id, &req);
        let items2 = payload2["input"].as_array().unwrap();
        assert!(items2.iter().all(|i| i["type"] != json!("reasoning")));
        assert!(items2[1].get("id").is_none());
        assert!(items2[2].get("id").is_none());
        assert_eq!(items2[2]["call_id"], json!("call_shared_1"));
    }
}
