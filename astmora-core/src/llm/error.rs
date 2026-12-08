use std::error::Error;

/// Errors raised by API LLM routing, HTTP transport, or SSE stream decoding.
#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("model not found: {0}")]
    ModelNotFound(String),
    /// Provider circuit breaker is open. The message carries actionable
    /// context (provider, opened_at, remaining cooldown seconds, suggested
    /// retry time) so in-flight lanes can tell "wait Ns and retry" apart
    /// from a genuine hard failure.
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
    /// The upstream gateway endpoint is unreachable at the TCP layer
    /// (connect refused / no route / timeout within the fast-probe budget).
    /// Network-class failure: callers MUST treat this as non-attributable to
    /// any single agent/model and MUST NOT count it into consecutive-failure
    /// circuit breakers.
    #[error("upstream unreachable: {0}")]
    Unreachable(String),
}

impl LlmError {
    /// True when this error is a network-class failure (endpoint unreachable
    /// or transport-level connect failure) rather than a model/protocol defect.
    /// Used to exempt infra outages from per-agent circuit-breaker counting.
    pub fn is_network_class(&self) -> bool {
        match self {
            LlmError::Unreachable(_) => true,
            LlmError::StreamError(msg) => is_network_connect_text(msg),
            _ => false,
        }
    }

    /// True when this error is an upstream-router-class failure: the gateway
    /// process itself answered with a retryable 5xx routing complaint
    /// (`{"error":{"message":"all upstreams failed","type":"router_error"}}`,
    /// 503 overloaded, etc.). The provider/model pipeline is healthy — its
    /// backing upstreams are momentarily down — so these must NOT count into
    /// the per-provider circuit breaker (task #31: five 502s from five agents
    /// tripped the global env-default breaker in 13 seconds).
    /// Distinct from network-class: the TCP layer is fine here.
    pub fn is_upstream_class(&self) -> bool {
        match self {
            LlmError::UpstreamHttp(code, body) => {
                (500..=599).contains(code) && is_router_error_text(body)
            }
            LlmError::StreamError(msg) => is_router_error_text(msg),
            _ => false,
        }
    }

    /// True when this error is a quota/billing-class failure: the provider
    /// account itself is out of spendable budget (Token Plan usage cap 2056,
    /// insufficient_quota, billing not active, out of credits). The gateway
    /// and the model pipeline are healthy — retrying the same route cannot
    /// recover it and the only fix is switching to a backup model/provider or
    /// topping up the plan. These MUST NOT be conflated with:
    /// - provider circuit breaker counting (misleading breaker opens / health
    ///   statistics attribute a billing problem to the gateway), and
    /// - network/upstream-router outages (different remediation entirely).
    /// Task #62 (2026-12-08 MiniMax 2056 incident): self-evolution silently
    /// failed 100% for hours because these errors were misclassified.
    pub fn is_quota_billing_class(&self) -> bool {
        match self {
            LlmError::UpstreamHttp(_, body) => is_quota_billing_text(body),
            LlmError::StreamError(msg) => is_quota_billing_text(msg),
            LlmError::Storage(msg) => is_quota_billing_text(msg),
            _ => false,
        }
    }
}

/// Heuristic: does an upstream error body/message describe a quota/billing
/// exhaustion (vendor plan usage cap such as MiniMax `2056: 已达到 Token Plan
/// 用量上限`, Anthropic/OpenAI `insufficient_quota` / "check your plan and
/// billing", out-of-credits, billing not active)? Reuses the transport-layer
/// classifier so retry policy and attribution stay single-sourced.
pub fn is_quota_billing_text(msg: &str) -> bool {
    crate::llm::transport::is_non_retryable_quota_exhausted(msg)
}

/// Heuristic: does an upstream error body/message describe a router-side
/// failure ("all upstreams failed", `type: router_error`, gateway overload
/// or explicit upstream exhaustion wording)? 404/400 model-level bodies with
/// the word "upstream" (e.g. "upstream model not found") stay non-upstream.
pub fn is_router_error_text(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    // Task #62: quota/billing exhaustion wins over router-error heuristics.
    // Long wrapper chains like "stream stalled or failed: upstream http 500:
    // ...Token Plan 用量上限...(2056)..." incidentally contain the
    // ("upstream" && "failed") clause; that must never reclassify an account
    // billing outage as a gateway/upstream-router outage (③ 计费类错误不得
    // 并入网关健康统计).
    if is_quota_billing_text(&lower) {
        return false;
    }
    lower.contains("all upstreams failed")
        || lower.contains("router_error")
        || lower.contains("no available upstream")
        || lower.contains("no upstream available")
        || (lower.contains("upstream") && lower.contains("unavailable"))
        || (lower.contains("upstream") && lower.contains("failed"))
        || lower.contains("overloaded")
        || lower.contains("overloaded_error")
}

/// Heuristic: does a transport error message describe a connection-layer
/// failure (as opposed to a mid-stream protocol stall)? We look for the
/// reqwest/hyper connect-phase signatures.
pub fn is_network_connect_text(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("tcp connect error")
        || lower.contains("connection refused")
        || lower.contains("no route to host")
        || lower.contains("connect timeout")
        || (lower.contains("client error (connect)"))
        || (lower.contains("dns") && lower.contains("error"))
        || lower.contains("network unreachable")
        || lower.contains("host unreachable")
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
