use std::error::Error;

/// Errors raised by API LLM routing, HTTP transport, or SSE stream decoding.
#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("model not found: {0}")]
    ModelNotFound(String),
    #[error("provider circuit open: {0}")]
    CircuitOpen(String),
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("upstream http {0}: {1}")]
    UpstreamHttp(u16, String),
    #[error("stream stalled or failed: {0}")]
    StreamError(String),
    #[error("request cancelled")]
    Cancelled,
    #[error("storage error: {0}")]
    Storage(String),
}

/// Errors raised by external ACP / CLI agent sessions (re-exported from `astmora-acp`).
pub use astmora_acp::error::AcpError;

/// Join a reqwest error display text with its underlying source chain so root causes
/// (DNS failure, connection refused, TLS reset) are never hidden behind generic outer text.
pub fn transport_message(error: &reqwest::Error) -> String {
    let mut parts = Vec::new();
    let mut current = Some(error as &dyn Error);
    while let Some(item) = current {
        let text = item.to_string();
        if parts.last().map(String::as_str) != Some(text.as_str()) {
            parts.push(text);
        }
        current = item.source();
    }
    parts.join(": ")
}
