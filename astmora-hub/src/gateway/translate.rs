//! Chat Completions、Anthropic Messages、OpenAI Responses 之间的请求、响应和流式事件转换。
//! 协议相同的请求不经过这里，代理仍原样转发。Responses 与 Messages 经 Chat 骨架衔接。

use crate::gateway::config::{EndpointKind, Protocol};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn client_protocol(path: &str) -> Option<Protocol> {
    match client_endpoint(path) {
        EndpointKind::Generic => Some(Protocol::OpenAi),
        EndpointKind::Anthropic => Some(Protocol::Anthropic),
        EndpointKind::Responses => Some(Protocol::Responses),
        EndpointKind::Other => None,
    }
}

pub fn client_endpoint(path: &str) -> EndpointKind {
    let path = path.split('?').next().unwrap_or(path).trim_end_matches('/');
    if path.ends_with("/responses") || path.contains("/responses/") {
        EndpointKind::Responses
    } else if path.ends_with("/messages") {
        EndpointKind::Anthropic
    } else if path.ends_with("/chat/completions") {
        EndpointKind::Generic
    } else {
        EndpointKind::Other
    }
}

pub fn translated_path(upstream: Protocol) -> &'static str {
    match upstream {
        Protocol::OpenAi => "/v1/chat/completions",
        Protocol::Anthropic => "/v1/messages",
        Protocol::Responses => "/v1/responses",
    }
}

/// 把客户端路径接到上游基地址后。基地址已经以 `/v1` 结尾时，不再重复这段前缀。
pub fn join_upstream_url(base: &str, path_and_query: &str) -> String {
    let base = base.trim_end_matches('/');
    let (path, query) = match path_and_query.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (path_and_query, None),
    };
    let path = if base.ends_with("/v1") {
        path.strip_prefix("/v1")
            .filter(|rest| !rest.is_empty())
            .unwrap_or("/")
    } else if path.is_empty() {
        "/"
    } else {
        path
    };
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    match query {
        Some(query) if !query.is_empty() => format!("{base}{path}?{query}"),
        _ => format!("{base}{path}"),
    }
}

pub fn router_error(protocol: Protocol, message: &str) -> Value {
    match protocol {
        Protocol::OpenAi | Protocol::Responses => {
            json!({ "error": { "message": message, "type": "router_error" } })
        }
        Protocol::Anthropic => {
            json!({ "type": "error", "error": { "type": "router_error", "message": message } })
        }
    }
}

/// 同协议原样返回。Responses 先收成 Chat，再交给目标协议；思考预算和工具结果的整理在 `format`。
pub fn translate_request(body: &Value, from: Protocol, to: Protocol) -> Result<Value, String> {
    if from == to {
        return Ok(body.clone());
    }
    let chat = match from {
        Protocol::OpenAi => body.clone(),
        Protocol::Anthropic => anthropic_to_openai(body)?,
        Protocol::Responses => crate::gateway::responses::to_chat(body)?,
    };
    match to {
        Protocol::OpenAi => Ok(chat),
        Protocol::Anthropic => openai_to_anthropic(&chat),
        Protocol::Responses => crate::gateway::responses::from_chat(&chat),
    }
}

pub fn translate_response_json(
    bytes: &[u8],
    from: Protocol,
    to: Protocol,
    public_model: &str,
) -> Result<Vec<u8>, ()> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| ())?;
    if from == to {
        return serde_json::to_vec(&value).map_err(|_| ());
    }
    if let Some(converted) = translate_error(&value, to) {
        return serde_json::to_vec(&converted).map_err(|_| ());
    }
    let chat = match from {
        Protocol::OpenAi => value,
        Protocol::Anthropic => anthropic_to_openai_response(&value, public_model),
        Protocol::Responses => crate::gateway::responses::response_to_chat(&value, public_model),
    };
    let converted = match to {
        Protocol::OpenAi => chat,
        Protocol::Anthropic => openai_to_anthropic_response(&chat, public_model),
        Protocol::Responses => crate::gateway::responses::chat_to_response(&chat, public_model),
    };
    serde_json::to_vec(&converted).map_err(|_| ())
}

fn translate_error(body: &Value, to: Protocol) -> Option<Value> {
    let error = if let Some(error) = body.get("error").filter(|value| value.is_object()) {
        error
    } else if body.get("type").and_then(Value::as_str) == Some("error") {
        body.get("error")?
    } else {
        return None;
    };
    let kind = error
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("upstream_error");
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("upstream error");
    Some(match to {
        Protocol::Anthropic => json!({
            "type": "error",
            "error": { "type": kind, "message": message }
        }),
        Protocol::OpenAi | Protocol::Responses => {
            json!({ "error": { "type": kind, "message": message } })
        }
    })
}

pub struct Translation {
    pub from: Protocol,
    pub to: Protocol,
    pub public_model: String,
    pub stream: bool,
}

pub struct StreamMap {
    inner: StreamKind,
    finished: bool,
}

enum StreamKind {
    Identity,
    ResponsesPassthrough(ResponsesPassthrough),
    AnthropicToOpenAi(AnthToOai),
    OpenAiToAnthropic(OaiToAnth),
    OpenAiToResponses(crate::gateway::responses::ChatToResponses),
    ResponsesToOpenAi(crate::gateway::responses::ResponsesToChat),
    AnthropicToResponses(AnthToOai, crate::gateway::responses::ChatToResponses),
    ResponsesToAnthropic(crate::gateway::responses::ResponsesToChat, OaiToAnth),
}

impl StreamMap {
    pub fn passthrough() -> Self {
        Self {
            inner: StreamKind::Identity,
            finished: false,
        }
    }

    pub fn responses_passthrough() -> Self {
        Self {
            inner: StreamKind::ResponsesPassthrough(ResponsesPassthrough::new()),
            finished: false,
        }
    }

    pub fn from_translation(translation: &Translation) -> Self {
        let inner = match (translation.from, translation.to) {
            (Protocol::Anthropic, Protocol::OpenAi) => {
                StreamKind::AnthropicToOpenAi(AnthToOai::new(translation.public_model.clone()))
            }
            (Protocol::OpenAi, Protocol::Anthropic) => {
                StreamKind::OpenAiToAnthropic(OaiToAnth::new(translation.public_model.clone()))
            }
            (Protocol::OpenAi, Protocol::Responses) => StreamKind::OpenAiToResponses(
                crate::gateway::responses::ChatToResponses::new(translation.public_model.clone()),
            ),
            (Protocol::Responses, Protocol::OpenAi) => StreamKind::ResponsesToOpenAi(
                crate::gateway::responses::ResponsesToChat::new(translation.public_model.clone()),
            ),
            (Protocol::Anthropic, Protocol::Responses) => StreamKind::AnthropicToResponses(
                AnthToOai::new(translation.public_model.clone()),
                crate::gateway::responses::ChatToResponses::new(translation.public_model.clone()),
            ),
            (Protocol::Responses, Protocol::Anthropic) => StreamKind::ResponsesToAnthropic(
                crate::gateway::responses::ResponsesToChat::new(translation.public_model.clone()),
                OaiToAnth::new(translation.public_model.clone()),
            ),
            _ => StreamKind::Identity,
        };
        Self {
            inner,
            finished: false,
        }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        match &mut self.inner {
            StreamKind::Identity => chunk.to_vec(),
            StreamKind::ResponsesPassthrough(converter) => converter.push(chunk),
            StreamKind::AnthropicToOpenAi(converter) => converter.push(chunk),
            StreamKind::OpenAiToAnthropic(converter) => converter.push(chunk),
            StreamKind::OpenAiToResponses(converter) => converter.push(chunk),
            StreamKind::ResponsesToOpenAi(converter) => converter.push(chunk),
            StreamKind::AnthropicToResponses(first, second) => {
                let mid = first.push(chunk);
                second.push(&mid)
            }
            StreamKind::ResponsesToAnthropic(first, second) => {
                let mid = first.push(chunk);
                second.push(&mid)
            }
        }
    }

    pub fn finish(&mut self) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        match &mut self.inner {
            StreamKind::Identity => Vec::new(),
            StreamKind::ResponsesPassthrough(converter) => converter.finish(),
            StreamKind::AnthropicToOpenAi(converter) => converter.finish(),
            StreamKind::OpenAiToAnthropic(converter) => converter.finish(),
            StreamKind::OpenAiToResponses(converter) => converter.finish(),
            StreamKind::ResponsesToOpenAi(converter) => converter.finish(),
            StreamKind::AnthropicToResponses(first, second) => {
                let mid = first.finish();
                let mut out = second.push(&mid);
                out.extend(second.finish());
                out
            }
            StreamKind::ResponsesToAnthropic(first, second) => {
                let mid = first.finish();
                let mut out = second.push(&mid);
                out.extend(second.finish());
                out
            }
        }
    }
}

struct ResponsesPassthrough {
    parser: SseParser,
}

impl ResponsesPassthrough {
    fn new() -> Self {
        Self {
            parser: SseParser::new(),
        }
    }

    fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        let events = self.parser.push(chunk);
        events
            .into_iter()
            .filter(|(event, data)| !is_responses_keep_alive(event, data))
            .flat_map(|(event, data)| render_sse_event(&event, &data))
            .collect()
    }

    fn finish(&mut self) -> Vec<u8> {
        let events = self.parser.finish();
        events
            .into_iter()
            .filter(|(event, data)| !is_responses_keep_alive(event, data))
            .flat_map(|(event, data)| render_sse_event(&event, &data))
            .collect()
    }
}

fn is_responses_keep_alive(event: &str, data: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(data) else {
        return false;
    };
    if value.get("SSE-Keep-Alive").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    event == "response.output_text.delta"
        && value.get("item_id").and_then(Value::as_str) == Some("SSE-Keep-Alive")
        && value.get("delta").and_then(Value::as_str) == Some("")
}

fn render_sse_event(event: &str, data: &[u8]) -> Vec<u8> {
    let mut lines = Vec::new();
    if !event.is_empty() {
        lines.extend(format!("event: {event}\n").into_bytes());
    }
    let data = String::from_utf8_lossy(data);
    for line in data.split('\n') {
        lines.extend(format!("data: {line}\n").into_bytes());
    }
    lines.push(b'\n');
    lines
}

fn openai_to_anthropic(body: &Value) -> Result<Value, String> {
    let model = require_model(body)?;
    let source = messages_of(body)?;
    let mut system = Vec::new();
    let mut messages = Vec::new();
    for message in source {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        match role {
            "system" | "developer" => {
                system.extend(text_from_openai_content(message.get("content")))
            }
            "user" => push_anthropic(
                &mut messages,
                "user",
                openai_content_blocks(message.get("content")),
            ),
            "assistant" => {
                let mut blocks = Vec::new();
                if let Some(text) = crate::gateway::format::reasoning_text(message) {
                    blocks.push(crate::gateway::format::thinking_block(&text));
                }
                blocks.extend(openai_content_blocks(message.get("content")));
                if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": call.get("id").and_then(Value::as_str).unwrap_or("toolu"),
                            "name": call.pointer("/function/name").and_then(Value::as_str).unwrap_or("tool"),
                            "input": parse_json_object(call.pointer("/function/arguments")),
                        }));
                    }
                }
                push_anthropic(&mut messages, "assistant", blocks);
            }
            "tool" => {
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": message.get("tool_call_id").and_then(Value::as_str).unwrap_or("toolu"),
                    "content": tool_result_content(message.get("content")),
                });
                push_anthropic(&mut messages, "user", vec![block]);
            }
            _ => {}
        }
    }

    let max_tokens = body
        .get("max_tokens")
        .and_then(as_u64_num)
        .or_else(|| body.get("max_completion_tokens").and_then(as_u64_num))
        .unwrap_or(4096);
    let messages = crate::gateway::format::tidy_anthropic_messages(messages);
    let mut out = json!({ "model": model, "max_tokens": max_tokens, "messages": messages });
    if let Some(effort) = body.get("reasoning_effort").and_then(Value::as_str) {
        match crate::gateway::format::thinking_for_effort(effort, max_tokens) {
            crate::gateway::format::ThinkingChoice::Disabled => {
                out["thinking"] = json!({ "type": "disabled" });
            }
            crate::gateway::format::ThinkingChoice::Budget(budget) => {
                out["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
            }
            crate::gateway::format::ThinkingChoice::Omit => {}
        }
    }
    if !system.is_empty() {
        out["system"] = if system.len() == 1 {
            system[0]
                .get("text")
                .cloned()
                .unwrap_or(Value::String(String::new()))
        } else {
            Value::Array(system)
        };
    }
    copy_number(body, &mut out, "temperature");
    copy_number(body, &mut out, "top_p");
    if let Some(stop) = body.get("stop") {
        let sequences = match stop {
            Value::String(text) => vec![Value::String(text.clone())],
            Value::Array(items) => items
                .iter()
                .filter(|item| item.is_string())
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        if !sequences.is_empty() {
            out["stop_sequences"] = Value::Array(sequences);
        }
    }
    if body.get("stream").and_then(Value::as_bool) == Some(true) {
        out["stream"] = json!(true);
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        let converted: Vec<_> = tools.iter().filter_map(openai_tool_to_anthropic).collect();
        if !converted.is_empty() {
            out["tools"] = Value::Array(converted);
        }
    }
    if let Some(choice) = body.get("tool_choice").and_then(tool_choice_to_anthropic) {
        out["tool_choice"] = choice;
    }
    Ok(out)
}

fn anthropic_to_openai(body: &Value) -> Result<Value, String> {
    let model = require_model(body)?;
    let mut messages = Vec::new();
    if let Some(system) = body.get("system") {
        let text = flatten_text(system);
        if !text.is_empty() {
            messages.push(json!({ "role": "system", "content": text }));
        }
    }
    for message in messages_of(body)? {
        match message.get("role").and_then(Value::as_str).unwrap_or("") {
            "assistant" => messages.push(assistant_from_anthropic(message)),
            "user" => messages.extend(user_from_anthropic(message)),
            _ => {}
        }
    }
    let mut out = json!({ "model": model, "messages": messages });
    if let Some(max_tokens) = body.get("max_tokens").and_then(as_u64_num) {
        out["max_tokens"] = json!(max_tokens);
    }
    copy_number(body, &mut out, "temperature");
    copy_number(body, &mut out, "top_p");
    if let Some(stops) = body.get("stop_sequences").and_then(Value::as_array) {
        let sequences: Vec<_> = stops
            .iter()
            .filter(|item| item.is_string())
            .cloned()
            .collect();
        if !sequences.is_empty() {
            out["stop"] = Value::Array(sequences);
        }
    }
    if body.get("stream").and_then(Value::as_bool) == Some(true) {
        out["stream"] = json!(true);
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        let converted: Vec<_> = tools.iter().filter_map(anthropic_tool_to_openai).collect();
        if !converted.is_empty() {
            out["tools"] = Value::Array(converted);
        }
    }
    if let Some(choice) = body.get("tool_choice").and_then(tool_choice_to_openai) {
        out["tool_choice"] = choice;
    }
    if let Some(effort) = crate::gateway::format::effort_for_thinking(body.get("thinking")) {
        out["reasoning_effort"] = json!(effort);
    }
    Ok(out)
}

fn anthropic_to_openai_response(body: &Value, public_model: &str) -> Value {
    if body.get("type").and_then(Value::as_str) == Some("error") {
        let error = body.get("error").cloned().unwrap_or_else(|| json!({}));
        return json!({
            "error": {
                "message": error.get("message").and_then(Value::as_str).unwrap_or("upstream error"),
                "type": error.get("type").and_then(Value::as_str).unwrap_or("upstream_error"),
            }
        });
    }
    let mut text = String::new();
    let mut tool_calls = Vec::new();
    let reasoning = body
        .get("content")
        .and_then(Value::as_array)
        .and_then(|blocks| crate::gateway::format::joined_thinking(blocks));
    if let Some(blocks) = body.get("content").and_then(Value::as_array) {
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => text.push_str(block.get("text").and_then(Value::as_str).unwrap_or("")),
                Some("tool_use") => tool_calls.push(json!({
                    "id": block.get("id").and_then(Value::as_str).unwrap_or("toolu"),
                    "type": "function",
                    "function": {
                        "name": block.get("name").and_then(Value::as_str).unwrap_or("tool"),
                        "arguments": block.get("input").map(|value| value.to_string()).unwrap_or_else(|| "{}".into()),
                    }
                })),
                _ => {}
            }
        }
    }
    let mut message = json!({
        "role": "assistant",
        "content": if text.is_empty() && !tool_calls.is_empty() { Value::Null } else { Value::String(text) },
    });
    if !tool_calls.is_empty() {
        message["tool_calls"] = Value::Array(tool_calls);
    }
    if let Some(reasoning) = reasoning {
        message["reasoning_content"] = Value::String(reasoning);
    }
    json!({
        "id": body.get("id").and_then(Value::as_str).unwrap_or("chatcmpl"),
        "object": "chat.completion",
        "created": now_secs(),
        "model": display_model(public_model, body.get("model").and_then(Value::as_str).unwrap_or("")),
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": stop_to_openai(body.get("stop_reason").and_then(Value::as_str).unwrap_or("end_turn")),
        }],
        "usage": usage_to_openai(body.get("usage")),
    })
}

fn openai_to_anthropic_response(body: &Value, public_model: &str) -> Value {
    if let Some(error) = body.get("error") {
        return json!({
            "type": "error",
            "error": {
                "type": error.get("type").and_then(Value::as_str).unwrap_or("upstream_error"),
                "message": error.get("message").and_then(Value::as_str).unwrap_or("upstream error"),
            }
        });
    }
    let choice = body.pointer("/choices/0");
    let message = choice.and_then(|item| item.get("message"));
    let mut content = Vec::new();
    if let Some(message) = message {
        if let Some(text) = crate::gateway::format::reasoning_text(message) {
            content.push(crate::gateway::format::thinking_block(&text));
        }
    }
    if let Some(text) = message
        .and_then(|item| item.get("content"))
        .and_then(Value::as_str)
    {
        if !text.is_empty() {
            content.push(json!({ "type": "text", "text": text }));
        }
    }
    if let Some(calls) = message
        .and_then(|item| item.get("tool_calls"))
        .and_then(Value::as_array)
    {
        for call in calls {
            content.push(json!({
                "type": "tool_use",
                "id": call.get("id").and_then(Value::as_str).unwrap_or("toolu"),
                "name": call.pointer("/function/name").and_then(Value::as_str).unwrap_or("tool"),
                "input": parse_json_object(call.pointer("/function/arguments")),
            }));
        }
    }
    if content.is_empty() {
        content.push(json!({ "type": "text", "text": "" }));
    }
    json!({
        "id": body.get("id").and_then(Value::as_str).unwrap_or("msg"),
        "type": "message",
        "role": "assistant",
        "model": display_model(public_model, body.get("model").and_then(Value::as_str).unwrap_or("")),
        "content": content,
        "stop_reason": stop_to_anthropic(choice.and_then(|item| item.get("finish_reason")).and_then(Value::as_str).unwrap_or("stop")),
        "stop_sequence": Value::Null,
        "usage": usage_to_anthropic(body.get("usage")),
    })
}

pub(crate) struct SseParser {
    pending: Vec<u8>,
    event: String,
    data: Vec<u8>,
}

impl SseParser {
    pub(crate) fn new() -> Self {
        Self {
            pending: Vec::new(),
            event: String::new(),
            data: Vec::new(),
        }
    }

    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<(String, Vec<u8>)> {
        let mut events = Vec::new();
        self.pending.extend_from_slice(chunk);
        while let Some(pos) = self.pending.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = self.pending.drain(..=pos).collect();
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.is_empty() {
                if !self.data.is_empty() || !self.event.is_empty() {
                    events.push((
                        std::mem::take(&mut self.event),
                        std::mem::take(&mut self.data),
                    ));
                }
                continue;
            }
            if line.first() == Some(&b':') {
                continue;
            }
            if let Some(rest) = line.strip_prefix(b"event:") {
                self.event = String::from_utf8_lossy(trim_ascii(rest)).into_owned();
            } else if let Some(rest) = line.strip_prefix(b"data:") {
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                self.data.extend_from_slice(trim_ascii(rest));
            }
        }
        events
    }

    pub(crate) fn finish(&mut self) -> Vec<(String, Vec<u8>)> {
        if self.pending.is_empty() && self.data.is_empty() && self.event.is_empty() {
            return Vec::new();
        }
        self.pending.extend_from_slice(b"\n\n");
        self.push(&[])
    }
}

struct AnthToOai {
    parser: SseParser,
    id: String,
    model: String,
    created: u64,
    public_model: String,
    tool_indexes: HashMap<u64, u64>,
    next_tool: u64,
    input_tokens: u64,
    output_tokens: u64,
    started: bool,
    finished: bool,
    done: bool,
}

impl AnthToOai {
    fn new(public_model: String) -> Self {
        Self {
            parser: SseParser::new(),
            id: "chatcmpl".into(),
            model: String::new(),
            created: now_secs(),
            public_model,
            tool_indexes: HashMap::new(),
            next_tool: 0,
            input_tokens: 0,
            output_tokens: 0,
            started: false,
            finished: false,
            done: false,
        }
    }

    fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        let events = self.parser.push(chunk);
        let mut out = Vec::new();
        for (event, data) in events {
            out.extend(self.on_event(&event, &data));
        }
        out
    }

    fn finish(&mut self) -> Vec<u8> {
        let events = self.parser.finish();
        let mut out = Vec::new();
        for (event, data) in events {
            out.extend(self.on_event(&event, &data));
        }
        if self.started && !self.done {
            if !self.finished {
                out.extend(self.finish_chunk(None));
            }
            out.extend(b"data: [DONE]\n\n");
            self.done = true;
        }
        out
    }

    fn on_event(&mut self, event: &str, data: &[u8]) -> Vec<u8> {
        let Ok(value) = serde_json::from_slice::<Value>(data) else {
            return Vec::new();
        };
        let name = if event.is_empty() {
            value.get("type").and_then(Value::as_str).unwrap_or("")
        } else {
            event
        };
        match name {
            "message_start" => {
                let message = value.get("message").unwrap_or(&value);
                if let Some(id) = message.get("id").and_then(Value::as_str) {
                    self.id = id.to_string();
                }
                if let Some(model) = message.get("model").and_then(Value::as_str) {
                    self.model = model.to_string();
                }
                if let Some(usage) = message.get("usage") {
                    self.read_usage(usage);
                }
                self.started = true;
                self.chunk(json!({ "role": "assistant" }), None, None)
            }
            "content_block_start" => {
                let block = value.get("content_block").cloned().unwrap_or(json!({}));
                if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                    return Vec::new();
                }
                let index = value.get("index").and_then(as_u64_num).unwrap_or(0);
                let tool_index = self.next_tool;
                self.next_tool += 1;
                self.tool_indexes.insert(index, tool_index);
                self.started = true;
                self.chunk(
                    json!({
                        "tool_calls": [{
                            "index": tool_index,
                            "id": block.get("id").and_then(Value::as_str).unwrap_or("toolu"),
                            "type": "function",
                            "function": {
                                "name": block.get("name").and_then(Value::as_str).unwrap_or("tool"),
                                "arguments": "",
                            }
                        }]
                    }),
                    None,
                    None,
                )
            }
            "content_block_delta" => {
                let delta = value.get("delta").cloned().unwrap_or(json!({}));
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        self.started = true;
                        self.chunk(
                            json!({ "content": delta.get("text").and_then(Value::as_str).unwrap_or("") }),
                            None,
                            None,
                        )
                    }
                    Some("thinking_delta") => {
                        self.started = true;
                        self.chunk(
                            json!({ "reasoning_content": delta.get("thinking").and_then(Value::as_str).unwrap_or("") }),
                            None,
                            None,
                        )
                    }
                    Some("input_json_delta") => {
                        let index = value.get("index").and_then(as_u64_num).unwrap_or(0);
                        let tool_index = self.tool_indexes.get(&index).copied().unwrap_or(0);
                        self.chunk(
                            json!({
                                "tool_calls": [{
                                    "index": tool_index,
                                    "function": { "arguments": delta.get("partial_json").and_then(Value::as_str).unwrap_or("") }
                                }]
                            }),
                            None,
                            None,
                        )
                    }
                    _ => Vec::new(),
                }
            }
            "message_delta" => {
                if let Some(usage) = value.get("usage") {
                    self.read_usage(usage);
                }
                let reason = value.pointer("/delta/stop_reason").and_then(Value::as_str);
                self.finish_chunk(reason)
            }
            "message_stop" => {
                if self.done {
                    return Vec::new();
                }
                self.done = true;
                b"data: [DONE]\n\n".to_vec()
            }
            "error" => {
                let message = value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("upstream error");
                self.chunk(json!({ "content": message }), Some("stop"), None)
            }
            _ => Vec::new(),
        }
    }

    fn finish_chunk(&mut self, reason: Option<&str>) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        self.started = true;
        self.chunk(
            json!({}),
            Some(stop_to_openai(reason.unwrap_or("end_turn"))),
            Some(usage_to_openai_values(
                self.input_tokens,
                self.output_tokens,
            )),
        )
    }

    fn read_usage(&mut self, usage: &Value) {
        if let Some(value) = usage.get("input_tokens").and_then(as_u64_num) {
            self.input_tokens = value;
        }
        if let Some(value) = usage.get("output_tokens").and_then(as_u64_num) {
            self.output_tokens = value;
        }
    }

    fn chunk(&self, delta: Value, finish: Option<&str>, usage: Option<Value>) -> Vec<u8> {
        let mut payload = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": display_model(&self.public_model, &self.model),
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
        });
        if let Some(usage) = usage {
            payload["usage"] = usage;
        }
        format!("data: {payload}\n\n").into_bytes()
    }
}

struct OaiToAnth {
    parser: SseParser,
    id: String,
    model: String,
    public_model: String,
    text_block: Option<u64>,
    thinking_block: Option<u64>,
    tool_blocks: HashMap<u64, u64>,
    next_block: u64,
    input_tokens: u64,
    output_tokens: u64,
    started: bool,
    closed: bool,
}

impl OaiToAnth {
    fn new(public_model: String) -> Self {
        Self {
            parser: SseParser::new(),
            id: "msg".into(),
            model: String::new(),
            public_model,
            text_block: None,
            thinking_block: None,
            tool_blocks: HashMap::new(),
            next_block: 0,
            input_tokens: 0,
            output_tokens: 0,
            started: false,
            closed: false,
        }
    }

    fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        let events = self.parser.push(chunk);
        let mut out = Vec::new();
        for (_, data) in events {
            out.extend(self.on_data(&data));
        }
        out
    }

    fn finish(&mut self) -> Vec<u8> {
        let events = self.parser.finish();
        let mut out = Vec::new();
        for (_, data) in events {
            out.extend(self.on_data(&data));
        }
        if self.started {
            out.extend(self.close("end_turn"));
        }
        out
    }

    fn on_data(&mut self, data: &[u8]) -> Vec<u8> {
        let data = trim_ascii(data);
        if data.is_empty() {
            return Vec::new();
        }
        if data == b"[DONE]" {
            return self.close("end_turn");
        }
        let Ok(value) = serde_json::from_slice::<Value>(data) else {
            return Vec::new();
        };
        if value.get("error").is_some() {
            let message = value
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("upstream error");
            return sse_event(
                "error",
                &json!({ "type": "error", "error": { "type": "upstream_error", "message": message } }),
            );
        }
        let mut out = Vec::new();
        if let Some(id) = value.get("id").and_then(Value::as_str) {
            self.id = id.to_string();
        }
        if let Some(model) = value.get("model").and_then(Value::as_str) {
            self.model = model.to_string();
        }
        if let Some(usage) = value.get("usage") {
            if let Some(input) = usage
                .get("prompt_tokens")
                .or_else(|| usage.get("input_tokens"))
                .and_then(as_u64_num)
            {
                self.input_tokens = input;
            }
            if let Some(output) = usage
                .get("completion_tokens")
                .or_else(|| usage.get("output_tokens"))
                .and_then(as_u64_num)
            {
                self.output_tokens = output;
            }
        }
        out.extend(self.ensure_started());
        let choice = value.pointer("/choices/0");
        if let Some(reasoning) = choice
            .and_then(|item| item.pointer("/delta/reasoning_content"))
            .and_then(Value::as_str)
        {
            if self.text_block.is_none() && !reasoning.is_empty() {
                out.extend(self.ensure_thinking());
                if let Some(index) = self.thinking_block {
                    out.extend(sse_event(
                        "content_block_delta",
                        &json!({ "type": "content_block_delta", "index": index, "delta": { "type": "thinking_delta", "thinking": reasoning } }),
                    ));
                }
            }
        }
        if let Some(content) = choice
            .and_then(|item| item.pointer("/delta/content"))
            .and_then(Value::as_str)
        {
            out.extend(self.close_thinking());
            out.extend(self.ensure_text());
            if let Some(index) = self.text_block {
                out.extend(sse_event(
                    "content_block_delta",
                    &json!({ "type": "content_block_delta", "index": index, "delta": { "type": "text_delta", "text": content } }),
                ));
            }
        }
        if let Some(calls) = choice
            .and_then(|item| item.pointer("/delta/tool_calls"))
            .and_then(Value::as_array)
        {
            for call in calls {
                let tool_index = call.get("index").and_then(as_u64_num).unwrap_or(0);
                if let Some(id) = call.get("id").and_then(Value::as_str) {
                    out.extend(self.close_text());
                    let block = self.next_block;
                    self.next_block += 1;
                    self.tool_blocks.insert(tool_index, block);
                    out.extend(sse_event(
                        "content_block_start",
                        &json!({
                            "type": "content_block_start",
                            "index": block,
                            "content_block": {
                                "type": "tool_use",
                                "id": id,
                                "name": call.pointer("/function/name").and_then(Value::as_str).unwrap_or("tool"),
                                "input": {},
                            }
                        }),
                    ));
                }
                if let Some(arguments) = call.pointer("/function/arguments").and_then(Value::as_str)
                {
                    if !arguments.is_empty() {
                        if let Some(block) = self.tool_blocks.get(&tool_index).copied() {
                            out.extend(sse_event(
                                "content_block_delta",
                                &json!({
                                    "type": "content_block_delta",
                                    "index": block,
                                    "delta": { "type": "input_json_delta", "partial_json": arguments }
                                }),
                            ));
                        }
                    }
                }
            }
        }
        if let Some(reason) = choice
            .and_then(|item| item.get("finish_reason"))
            .and_then(Value::as_str)
        {
            out.extend(self.close(stop_to_anthropic(reason)));
        }
        out
    }

    fn ensure_started(&mut self) -> Vec<u8> {
        if self.started {
            return Vec::new();
        }
        self.started = true;
        sse_event(
            "message_start",
            &json!({
                "type": "message_start",
                "message": {
                    "id": self.id,
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "model": display_model(&self.public_model, &self.model),
                    "stop_reason": Value::Null,
                    "stop_sequence": Value::Null,
                    "usage": { "input_tokens": self.input_tokens, "output_tokens": 0 }
                }
            }),
        )
    }

    fn ensure_thinking(&mut self) -> Vec<u8> {
        if self.thinking_block.is_some() || self.text_block.is_some() {
            return Vec::new();
        }
        let index = self.next_block;
        self.next_block += 1;
        self.thinking_block = Some(index);
        sse_event(
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": index,
                "content_block": { "type": "thinking", "thinking": "" }
            }),
        )
    }

    fn close_thinking(&mut self) -> Vec<u8> {
        let Some(index) = self.thinking_block.take() else {
            return Vec::new();
        };
        sse_event(
            "content_block_stop",
            &json!({ "type": "content_block_stop", "index": index }),
        )
    }

    fn ensure_text(&mut self) -> Vec<u8> {
        if self.text_block.is_some() {
            return Vec::new();
        }
        let index = self.next_block;
        self.next_block += 1;
        self.text_block = Some(index);
        sse_event(
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": index,
                "content_block": { "type": "text", "text": "" }
            }),
        )
    }

    fn close_text(&mut self) -> Vec<u8> {
        let Some(index) = self.text_block.take() else {
            return Vec::new();
        };
        sse_event(
            "content_block_stop",
            &json!({ "type": "content_block_stop", "index": index }),
        )
    }

    fn close(&mut self, stop_reason: &str) -> Vec<u8> {
        if self.closed {
            return Vec::new();
        }
        if !self.started {
            return Vec::new();
        }
        self.closed = true;
        let mut out = self.close_thinking();
        out.extend(self.close_text());
        let mut blocks: Vec<_> = self.tool_blocks.values().copied().collect();
        blocks.sort_unstable();
        self.tool_blocks.clear();
        for index in blocks {
            out.extend(sse_event(
                "content_block_stop",
                &json!({ "type": "content_block_stop", "index": index }),
            ));
        }
        out.extend(sse_event(
            "message_delta",
            &json!({
                "type": "message_delta",
                "delta": { "stop_reason": stop_reason, "stop_sequence": Value::Null },
                "usage": { "output_tokens": self.output_tokens }
            }),
        ));
        out.extend(sse_event(
            "message_stop",
            &json!({ "type": "message_stop" }),
        ));
        out
    }
}

fn sse_event(name: &str, data: &Value) -> Vec<u8> {
    format!("event: {name}\ndata: {data}\n\n").into_bytes()
}

fn require_model(body: &Value) -> Result<String, String> {
    body.get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "model is required".into())
}

fn messages_of(body: &Value) -> Result<&Vec<Value>, String> {
    body.get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| "messages must be an array".into())
}

fn push_anthropic(messages: &mut Vec<Value>, role: &str, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut() {
        if last.get("role").and_then(Value::as_str) == Some(role) {
            if let Some(content) = last.get_mut("content").and_then(Value::as_array_mut) {
                content.extend(blocks);
                return;
            }
        }
    }
    messages.push(json!({ "role": role, "content": blocks }));
}

fn text_from_openai_content(content: Option<&Value>) -> Vec<Value> {
    openai_content_blocks(content)
        .into_iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .collect()
}

fn openai_content_blocks(content: Option<&Value>) -> Vec<Value> {
    match content {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(text)) if text.is_empty() => Vec::new(),
        Some(Value::String(text)) => vec![json!({ "type": "text", "text": text })],
        Some(Value::Array(parts)) => parts.iter().filter_map(openai_part_to_anthropic).collect(),
        Some(other) => vec![json!({ "type": "text", "text": other.to_string() })],
    }
}

fn openai_part_to_anthropic(part: &Value) -> Option<Value> {
    if let Some(text) = part.as_str() {
        return Some(json!({ "type": "text", "text": text }));
    }
    match part.get("type").and_then(Value::as_str).unwrap_or("text") {
        "text" | "input_text" | "output_text" => Some(
            json!({ "type": "text", "text": part.get("text").and_then(Value::as_str).unwrap_or("") }),
        ),
        "image_url" => part
            .pointer("/image_url/url")
            .and_then(Value::as_str)
            .map(image_from_url),
        _ => None,
    }
}

fn image_from_url(url: &str) -> Value {
    if let Some(rest) = url.strip_prefix("data:") {
        if let Some((meta, data)) = rest.split_once(',') {
            let media = meta.split(';').next().unwrap_or("image/png");
            return json!({
                "type": "image",
                "source": { "type": "base64", "media_type": media, "data": data }
            });
        }
    }
    json!({ "type": "image", "source": { "type": "url", "url": url } })
}

fn tool_result_content(content: Option<&Value>) -> Value {
    match content {
        Some(Value::String(text)) => Value::String(text.clone()),
        Some(Value::Array(parts)) => {
            let blocks: Vec<_> = parts
                .iter()
                .filter_map(|part| {
                    if let Some(text) = part.as_str() {
                        return Some(json!({ "type": "text", "text": text }));
                    }
                    if part.get("type").and_then(Value::as_str) == Some("text") {
                        return Some(json!({
                            "type": "text",
                            "text": part.get("text").and_then(Value::as_str).unwrap_or("")
                        }));
                    }
                    None
                })
                .collect();
            if blocks.is_empty() {
                Value::String(String::new())
            } else {
                Value::Array(blocks)
            }
        }
        Some(other) => Value::String(other.to_string()),
        None => Value::String(String::new()),
    }
}

fn assistant_from_anthropic(message: &Value) -> Value {
    let mut text = String::new();
    let mut tool_calls = Vec::new();
    match message.get("content") {
        Some(Value::String(value)) => text.push_str(value),
        Some(Value::Array(blocks)) => {
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => text.push_str(block.get("text").and_then(Value::as_str).unwrap_or("")),
                    Some("tool_use") => tool_calls.push(json!({
                        "id": block.get("id").and_then(Value::as_str).unwrap_or("toolu"),
                        "type": "function",
                        "function": {
                            "name": block.get("name").and_then(Value::as_str).unwrap_or("tool"),
                            "arguments": block.get("input").map(|value| value.to_string()).unwrap_or_else(|| "{}".into()),
                        }
                    })),
                    Some("thinking") | Some("redacted_thinking") | Some("image") => {}
                    _ => {}
                }
            }
        }
        _ => {}
    }
    let mut out = json!({
        "role": "assistant",
        "content": if text.is_empty() && !tool_calls.is_empty() { Value::Null } else { Value::String(text) },
    });
    if !tool_calls.is_empty() {
        out["tool_calls"] = Value::Array(tool_calls);
    }
    if let Some(content) = message.get("content").and_then(Value::as_array) {
        if let Some(reasoning) = crate::gateway::format::joined_thinking(content) {
            out["reasoning_content"] = Value::String(reasoning);
        }
    }
    out
}

fn user_from_anthropic(message: &Value) -> Vec<Value> {
    let Some(content) = message.get("content") else {
        return Vec::new();
    };
    if let Some(text) = content.as_str() {
        return vec![json!({ "role": "user", "content": text })];
    }
    let Some(blocks) = content.as_array() else {
        return vec![json!({ "role": "user", "content": flatten_text(content) })];
    };
    let mut messages = Vec::new();
    let mut parts = Vec::new();
    let flush = |parts: &mut Vec<Value>, messages: &mut Vec<Value>| {
        if parts.is_empty() {
            return;
        }
        messages.push(json!({ "role": "user", "content": std::mem::take(parts) }));
    };
    for block in blocks {
        if block.get("type").and_then(Value::as_str) == Some("tool_result") {
            flush(&mut parts, &mut messages);
            messages.push(json!({
                "role": "tool",
                "tool_call_id": block.get("tool_use_id").and_then(Value::as_str).unwrap_or("toolu"),
                "content": flatten_text(block.get("content").unwrap_or(&Value::String(String::new()))),
            }));
            continue;
        }
        if let Some(part) = anthropic_part_to_openai(block) {
            parts.push(part);
        }
    }
    flush(&mut parts, &mut messages);
    messages
}

fn anthropic_part_to_openai(block: &Value) -> Option<Value> {
    match block.get("type").and_then(Value::as_str)? {
        "text" => Some(
            json!({ "type": "text", "text": block.get("text").and_then(Value::as_str).unwrap_or("") }),
        ),
        "image" => {
            let source = block.get("source")?;
            let url = match source.get("type").and_then(Value::as_str)? {
                "base64" => {
                    let media = source
                        .get("media_type")
                        .and_then(Value::as_str)
                        .unwrap_or("image/png");
                    let data = source.get("data").and_then(Value::as_str).unwrap_or("");
                    format!("data:{media};base64,{data}")
                }
                "url" => source.get("url").and_then(Value::as_str)?.to_string(),
                _ => return None,
            };
            Some(json!({ "type": "image_url", "image_url": { "url": url } }))
        }
        _ => None,
    }
}

fn openai_tool_to_anthropic(tool: &Value) -> Option<Value> {
    if tool
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("function")
        != "function"
    {
        return None;
    }
    let function = tool.get("function").unwrap_or(tool);
    Some(json!({
        "name": function.get("name").and_then(Value::as_str)?,
        "description": function.get("description").and_then(Value::as_str).unwrap_or(""),
        "input_schema": function.get("parameters").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
    }))
}

fn anthropic_tool_to_openai(tool: &Value) -> Option<Value> {
    Some(json!({
        "type": "function",
        "function": {
            "name": tool.get("name").and_then(Value::as_str)?,
            "description": tool.get("description").and_then(Value::as_str).unwrap_or(""),
            "parameters": tool.get("input_schema").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
        }
    }))
}

fn tool_choice_to_anthropic(choice: &Value) -> Option<Value> {
    match choice {
        Value::String(value) if value == "auto" => Some(json!({ "type": "auto" })),
        Value::String(value) if value == "none" => Some(json!({ "type": "none" })),
        Value::String(value) if value == "required" => Some(json!({ "type": "any" })),
        Value::Object(_) => choice
            .pointer("/function/name")
            .or_else(|| choice.get("name"))
            .and_then(Value::as_str)
            .map(|name| json!({ "type": "tool", "name": name })),
        _ => None,
    }
}

fn tool_choice_to_openai(choice: &Value) -> Option<Value> {
    match choice.get("type").and_then(Value::as_str)? {
        "auto" => Some(json!("auto")),
        "none" => Some(json!("none")),
        "any" => Some(json!("required")),
        "tool" => choice
            .get("name")
            .and_then(Value::as_str)
            .map(|name| json!({ "type": "function", "function": { "name": name } })),
        _ => None,
    }
}

fn flatten_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                part.as_str()
                    .map(str::to_string)
                    .or_else(|| part.get("text").and_then(Value::as_str).map(str::to_string))
            })
            .collect::<Vec<_>>()
            .join(""),
        other => other.to_string(),
    }
}

fn parse_json_object(value: Option<&Value>) -> Value {
    match value {
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or_else(|_| json!({})),
        Some(other) => other.clone(),
        None => json!({}),
    }
}

fn copy_number(source: &Value, target: &mut Value, key: &str) {
    if let Some(value) = source.get(key).filter(|value| value.is_number()) {
        target[key] = value.clone();
    }
}

fn as_u64_num(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_f64().map(|number| number as u64))
}

fn display_model<'a>(public_model: &'a str, upstream_model: &'a str) -> &'a str {
    if public_model.is_empty() {
        upstream_model
    } else {
        public_model
    }
}

fn usage_to_openai(usage: Option<&Value>) -> Value {
    let input = usage
        .and_then(|item| item.get("input_tokens"))
        .and_then(as_u64_num)
        .unwrap_or(0);
    let output = usage
        .and_then(|item| item.get("output_tokens"))
        .and_then(as_u64_num)
        .unwrap_or(0);
    let cached = usage
        .and_then(|item| {
            item.get("cache_read_input_tokens")
                .or_else(|| item.pointer("/input_tokens_details/cached_tokens"))
                .or_else(|| item.pointer("/prompt_tokens_details/cached_tokens"))
        })
        .and_then(as_u64_num);
    let mut val = usage_to_openai_values(input, output);
    if let (Some(cached), Some(obj)) = (cached, val.as_object_mut()) {
        obj.insert(
            "prompt_tokens_details".to_string(),
            json!({ "cached_tokens": cached }),
        );
    }
    val
}

fn usage_to_openai_values(input: u64, output: u64) -> Value {
    json!({ "prompt_tokens": input, "completion_tokens": output, "total_tokens": input + output })
}

fn usage_to_anthropic(usage: Option<&Value>) -> Value {
    let input = usage
        .and_then(|item| {
            item.get("prompt_tokens")
                .or_else(|| item.get("input_tokens"))
        })
        .and_then(as_u64_num)
        .unwrap_or(0);
    let output = usage
        .and_then(|item| {
            item.get("completion_tokens")
                .or_else(|| item.get("output_tokens"))
        })
        .and_then(as_u64_num)
        .unwrap_or(0);
    let cached = usage
        .and_then(|item| {
            item.pointer("/prompt_tokens_details/cached_tokens")
                .or_else(|| item.pointer("/input_tokens_details/cached_tokens"))
                .or_else(|| item.get("cache_read_input_tokens"))
        })
        .and_then(as_u64_num);
    let mut obj = serde_json::Map::new();
    obj.insert("input_tokens".to_string(), json!(input));
    obj.insert("output_tokens".to_string(), json!(output));
    if let Some(cached) = cached {
        obj.insert("cache_read_input_tokens".to_string(), json!(cached));
    }
    Value::Object(obj)
}

fn stop_to_openai(reason: &str) -> &'static str {
    match reason {
        "max_tokens" => "length",
        "tool_use" => "tool_calls",
        "refusal" => "content_filter",
        _ => "stop",
    }
}

fn stop_to_anthropic(reason: &str) -> &'static str {
    match reason {
        "length" => "max_tokens",
        "tool_calls" | "function_call" => "tool_use",
        "content_filter" => "refusal",
        _ => "end_turn",
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|byte| !byte.is_ascii_whitespace())
        .map(|index| index + 1)
        .unwrap_or(start);
    &bytes[start..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_a_base_that_already_contains_v1_once() {
        assert_eq!(
            join_upstream_url("https://api.example/v1", "/v1/chat/completions"),
            "https://api.example/v1/chat/completions"
        );
        assert_eq!(
            join_upstream_url("https://open.example/api/anthropic", "/v1/messages"),
            "https://open.example/api/anthropic/v1/messages"
        );
    }

    #[test]
    fn converts_openai_chat_into_anthropic_messages() {
        let body = json!({
            "model": "glm-4.6",
            "max_tokens": 32,
            "temperature": 0.2,
            "stream": true,
            "stop": "END",
            "tool_choice": "required",
            "tools": [{ "type": "function", "function": { "name": "lookup", "description": "find", "parameters": { "type": "object" } } }],
            "messages": [
                { "role": "system", "content": "be brief" },
                { "role": "user", "content": [
                    { "type": "text", "text": "hi" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,aaaa" } }
                ]},
                { "role": "assistant", "content": "ok", "tool_calls": [
                    { "id": "call_1", "type": "function", "function": { "name": "lookup", "arguments": "{\"q\":\"x\"}" } }
                ]},
                { "role": "tool", "tool_call_id": "call_1", "content": "done" }
            ]
        });
        let converted = translate_request(&body, Protocol::OpenAi, Protocol::Anthropic).unwrap();
        assert_eq!(converted["system"], "be brief");
        assert_eq!(converted["max_tokens"], 32);
        assert_eq!(converted["stream"], true);
        assert_eq!(converted["stop_sequences"], json!(["END"]));
        assert_eq!(converted["tool_choice"]["type"], "any");
        assert_eq!(converted["tools"][0]["name"], "lookup");
        assert_eq!(converted["messages"][0]["content"][0]["text"], "hi");
        assert_eq!(
            converted["messages"][0]["content"][1]["source"]["type"],
            "base64"
        );
        assert_eq!(converted["messages"][1]["content"][1]["type"], "tool_use");
        assert_eq!(converted["messages"][1]["content"][1]["input"]["q"], "x");
        assert_eq!(
            converted["messages"][2]["content"][0]["type"],
            "tool_result"
        );
        assert_eq!(converted["messages"][2]["content"][0]["content"], "done");
    }

    #[test]
    fn converts_anthropic_messages_into_openai_chat() {
        let body = json!({
            "model": "provider-model",
            "system": "be brief",
            "max_tokens": 16,
            "tools": [{ "name": "lookup", "description": "find", "input_schema": { "type": "object" } }],
            "tool_choice": { "type": "tool", "name": "lookup" },
            "messages": [
                { "role": "user", "content": [{ "type": "text", "text": "hi" }] },
                { "role": "assistant", "content": [
                    { "type": "text", "text": "ok" },
                    { "type": "tool_use", "id": "toolu_1", "name": "lookup", "input": { "q": "x" } }
                ]},
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "toolu_1", "content": "done" }] }
            ]
        });
        let converted = translate_request(&body, Protocol::Anthropic, Protocol::OpenAi).unwrap();
        assert_eq!(converted["messages"][0]["role"], "system");
        assert_eq!(
            converted["messages"][2]["tool_calls"][0]["function"]["arguments"],
            "{\"q\":\"x\"}"
        );
        assert_eq!(
            converted["messages"][3],
            json!({ "role": "tool", "tool_call_id": "toolu_1", "content": "done" })
        );
        assert_eq!(converted["tools"][0]["function"]["name"], "lookup");
        assert_eq!(converted["tool_choice"]["function"]["name"], "lookup");
    }

    #[test]
    fn converts_anthropic_message_json_into_openai_completion() {
        let raw = br#"{"id":"msg_1","type":"message","role":"assistant","model":"glm-real","content":[{"type":"text","text":"hello"}],"stop_reason":"end_turn","usage":{"input_tokens":4,"output_tokens":1}}"#;
        let converted =
            translate_response_json(raw, Protocol::Anthropic, Protocol::OpenAi, "glm-public")
                .unwrap();
        let value: Value = serde_json::from_slice(&converted).unwrap();
        assert_eq!(value["object"], "chat.completion");
        assert_eq!(value["model"], "glm-public");
        assert_eq!(value["choices"][0]["message"]["content"], "hello");
        assert_eq!(value["choices"][0]["finish_reason"], "stop");
        assert_eq!(value["usage"]["prompt_tokens"], 4);
        assert_eq!(value["usage"]["completion_tokens"], 1);
    }

    #[test]
    fn converts_anthropic_sse_into_openai_chunks() {
        let mut map = StreamMap::from_translation(&Translation {
            from: Protocol::Anthropic,
            to: Protocol::OpenAi,
            public_model: "glm-public".into(),
            stream: true,
        });
        let raw = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"glm-real\",\"usage\":{\"input_tokens\":11,\"output_tokens\":0}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let mut out = map.push(raw.as_bytes());
        out.extend(map.finish());
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("\"content\":\"Hi\""));
        assert!(text.contains("\"model\":\"glm-public\""));
        assert!(text.contains("\"finish_reason\":\"stop\""));
        assert!(text.contains("\"prompt_tokens\":11"));
        assert!(text.contains("\"completion_tokens\":2"));
        assert!(text.contains("data: [DONE]"));
    }

    #[test]
    fn converts_openai_sse_into_anthropic_events() {
        let mut map = StreamMap::from_translation(&Translation {
            from: Protocol::OpenAi,
            to: Protocol::Anthropic,
            public_model: "public-model".into(),
            stream: true,
        });
        let raw = concat!(
            "data: {\"id\":\"chatcmpl_1\",\"model\":\"real\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hi\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}\n\n",
            "data: [DONE]\n\n",
        );
        let mut out = map.push(raw.as_bytes());
        out.extend(map.finish());
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("event: message_start"));
        assert!(text.contains("\"text\":\"Hi\""));
        assert!(text.contains("\"model\":\"public-model\""));
        assert!(text.contains("\"stop_reason\":\"end_turn\""));
        assert!(text.contains("\"output_tokens\":1"));
        assert!(text.contains("event: message_stop"));
    }

    #[test]
    fn reasoning_effort_and_prior_thoughts_survive_translation() {
        let body = json!({
            "model": "glm-4.6",
            "max_tokens": 4096,
            "reasoning_effort": "high",
            "messages": [
                { "role": "user", "content": "hi" },
                {
                    "role": "assistant",
                    "content": "ok",
                    "reasoning_content": "because",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": { "name": "lookup", "arguments": "{}" }
                    }]
                },
                { "role": "tool", "tool_call_id": "missing", "content": "no" },
                { "role": "tool", "tool_call_id": "call_1", "content": "yes" }
            ]
        });
        let converted = translate_request(&body, Protocol::OpenAi, Protocol::Anthropic).unwrap();
        assert_eq!(converted["thinking"]["type"], "enabled");
        assert_eq!(converted["thinking"]["budget_tokens"], 3072);
        assert_eq!(converted["messages"][1]["content"][0]["type"], "thinking");
        assert_eq!(
            converted["messages"][1]["content"][0]["thinking"],
            "because"
        );
        assert_eq!(
            converted["messages"][2]["content"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            converted["messages"][2]["content"][0]["tool_use_id"],
            "call_1"
        );

        let back = translate_request(&converted, Protocol::Anthropic, Protocol::OpenAi).unwrap();
        assert_eq!(back["reasoning_effort"], "medium");
        assert_eq!(back["messages"][1]["reasoning_content"], "because");
    }

    #[test]
    fn responses_passthrough_drops_vendor_keep_alive_events() {
        let mut map = StreamMap::responses_passthrough();
        let chunk = map.push(concat!(
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"SSE-Keep-Alive\",\"output_index\":0,\"content_index\":0,\"delta\":\"\",\"SSE-Keep-Alive\":true}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"ok\",\"sequence_number\":1}\n\n",
        ).as_bytes());
        let text = String::from_utf8(chunk).unwrap();
        assert!(!text.contains("SSE-Keep-Alive"));
        assert_eq!(text.matches("event: response.output_text.delta").count(), 1);
        assert!(text.contains("\"delta\":\"ok\""));
    }

    #[test]
    fn thinking_deltas_cross_the_stream_boundary() {
        let raw = br#"{"id":"msg_1","type":"message","role":"assistant","model":"glm-real","content":[{"type":"thinking","thinking":"because"},{"type":"text","text":"pong"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":2}}"#;
        let converted =
            translate_response_json(raw, Protocol::Anthropic, Protocol::OpenAi, "public").unwrap();
        let value: Value = serde_json::from_slice(&converted).unwrap();
        assert_eq!(
            value["choices"][0]["message"]["reasoning_content"],
            "because"
        );
        assert_eq!(value["choices"][0]["message"]["content"], "pong");

        let mut map = StreamMap::from_translation(&Translation {
            from: Protocol::Anthropic,
            to: Protocol::OpenAi,
            public_model: "public".into(),
            stream: true,
        });
        let chunk = map.push(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"because\"}}\n\n",
        );
        assert!(String::from_utf8(chunk)
            .unwrap()
            .contains("\"reasoning_content\":\"because\""));
    }

    #[test]
    fn responses_request_reaches_anthropic_with_a_thinking_budget() {
        let body = json!({
            "model": "glm-4.6",
            "max_output_tokens": 4096,
            "reasoning": { "effort": "high" },
            "input": "hi",
            "tools": [{ "type": "function", "name": "lookup", "parameters": { "type": "object" } }]
        });
        let converted = translate_request(&body, Protocol::Responses, Protocol::Anthropic).unwrap();
        assert_eq!(converted["thinking"]["type"], "enabled");
        assert_eq!(converted["thinking"]["budget_tokens"], 3072);
        assert_eq!(converted["messages"][0]["content"][0]["text"], "hi");
        assert_eq!(converted["tools"][0]["name"], "lookup");

        let raw = br#"{"id":"msg_1","type":"message","role":"assistant","model":"glm-real","content":[{"type":"thinking","thinking":"because"},{"type":"text","text":"pong"}],"stop_reason":"end_turn","usage":{"input_tokens":2,"output_tokens":1}}"#;
        let back =
            translate_response_json(raw, Protocol::Anthropic, Protocol::Responses, "grok-tts")
                .unwrap();
        let back: Value = serde_json::from_slice(&back).unwrap();
        assert_eq!(back["object"], "response");
        assert_eq!(back["model"], "grok-tts");
        assert_eq!(back["output"][0]["summary"][0]["text"], "because");
        assert_eq!(back["output"][1]["content"][0]["text"], "pong");
    }

    #[test]
    fn anthropic_thinking_stream_becomes_responses_events() {
        let mut map = StreamMap::from_translation(&Translation {
            from: Protocol::Anthropic,
            to: Protocol::Responses,
            public_model: "grok-tts".into(),
            stream: true,
        });
        let chunk = map.push(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"because\"}}\n\n",
        );
        let text = String::from_utf8(chunk).unwrap();
        assert!(text.contains("response.reasoning_summary_text.delta"));
        assert!(text.contains("because"));
        let done = String::from_utf8(map.finish()).unwrap();
        assert!(done.contains("response.completed"));
    }

    #[test]
    fn anthropic_tool_stream_becomes_a_responses_function_call() {
        let mut map = StreamMap::from_translation(&Translation {
            from: Protocol::Anthropic,
            to: Protocol::Responses,
            public_model: "grok-tts".into(),
            stream: true,
        });
        let chunk = map.push(
            concat!(
                "event: content_block_start\n",
                "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"lookup\",\"input\":{}}}\n\n",
                "event: content_block_delta\n",
                "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"q\\\":1}\"}}\n\n",
                "event: message_delta\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":2}}\n\n",
            )
            .as_bytes(),
        );
        let text = String::from_utf8(chunk).unwrap();
        assert!(text.contains("\"name\":\"lookup\""));
        assert!(text.contains("response.function_call_arguments.delta"));
        assert!(text.contains("response.completed"));
        let done = String::from_utf8(map.finish()).unwrap();
        assert!(done.contains("function_call") || text.contains("\"call_id\":\"toolu_1\""));
    }
}
