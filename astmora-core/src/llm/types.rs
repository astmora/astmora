use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::vendor::Vendor;

/// Supported upstream LLM API wire protocols.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Protocol {
    #[default]
    #[serde(rename = "openai_chat", alias = "chat", alias = "chat_completions", alias = "open_ai_chat")]
    OpenAiChat,
    #[serde(rename = "openai_responses", alias = "responses", alias = "open_ai_responses")]
    OpenAiResponses,
    #[serde(rename = "anthropic_messages", alias = "anthropic", alias = "messages")]
    AnthropicMessages,
}

impl Protocol {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "openai_chat" | "chat" | "chat_completions" => Ok(Self::OpenAiChat),
            "openai_responses" | "responses" => Ok(Self::OpenAiResponses),
            "anthropic_messages" | "anthropic" | "messages" => Ok(Self::AnthropicMessages),
            other => Err(format!("unsupported protocol: {other}")),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai_chat",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
        }
    }

    pub const fn default_path(self) -> &'static str {
        match self {
            Self::OpenAiChat => "/v1/chat/completions",
            Self::OpenAiResponses => "/v1/responses",
            Self::AnthropicMessages => "/v1/messages",
        }
    }
}

/// Upstream provider configuration (stored in SQLite, JSON config, or env).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: String,
    #[serde(default)]
    pub vendor: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub default_protocol: Protocol,
    #[serde(default = "empty_json_object")]
    pub extra_headers: Value,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Logical model configuration mapped onto a provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelConfig {
    pub id: String,
    pub provider_id: String,
    pub upstream_model: String,
    #[serde(default)]
    pub protocol: Protocol,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_path: Option<String>,
    #[serde(default = "default_context_tokens")]
    pub context_tokens: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Resolved route ready to build and send an HTTP LLM call.
#[derive(Clone, Debug)]
pub struct ModelRoute {
    pub model_id: String,
    pub provider_id: String,
    pub vendor: Vendor,
    pub protocol: Protocol,
    pub upstream_model: String,
    pub base_url: String,
    pub endpoint_path: Option<String>,
    pub api_key: String,
    pub extra_headers: Value,
    pub context_tokens: u32,
    /// When true, bypass vendor protocol overrides (e.g., direct Responses endpoint).
    pub strict_protocol: bool,
}

impl ModelRoute {
    pub fn effective_protocol(&self) -> Protocol {
        if self.strict_protocol {
            self.protocol
        } else {
            self.vendor.effective_protocol(self.protocol)
        }
    }

    pub fn url(&self, effective_protocol: Protocol) -> String {
        let base = self.base_url.trim_end_matches('/');
        let path = self
            .endpoint_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| effective_protocol.default_path());
        if base.ends_with("/v1") && path.starts_with("/v1/") {
            format!("{base}{}", &path[3..])
        } else {
            format!("{base}{path}")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    System,
    User,
    Assistant,
    Tool,
}

impl MessageRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageAttachment {
    pub mime_type: String,
    pub data_base64: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LlmMessage {
    pub role: MessageRole,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Preserved raw output items for Responses protocol multi-turn replay (e.g. Kimi / OpenAI).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub responses_output: Vec<Value>,
}

impl LlmMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::System,
            content: content.into(),
            images: Vec::new(),
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            responses_output: Vec::new(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            content: content.into(),
            images: Vec::new(),
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            responses_output: Vec::new(),
        }
    }

    pub fn user_with_images(content: impl Into<String>, images: Vec<ImageAttachment>) -> Self {
        Self {
            role: MessageRole::User,
            content: content.into(),
            images,
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            responses_output: Vec::new(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: content.into(),
            images: Vec::new(),
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            responses_output: Vec::new(),
        }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Tool,
            content: content.into(),
            images: Vec::new(),
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            responses_output: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolChoice {
    Auto,
    Required,
    Named(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u32>,
}

/// Optional structured-output constraint forwarded to upstream OpenAI / Anthropic endpoints.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseFormat {
    Text,
    JsonObject,
    JsonSchema {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        schema: Value,
        #[serde(default = "default_true")]
        strict: bool,
    },
}

#[derive(Clone, Debug, Default)]
pub struct CompletionRequest {
    pub model: String,
    pub agent_id: Option<String>,
    pub window_id: Option<String>,
    pub messages: Vec<LlmMessage>,
    pub tools: Vec<ToolDefinition>,
    pub tool_choice: Option<ToolChoice>,
    pub reasoning_effort: Option<String>,
    pub max_output_tokens: Option<u32>,
    pub temperature: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CompletionResponse {
    pub id: String,
    pub model: String,
    pub provider_id: String,
    pub content: String,
    pub thinking: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<TokenUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub responses_output: Vec<Value>,
}

/// Real-time stream events emitted while decoding upstream SSE.
#[derive(Clone, Debug, PartialEq)]
pub enum LlmStreamEvent {
    ThinkingDelta(String),
    ContentDelta(String),
    ToolCall(ToolCall),
    ResponsesOutput(Vec<Value>),
    Usage(TokenUsage),
}

/// Structured call log entry persisted asynchronously for observability & debugging.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CallLogEntry {
    pub agent_id: Option<String>,
    pub window_id: Option<String>,
    pub model_id: String,
    pub provider_id: String,
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: Option<u32>,
    pub cached_tokens: Option<u32>,
    pub cache_creation_tokens: Option<u32>,
    pub reasoning_tokens: Option<u32>,
    pub latency_ms: u64,
    pub status: String,
    pub error_message: Option<String>,
    pub request_body: Option<Value>,
    pub response_body: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CallLogRow {
    pub id: i64,
    pub agent_id: Option<String>,
    pub window_id: Option<String>,
    pub model_id: String,
    pub provider_id: String,
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: Option<u32>,
    pub cached_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u32>,
    pub latency_ms: u64,
    pub status: String,
    pub error_message: Option<String>,
    pub request_body: Option<Value>,
    pub response_body: Option<Value>,
    pub created_at: DateTime<Utc>,
}

fn default_true() -> bool {
    true
}

fn default_context_tokens() -> u32 {
    128_000
}

fn empty_json_object() -> Value {
    json!({})
}
