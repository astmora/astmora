//! OpenAI Responses 与 Chat Completions 的请求、响应和流式事件。
//! Messages 不在这里转换：先落到 Chat，再走已有的 Anthropic 转换。
//! 发往 Responses 上游时不编造思考条目。那边要求服务端生成的 `rs_*` 编号，自制编号会 400。

use crate::gateway::translate::SseParser;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn to_chat(body: &Value) -> Result<Value, String> {
    let previous = body
        .get("previous_response_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if !previous.is_empty() && !input_present(body) {
        return Err(
            "previous_response_id needs the full input; this router does not store responses"
                .into(),
        );
    }
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .ok_or_else(|| "model is required".to_string())?;

    let mut messages = Vec::new();
    if let Some(instructions) = non_empty_str(body.get("instructions")) {
        messages.push(json!({ "role": "system", "content": instructions }));
    }
    let mut assistant: Option<Value> = None;
    let mut pending_reasoning: Option<String> = None;
    let mut seen_calls = HashSet::new();
    let mut call_seq = 0u64;
    for item in input_items(body)? {
        if let Value::String(text) = item {
            flush_assistant(&mut messages, &mut assistant);
            messages.push(json!({ "role": "user", "content": text }));
            continue;
        }
        let kind =
            item.get("type")
                .and_then(Value::as_str)
                .unwrap_or(if item.get("role").is_some() {
                    "message"
                } else {
                    ""
                });
        match kind {
            "message" => {
                let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
                if role == "system" || role == "developer" {
                    flush_assistant(&mut messages, &mut assistant);
                    let content = chat_content(item.get("content"));
                    if content_is_empty(&content) {
                        continue;
                    }
                    messages.push(json!({ "role": "system", "content": content }));
                    continue;
                }
                if role == "assistant" {
                    flush_assistant(&mut messages, &mut assistant);
                    let content = chat_content(item.get("content"));
                    let mut message = json!({ "role": "assistant", "content": content });
                    if content_is_empty(&content) {
                        message["content"] = Value::Null;
                    }
                    attach_reasoning(&mut message, &mut pending_reasoning);
                    if message.get("content").and_then(Value::as_str).is_some()
                        || message.get("reasoning_content").is_some()
                    {
                        assistant = Some(message);
                    }
                    continue;
                }
                flush_assistant(&mut messages, &mut assistant);
                let content = chat_content(item.get("content"));
                if !content_is_empty(&content) {
                    messages.push(json!({ "role": "user", "content": content }));
                }
            }
            "function_call" => {
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if name.is_empty() {
                    continue;
                }
                let mut call_id = item
                    .get("call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if call_id.is_empty() {
                    call_seq += 1;
                    call_id = format!("call_{call_seq}");
                }
                if assistant.is_none() {
                    let mut message = json!({ "role": "assistant", "content": Value::Null });
                    attach_reasoning(&mut message, &mut pending_reasoning);
                    assistant = Some(message);
                }
                let message = assistant.as_mut().unwrap();
                let calls = message
                    .as_object_mut()
                    .unwrap()
                    .entry("tool_calls")
                    .or_insert_with(|| json!([]));
                calls.as_array_mut().unwrap().push(json!({
                    "id": call_id,
                    "type": "function",
                    "function": { "name": name, "arguments": arguments_string(item.get("arguments")) }
                }));
                seen_calls.insert(call_id);
            }
            "function_call_output" => {
                flush_assistant(&mut messages, &mut assistant);
                let call_id = item.get("call_id").and_then(Value::as_str).unwrap_or("");
                if !seen_calls.contains(call_id) {
                    continue;
                }
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": call_id,
                    "content": output_string(item.get("output")),
                }));
            }
            "reasoning" => {
                let text = reasoning_item_text(&item);
                if text.is_empty() {
                    continue;
                }
                if let Some(message) = assistant.as_mut() {
                    append_reasoning(message, &text);
                } else {
                    append_pending(&mut pending_reasoning, &text);
                }
            }
            _ => {}
        }
    }
    flush_assistant(&mut messages, &mut assistant);

    let mut out = Map::new();
    out.insert("model".into(), json!(model));
    out.insert("messages".into(), Value::Array(messages));
    copy_number(body, &mut out, "temperature");
    copy_number(body, &mut out, "top_p");
    if let Some(stream) = body.get("stream").and_then(Value::as_bool) {
        out.insert("stream".into(), json!(stream));
    }
    if let Some(user) = non_empty_str(body.get("user")) {
        out.insert("user".into(), json!(user));
    }
    if let Some(parallel) = body.get("parallel_tool_calls").and_then(Value::as_bool) {
        out.insert("parallel_tool_calls".into(), json!(parallel));
    }
    if let Some(max_output) = body
        .get("max_output_tokens")
        .filter(|value| value.is_number())
    {
        out.insert("max_tokens".into(), max_output.clone());
    }
    if let Some(effort) = body
        .pointer("/reasoning/effort")
        .and_then(Value::as_str)
        .map(normalize_effort)
        .filter(|effort| !effort.is_empty())
    {
        out.insert("reasoning_effort".into(), json!(effort));
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        let converted: Vec<_> = tools.iter().filter_map(chat_tool).collect();
        if !converted.is_empty() {
            out.insert("tools".into(), Value::Array(converted));
        }
    }
    if let Some(choice) = chat_tool_choice(body.get("tool_choice")) {
        out.insert("tool_choice".into(), choice);
    }
    Ok(Value::Object(out))
}

pub fn from_chat(body: &Value) -> Result<Value, String> {
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .ok_or_else(|| "model is required".to_string())?;
    let source = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| "messages must be an array".to_string())?;
    let mut instructions = Vec::new();
    let mut input = Vec::new();
    let mut seen_calls = HashSet::new();
    for message in source {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        match role {
            "system" | "developer" => {
                let text = plain_text(message.get("content"));
                if !text.is_empty() {
                    instructions.push(text);
                }
            }
            "user" => {
                let content = responses_input_content(message.get("content"));
                if !content_is_empty(&content) {
                    input.push(json!({ "type": "message", "role": "user", "content": content }));
                }
            }
            "assistant" => {
                let content = responses_output_content(message.get("content"));
                if !content.as_array().is_some_and(Vec::is_empty) {
                    input.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": content
                    }));
                }
                if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        let name = call
                            .pointer("/function/name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        if name.is_empty() {
                            continue;
                        }
                        let call_id = call
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|id| !id.is_empty())
                            .unwrap_or("call_tool");
                        seen_calls.insert(call_id.to_string());
                        input.push(json!({
                            "type": "function_call",
                            "call_id": call_id,
                            "name": name,
                            "arguments": call.pointer("/function/arguments").and_then(Value::as_str).unwrap_or("{}"),
                        }));
                    }
                }
            }
            "tool" => {
                let call_id = message
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !seen_calls.contains(call_id) {
                    continue;
                }
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": call_id,
                    "output": plain_text(message.get("content")),
                }));
            }
            _ => {}
        }
    }

    let mut out = Map::new();
    out.insert("model".into(), json!(model));
    out.insert("input".into(), Value::Array(input));
    out.insert("store".into(), json!(false));
    if !instructions.is_empty() {
        out.insert("instructions".into(), json!(instructions.join("\n\n")));
    }
    copy_number(body, &mut out, "temperature");
    copy_number(body, &mut out, "top_p");
    if let Some(stream) = body.get("stream").and_then(Value::as_bool) {
        out.insert("stream".into(), json!(stream));
    }
    if let Some(max_output) = body
        .get("max_completion_tokens")
        .or_else(|| body.get("max_tokens"))
        .or_else(|| body.get("max_output_tokens"))
        .filter(|value| value.is_number())
    {
        out.insert("max_output_tokens".into(), max_output.clone());
    }
    if let Some(effort) = body
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .map(normalize_effort)
        .filter(|effort| !effort.is_empty())
    {
        out.insert("reasoning".into(), json!({ "effort": effort }));
    } else if body.get("reasoning").is_some() {
        out.insert("reasoning".into(), body["reasoning"].clone());
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        let converted: Vec<_> = tools.iter().filter_map(responses_tool).collect();
        if !converted.is_empty() {
            out.insert("tools".into(), Value::Array(converted));
        }
    }
    if let Some(choice) = responses_tool_choice(body.get("tool_choice")) {
        out.insert("tool_choice".into(), choice);
    }
    Ok(Value::Object(out))
}

pub fn response_to_chat(body: &Value, public_model: &str) -> Value {
    if body.get("choices").is_some() {
        let mut clone = body.clone();
        if !public_model.is_empty() {
            clone["model"] = json!(public_model);
        }
        return clone;
    }
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut tool_calls = Vec::new();
    if let Some(output) = body.get("output").and_then(Value::as_array) {
        for item in output {
            match item.get("type").and_then(Value::as_str) {
                Some("reasoning") => {
                    let part = reasoning_item_text(item);
                    if !part.is_empty() {
                        if !reasoning.is_empty() {
                            reasoning.push('\n');
                        }
                        reasoning.push_str(&part);
                    }
                }
                Some("message") => text.push_str(&plain_text(item.get("content"))),
                Some("function_call") => {
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("tool");
                    if name.is_empty() {
                        continue;
                    }
                    tool_calls.push(json!({
                        "id": item.get("call_id").and_then(Value::as_str).unwrap_or("call_tool"),
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": arguments_string(item.get("arguments")),
                        }
                    }));
                }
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
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    let status = body
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("completed");
    let finish = if message.get("tool_calls").is_some() {
        "tool_calls"
    } else if status == "incomplete" {
        "length"
    } else {
        "stop"
    };
    let upstream_model = body.get("model").and_then(Value::as_str).unwrap_or("");
    json!({
        "id": body.get("id").and_then(Value::as_str).unwrap_or("chatcmpl"),
        "object": "chat.completion",
        "created": now_secs(),
        "model": shown_model(public_model, upstream_model),
        "choices": [{ "index": 0, "message": message, "finish_reason": finish }],
        "usage": usage_to_chat(body.get("usage")),
    })
}

pub fn chat_to_response(body: &Value, public_model: &str) -> Value {
    if body.get("output").is_some() && body.get("choices").is_none() {
        let mut clone = body.clone();
        if !public_model.is_empty() {
            clone["model"] = json!(public_model);
        }
        return clone;
    }
    let choice = body.pointer("/choices/0");
    let message = choice
        .and_then(|item| item.get("message"))
        .cloned()
        .unwrap_or(json!({}));
    let mut output = Vec::new();
    if let Some(text) = crate::gateway::format::reasoning_text(&message) {
        output.push(json!({
            "type": "reasoning",
            "summary": [{ "type": "summary_text", "text": text }]
        }));
    }
    let text = message.get("content").and_then(Value::as_str).unwrap_or("");
    let calls = message.get("tool_calls").and_then(Value::as_array);
    if !text.is_empty() || calls.is_none() {
        output.push(json!({
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": text }]
        }));
    }
    if let Some(calls) = calls {
        for call in calls {
            output.push(json!({
                "type": "function_call",
                "call_id": call.get("id").and_then(Value::as_str).unwrap_or("call_tool"),
                "name": call.pointer("/function/name").and_then(Value::as_str).unwrap_or("tool"),
                "arguments": call.pointer("/function/arguments").and_then(Value::as_str).unwrap_or("{}"),
            }));
        }
    }
    let finish = choice
        .and_then(|item| item.get("finish_reason"))
        .and_then(Value::as_str)
        .unwrap_or("stop");
    let incomplete = finish == "length";
    let chat_id = body.get("id").and_then(Value::as_str).unwrap_or("chatcmpl");
    let upstream_model = body.get("model").and_then(Value::as_str).unwrap_or("");
    let mut response = json!({
        "id": response_id(chat_id),
        "object": "response",
        "created_at": now_secs(),
        "status": if incomplete { "incomplete" } else { "completed" },
        "model": shown_model(public_model, upstream_model),
        "output": output,
        "error": Value::Null,
        "usage": usage_to_responses(body.get("usage")),
    });
    if incomplete {
        response["incomplete_details"] = json!({ "reason": "max_output_tokens" });
    }
    response
}

pub struct ChatToResponses {
    parser: SseParser,
    public_model: String,
    model: String,
    response_id: String,
    created: u64,
    seq: u64,
    next_output: u64,
    started: bool,
    completed: bool,
    reasoning_open: bool,
    reasoning_index: u64,
    reasoning_buf: String,
    message_open: bool,
    message_index: u64,
    message_buf: String,
    tools: HashMap<u64, ToolState>,
    usage: Option<Value>,
}

struct ToolState {
    output_index: u64,
    call_id: String,
    name: String,
    arguments: String,
    opened: bool,
    closed: bool,
}

impl ChatToResponses {
    pub(crate) fn new(public_model: String) -> Self {
        Self {
            parser: SseParser::new(),
            public_model,
            model: String::new(),
            response_id: String::new(),
            created: now_secs(),
            seq: 0,
            next_output: 0,
            started: false,
            completed: false,
            reasoning_open: false,
            reasoning_index: 0,
            reasoning_buf: String::new(),
            message_open: false,
            message_index: 0,
            message_buf: String::new(),
            tools: HashMap::new(),
            usage: None,
        }
    }

    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        let events = self.parser.push(chunk);
        let mut out = Vec::new();
        for (_, data) in events {
            out.extend(self.on_data(&data));
        }
        out
    }

    pub(crate) fn finish(&mut self) -> Vec<u8> {
        let events = self.parser.finish();
        let mut out = Vec::new();
        for (_, data) in events {
            out.extend(self.on_data(&data));
        }
        out.extend(self.complete());
        out
    }

    fn on_data(&mut self, data: &[u8]) -> Vec<u8> {
        let data = trim_ascii(data);
        if data.is_empty() || data == b"[DONE]" {
            return self.complete();
        }
        let Ok(value) = serde_json::from_slice::<Value>(data) else {
            return Vec::new();
        };
        if let Some(model) = value.get("model").and_then(Value::as_str) {
            self.model = model.to_string();
        }
        if let Some(usage) = value.get("usage") {
            self.usage = Some(usage_to_responses(Some(usage)));
        }
        let Some(choice) = value.pointer("/choices/0") else {
            return Vec::new();
        };
        let mut out = self.ensure_started(value.get("id").and_then(Value::as_str));
        let delta = choice.get("delta").cloned().unwrap_or(json!({}));
        if let Some(text) = crate::gateway::format::reasoning_text(&delta) {
            out.extend(self.ensure_reasoning());
            self.reasoning_buf.push_str(&text);
            out.extend(self.event(
                "response.reasoning_summary_text.delta",
                json!({
                    "item_id": format!("rs_{}", self.response_id),
                    "output_index": self.reasoning_index,
                    "summary_index": 0,
                    "delta": text,
                }),
            ));
        }
        if let Some(content) = delta.get("content") {
            let text = content_string(content);
            if !text.is_empty() {
                out.extend(self.close_reasoning());
                out.extend(self.ensure_message());
                self.message_buf.push_str(&text);
                out.extend(self.event(
                    "response.output_text.delta",
                    json!({
                        "item_id": format!("msg_{}", self.response_id),
                        "output_index": self.message_index,
                        "content_index": 0,
                        "delta": text,
                    }),
                ));
            }
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            out.extend(self.close_reasoning());
            out.extend(self.close_message());
            for call in calls {
                out.extend(self.on_tool(call));
            }
        }
        if choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .is_some()
        {
            out.extend(self.complete());
        }
        out
    }

    fn ensure_started(&mut self, id: Option<&str>) -> Vec<u8> {
        if self.started {
            return Vec::new();
        }
        self.started = true;
        let raw = id.unwrap_or("chatcmpl");
        self.response_id = response_id(raw);
        let response = json!({
            "id": self.response_id,
            "object": "response",
            "created_at": self.created,
            "status": "in_progress",
            "model": shown_model(&self.public_model, &self.model),
            "output": [],
            "error": Value::Null,
        });
        let mut out = self.event("response.created", json!({ "response": response }));
        out.extend(self.event("response.in_progress", json!({ "response": response })));
        out
    }

    fn ensure_reasoning(&mut self) -> Vec<u8> {
        if self.reasoning_open {
            return Vec::new();
        }
        self.reasoning_open = true;
        self.reasoning_index = self.next_output;
        self.next_output += 1;
        let item_id = format!("rs_{}", self.response_id);
        let mut out = self.event(
            "response.output_item.added",
            json!({
                "output_index": self.reasoning_index,
                "item": { "id": item_id, "type": "reasoning", "summary": [] }
            }),
        );
        out.extend(self.event(
            "response.reasoning_summary_part.added",
            json!({
                "item_id": item_id,
                "output_index": self.reasoning_index,
                "summary_index": 0,
                "part": { "type": "summary_text", "text": "" }
            }),
        ));
        out
    }

    fn close_reasoning(&mut self) -> Vec<u8> {
        if !self.reasoning_open {
            return Vec::new();
        }
        self.reasoning_open = false;
        let item_id = format!("rs_{}", self.response_id);
        let mut out = self.event(
            "response.reasoning_summary_text.done",
            json!({
                "item_id": item_id,
                "output_index": self.reasoning_index,
                "summary_index": 0,
                "text": self.reasoning_buf,
            }),
        );
        out.extend(self.event(
            "response.output_item.done",
            json!({
                "output_index": self.reasoning_index,
                "item": {
                    "id": item_id,
                    "type": "reasoning",
                    "summary": [{ "type": "summary_text", "text": self.reasoning_buf }]
                }
            }),
        ));
        out
    }

    fn ensure_message(&mut self) -> Vec<u8> {
        if self.message_open {
            return Vec::new();
        }
        self.message_open = true;
        self.message_index = self.next_output;
        self.next_output += 1;
        let item_id = format!("msg_{}", self.response_id);
        let mut out = self.event(
            "response.output_item.added",
            json!({
                "output_index": self.message_index,
                "item": { "id": item_id, "type": "message", "role": "assistant", "content": [] }
            }),
        );
        out.extend(self.event(
            "response.content_part.added",
            json!({
                "item_id": item_id,
                "output_index": self.message_index,
                "content_index": 0,
                "part": { "type": "output_text", "text": "" }
            }),
        ));
        out
    }

    fn close_message(&mut self) -> Vec<u8> {
        if !self.message_open {
            return Vec::new();
        }
        self.message_open = false;
        let item_id = format!("msg_{}", self.response_id);
        let mut out = self.event(
            "response.output_text.done",
            json!({
                "item_id": item_id,
                "output_index": self.message_index,
                "content_index": 0,
                "text": self.message_buf,
            }),
        );
        out.extend(self.event(
            "response.output_item.done",
            json!({
                "output_index": self.message_index,
                "item": {
                    "id": item_id,
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": self.message_buf }]
                }
            }),
        ));
        out
    }

    fn on_tool(&mut self, call: &Value) -> Vec<u8> {
        let index = call.get("index").and_then(as_u64).unwrap_or(0);
        let id = call.get("id").and_then(Value::as_str).unwrap_or("");
        let name = call
            .pointer("/function/name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let delta = call
            .pointer("/function/arguments")
            .and_then(Value::as_str)
            .unwrap_or("");
        let action = {
            let state = self.tools.entry(index).or_insert_with(|| ToolState {
                output_index: 0,
                call_id: String::new(),
                name: String::new(),
                arguments: String::new(),
                opened: false,
                closed: false,
            });
            if !id.is_empty() {
                state.call_id = id.to_string();
            }
            if !name.is_empty() {
                state.name = name.to_string();
            }
            if !delta.is_empty() {
                state.arguments.push_str(delta);
            }
            if state.opened {
                if delta.is_empty() {
                    None
                } else {
                    Some((
                        true,
                        state.output_index,
                        state.call_id.clone(),
                        String::new(),
                        delta.to_string(),
                    ))
                }
            } else if state.call_id.is_empty() || state.name.is_empty() {
                None
            } else {
                state.opened = true;
                Some((
                    false,
                    0,
                    state.call_id.clone(),
                    state.name.clone(),
                    std::mem::take(&mut state.arguments),
                ))
            }
        };
        let Some((already_open, mut output_index, call_id, name, arguments)) = action else {
            return Vec::new();
        };
        if already_open {
            return self.event(
                "response.function_call_arguments.delta",
                json!({
                    "item_id": format!("fc_{call_id}"),
                    "output_index": output_index,
                    "delta": arguments,
                }),
            );
        }
        output_index = self.next_output;
        self.next_output += 1;
        if let Some(state) = self.tools.get_mut(&index) {
            state.output_index = output_index;
            state.arguments = arguments.clone();
        }
        let mut out = self.event(
            "response.output_item.added",
            json!({
                "output_index": output_index,
                "item": {
                    "id": format!("fc_{call_id}"),
                    "type": "function_call",
                    "call_id": call_id,
                    "name": name,
                    "arguments": ""
                }
            }),
        );
        if !arguments.is_empty() {
            out.extend(self.event(
                "response.function_call_arguments.delta",
                json!({
                    "item_id": format!("fc_{call_id}"),
                    "output_index": output_index,
                    "delta": arguments,
                }),
            ));
        }
        out
    }

    fn complete(&mut self) -> Vec<u8> {
        if self.completed || !self.started {
            return Vec::new();
        }
        self.completed = true;
        let mut out = self.close_reasoning();
        out.extend(self.close_message());
        let mut pending = Vec::new();
        for (index, state) in &self.tools {
            if state.closed || !state.opened {
                continue;
            }
            pending.push((
                *index,
                state.call_id.clone(),
                state.name.clone(),
                state.output_index,
                if state.arguments.is_empty() {
                    "{}".to_string()
                } else {
                    state.arguments.clone()
                },
            ));
        }
        pending.sort_by_key(|(index, _, _, _, _)| *index);
        for (index, call_id, name, output_index, arguments) in pending {
            if let Some(state) = self.tools.get_mut(&index) {
                state.closed = true;
            }
            out.extend(self.event(
                "response.function_call_arguments.done",
                json!({
                    "item_id": format!("fc_{call_id}"),
                    "output_index": output_index,
                    "arguments": arguments,
                }),
            ));
            out.extend(self.event(
                "response.output_item.done",
                json!({
                    "output_index": output_index,
                    "item": {
                        "id": format!("fc_{call_id}"),
                        "type": "function_call",
                        "call_id": call_id,
                        "name": name,
                        "arguments": arguments,
                    }
                }),
            ));
        }
        let mut output = Vec::new();
        if !self.reasoning_buf.is_empty() {
            output.push(json!({
                "id": format!("rs_{}", self.response_id),
                "type": "reasoning",
                "summary": [{ "type": "summary_text", "text": self.reasoning_buf }]
            }));
        }
        if !self.message_buf.is_empty() {
            output.push(json!({
                "id": format!("msg_{}", self.response_id),
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": self.message_buf }]
            }));
        }
        let mut finished: Vec<_> = self.tools.values().collect();
        finished.sort_by_key(|state| state.output_index);
        for state in finished {
            if !state.opened {
                continue;
            }
            output.push(json!({
                "id": format!("fc_{}", state.call_id),
                "type": "function_call",
                "call_id": state.call_id,
                "name": state.name,
                "arguments": if state.arguments.is_empty() { "{}".to_string() } else { state.arguments.clone() },
            }));
        }
        let mut response = json!({
            "id": self.response_id,
            "object": "response",
            "created_at": self.created,
            "status": "completed",
            "model": shown_model(&self.public_model, &self.model),
            "output": output,
            "error": Value::Null,
        });
        if let Some(usage) = &self.usage {
            response["usage"] = usage.clone();
        }
        out.extend(self.event("response.completed", json!({ "response": response })));
        out
    }

    fn event(&mut self, name: &str, mut data: Value) -> Vec<u8> {
        self.seq += 1;
        if let Some(object) = data.as_object_mut() {
            object.insert("type".into(), json!(name));
            object.insert("sequence_number".into(), json!(self.seq));
        }
        format!("event: {name}\ndata: {data}\n\n").into_bytes()
    }
}

pub struct ResponsesToChat {
    parser: SseParser,
    public_model: String,
    id: String,
    model: String,
    created: u64,
    started: bool,
    finished: bool,
    saw_tool: bool,
    next_tool: u64,
    tools: HashMap<u64, OpenTool>,
    usage: Option<Value>,
}

struct OpenTool {
    chat_index: u64,
    call_id: String,
    name: String,
    arguments: String,
    opened: bool,
    /// 参数已经按增量发给客户端。结束事件里的完整参数不再重发。
    streamed: bool,
}

impl ResponsesToChat {
    pub(crate) fn new(public_model: String) -> Self {
        Self {
            parser: SseParser::new(),
            public_model,
            id: "chatcmpl".into(),
            model: String::new(),
            created: now_secs(),
            started: false,
            finished: false,
            saw_tool: false,
            next_tool: 0,
            tools: HashMap::new(),
            usage: None,
        }
    }

    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        let events = self.parser.push(chunk);
        let mut out = Vec::new();
        for (event, data) in events {
            out.extend(self.on_event(&event, &data));
        }
        out
    }

    pub(crate) fn finish(&mut self) -> Vec<u8> {
        let events = self.parser.finish();
        let mut out = Vec::new();
        for (event, data) in events {
            out.extend(self.on_event(&event, &data));
        }
        out.extend(self.finish_stream());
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
        if let Some(model) = value
            .pointer("/response/model")
            .or_else(|| value.get("model"))
            .and_then(Value::as_str)
        {
            self.model = model.to_string();
        }
        if let Some(id) = value.pointer("/response/id").and_then(Value::as_str) {
            self.id = id.to_string();
        }
        match name {
            "response.output_text.delta" => {
                let text = value.get("delta").and_then(Value::as_str).unwrap_or("");
                if text.is_empty() {
                    return Vec::new();
                }
                self.chunk(json!({ "content": text }), None)
            }
            "response.reasoning_summary_text.delta"
            | "response.reasoning_text.delta"
            | "response.reasoning_content_text.delta" => {
                let text = value.get("delta").and_then(Value::as_str).unwrap_or("");
                if text.is_empty() {
                    return Vec::new();
                }
                self.chunk(json!({ "reasoning_content": text }), None)
            }
            "response.output_item.added" => self.open_tool(&value),
            "response.function_call_arguments.delta" => self.tool_arguments(&value),
            "response.output_item.done" => self.finish_tool(&value),
            "response.completed" | "response.incomplete" => {
                if let Some(usage) = value.pointer("/response/usage") {
                    self.usage = Some(usage_to_chat(Some(usage)));
                }
                self.finish_stream()
            }
            "response.failed" | "error" => {
                let message = value
                    .pointer("/response/error/message")
                    .or_else(|| value.pointer("/error/message"))
                    .and_then(Value::as_str)
                    .unwrap_or("upstream error");
                let mut out = self.chunk(json!({ "content": message }), Some("stop"));
                out.extend(self.finish_stream());
                out
            }
            _ => Vec::new(),
        }
    }

    fn open_tool(&mut self, event: &Value) -> Vec<u8> {
        let Some(item) = function_item(event) else {
            return Vec::new();
        };
        let output_index = output_index_of(event);
        self.ensure_tool(output_index);
        self.fill_tool(output_index, item);
        self.mark_tool_open(output_index)
    }

    fn tool_arguments(&mut self, event: &Value) -> Vec<u8> {
        let delta = event.get("delta").and_then(Value::as_str).unwrap_or("");
        if delta.is_empty() {
            return Vec::new();
        }
        let output_index = output_index_of(event);
        self.ensure_tool(output_index);
        let chat_index = {
            let Some(tool) = self.tools.get_mut(&output_index) else {
                return Vec::new();
            };
            tool.arguments.push_str(delta);
            if !tool.opened {
                return Vec::new();
            }
            tool.streamed = true;
            tool.chat_index
        };
        self.chunk(
            json!({
                "tool_calls": [{
                    "index": chat_index,
                    "function": { "arguments": delta }
                }]
            }),
            None,
        )
    }

    fn finish_tool(&mut self, event: &Value) -> Vec<u8> {
        let Some(item) = function_item(event) else {
            return Vec::new();
        };
        let output_index = output_index_of(event);
        self.ensure_tool(output_index);
        self.fill_tool(output_index, item);
        let mut out = self.mark_tool_open(output_index);
        out.extend(self.flush_arguments(output_index));
        out
    }

    fn ensure_tool(&mut self, output_index: u64) {
        if self.tools.contains_key(&output_index) {
            return;
        }
        let chat_index = self.next_tool;
        self.next_tool += 1;
        self.tools.insert(
            output_index,
            OpenTool {
                chat_index,
                call_id: String::new(),
                name: String::new(),
                arguments: String::new(),
                opened: false,
                streamed: false,
            },
        );
    }

    fn fill_tool(&mut self, output_index: u64, item: &Value) {
        let Some(tool) = self.tools.get_mut(&output_index) else {
            return;
        };
        if tool.name.is_empty() {
            tool.name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
        }
        if tool.call_id.is_empty() {
            tool.call_id = item
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
        }
        if tool.arguments.is_empty() {
            if let Some(arguments) = explicit_arguments(item.get("arguments")) {
                tool.arguments = arguments;
            }
        }
    }

    fn mark_tool_open(&mut self, output_index: u64) -> Vec<u8> {
        let header = {
            let Some(tool) = self.tools.get_mut(&output_index) else {
                return Vec::new();
            };
            if tool.opened || tool.name.is_empty() || tool.call_id.is_empty() {
                None
            } else {
                tool.opened = true;
                Some((tool.chat_index, tool.call_id.clone(), tool.name.clone()))
            }
        };
        let Some((chat_index, call_id, name)) = header else {
            return Vec::new();
        };
        self.saw_tool = true;
        let mut out = self.chunk(
            json!({
                "tool_calls": [{
                    "index": chat_index,
                    "id": call_id,
                    "type": "function",
                    "function": { "name": name, "arguments": "" }
                }]
            }),
            None,
        );
        out.extend(self.flush_arguments(output_index));
        out
    }

    fn flush_arguments(&mut self, output_index: u64) -> Vec<u8> {
        let pending = {
            let Some(tool) = self.tools.get_mut(&output_index) else {
                return Vec::new();
            };
            if tool.streamed || tool.arguments.is_empty() {
                None
            } else {
                tool.streamed = true;
                Some((tool.chat_index, tool.arguments.clone()))
            }
        };
        let Some((chat_index, arguments)) = pending else {
            return Vec::new();
        };
        self.chunk(
            json!({
                "tool_calls": [{
                    "index": chat_index,
                    "function": { "arguments": arguments }
                }]
            }),
            None,
        )
    }

    fn chunk(&mut self, mut delta: Value, finish: Option<&str>) -> Vec<u8> {
        if !self.started {
            self.started = true;
            if let Some(object) = delta.as_object_mut() {
                object.insert("role".into(), json!("assistant"));
            }
        }
        let mut payload = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": shown_model(&self.public_model, &self.model),
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
        });
        if finish.is_some() {
            if let Some(usage) = &self.usage {
                payload["usage"] = usage.clone();
            }
        }
        format!("data: {payload}\n\n").into_bytes()
    }

    fn finish_stream(&mut self) -> Vec<u8> {
        if self.finished || !self.started {
            return Vec::new();
        }
        self.finished = true;
        let reason = if self.saw_tool { "tool_calls" } else { "stop" };
        let mut out = self.chunk(json!({}), Some(reason));
        out.extend(b"data: [DONE]\n\n");
        out
    }
}

fn input_present(body: &Value) -> bool {
    match body.get("input") {
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(_)) => true,
        _ => false,
    }
}

fn input_items(body: &Value) -> Result<Vec<Value>, String> {
    match body.get("input") {
        None => Ok(Vec::new()),
        Some(Value::String(_)) => Ok(vec![body["input"].clone()]),
        Some(Value::Array(items)) => Ok(items.clone()),
        Some(Value::Object(item)) => Ok(vec![Value::Object(item.clone())]),
        Some(_) => Err("input must be a string or an array".into()),
    }
}

fn flush_assistant(messages: &mut Vec<Value>, assistant: &mut Option<Value>) {
    let Some(message) = assistant.take() else {
        return;
    };
    let empty = content_is_empty(&message["content"])
        && message.get("tool_calls").is_none()
        && message.get("reasoning_content").is_none();
    if !empty {
        messages.push(message);
    }
}

fn attach_reasoning(message: &mut Value, pending: &mut Option<String>) {
    if let Some(text) = pending.take() {
        append_reasoning(message, &text);
    }
}

fn append_pending(pending: &mut Option<String>, text: &str) {
    match pending {
        Some(current) => {
            current.push('\n');
            current.push_str(text);
        }
        None => *pending = Some(text.to_string()),
    }
}

fn append_reasoning(message: &mut Value, text: &str) {
    let joined = match message.get("reasoning_content").and_then(Value::as_str) {
        Some(current) if !current.is_empty() => format!("{current}\n{text}"),
        _ => text.to_string(),
    };
    message["reasoning_content"] = json!(joined);
}

fn chat_content(content: Option<&Value>) -> Value {
    let Some(content) = content else {
        return Value::String(String::new());
    };
    match content {
        Value::String(text) => Value::String(text.clone()),
        Value::Array(parts) => {
            let mut converted = Vec::new();
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some("input_text" | "output_text" | "text") => {
                        converted.push(json!({
                            "type": "text",
                            "text": part.get("text").and_then(Value::as_str).unwrap_or("")
                        }));
                    }
                    Some("input_image") => {
                        converted.push(json!({
                            "type": "image_url",
                            "image_url": { "url": image_url(part.get("image_url")) }
                        }));
                    }
                    Some("input_file") => {
                        let name = part
                            .get("filename")
                            .and_then(Value::as_str)
                            .unwrap_or("file");
                        converted
                            .push(json!({ "type": "text", "text": format!("[file: {name}]") }));
                    }
                    _ => {}
                }
            }
            if converted
                .iter()
                .all(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            {
                Value::String(
                    converted
                        .iter()
                        .filter_map(|part| part.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(""),
                )
            } else {
                Value::Array(converted)
            }
        }
        _ => Value::String(String::new()),
    }
}

fn responses_input_content(content: Option<&Value>) -> Value {
    match content {
        Some(Value::String(text)) => json!([{ "type": "input_text", "text": text }]),
        Some(Value::Array(parts)) => {
            let mut converted = Vec::new();
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some("text") => converted.push(json!({
                        "type": "input_text",
                        "text": part.get("text").and_then(Value::as_str).unwrap_or("")
                    })),
                    Some("image_url") => converted.push(json!({
                        "type": "input_image",
                        "image_url": image_url(part.get("image_url"))
                    })),
                    Some("input_text" | "input_image") => converted.push(part.clone()),
                    _ => {}
                }
            }
            Value::Array(converted)
        }
        _ => json!([]),
    }
}

fn responses_output_content(content: Option<&Value>) -> Value {
    let text = plain_text(content);
    if text.is_empty() {
        json!([])
    } else {
        json!([{ "type": "output_text", "text": text }])
    }
}

fn plain_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| {
                part.get("text")
                    .or_else(|| part.get("content"))
                    .and_then(Value::as_str)
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn content_string(content: &Value) -> String {
    plain_text(Some(content))
}

fn content_is_empty(content: &Value) -> bool {
    match content {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(parts) => parts.is_empty(),
        _ => false,
    }
}

fn image_url(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(url)) => url.clone(),
        Some(value) => value
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        None => String::new(),
    }
}

fn function_item(event: &Value) -> Option<&Value> {
    let item = event.get("item")?;
    (item.get("type").and_then(Value::as_str) == Some("function_call")).then_some(item)
}

fn output_index_of(event: &Value) -> u64 {
    event
        .get("output_index")
        .or_else(|| event.pointer("/item/output_index"))
        .and_then(as_u64)
        .unwrap_or(0)
}

fn explicit_arguments(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
        Some(Value::Object(_) | Value::Array(_)) => Some(value.unwrap().to_string()),
        _ => None,
    }
}

fn arguments_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => {
            if text.is_empty() {
                "{}".into()
            } else {
                text.clone()
            }
        }
        Some(value) => value.to_string(),
        None => "{}".into(),
    }
}

fn output_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(_)) => plain_text(value),
        Some(value) => value.to_string(),
        None => String::new(),
    }
}

fn reasoning_item_text(item: &Value) -> String {
    let mut parts = Vec::new();
    for key in ["summary", "content"] {
        let Some(blocks) = item.get(key).and_then(Value::as_array) else {
            continue;
        };
        for block in blocks {
            let Some(text) = block.get("text").and_then(Value::as_str) else {
                continue;
            };
            let text = text.trim();
            if !text.is_empty() {
                parts.push(text.to_string());
            }
        }
    }
    parts.join("\n")
}

fn chat_tool(tool: &Value) -> Option<Value> {
    let kind = tool.get("type").and_then(Value::as_str).unwrap_or("");
    if !kind.is_empty() && kind != "function" && tool.get("function").is_none() {
        return None;
    }
    let function = tool.get("function").unwrap_or(tool);
    let name = function.get("name").and_then(Value::as_str).unwrap_or("");
    if name.is_empty() {
        return None;
    }
    Some(json!({
        "type": "function",
        "function": {
            "name": name,
            "description": function.get("description").and_then(Value::as_str).unwrap_or(""),
            "parameters": function.get("parameters").cloned().unwrap_or(json!({ "type": "object" })),
        }
    }))
}

fn responses_tool(tool: &Value) -> Option<Value> {
    let function = tool.get("function").unwrap_or(tool);
    let name = function.get("name").and_then(Value::as_str).unwrap_or("");
    if name.is_empty() || tool.get("type").and_then(Value::as_str) != Some("function") {
        return None;
    }
    Some(json!({
        "type": "function",
        "name": name,
        "description": function.get("description").and_then(Value::as_str).unwrap_or(""),
        "parameters": function.get("parameters").cloned().unwrap_or(json!({ "type": "object" })),
    }))
}

fn chat_tool_choice(choice: Option<&Value>) -> Option<Value> {
    let choice = choice?;
    match choice {
        Value::String(_) => Some(choice.clone()),
        Value::Object(_) => {
            let kind = choice.get("type").and_then(Value::as_str).unwrap_or("");
            if kind == "function" && choice.get("function").is_none() {
                let name = choice.get("name").and_then(Value::as_str)?;
                Some(json!({ "type": "function", "function": { "name": name } }))
            } else if kind == "function" || choice.get("function").is_some() {
                Some(choice.clone())
            } else if matches!(kind, "auto" | "none" | "required") {
                Some(json!(kind))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn responses_tool_choice(choice: Option<&Value>) -> Option<Value> {
    let choice = choice?;
    match choice {
        Value::String(_) => Some(choice.clone()),
        Value::Object(_) => {
            if choice.get("type").and_then(Value::as_str) == Some("function") {
                let name = choice
                    .pointer("/function/name")
                    .or_else(|| choice.get("name"))
                    .and_then(Value::as_str)?;
                Some(json!({ "type": "function", "name": name }))
            } else {
                Some(choice.clone())
            }
        }
        _ => None,
    }
}

fn normalize_effort(effort: &str) -> String {
    let effort = effort.trim().to_ascii_lowercase();
    if effort == "max" {
        "xhigh".to_string()
    } else {
        effort
    }
}

fn copy_number(source: &Value, target: &mut Map<String, Value>, key: &str) {
    if let Some(value) = source.get(key).filter(|value| value.is_number()) {
        target.insert(key.to_string(), value.clone());
    }
}

fn usage_cached_tokens(usage: Option<&Value>) -> Option<u64> {
    let u = usage?;
    u.pointer("/input_tokens_details/cached_tokens")
        .or_else(|| u.pointer("/prompt_tokens_details/cached_tokens"))
        .or_else(|| u.get("cache_read_input_tokens"))
        .or_else(|| u.get("cached_tokens"))
        .and_then(as_u64)
}

fn usage_reasoning_tokens(usage: Option<&Value>) -> Option<u64> {
    let u = usage?;
    u.pointer("/output_tokens_details/reasoning_tokens")
        .or_else(|| u.pointer("/completion_tokens_details/reasoning_tokens"))
        .or_else(|| u.get("reasoning_tokens"))
        .and_then(as_u64)
}

fn usage_to_chat(usage: Option<&Value>) -> Value {
    let input = number(usage, &["input_tokens", "prompt_tokens"]);
    let output = number(usage, &["output_tokens", "completion_tokens"]);
    let mut obj = Map::new();
    obj.insert("prompt_tokens".to_string(), json!(input));
    obj.insert("completion_tokens".to_string(), json!(output));
    obj.insert("total_tokens".to_string(), json!(input + output));
    if let Some(cached) = usage_cached_tokens(usage) {
        obj.insert(
            "prompt_tokens_details".to_string(),
            json!({ "cached_tokens": cached }),
        );
    }
    if let Some(reasoning) = usage_reasoning_tokens(usage) {
        obj.insert(
            "completion_tokens_details".to_string(),
            json!({ "reasoning_tokens": reasoning }),
        );
    }
    Value::Object(obj)
}

fn usage_to_responses(usage: Option<&Value>) -> Value {
    let input = number(usage, &["input_tokens", "prompt_tokens"]);
    let output = number(usage, &["output_tokens", "completion_tokens"]);
    let mut obj = Map::new();
    obj.insert("input_tokens".to_string(), json!(input));
    obj.insert("output_tokens".to_string(), json!(output));
    obj.insert("total_tokens".to_string(), json!(input + output));
    if let Some(cached) = usage_cached_tokens(usage) {
        obj.insert(
            "input_tokens_details".to_string(),
            json!({ "cached_tokens": cached }),
        );
    }
    if let Some(reasoning) = usage_reasoning_tokens(usage) {
        obj.insert(
            "output_tokens_details".to_string(),
            json!({ "reasoning_tokens": reasoning }),
        );
    }
    Value::Object(obj)
}

fn number(usage: Option<&Value>, keys: &[&str]) -> u64 {
    let Some(usage) = usage else {
        return 0;
    };
    for key in keys {
        if let Some(value) = usage.get(*key).and_then(as_u64) {
            return value;
        }
    }
    0
}

fn as_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|number| u64::try_from(number).ok()))
        .or_else(|| value.as_f64().map(|number| number as u64))
}

fn shown_model<'a>(public_model: &'a str, upstream_model: &'a str) -> &'a str {
    if public_model.is_empty() {
        upstream_model
    } else {
        public_model
    }
}

fn response_id(chat_id: &str) -> String {
    if let Some(rest) = chat_id.strip_prefix("resp_") {
        format!("resp_{rest}")
    } else {
        format!("resp_{chat_id}")
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let mut bytes = bytes;
    while bytes.first().is_some_and(u8::is_ascii_whitespace) {
        bytes = &bytes[1..];
    }
    while bytes.last().is_some_and(u8::is_ascii_whitespace) {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_request_becomes_chat_and_keeps_reasoning_effort() {
        let body = json!({
            "model": "glm-4.6",
            "instructions": "be brief",
            "max_output_tokens": 4096,
            "reasoning": { "effort": "max" },
            "input": [
                { "type": "message", "role": "user", "content": "hi" },
                { "type": "reasoning", "summary": [{ "type": "summary_text", "text": "because" }] },
                { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "ok" }] },
                { "type": "function_call", "call_id": "call_1", "name": "lookup", "arguments": "{}" },
                { "type": "function_call_output", "call_id": "missing", "output": "no" },
                { "type": "function_call_output", "call_id": "call_1", "output": "yes" }
            ],
            "tools": [{ "type": "function", "name": "lookup", "parameters": { "type": "object" } }, { "type": "tool_search" }],
            "tool_choice": { "type": "function", "name": "lookup" }
        });
        let chat = to_chat(&body).unwrap();
        assert_eq!(chat["reasoning_effort"], "xhigh");
        assert_eq!(chat["max_tokens"], 4096);
        assert_eq!(chat["messages"][0]["content"], "be brief");
        assert_eq!(chat["messages"][2]["reasoning_content"], "because");
        assert_eq!(chat["messages"][2]["tool_calls"][0]["id"], "call_1");
        assert_eq!(chat["messages"][3]["content"], "yes");
        assert_eq!(chat["messages"].as_array().unwrap().len(), 4);
        assert_eq!(chat["tools"][0]["function"]["name"], "lookup");
        assert_eq!(chat["tool_choice"]["function"]["name"], "lookup");

        let back = from_chat(&chat).unwrap();
        assert_eq!(back["instructions"], "be brief");
        assert_eq!(back["reasoning"]["effort"], "xhigh");
        assert_eq!(back["max_output_tokens"], 4096);
        assert_eq!(back["store"], false);
        let input = back["input"].as_array().unwrap();
        assert!(input.iter().all(|item| item["type"] != "reasoning"));
        assert_eq!(input[2]["type"], "function_call");
        assert_eq!(input[3]["call_id"], "call_1");
    }

    #[test]
    fn stored_response_without_input_is_rejected() {
        let body = json!({ "model": "glm-4.6", "previous_response_id": "resp_1" });
        let error = to_chat(&body).unwrap_err();
        assert!(error.contains("previous_response_id"));
    }

    #[test]
    fn response_json_round_trips_text_and_reasoning() {
        let raw = json!({
            "id": "resp_1",
            "object": "response",
            "status": "completed",
            "model": "glm-real",
            "output": [
                { "type": "reasoning", "summary": [{ "type": "summary_text", "text": "because" }] },
                { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "pong" }] }
            ],
            "usage": { "input_tokens": 3, "output_tokens": 2 }
        });
        let chat = response_to_chat(&raw, "grok-tts");
        assert_eq!(chat["model"], "grok-tts");
        assert_eq!(chat["choices"][0]["message"]["content"], "pong");
        assert_eq!(
            chat["choices"][0]["message"]["reasoning_content"],
            "because"
        );
        assert_eq!(chat["usage"]["prompt_tokens"], 3);
        let back = chat_to_response(&chat, "grok-tts");
        assert_eq!(back["model"], "grok-tts");
        assert_eq!(back["status"], "completed");
        assert_eq!(back["output"][1]["content"][0]["text"], "pong");
        assert_eq!(back["usage"]["input_tokens"], 3);
    }

    #[test]
    fn stream_text_crosses_both_ways() {
        let mut to_responses = ChatToResponses::new("grok-tts".into());
        let chunk = to_responses.push(
            br#"data: {"id":"chatcmpl_1","model":"glm-real","choices":[{"index":0,"delta":{"content":"pong"},"finish_reason":null}]}

"#,
        );
        let text = String::from_utf8(chunk).unwrap();
        assert!(text.contains("response.output_text.delta"));
        assert!(text.contains("pong"));
        let done = to_responses.finish();
        let done = String::from_utf8(done).unwrap();
        assert!(done.contains("response.completed"));
        assert!(done.contains("grok-tts"));

        let mut to_chat = ResponsesToChat::new("grok-tts".into());
        let chunk = to_chat.push(
            br#"event: response.output_text.delta
data: {"type":"response.output_text.delta","delta":"pong"}

event: response.completed
data: {"type":"response.completed","response":{"id":"resp_1","model":"glm-real","usage":{"input_tokens":1,"output_tokens":1}}}

"#,
        );
        let text = String::from_utf8(chunk).unwrap();
        assert!(text.contains("\"content\":\"pong\""));
        assert!(text.contains("\"model\":\"grok-tts\""));
        assert!(text.contains("[DONE]"));
    }

    #[test]
    fn streamed_tool_arguments_follow_the_event_output_index() {
        let mut to_chat = ResponsesToChat::new("grok-tts".into());
        let chunk = to_chat.push(
            br#"event: response.output_item.added
data: {"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","call_id":"call_1","name":"lookup","arguments":""}}

event: response.function_call_arguments.delta
data: {"type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"q\":"}

event: response.function_call_arguments.delta
data: {"type":"response.function_call_arguments.delta","output_index":1,"delta":"1}"}

event: response.output_item.done
data: {"type":"response.output_item.done","output_index":1,"item":{"type":"function_call","call_id":"call_1","name":"lookup","arguments":"{\"q\":1}"}}

event: response.completed
data: {"type":"response.completed","response":{"id":"resp_1","usage":{"input_tokens":1,"output_tokens":1}}}

"#,
        );
        let text = String::from_utf8(chunk).unwrap();
        assert!(text.contains("\"name\":\"lookup\""));
        assert!(text.contains("\"arguments\":\"{\\\"q\\\":\""));
        assert!(text.contains("\"arguments\":\"1}\""));
        assert_eq!(text.matches("\"arguments\":\"{\\\"q\\\":1}\"").count(), 0);
        assert!(text.contains("\"finish_reason\":\"tool_calls\""));
    }

    #[test]
    fn tool_arguments_that_arrive_only_at_the_end_are_kept() {
        let mut to_chat = ResponsesToChat::new("grok-tts".into());
        let chunk = to_chat.push(
            br#"event: response.output_item.added
data: {"type":"response.output_item.added","output_index":2,"item":{"type":"function_call","call_id":"call_9","name":"lookup"}}

event: response.output_item.done
data: {"type":"response.output_item.done","output_index":2,"item":{"type":"function_call","call_id":"call_9","name":"lookup","arguments":"{\"q\":1}"}}

"#,
        );
        let text = String::from_utf8(chunk).unwrap();
        let done = String::from_utf8(to_chat.finish()).unwrap();
        let all = text + &done;
        assert!(all.contains("\"name\":\"lookup\""));
        assert_eq!(all.matches("\"arguments\":\"{\\\"q\\\":1}\"").count(), 1);
        assert!(all.contains("\"finish_reason\":\"tool_calls\""));
    }

    #[test]
    fn usage_translation_preserves_cached_and_reasoning_tokens() {
        let resp_usage = json!({
            "input_tokens": 2069,
            "input_tokens_details": { "cached_tokens": 2048 },
            "output_tokens": 95,
            "output_tokens_details": { "reasoning_tokens": 92 },
            "total_tokens": 2164
        });
        let chat_u = super::usage_to_chat(Some(&resp_usage));
        assert_eq!(chat_u["prompt_tokens"], 2069);
        assert_eq!(chat_u["completion_tokens"], 95);
        assert_eq!(chat_u["prompt_tokens_details"]["cached_tokens"], 2048);
        assert_eq!(chat_u["completion_tokens_details"]["reasoning_tokens"], 92);

        let back = super::usage_to_responses(Some(&chat_u));
        assert_eq!(back["input_tokens"], 2069);
        assert_eq!(back["output_tokens"], 95);
        assert_eq!(back["input_tokens_details"]["cached_tokens"], 2048);
        assert_eq!(back["output_tokens_details"]["reasoning_tokens"], 92);
    }
}
