use std::collections::{BTreeMap, HashSet};

use serde_json::{json, Value};

use crate::llm::types::{CompletionResponse, LlmStreamEvent, Protocol, TokenUsage, ToolCall};

/// Hard ceiling for undecoded SSE bytes buffered without a frame boundary. A malformed upstream
/// stream that never emits a blank line would otherwise grow `pending` without bound.
const MAX_SSE_PENDING_BYTES: usize = 32 * 1024 * 1024;

/// Byte-boundary-safe SSE decoder parsing OpenAI Chat Completions, OpenAI Responses,
/// and Anthropic Messages streams directly into `LlmStreamEvent` and `CompletionResponse`.
pub struct SseDecoder {
    protocol: Protocol,
    provider_id: String,
    /// Undecoded bytes accumulated until a full ASCII frame boundary (`\n\n` or `\r\n\r\n`) arrives.
    pending: Vec<u8>,
    /// Set once `pending` exceeded the byte ceiling; further pushes stop buffering.
    pending_overflow: bool,
    response_id: String,
    model: String,
    content: String,
    thinking: String,
    tool_builders: BTreeMap<usize, ToolCallBuilder>,
    streamed_calls: BTreeMap<usize, ToolCallBuilder>,
    anthropic_blocks: BTreeMap<usize, AnthropicBlockState>,
    anthropic_usage: Option<TokenUsage>,
    anthropic_cache_creation_tokens: Option<u32>,
    completed_tools: Vec<ToolCall>,
    completed_function_calls: usize,
    emitted_call_ids: HashSet<String>,
    responses_output: Vec<Value>,
    usage: Option<TokenUsage>,
    upstream_error: Option<String>,
    incomplete: Option<String>,
    progress_ticks: u64,
    saw_terminal_event: bool,
}

#[derive(Default)]
struct ToolCallBuilder {
    id: String,
    name: String,
    arguments: String,
    emitted_early: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AnthropicBlockKind {
    Text,
    Thinking,
    ToolUse,
}

struct AnthropicBlockState {
    kind: AnthropicBlockKind,
    id: String,
    name: String,
    input_json: String,
}

impl SseDecoder {
    pub fn new(
        protocol: Protocol,
        fallback_model: impl Into<String>,
        provider_id: impl Into<String>,
    ) -> Self {
        Self {
            protocol,
            provider_id: provider_id.into(),
            pending: Vec::new(),
            pending_overflow: false,
            response_id: String::new(),
            model: fallback_model.into(),
            content: String::new(),
            thinking: String::new(),
            tool_builders: BTreeMap::new(),
            streamed_calls: BTreeMap::new(),
            anthropic_blocks: BTreeMap::new(),
            anthropic_usage: None,
            anthropic_cache_creation_tokens: None,
            completed_tools: Vec::new(),
            completed_function_calls: 0,
            emitted_call_ids: HashSet::new(),
            responses_output: Vec::new(),
            usage: None,
            upstream_error: None,
            incomplete: None,
            progress_ticks: 0,
            saw_terminal_event: false,
        }
    }

    pub fn progress_ticks(&self) -> u64 {
        self.progress_ticks
    }

    /// Whether the vendor already emitted a normal terminal marker (`[DONE]`, a final
    /// `finish_reason` frame, or `response.completed`/`response.incomplete`) before the stream
    /// ended. Lets the client tell a *ceiling-terminated* truncation (terminal seen; retrying
    /// the same capped payload is pointless) apart from a genuine network EOF disconnect.
    pub fn saw_terminal_event(&self) -> bool {
        self.saw_terminal_event
    }

    pub fn incomplete_stream_reason(&self) -> Option<&'static str> {
        if self.upstream_error.is_some() {
            return None;
        }
        if !self.saw_terminal_event
            && self.content.trim().is_empty()
            && self.completed_tools.is_empty()
            && self.tool_builders.is_empty()
            && self.streamed_calls.is_empty()
            && self.anthropic_blocks.is_empty()
        {
            return Some("upstream stream closed without response");
        }
        for builder in self.tool_builders.values() {
            let raw = builder.arguments.trim();
            if !raw.is_empty() && serde_json::from_str::<Value>(raw).is_err() {
                return Some("upstream stream truncated tool call arguments JSON");
            }
            if !builder.name.is_empty() && !self.saw_terminal_event && raw.is_empty() {
                return Some("upstream stream truncated tool call arguments JSON");
            }
        }
        // `response.completed` already carries the authoritative tool calls; residual half-streamed
        // deltas must not be mistaken for truncation (mirrors the `finish()` guard below).
        if self.completed_function_calls == 0 {
            for builder in self.streamed_calls.values() {
                let raw = builder.arguments.trim();
                if !raw.is_empty() && serde_json::from_str::<Value>(raw).is_err() {
                    return Some("upstream stream truncated tool call arguments JSON");
                }
                if !builder.name.is_empty() && !self.saw_terminal_event && raw.is_empty() {
                    return Some("upstream stream truncated tool call arguments JSON");
                }
            }
        }
        for block in self.anthropic_blocks.values() {
            if block.kind == AnthropicBlockKind::ToolUse {
                let raw = block.input_json.trim();
                if !raw.is_empty() && serde_json::from_str::<Value>(raw).is_err() {
                    return Some("upstream stream truncated tool call arguments JSON");
                }
                // `content_block_stop` removes the block, so anything still here never closed:
                // a named tool_use without a terminal event is a truncated call even with empty input.
                if !block.name.is_empty() && !self.saw_terminal_event {
                    return Some("upstream stream truncated tool call arguments JSON");
                }
            }
        }
        if self
            .completed_tools
            .iter()
            .any(|call| matches!(call.arguments, Value::String(_)))
        {
            return Some("upstream stream truncated tool call arguments JSON");
        }
        None
    }

    pub fn push(&mut self, bytes: &[u8]) -> Vec<LlmStreamEvent> {
        self.push_with_limit(bytes, MAX_SSE_PENDING_BYTES)
    }

    fn push_with_limit(&mut self, bytes: &[u8], max_pending: usize) -> Vec<LlmStreamEvent> {
        let mut events = Vec::new();
        if self.pending_overflow {
            return events;
        }
        let mut rest = bytes;
        while !rest.is_empty() {
            let room = max_pending.saturating_sub(self.pending.len());
            if room == 0 {
                self.trip_pending_overflow(max_pending);
                return events;
            }
            let take = room.min(rest.len());
            self.pending.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            while let Some(end) = find_frame_boundary(&self.pending) {
                let frame: Vec<u8> = self.pending.drain(..end).collect();
                let frame = decode_bytes(&frame);
                self.decode_frame(&frame, &mut events);
            }
        }
        if self.pending.len() > max_pending {
            self.trip_pending_overflow(max_pending);
        }
        events
    }

    fn trip_pending_overflow(&mut self, max_pending: usize) {
        self.upstream_error = Some(format!(
            "upstream SSE frame exceeded {max_pending} bytes limit"
        ));
        self.saw_terminal_event = true;
        self.pending.clear();
        self.pending_overflow = true;
    }

    pub fn finish(mut self) -> (Vec<LlmStreamEvent>, CompletionResponse, Option<String>) {
        let mut events = Vec::new();
        let tail = decode_bytes(&std::mem::take(&mut self.pending));
        if !tail.trim().is_empty() {
            self.decode_frame(&tail, &mut events);
        }

        for (_, builder) in self.tool_builders {
            if !builder.name.is_empty() {
                let args = normalize_tool_arguments(builder.arguments, self.saw_terminal_event);
                let call = ToolCall {
                    id: builder.id,
                    name: builder.name,
                    arguments: args,
                };
                if !builder.emitted_early && !self.emitted_call_ids.contains(&call.id) {
                    events.push(LlmStreamEvent::ToolCall(call.clone()));
                }
                self.completed_tools.push(call);
            }
        }
        if self.completed_function_calls == 0 {
            for (_, builder) in self.streamed_calls {
                if builder.name.is_empty() {
                    continue;
                }
                let args = normalize_tool_arguments(builder.arguments, self.saw_terminal_event);
                let call = ToolCall {
                    id: builder.id,
                    name: builder.name,
                    arguments: args,
                };
                if !builder.emitted_early && !self.emitted_call_ids.contains(&call.id) {
                    events.push(LlmStreamEvent::ToolCall(call.clone()));
                }
                self.completed_tools.push(call);
            }
        }
        for (_, block) in self.anthropic_blocks {
            if block.kind == AnthropicBlockKind::ToolUse && !block.name.is_empty() {
                let raw = block.input_json.trim();
                let args = if raw.is_empty() {
                    json!({})
                } else {
                    serde_json::from_str(raw).unwrap_or(Value::String(block.input_json))
                };
                let call = ToolCall {
                    id: block.id,
                    name: block.name,
                    arguments: args,
                };
                events.push(LlmStreamEvent::ToolCall(call.clone()));
                self.completed_tools.push(call);
            }
        }
        if self.upstream_error.is_none()
            && self.content.trim().is_empty()
            && self.completed_tools.is_empty()
        {
            if let Some(reason) = self.incomplete.take() {
                self.upstream_error = Some(reason);
            }
        }

        let error = self.upstream_error.clone();
        let response = CompletionResponse {
            id: self.response_id,
            model: self.model,
            provider_id: self.provider_id,
            content: self.content,
            thinking: self.thinking,
            tool_calls: self.completed_tools,
            usage: self.usage,
            cache_creation_tokens: self.anthropic_cache_creation_tokens,
            responses_output: self.responses_output,
        };
        (events, response, error)
    }

    fn decode_frame(&mut self, frame: &str, out: &mut Vec<LlmStreamEvent>) {
        let mut event_name: Option<&str> = None;
        let mut data_lines: Vec<&str> = Vec::new();
        for raw_line in frame.split('\n') {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("event:") {
                event_name = Some(rest.trim());
                continue;
            }
            if let Some(rest) = line.strip_prefix("data:") {
                // WHATWG SSE: strip at most one leading space after the field name.
                data_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
            }
        }
        if data_lines.is_empty() {
            return;
        }
        let joined = data_lines.join("\n");
        let trimmed = joined.trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed == "[DONE]" {
            self.saw_terminal_event = true;
            self.progress_ticks += 1;
            return;
        }
        if let Ok(json) = serde_json::from_str::<Value>(trimmed) {
            self.dispatch_json(event_name, &json, out);
            return;
        }
        if data_lines.len() > 1 {
            // Non-standard vendors pack several independent frames into one block: fall back to
            // decoding each `data:` line on its own.
            for line in data_lines {
                let data = line.trim();
                if data.is_empty() {
                    continue;
                }
                if data == "[DONE]" {
                    self.saw_terminal_event = true;
                    self.progress_ticks += 1;
                    continue;
                }
                if let Ok(json) = serde_json::from_str::<Value>(data) {
                    self.dispatch_json(event_name, &json, out);
                }
            }
        }
    }

    fn dispatch_json(
        &mut self,
        event_name: Option<&str>,
        json: &Value,
        out: &mut Vec<LlmStreamEvent>,
    ) {
        match self.protocol {
            Protocol::OpenAiChat => self.decode_chat_json(json, out),
            Protocol::OpenAiResponses => self.decode_responses_json(event_name, json, out),
            Protocol::AnthropicMessages => self.decode_anthropic_json(event_name, json, out),
        }
    }

    fn decode_chat_json(&mut self, json: &Value, out: &mut Vec<LlmStreamEvent>) {
        if let Some(err) = json.get("error").and_then(error_text) {
            self.upstream_error = Some(err);
            self.progress_ticks += 1;
            return;
        }
        if let Some(id) = json
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.response_id = id.to_owned();
        }
        if let Some(model) = json
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.model = model.to_owned();
        }
        if let Some(usage) = json.get("usage").and_then(parse_usage) {
            self.usage = Some(usage.clone());
            self.progress_ticks += 1;
            out.push(LlmStreamEvent::Usage(usage));
        }

        let Some(choices) = json.get("choices").and_then(Value::as_array) else {
            return;
        };
        for choice in choices {
            if choice
                .get("finish_reason")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
            {
                self.saw_terminal_event = true;
                self.progress_ticks += 1;
            }
            let Some(delta) = choice.get("delta").or_else(|| choice.get("message")) else {
                continue;
            };

            if let Some(thinking) = delta
                .get("reasoning_content")
                .or_else(|| delta.get("reasoning"))
                .and_then(Value::as_str)
            {
                if !thinking.is_empty() {
                    self.thinking.push_str(thinking);
                    self.progress_ticks += 1;
                    out.push(LlmStreamEvent::ThinkingDelta(thinking.to_owned()));
                }
            }

            if let Some(content) = delta.get("content").and_then(Value::as_str) {
                if !content.is_empty() {
                    self.content.push_str(content);
                    self.progress_ticks += 1;
                    out.push(LlmStreamEvent::ContentDelta(content.to_owned()));
                }
            }

            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for (pos, call) in calls.iter().enumerate() {
                    let index = call
                        .get("index")
                        .and_then(Value::as_u64)
                        .map(|i| i as usize)
                        .unwrap_or(pos);
                    // When Chat Completions advances to a new tool call index, any preceding
                    // builder whose JSON object arguments are already complete can be emitted
                    // early to unlock mid-stream speculative read-only execution.
                    if !self.tool_builders.contains_key(&index) {
                        for (&prev_idx, prev) in self.tool_builders.iter_mut() {
                            if prev_idx >= index
                                || prev.emitted_early
                                || prev.name.is_empty()
                                || prev.id.is_empty()
                            {
                                continue;
                            }
                            if let Ok(Value::Object(map)) =
                                serde_json::from_str::<Value>(&prev.arguments)
                            {
                                prev.emitted_early = true;
                                self.emitted_call_ids.insert(prev.id.clone());
                                out.push(LlmStreamEvent::ToolCall(ToolCall {
                                    id: prev.id.clone(),
                                    name: prev.name.clone(),
                                    arguments: Value::Object(map),
                                }));
                            }
                        }
                    }
                    let entry = self.tool_builders.entry(index).or_default();
                    if let Some(id) = call
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        entry.id = id.to_owned();
                        self.progress_ticks += 1;
                    }
                    if let Some(func) = call.get("function") {
                        if let Some(name) = func
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            entry.name.push_str(name);
                            self.progress_ticks += 1;
                        }
                        if let Some(args) = func.get("arguments").and_then(Value::as_str) {
                            if !args.is_empty() {
                                entry.arguments.push_str(args);
                                self.progress_ticks += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    fn decode_responses_json(
        &mut self,
        event_name: Option<&str>,
        json: &Value,
        out: &mut Vec<LlmStreamEvent>,
    ) {
        let kind = event_name
            .or_else(|| json.get("type").and_then(Value::as_str))
            .unwrap_or("");

        match kind {
            "response.output_text.delta" => {
                if let Some(delta) = json.get("delta").and_then(Value::as_str) {
                    if !delta.is_empty() {
                        self.content.push_str(delta);
                        self.progress_ticks += 1;
                        out.push(LlmStreamEvent::ContentDelta(delta.to_owned()));
                    }
                }
            }
            name if name.contains("reasoning") && name.ends_with(".delta") => {
                if let Some(delta) = json.get("delta").and_then(Value::as_str) {
                    if !delta.is_empty() {
                        self.thinking.push_str(delta);
                        self.progress_ticks += 1;
                        out.push(LlmStreamEvent::ThinkingDelta(delta.to_owned()));
                    }
                }
            }
            "response.output_item.added" => {
                self.note_streamed_call(json, false, out);
            }
            "response.output_item.done" => {
                self.note_streamed_call(json, true, out);
            }
            "response.content_part.added"
            | "response.content_part.done"
            | "response.reasoning_summary_part.added"
            | "response.reasoning_summary_part.done" => {
                self.progress_ticks += 1;
            }
            "response.function_call_arguments.delta" => {
                self.note_argument_delta(json, false);
            }
            "response.function_call_arguments.done" => {
                self.note_argument_delta(json, true);
            }
            "response.completed" | "response.incomplete" => {
                self.saw_terminal_event = true;
                self.progress_ticks += 1;
                if let Some(resp) = json.get("response") {
                    self.absorb_completed(resp, out);
                }
            }
            "response.failed" => {
                self.saw_terminal_event = true;
                let resp = json.get("response").unwrap_or(json);
                self.note_failure(resp);
            }
            "error" => {
                self.saw_terminal_event = true;
                self.note_failure(json);
            }
            _ => {}
        }
    }

    fn note_streamed_call(&mut self, json: &Value, done: bool, out: &mut Vec<LlmStreamEvent>) {
        let Some(item) = json.get("item") else {
            return;
        };
        let Some(item_type) = item
            .get("type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        if item_type != "function_call" {
            // Encrypted-reasoning Responses models emit `reasoning`/`message` output items
            // (often with `summary: []` and `encrypted_content`) without `*.delta` events.
            // Count real output-item transitions as semantic progress, matching Anthropic's
            // `content_block_start`/`content_block_stop`, so long thinking is not misclassified
            // as a stalled stream.
            self.progress_ticks += 1;
            return;
        }
        let index = json
            .get("output_index")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let entry = self.streamed_calls.entry(index).or_default();
        if let Some(id) = item
            .get("call_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            entry.id = id.to_owned();
        } else if entry.id.is_empty() {
            if let Some(id) = item.get("id").and_then(Value::as_str) {
                entry.id = id.to_owned();
            }
        }
        if let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            entry.name = name.to_owned();
        }
        if let Some(arguments) = arguments_text(item.get("arguments")).filter(|s| !s.is_empty()) {
            entry.arguments = arguments;
        }
        self.progress_ticks += 1;

        if done && !entry.emitted_early && !entry.id.is_empty() && !entry.name.is_empty() {
            if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&entry.arguments) {
                entry.emitted_early = true;
                self.emitted_call_ids.insert(entry.id.clone());
                out.push(LlmStreamEvent::ToolCall(ToolCall {
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    arguments: Value::Object(map),
                }));
            }
        }
    }

    fn note_argument_delta(&mut self, json: &Value, done: bool) {
        let index = json
            .get("output_index")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let entry = self.streamed_calls.entry(index).or_default();
        if entry.id.is_empty() {
            if let Some(id) = json.get("item_id").and_then(Value::as_str) {
                entry.id = id.to_owned();
            }
        }
        if done {
            if let Some(arguments) = json.get("arguments").and_then(Value::as_str) {
                entry.arguments = arguments.to_owned();
                self.progress_ticks += 1;
                return;
            }
        }
        if let Some(delta) = json.get("delta").and_then(Value::as_str) {
            if !delta.is_empty() {
                entry.arguments.push_str(delta);
                self.progress_ticks += 1;
            }
        }
    }

    fn absorb_completed(&mut self, resp: &Value, out: &mut Vec<LlmStreamEvent>) {
        if let Some(id) = resp.get("id").and_then(Value::as_str) {
            self.response_id = id.to_owned();
        }
        if let Some(usage) = resp.get("usage").and_then(parse_usage) {
            self.usage = Some(usage.clone());
            out.push(LlmStreamEvent::Usage(usage));
        }
        let status = resp.get("status").and_then(Value::as_str).unwrap_or("");
        if status == "failed" {
            self.note_failure(resp);
        } else if status == "incomplete" {
            self.incomplete = Some(incomplete_text(resp));
        }
        if self.content.is_empty() {
            let text = message_text(resp);
            if !text.is_empty() {
                self.content.push_str(&text);
                out.push(LlmStreamEvent::ContentDelta(text));
            }
        }
        if self.thinking.is_empty() {
            let text = reasoning_text(resp);
            if !text.is_empty() {
                self.thinking.push_str(&text);
                out.push(LlmStreamEvent::ThinkingDelta(text));
            }
        }
        if let Some(items) = resp.get("output").and_then(Value::as_array) {
            let mut replay = Vec::new();
            for item in items {
                let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
                if matches!(item_type, "reasoning" | "message" | "function_call") {
                    replay.push(item.clone());
                }
                if item_type == "function_call" {
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let call_id = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let arguments = match item.get("arguments") {
                        Some(Value::String(text)) => serde_json::from_str(text)
                            .unwrap_or_else(|_| Value::String(text.clone())),
                        Some(other) => other.clone(),
                        None => json!({}),
                    };
                    let call = ToolCall {
                        id: call_id,
                        name,
                        arguments,
                    };
                    if call.id.is_empty() || self.emitted_call_ids.insert(call.id.clone()) {
                        out.push(LlmStreamEvent::ToolCall(call.clone()));
                    }
                    self.completed_tools.push(call);
                    self.completed_function_calls += 1;
                }
            }
            if !replay.is_empty() {
                self.responses_output = replay.clone();
                out.push(LlmStreamEvent::ResponsesOutput(replay));
            }
            if self.completed_function_calls > 0 {
                self.streamed_calls.clear();
            }
        }
    }

    fn decode_anthropic_json(
        &mut self,
        event_name: Option<&str>,
        json: &Value,
        out: &mut Vec<LlmStreamEvent>,
    ) {
        let kind = event_name
            .or_else(|| json.get("type").and_then(Value::as_str))
            .unwrap_or("");

        match kind {
            "message_start" => {
                if let Some(msg) = json.get("message") {
                    if let Some(id) = msg
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        self.response_id = id.to_owned();
                    }
                    if let Some(model) = msg
                        .get("model")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        self.model = model.to_owned();
                    }
                    if let Some(usage_val) = msg.get("usage") {
                        if let Some(mut usage) = parse_usage(usage_val) {
                            let created = extract_cache_creation_tokens(usage_val);
                            if let Some(c) = created {
                                self.anthropic_cache_creation_tokens = Some(c);
                            }
                            usage.prompt_tokens = usage
                                .prompt_tokens
                                .saturating_add(usage.cached_tokens.unwrap_or(0))
                                .saturating_add(created.unwrap_or(0));
                            usage.total_tokens =
                                usage.prompt_tokens.saturating_add(usage.completion_tokens);
                            self.anthropic_usage = Some(usage.clone());
                            self.usage = Some(usage.clone());
                            self.progress_ticks += 1;
                            out.push(LlmStreamEvent::Usage(usage));
                        }
                    }
                }
            }
            "content_block_start" => {
                let index = json.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let Some(block) = json.get("content_block") else {
                    return;
                };
                self.progress_ticks += 1;
                match block.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" => {
                        if let Some(text) = block.get("text").and_then(Value::as_str) {
                            if !text.is_empty() {
                                self.content.push_str(text);
                                out.push(LlmStreamEvent::ContentDelta(text.to_owned()));
                            }
                        }
                        self.anthropic_blocks.insert(
                            index,
                            AnthropicBlockState {
                                kind: AnthropicBlockKind::Text,
                                id: String::new(),
                                name: String::new(),
                                input_json: String::new(),
                            },
                        );
                    }
                    "thinking" => {
                        if let Some(thinking) = block.get("thinking").and_then(Value::as_str) {
                            if !thinking.is_empty() {
                                self.thinking.push_str(thinking);
                                out.push(LlmStreamEvent::ThinkingDelta(thinking.to_owned()));
                            }
                        }
                        self.anthropic_blocks.insert(
                            index,
                            AnthropicBlockState {
                                kind: AnthropicBlockKind::Thinking,
                                id: String::new(),
                                name: String::new(),
                                input_json: String::new(),
                            },
                        );
                    }
                    "tool_use" => {
                        let id = block
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let name = block
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let initial_json = block
                            .get("input")
                            .and_then(Value::as_object)
                            .filter(|m| !m.is_empty())
                            .map(|m| Value::Object(m.clone()).to_string())
                            .unwrap_or_default();
                        self.anthropic_blocks.insert(
                            index,
                            AnthropicBlockState {
                                kind: AnthropicBlockKind::ToolUse,
                                id,
                                name,
                                input_json: initial_json,
                            },
                        );
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let index = json.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let Some(delta) = json.get("delta") else {
                    return;
                };
                match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text_delta" => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str) {
                            if !text.is_empty() {
                                self.content.push_str(text);
                                self.progress_ticks += 1;
                                out.push(LlmStreamEvent::ContentDelta(text.to_owned()));
                            }
                        }
                    }
                    "thinking_delta" => {
                        if let Some(thinking) = delta.get("thinking").and_then(Value::as_str) {
                            if !thinking.is_empty() {
                                self.thinking.push_str(thinking);
                                self.progress_ticks += 1;
                                out.push(LlmStreamEvent::ThinkingDelta(thinking.to_owned()));
                            }
                        }
                    }
                    "input_json_delta" => {
                        if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                            if let Some(block) = self.anthropic_blocks.get_mut(&index) {
                                if !partial.is_empty() {
                                    block.input_json.push_str(partial);
                                    self.progress_ticks += 1;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                self.progress_ticks += 1;
                let index = json.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(block) = self.anthropic_blocks.remove(&index) {
                    if block.kind == AnthropicBlockKind::ToolUse && !block.name.is_empty() {
                        let raw = block.input_json.trim();
                        let args = if raw.is_empty() {
                            json!({})
                        } else {
                            serde_json::from_str(raw).unwrap_or(Value::String(block.input_json))
                        };
                        let call = ToolCall {
                            id: block.id,
                            name: block.name,
                            arguments: args,
                        };
                        if call.id.is_empty() || self.emitted_call_ids.insert(call.id.clone()) {
                            out.push(LlmStreamEvent::ToolCall(call.clone()));
                        }
                        self.completed_tools.push(call);
                    }
                }
            }
            "message_delta" => {
                self.progress_ticks += 1;
                if json
                    .pointer("/delta/stop_reason")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    self.saw_terminal_event = true;
                }
                if let Some(usage_val) = json.get("usage") {
                    let mut merged = self.anthropic_usage.clone().unwrap_or_default();
                    if let Some(cached) = usage_val
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                    {
                        merged.cached_tokens = Some(sat_u32(cached));
                    }
                    if let Some(created) = extract_cache_creation_tokens(usage_val) {
                        self.anthropic_cache_creation_tokens = Some(created);
                    }
                    if let Some(inp) = usage_val.get("input_tokens").and_then(Value::as_u64) {
                        merged.prompt_tokens = sat_u32(inp)
                            .saturating_add(merged.cached_tokens.unwrap_or(0))
                            .saturating_add(self.anthropic_cache_creation_tokens.unwrap_or(0));
                    }
                    if let Some(out_toks) = usage_val.get("output_tokens").and_then(Value::as_u64) {
                        merged.completion_tokens = sat_u32(out_toks);
                    }
                    merged.total_tokens = merged
                        .prompt_tokens
                        .saturating_add(merged.completion_tokens);
                    if merged.prompt_tokens > 0 || merged.completion_tokens > 0 {
                        self.anthropic_usage = Some(merged.clone());
                        self.usage = Some(merged.clone());
                        out.push(LlmStreamEvent::Usage(merged));
                    }
                }
            }
            "message_stop" => {
                self.saw_terminal_event = true;
                self.progress_ticks += 1;
            }
            "error" => {
                self.saw_terminal_event = true;
                self.note_failure(json);
            }
            _ => {}
        }
    }

    fn note_failure(&mut self, json: &Value) {
        let message = json
            .get("error")
            .and_then(error_text)
            .or_else(|| {
                json.get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .filter(|message| !message.is_empty())
            .unwrap_or_else(|| "upstream response failed".to_owned());
        self.progress_ticks += 1;
        self.upstream_error = Some(message);
    }
}

fn arguments_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

fn message_text(resp: &Value) -> String {
    if let Some(text) = resp
        .get("output_text")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return text.to_owned();
    }
    let mut text = String::new();
    let Some(items) = resp.get("output").and_then(Value::as_array) else {
        return text;
    };
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(parts) = item.get("content").and_then(Value::as_array) else {
            continue;
        };
        for part in parts {
            if part.get("type").and_then(Value::as_str) == Some("output_text") {
                if let Some(piece) = part.get("text").and_then(Value::as_str) {
                    text.push_str(piece);
                }
            }
        }
    }
    text
}

fn reasoning_text(resp: &Value) -> String {
    let mut text = String::new();
    let Some(items) = resp.get("output").and_then(Value::as_array) else {
        return text;
    };
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("reasoning") {
            continue;
        }
        for key in ["content", "summary"] {
            let Some(parts) = item.get(key).and_then(Value::as_array) else {
                continue;
            };
            for part in parts {
                if let Some(piece) = part.get("text").and_then(Value::as_str) {
                    text.push_str(piece);
                }
            }
        }
    }
    text
}

fn incomplete_text(resp: &Value) -> String {
    let reason = resp
        .pointer("/incomplete_details/reason")
        .and_then(Value::as_str)
        .unwrap_or("");
    if reason.is_empty() {
        "upstream response incomplete".to_owned()
    } else {
        format!("upstream response incomplete: {reason}")
    }
}

fn error_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Object(map) => {
            let code = map.get("code").and_then(Value::as_str).unwrap_or("");
            let message = map.get("message").and_then(Value::as_str).unwrap_or("");
            match (code.is_empty(), message.is_empty()) {
                (true, true) => None,
                (false, true) => Some(code.to_owned()),
                (true, false) => Some(message.to_owned()),
                (false, false) => Some(format!("{code}: {message}")),
            }
        }
        _ => None,
    }
}

fn find_frame_boundary(buf: &[u8]) -> Option<usize> {
    let len = buf.len();
    let mut i = 0;
    while i + 1 < len {
        match buf[i] {
            b'\r' if i + 2 < len && buf[i + 1] == b'\n' => {
                if i + 3 < len && buf[i + 2] == b'\r' && buf[i + 3] == b'\n' {
                    return Some(i + 4);
                }
                if buf[i + 2] == b'\n' {
                    return Some(i + 3);
                }
            }
            b'\n' => {
                if i + 2 < len && buf[i + 1] == b'\r' && buf[i + 2] == b'\n' {
                    return Some(i + 3);
                }
                if buf[i + 1] == b'\n' {
                    return Some(i + 2);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn decode_bytes(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(error) => {
            let valid = error.valid_up_to();
            match error.error_len() {
                None => String::from_utf8_lossy(&bytes[..valid]).into_owned(),
                Some(_) => String::from_utf8_lossy(bytes).into_owned(),
            }
        }
    }
}

fn sat_u32(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// A tool call that terminated normally with empty arguments is a legitimate zero-arg call, so
/// normalize it to `{}` (matching the Anthropic path) instead of an unparsable `Value::String("")`.
fn normalize_tool_arguments(raw: String, saw_terminal_event: bool) -> Value {
    if raw.trim().is_empty() && saw_terminal_event {
        return json!({});
    }
    serde_json::from_str(&raw).unwrap_or(Value::String(raw))
}

fn extract_cache_creation_tokens(usage: &Value) -> Option<u32> {
    usage
        .get("cache_creation_input_tokens")
        .or_else(|| usage.pointer("/prompt_tokens_details/cache_creation_tokens"))
        .or_else(|| usage.pointer("/prompt_tokens_details/cache_write_tokens"))
        .or_else(|| usage.pointer("/input_tokens_details/cache_creation_tokens"))
        .or_else(|| usage.pointer("/input_tokens_details/cache_write_tokens"))
        .and_then(Value::as_u64)
        .map(sat_u32)
}

fn parse_usage(usage: &Value) -> Option<TokenUsage> {
    let prompt_tokens = usage
        .get("prompt_tokens")
        .or_else(|| usage.get("input_tokens"))
        .and_then(Value::as_u64)
        .map(sat_u32)?;
    let completion_tokens = usage
        .get("completion_tokens")
        .or_else(|| usage.get("output_tokens"))
        .and_then(Value::as_u64)
        .map(sat_u32)
        .unwrap_or(0);
    let total_tokens = usage
        .get("total_tokens")
        .and_then(Value::as_u64)
        .map(sat_u32)
        .unwrap_or_else(|| prompt_tokens.saturating_add(completion_tokens));
    let cached_tokens = usage
        .pointer("/prompt_tokens_details/cached_tokens")
        .or_else(|| usage.pointer("/prompt_tokens_details/cached_prompt_text_tokens"))
        .or_else(|| usage.pointer("/input_tokens_details/cached_tokens"))
        .or_else(|| usage.pointer("/input_tokens_details/cached_prompt_text_tokens"))
        .or_else(|| usage.get("cache_read_input_tokens"))
        .or_else(|| usage.get("prompt_cache_hit_tokens"))
        .or_else(|| usage.get("cached_tokens"))
        .and_then(Value::as_u64)
        .map(sat_u32);
    let reasoning_tokens = usage
        .pointer("/completion_tokens_details/reasoning_tokens")
        .or_else(|| usage.pointer("/output_tokens_details/reasoning_tokens"))
        .and_then(Value::as_u64)
        .map(sat_u32);

    Some(TokenUsage {
        prompt_tokens,
        completion_tokens,
        total_tokens,
        cached_tokens,
        reasoning_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_multibyte_utf8_across_chunks_stays_intact() {
        let frame = b"data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\xe4\xb8\xad\xe6\x96\x87\xe5\x86\x85\xe5\xae\xb9\"}}]}\n\n";
        let cut = frame.windows(3).position(|w| w == "中".as_bytes()).unwrap() + 1;
        let mut decoder = SseDecoder::new(Protocol::OpenAiChat, "m", "p");
        decoder.push(&frame[..cut]);
        decoder.push(&frame[cut..]);
        let (_, resp, err) = decoder.finish();
        assert!(err.is_none());
        assert_eq!(resp.content, "中文内容");
        assert!(!resp.content.contains('\u{FFFD}'));
    }

    #[test]
    fn responses_deduplicates_completed_function_calls_and_parses_usage() {
        let mut decoder = SseDecoder::new(Protocol::OpenAiResponses, "gpt-5", "openai");
        let stream = concat!(
            "event: response.output_item.added\n",
            r#"data: {"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"call-1","name":"read","arguments":""}}"#,
            "\n\n",
            "event: response.completed\n",
            r#"data: {"type":"response.completed","response":{"id":"r1","status":"completed","usage":{"input_tokens":10,"output_tokens":5},"output":[{"type":"function_call","call_id":"call-1","name":"read","arguments":"{\"path\":\"a.rs\"}"}]}}"#,
            "\n\n"
        );
        decoder.push(stream.as_bytes());
        let (_, resp, err) = decoder.finish();
        assert!(err.is_none());
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].arguments["path"], "a.rs");
        assert_eq!(resp.usage.unwrap().total_tokens, 15);
    }

    #[test]
    fn mixed_lf_and_crlf_picks_earliest_frame_boundary() {
        let frames = b"data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"A\"}}]}\n\ndata: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"B\"}}]}\r\n\r\n";
        let mut decoder = SseDecoder::new(Protocol::OpenAiChat, "m", "p");
        decoder.push(frames);
        let (_, resp, err) = decoder.finish();
        assert!(err.is_none());
        assert_eq!(resp.content, "AB");
    }

    #[test]
    fn chat_completions_emits_completed_tool_call_early_when_next_index_starts() {
        let mut decoder = SseDecoder::new(Protocol::OpenAiChat, "m", "p");
        let chunk1 = concat!(
            r#"data: {"id":"c1","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"tc1","type":"function","function":{"name":"read","arguments":"{\"path\":\"a.rs\"}"}}]}}]}"#,
            "\n\n"
        );
        let ev1 = decoder.push(chunk1.as_bytes());
        assert!(
            ev1.is_empty(),
            "single call not finalized until next index or stream end"
        );

        // Starting index 1 immediately emits the already-complete index 0 call mid-stream!
        let chunk2 = concat!(
            r#"data: {"id":"c1","choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"tc2","type":"function","function":{"name":"read","arguments":"{\"path\":\"b.rs\"}"}}]}}]}"#,
            "\n\n"
        );
        let ev2 = decoder.push(chunk2.as_bytes());
        assert_eq!(ev2.len(), 1);
        match &ev2[0] {
            LlmStreamEvent::ToolCall(call) => {
                assert_eq!(call.id, "tc1");
                assert_eq!(call.name, "read");
                assert_eq!(call.arguments["path"], "a.rs");
            }
            other => panic!("expected early ToolCall, got {other:?}"),
        }

        // `finish()` emits only tc2 (no duplicate tc1) and returns both in `resp.tool_calls`.
        let (tail, resp, err) = decoder.finish();
        assert!(err.is_none());
        assert_eq!(tail.len(), 1);
        assert_eq!(resp.tool_calls.len(), 2);
        assert_eq!(resp.tool_calls[0].id, "tc1");
        assert_eq!(resp.tool_calls[1].id, "tc2");
    }

    #[test]
    fn chat_usage_parses_deepseek_top_level_cache_fields() {
        let mut decoder = SseDecoder::new(Protocol::OpenAiChat, "deepseek-chat", "deepseek");
        let stream = concat!(
            r#"data: {"id":"c1","choices":[{"index":0,"delta":{"content":"hi"}}]}"#,
            "\n\n",
            r#"data: {"id":"c1","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":1416,"completion_tokens":12,"total_tokens":1428,"prompt_cache_hit_tokens":1408,"prompt_cache_miss_tokens":8}}"#,
            "\n\n",
            "data: [DONE]\n\n"
        );
        decoder.push(stream.as_bytes());
        let (_, resp, err) = decoder.finish();
        assert!(err.is_none());
        let usage = resp.usage.expect("usage present");
        assert_eq!(usage.prompt_tokens, 1416);
        assert_eq!(usage.completion_tokens, 12);
        assert_eq!(usage.total_tokens, 1428);
        assert_eq!(usage.cached_tokens, Some(1408));
    }

    #[test]
    fn anthropic_messages_sse_decodes_thinking_text_tool_use_and_cache_usage() {
        let mut decoder = SseDecoder::new(
            Protocol::AnthropicMessages,
            "claude-sonnet-4-5",
            "anthropic",
        );
        let stream = concat!(
            "event: message_start\n",
            r#"data: {"type":"message_start","message":{"id":"msg_1","usage":{"input_tokens":50,"cache_creation_input_tokens":300,"cache_read_input_tokens":120}}}"#,
            "\n\n",
            "event: content_block_start\n",
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
            "\n\n",
            "event: content_block_delta\n",
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"plan..."}}"#,
            "\n\n",
            "event: content_block_stop\n",
            r#"data: {"type":"content_block_stop","index":0}"#,
            "\n\n",
            "event: content_block_start\n",
            r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#,
            "\n\n",
            "event: content_block_delta\n",
            r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Result:"}}"#,
            "\n\n",
            "event: content_block_stop\n",
            r#"data: {"type":"content_block_stop","index":1}"#,
            "\n\n",
            "event: content_block_start\n",
            r#"data: {"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_9","name":"read"}}"#,
            "\n\n",
            "event: content_block_delta\n",
            r#"data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"lib.rs\"}"}}"#,
            "\n\n",
            "event: content_block_stop\n",
            r#"data: {"type":"content_block_stop","index":2}"#,
            "\n\n",
            "event: message_delta\n",
            r#"data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":25}}"#,
            "\n\n",
            "event: message_stop\n",
            r#"data: {"type":"message_stop"}"#,
            "\n\n"
        );
        let events = decoder.push(stream.as_bytes());
        assert!(events
            .iter()
            .any(|e| matches!(e, LlmStreamEvent::ThinkingDelta(d) if d == "plan...")));
        assert!(events
            .iter()
            .any(|e| matches!(e, LlmStreamEvent::ContentDelta(d) if d == "Result:")));
        assert!(events
            .iter()
            .any(|e| matches!(e, LlmStreamEvent::ToolCall(c) if c.id == "toolu_9" && c.arguments["path"] == "lib.rs")));

        let (_, resp, err) = decoder.finish();
        assert!(err.is_none());
        assert_eq!(resp.id, "msg_1");
        assert_eq!(resp.thinking, "plan...");
        assert_eq!(resp.content, "Result:");
        assert_eq!(resp.tool_calls.len(), 1);
        let usage = resp.usage.unwrap();
        assert_eq!(usage.prompt_tokens, 470);
        assert_eq!(usage.completion_tokens, 25);
        assert_eq!(usage.cached_tokens, Some(120));
        assert_eq!(resp.cache_creation_tokens, Some(300));
    }

    #[test]
    fn responses_emits_tool_call_early_on_output_item_done_without_duplicate() {
        let mut decoder = SseDecoder::new(Protocol::OpenAiResponses, "gpt-5", "openai");
        let chunk1 = concat!(
            "event: response.output_item.added\n",
            r#"data: {"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"call-early-1","name":"read","arguments":""}}"#,
            "\n\n",
            "event: response.function_call_arguments.delta\n",
            r#"data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"path\":\"src/lib.rs\"}"}"#,
            "\n\n",
            "event: response.output_item.done\n",
            r#"data: {"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":"call-early-1","name":"read","arguments":"{\"path\":\"src/lib.rs\"}"}}"#,
            "\n\n"
        );
        let ev1 = decoder.push(chunk1.as_bytes());
        assert_eq!(
            ev1.iter()
                .filter(|e| matches!(e, LlmStreamEvent::ToolCall(_)))
                .count(),
            1,
            "expected early ToolCall emission on response.output_item.done"
        );

        let chunk2 = concat!(
            "event: response.completed\n",
            r#"data: {"type":"response.completed","response":{"id":"r-early","status":"completed","usage":{"input_tokens":12,"output_tokens":6},"output":[{"type":"function_call","call_id":"call-early-1","name":"read","arguments":"{\"path\":\"src/lib.rs\"}"}]}}"#,
            "\n\n"
        );
        let ev2 = decoder.push(chunk2.as_bytes());
        assert_eq!(
            ev2.iter()
                .filter(|e| matches!(e, LlmStreamEvent::ToolCall(_)))
                .count(),
            0,
            "completed event must not emit duplicate ToolCall"
        );

        let (tail, resp, err) = decoder.finish();
        assert!(err.is_none());
        assert!(tail.is_empty());
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].id, "call-early-1");
        assert_eq!(resp.tool_calls[0].arguments["path"], "src/lib.rs");
    }

    #[test]
    fn multiline_sse_data_lines_are_joined_per_spec() {
        let mut chat = SseDecoder::new(Protocol::OpenAiChat, "m", "p");
        let chat_frame = concat!(
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\n",
            "data: \"delta\":{\"content\":\"hi\"}}]}\n",
            "data: \n",
            "\n"
        );
        chat.push(chat_frame.as_bytes());
        let (_, resp, err) = chat.finish();
        assert!(err.is_none());
        assert_eq!(resp.id, "c1");
        assert_eq!(resp.content, "hi");

        let mut anthropic = SseDecoder::new(Protocol::AnthropicMessages, "claude", "anthropic");
        let anthropic_frame = concat!(
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\n",
            "data:  \"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n",
            "\n"
        );
        anthropic.push(anthropic_frame.as_bytes());
        let (_, resp, err) = anthropic.finish();
        assert!(err.is_none());
        assert_eq!(resp.content, "Hello");
    }

    #[test]
    fn mixed_crlf_lf_frame_boundaries_split_cleanly_and_pending_cap_prevents_oom() {
        let mut decoder = SseDecoder::new(Protocol::OpenAiChat, "m", "p");
        let frames = concat!(
            "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"A\"}}]}\r\n\n",
            "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"B\"}}]}\n\r\n",
            "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"C\"}}]}\n\n"
        );
        decoder.push(frames.as_bytes());
        let (_, resp, err) = decoder.finish();
        assert!(err.is_none());
        assert_eq!(resp.content, "ABC");

        let mut capped = SseDecoder::new(Protocol::OpenAiChat, "m", "p");
        let events = capped.push_with_limit(b"data: {\"choices\":[]}", 4);
        assert!(events.is_empty());
        assert!(
            capped.pending.is_empty(),
            "pending must be released on overflow"
        );
        let reason = capped
            .upstream_error
            .clone()
            .expect("overflow must set upstream_error");
        assert!(reason.contains("exceeded 4 bytes limit"), "got {reason}");
        assert!(capped.saw_terminal_event());
        assert!(capped.push(b"data: {\"choices\":[]}\n\n").is_empty());
        assert!(
            capped.pending.is_empty(),
            "overflowed decoder must not buffer again"
        );
    }

    #[test]
    fn anthropic_unclosed_empty_tool_use_before_eof_is_flagged_truncated() {
        let mut decoder = SseDecoder::new(Protocol::AnthropicMessages, "claude", "anthropic");
        let stream = concat!(
            "event: content_block_start\n",
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_1","name":"read"}}"#,
            "\n\n"
        );
        decoder.push(stream.as_bytes());
        assert!(!decoder.saw_terminal_event());
        assert_eq!(
            decoder.incomplete_stream_reason(),
            Some("upstream stream truncated tool call arguments JSON")
        );

        let mut closed = SseDecoder::new(Protocol::AnthropicMessages, "claude", "anthropic");
        let closed_stream = concat!(
            "event: content_block_start\n",
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_2","name":"read"}}"#,
            "\n\n",
            "event: content_block_stop\n",
            r#"data: {"type":"content_block_stop","index":0}"#,
            "\n\n",
            "event: message_stop\n",
            r#"data: {"type":"message_stop"}"#,
            "\n\n"
        );
        closed.push(closed_stream.as_bytes());
        assert_eq!(closed.incomplete_stream_reason(), None);
    }

    #[test]
    fn responses_completed_output_overrides_stale_partial_streamed_deltas_and_zero_arg_chat_tool_normalizes_to_object(
    ) {
        let mut responses = SseDecoder::new(Protocol::OpenAiResponses, "gpt-5", "openai");
        let stream = concat!(
            "event: response.output_item.added\n",
            r#"data: {"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"call-1","name":"read","arguments":""}}"#,
            "\n\n",
            "event: response.function_call_arguments.delta\n",
            r#"data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"path\":"}"#,
            "\n\n",
            "event: response.completed\n",
            r#"data: {"type":"response.completed","response":{"id":"r1","status":"completed","output":[{"type":"function_call","call_id":"call-1","name":"read","arguments":"{\"path\":\"a.rs\"}"}]}}"#,
            "\n\n"
        );
        responses.push(stream.as_bytes());
        assert_eq!(responses.incomplete_stream_reason(), None);
        let (_, resp, err) = responses.finish();
        assert!(err.is_none());
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].arguments["path"], "a.rs");

        let mut chat = SseDecoder::new(Protocol::OpenAiChat, "m", "p");
        let chat_stream = concat!(
            r#"data: {"id":"c1","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"tc1","type":"function","function":{"name":"now","arguments":""}}]}}]}"#,
            "\n\n",
            r#"data: {"id":"c1","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
            "\n\n",
            "data: [DONE]\n\n"
        );
        chat.push(chat_stream.as_bytes());
        assert_eq!(chat.incomplete_stream_reason(), None);
        let (_, resp, err) = chat.finish();
        assert!(err.is_none());
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].arguments, json!({}));
    }

    #[test]
    fn parse_usage_saturates_large_token_counts_without_overflow_panic() {
        let usage = parse_usage(&json!({
            "prompt_tokens": u64::MAX,
            "completion_tokens": u64::MAX,
            "prompt_tokens_details": {"cached_tokens": u64::MAX},
            "completion_tokens_details": {"reasoning_tokens": u64::MAX},
        }))
        .expect("usage parsed");
        assert_eq!(usage.prompt_tokens, u32::MAX);
        assert_eq!(usage.completion_tokens, u32::MAX);
        assert_eq!(usage.total_tokens, u32::MAX);
        assert_eq!(usage.cached_tokens, Some(u32::MAX));
        assert_eq!(usage.reasoning_tokens, Some(u32::MAX));

        let explicit = parse_usage(&json!({
            "input_tokens": u64::MAX,
            "output_tokens": 1,
            "total_tokens": u64::MAX,
        }))
        .expect("usage parsed");
        assert_eq!(explicit.prompt_tokens, u32::MAX);
        assert_eq!(explicit.completion_tokens, 1);
        assert_eq!(explicit.total_tokens, u32::MAX);
    }

    #[test]
    fn responses_encrypted_reasoning_output_items_advance_progress_ticks() {
        let mut decoder = SseDecoder::new(Protocol::OpenAiResponses, "gpt-6.3-astra", "openai");
        let setup = concat!(
            ": keepalive\n\n",
            "event: response.created\n",
            r#"data: {"type":"response.created","sequence_number":0,"response":{"id":"r1","status":"in_progress"}}"#,
            "\n\n",
            "event: response.in_progress\n",
            r#"data: {"type":"response.in_progress","sequence_number":1,"response":{"id":"r1","status":"in_progress"}}"#,
            "\n\n"
        );
        decoder.push(setup.as_bytes());
        assert_eq!(
            decoder.progress_ticks(),
            0,
            "keepalive and lifecycle headers must not reset stall timeout"
        );

        let reasoning_added = concat!(
            "event: response.output_item.added\n",
            r#"data: {"type":"response.output_item.added","sequence_number":2,"output_index":0,"item":{"type":"reasoning","id":"rs_1","summary":[],"content":[],"encrypted_content":"gAAAAABr1"}}"#,
            "\n\n"
        );
        decoder.push(reasoning_added.as_bytes());
        assert_eq!(decoder.progress_ticks(), 1);

        let reasoning_done = concat!(
            "event: response.output_item.done\n",
            r#"data: {"type":"response.output_item.done","sequence_number":3,"output_index":0,"item":{"type":"reasoning","id":"rs_1","summary":[],"content":[],"encrypted_content":"gAAAAABr2"}}"#,
            "\n\n"
        );
        decoder.push(reasoning_done.as_bytes());
        assert_eq!(decoder.progress_ticks(), 2);

        let message_added = concat!(
            "event: response.output_item.added\n",
            r#"data: {"type":"response.output_item.added","sequence_number":4,"output_index":1,"item":{"type":"message","id":"msg_1","status":"in_progress","role":"assistant","content":[]}}"#,
            "\n\n"
        );
        decoder.push(message_added.as_bytes());
        assert_eq!(decoder.progress_ticks(), 3);
    }

    #[test]
    fn parse_usage_reads_xai_cached_prompt_text_tokens_and_cache_write_tokens() {
        let u = json!({
            "prompt_tokens": 4096,
            "completion_tokens": 128,
            "total_tokens": 4224,
            "prompt_tokens_details": {
                "cached_prompt_text_tokens": 3200,
                "cache_write_tokens": 512
            }
        });
        let parsed = parse_usage(&u).expect("usage");
        assert_eq!(parsed.cached_tokens, Some(3200));
        assert_eq!(extract_cache_creation_tokens(&u), Some(512));
    }
}
