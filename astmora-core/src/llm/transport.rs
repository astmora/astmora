use std::time::{Duration, Instant};

use tokio::sync::watch;

use super::error::{transport_message, LlmError};

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// Quiet gap allowed before response headers and between stream chunks (legacy default).
pub const STALL_TIMEOUT: Duration = Duration::from_secs(60);
pub const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_STREAM_STALL_SECS: u64 = 35;
pub const MAX_HEADER_STALL_RETRIES: usize = 2;
pub const DEFAULT_LLM_TIMEOUT_SECS: u64 = 600;
pub const DEFAULT_LLM_MAX_RETRIES: usize = 6;
pub const DEFAULT_LLM_STREAM_RETRIES: usize = 2;
const MAX_RETRY_BACKOFF_SECS: u64 = 32;
/// Budget for the one-shot TCP reachability pre-probe. Hard-fail signatures
/// (refused / no-route / unreachable) return in well under a second; this
/// timeout only bounds the worst "host silently drops SYN" case.
pub const UNREACHABLE_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Build a streaming HTTP client with TCP keepalive and idle-pool pruning,
/// without a fixed whole-request timeout that would sever active long streams.
pub fn streaming_http_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_keepalive(Duration::from_secs(15))
        .pool_idle_timeout(Duration::from_secs(90))
        .build()
}

pub fn llm_max_retries() -> usize {
    std::env::var("ASTMORA_LLM_MAX_RETRIES")
        .or_else(|_| std::env::var("ASTMORA_NEXT_LLM_MAX_RETRIES"))
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map(|n| n.min(10))
        .unwrap_or(DEFAULT_LLM_MAX_RETRIES)
}

pub fn llm_stream_retries() -> usize {
    std::env::var("ASTMORA_LLM_STREAM_RETRIES")
        .or_else(|_| std::env::var("ASTMORA_NEXT_LLM_STREAM_RETRIES"))
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map(|n| n.min(5))
        .unwrap_or(DEFAULT_LLM_STREAM_RETRIES)
}

pub fn stream_stall_timeout() -> Duration {
    let raw = std::env::var("ASTMORA_LLM_STALL_TIMEOUT_SECS")
        .or_else(|_| std::env::var("ASTMORA_NEXT_LLM_STALL_TIMEOUT_SECS"))
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| s.clamp(10, 300))
        .unwrap_or(DEFAULT_STREAM_STALL_SECS);
    Duration::from_secs(raw)
}

pub fn transport_retryable(error: &reqwest::Error) -> bool {
    error.is_connect() || error.is_timeout() || error.is_request() || error.is_body()
}

/// One-shot TCP reachability pre-probe against the gateway's host:port.
///
/// Purpose: when the primary LAN gateway host is powered off / unplugged
/// (observed 2026-12-08: `No route to host` on 192.168.31.216:8317), the full
/// retry ladder (connect timeout x exponential backoff) burns minutes before
/// failing. This probe fails in milliseconds-to-seconds so routing can skip
/// straight to fallback providers, and callers can classify the failure as
/// network-class (`LlmError::Unreachable`) instead of a model defect.
///
/// A successful TCP connect is immediately closed again — it proves L3/L4
/// reachability only, and is far cheaper than an HTTP round-trip.
pub async fn probe_gateway_reachable(url: &str) -> Result<(), LlmError> {
    if should_skip_direct_probe_for_proxy(url) {
        return Ok(());
    }
    let addr = probe_target(url)?;
    let addr_for_log = addr.clone();
    // `tokio::time::timeout` yields `Result<io::Result<TcpStream>, Elapsed>`; flatten explicitly
    // so the type of `probed` matches both the Ok and Err arms below.
    let probed: Result<std::io::Result<tokio::net::TcpStream>, tokio::time::error::Elapsed> =
        tokio::time::timeout(UNREACHABLE_PROBE_TIMEOUT, async move {
            tokio::net::TcpStream::connect(&addr).await
        })
        .await;
    match probed {
        Ok(Ok(_stream)) => Ok(()),
        Ok(Err(io_err)) => Err(LlmError::Unreachable(format!(
            "connect probe failed for {addr_for_log}: {io_err}"
        ))),
        Err(_elapsed) => Err(LlmError::Unreachable(format!(
            "connect probe timeout after {}s for {addr_for_log}",
            UNREACHABLE_PROBE_TIMEOUT.as_secs()
        ))),
    }
}

/// Synchronous twin of `probe_gateway_reachable` for callers running outside
/// an async context (hub health sensors on the autonomy loop). Same 2s budget,
/// same `LlmError::Unreachable` classification.
pub fn probe_gateway_reachable_sync(url: &str) -> Result<(), LlmError> {
    if should_skip_direct_probe_for_proxy(url) {
        return Ok(());
    }
    let addr = probe_target(url)?;
    let addr_for_log = addr.clone();
    // std TcpStream::connect_timeout requires a SocketAddr; resolve first.
    let host_port = addr
        .rsplit_once(':')
        .ok_or_else(|| LlmError::InvalidConfig(format!("probe addr missing port: {addr}")))?;
    let (host, port) = (host_port.0, host_port.1);
    let port: u16 = port
        .parse()
        .map_err(|e| LlmError::InvalidConfig(format!("probe port parse: {e}")))?;
    use std::net::ToSocketAddrs;
    let mut addrs: Vec<std::net::SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| LlmError::Unreachable(format!("probe DNS resolve failed for {addr}: {e}")))?
        .collect();
    let Some(target) = addrs.pop() else {
        return Err(LlmError::Unreachable(format!(
            "probe DNS resolved no addresses for {addr}"
        )));
    };
    match std::net::TcpStream::connect_timeout(&target, UNREACHABLE_PROBE_TIMEOUT) {
        Ok(_stream) => Ok(()),
        Err(io_err) => Err(LlmError::Unreachable(format!(
            "connect probe failed for {addr_for_log}: {io_err}"
        ))),
    }
}

fn should_skip_direct_probe_for_proxy(url: &str) -> bool {
    // Public `https://` domain endpoints (e.g. `https://api.openai.com/v1`) may be routed through
    // an OS system proxy (Windows Internet Settings / macOS SystemConfiguration), PAC, Clash/VPN,
    // or high-latency internet hops where a 2s direct raw TCP pre-probe bypassing the HTTP client
    // proxy causes false `Unreachable` failures. Keep the fast raw TCP pre-probe strictly for
    // plain `http://`, loopback, and direct LAN/IP-literal gateways (e.g. `192.168.x.x:8317`).
    if !url.trim_start().to_ascii_lowercase().starts_with("https://") {
        return false;
    }
    let Ok(addr) = probe_target(url) else {
        return false;
    };
    let host = addr
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(&addr)
        .trim_matches(|c| c == '[' || c == ']');
    !matches!(host, "127.0.0.1" | "localhost" | "::1") && host.parse::<std::net::IpAddr>().is_err()
}

fn probe_target(url: &str) -> Result<String, LlmError> {
    // Minimal authority extraction without pulling an extra `url` dependency:
    // strip scheme, then take everything up to path/query/fragment.
    let no_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let authority = no_scheme.split(['/', '?', '#']).next().unwrap_or(no_scheme);
    if authority.is_empty() {
        return Err(LlmError::InvalidConfig(format!(
            "gateway url has no authority: {url}"
        )));
    }
    // IPv6 literals arrive bracketed and already carry a port if any.
    if authority.starts_with('[') {
        return Ok(authority.trim_start_matches('[').to_owned());
    }
    Ok(match authority.rsplit_once(':') {
        // host:port already present
        Some((_, port)) if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() => {
            authority.to_owned()
        }
        // bare host — apply default port for the scheme
        _ => {
            let default_port = if url.starts_with("https") { 443 } else { 80 };
            format!("{authority}:{default_port}")
        }
    })
}

pub fn is_retryable_http_status(code: u16) -> bool {
    matches!(code, 408 | 429 | 500 | 502 | 503 | 504 | 529)
}

/// Detect deterministic billing / plan-quota exhaustion errors wrapped inside HTTP 400/429/500
/// (e.g. proxy error `2056: 已达到 Token Plan 用量上限` or router `upstream stopped after quota exhaustion`)
/// that will never recover within a few-second retry backoff and should fail fast / fail over immediately.
pub fn is_non_retryable_quota_exhausted(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("token plan")
        || lower.contains("用量上限")
        || lower.contains("请升级")
        || lower.contains("购买积分")
        || lower.contains("insufficient_quota")
        || lower.contains("quota exhaustion")
        || lower.contains("quota_exhausted")
        || lower.contains("quota exhausted")
        || lower.contains("quota exceeded")
        || lower.contains("subscription_sharing_usage_limit_exceeded")
        || lower.contains("insufficient balance")
        || lower.contains("out of credits")
        || lower.contains("billing_not_active")
        || lower.contains("check your plan and billing")
        || (lower.contains("(2056)") && lower.contains("server_error"))
}

/// Classify whether a non-2xx HTTP response (including transient burst-concurrency /
/// quota / overload messages wrapped inside HTTP 400) should be retried with backoff.
pub fn is_retryable_http_body(code: u16, body: &str) -> bool {
    if is_non_retryable_quota_exhausted(body) {
        return false;
    }
    if is_retryable_http_status(code) {
        return true;
    }
    if code != 400 {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    if [
        "invalid_request",
        "context_length_exceeded",
        "maximum context length",
        "invalid_api_key",
        "authentication_error",
        "model_not_found",
        "unsupported_parameter",
        "invalid_type",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return false;
    }
    lower.contains("instant inference")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("too many requests")
        || lower.contains("temporarily overloaded")
        || lower.contains("server overloaded")
        || lower.contains("service unavailable")
        || lower.contains("high demand")
        || lower.contains("try again later")
        || (lower.contains("capacity")
            && (lower.contains("exceeded")
                || lower.contains("temporarily")
                || lower.contains("limit")))
        || (lower.contains("concurrent")
            && (lower.contains("limit") || lower.contains("quota") || lower.contains("requests")))
}

pub fn parse_retry_after_secs(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

pub fn retry_backoff_delay(
    attempt: usize,
    base: Duration,
    retry_after_secs: Option<u64>,
) -> Duration {
    if let Some(secs) = retry_after_secs {
        return Duration::from_secs(secs.min(30));
    }
    let mult = 1u32.checked_shl(attempt.min(5) as u32).unwrap_or(32);
    let max_delay = Duration::from_secs(MAX_RETRY_BACKOFF_SECS);
    base.saturating_mul(mult).min(max_delay)
}

/// Compute exponential backoff delay with optional bounded per-window jitter so
/// parallel sibling sessions desynchronize retries on burst quota errors.
pub fn retry_backoff_delay_with_jitter(
    attempt: usize,
    base: Duration,
    retry_after_secs: Option<u64>,
    jitter_ms: u64,
) -> Duration {
    if retry_after_secs.is_some() {
        return retry_backoff_delay(attempt, base, retry_after_secs);
    }
    let base_delay = retry_backoff_delay(attempt, base, None);
    let max_delay = Duration::from_secs(MAX_RETRY_BACKOFF_SECS);
    base_delay
        .saturating_add(Duration::from_millis(jitter_ms.min(1000)))
        .min(max_delay)
}

pub async fn sleep_with_cancel(
    delay: Duration,
    cancel: Option<&mut watch::Receiver<bool>>,
) -> Result<(), LlmError> {
    if delay.is_zero() {
        return if is_cancelled(cancel.as_deref()) {
            Err(LlmError::Cancelled)
        } else {
            Ok(())
        };
    }
    match cancel {
        Some(rx) => {
            tokio::select! {
                biased;
                () = wait_cancel(rx) => Err(LlmError::Cancelled),
                () = tokio::time::sleep(delay) => Ok(()),
            }
        }
        None => {
            tokio::time::sleep(delay).await;
            Ok(())
        }
    }
}

/// Send once, retrying once on a fresh connection when a pooled keepalive socket
/// fails in transit.
pub async fn send_retrying(
    builder: reqwest::RequestBuilder,
) -> Result<reqwest::Response, reqwest::Error> {
    let retry = builder.try_clone();
    match builder.send().await {
        Ok(response) => Ok(response),
        Err(error) if transport_retryable(&error) => match retry {
            Some(retry) => retry.send().await,
            None => Err(error),
        },
        Err(error) => Err(error),
    }
}

/// Wait for HTTP response headers with cancellable exponential backoff retries across
/// transient transport failures (`connect` / `timeout` / stalled headers) and retryable
/// upstream HTTP statuses (`408`/`429`/`5xx`/`529`).
pub async fn send_for_stream(
    builder: reqwest::RequestBuilder,
    cancel: Option<&mut watch::Receiver<bool>>,
) -> Result<reqwest::Response, LlmError> {
    let header_timeout = stream_stall_timeout().min(HEADER_TIMEOUT);
    send_for_stream_with_timeouts(
        builder,
        cancel,
        llm_max_retries(),
        Duration::from_secs(1),
        header_timeout,
        MAX_HEADER_STALL_RETRIES,
    )
    .await
}

pub async fn send_for_stream_with_retry(
    builder: reqwest::RequestBuilder,
    cancel: Option<&mut watch::Receiver<bool>>,
    max_retries: usize,
    base_backoff: Duration,
) -> Result<reqwest::Response, LlmError> {
    send_for_stream_with_timeouts(
        builder,
        cancel,
        max_retries,
        base_backoff,
        STALL_TIMEOUT,
        max_retries,
    )
    .await
}

pub async fn send_for_stream_with_timeouts(
    mut builder: reqwest::RequestBuilder,
    mut cancel: Option<&mut watch::Receiver<bool>>,
    max_retries: usize,
    base_backoff: Duration,
    header_timeout: Duration,
    max_header_stall_retries: usize,
) -> Result<reqwest::Response, LlmError> {
    let mut header_stalls = 0usize;
    for attempt in 0..=max_retries {
        if is_cancelled(cancel.as_deref()) {
            return Err(LlmError::Cancelled);
        }
        let next_builder = if attempt < max_retries {
            builder.try_clone()
        } else {
            None
        };

        let fut = tokio::time::timeout(header_timeout, builder.send());
        let result = match cancel.as_deref_mut() {
            Some(rx) => {
                tokio::select! {
                    biased;
                    () = wait_cancel(rx) => return Err(LlmError::Cancelled),
                    res = fut => res,
                }
            }
            None => fut.await,
        };

        match result {
            Ok(Ok(response)) => {
                let code = response.status().as_u16();
                // Inspect HTTP 429 bodies before retrying: deterministic quota/billing
                // exhaustion (e.g. `upstream stopped after quota exhaustion`) will never
                // recover within a retry backoff and must fail fast so caller can fail over
                // immediately instead of burning ~63s of blind backoff.
                if code == 429 {
                    let retry_after = parse_retry_after_secs(response.headers());
                    let body_text = response.text().await.unwrap_or_default();
                    let snippet: String = body_text.chars().take(2048).collect();
                    if is_non_retryable_quota_exhausted(&snippet) {
                        tracing::warn!(
                            http_status = 429,
                            error = %snippet,
                            "LLM upstream returned deterministic quota exhaustion (HTTP 429); skipping backoff to fail over immediately"
                        );
                        return Err(LlmError::UpstreamHttp(429, snippet));
                    }
                    if let Some(retry_req) = next_builder {
                        let jitter_ms = (std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.subsec_millis() as u64)
                            .unwrap_or(0)
                            % 350)
                            + 50;
                        let delay = retry_backoff_delay_with_jitter(
                            attempt,
                            base_backoff,
                            retry_after,
                            jitter_ms,
                        );
                        tracing::warn!(
                            http_status = 429,
                            attempt = attempt + 1,
                            max_retries,
                            backoff_ms = delay.as_millis() as u64,
                            "LLM upstream returned retryable HTTP 429; backing off before retry"
                        );
                        sleep_with_cancel(delay, cancel.as_deref_mut()).await?;
                        builder = retry_req;
                        continue;
                    }
                    return Err(LlmError::UpstreamHttp(429, snippet));
                }
                // Do not blindly drop HTTP 500 bodies before caller inspection: upstream proxies
                // often wrap deterministic billing/plan-quota exhaustion (e.g. code 2056) in 500,
                // and callers handle bounded body-aware retries for 500.
                // Also inspect 502/503 bodies for deterministic quota exhaustion so we fail over
                // immediately instead of burning retry backoffs.
                if matches!(code, 502 | 503) {
                    let retry_after = parse_retry_after_secs(response.headers());
                    let body_text = response.text().await.unwrap_or_default();
                    let snippet: String = body_text.chars().take(2048).collect();
                    if is_non_retryable_quota_exhausted(&snippet) {
                        tracing::warn!(
                            http_status = code,
                            error = %snippet,
                            "LLM upstream returned deterministic quota exhaustion in 502/503; failing over immediately"
                        );
                        return Err(LlmError::UpstreamHttp(code, snippet));
                    }
                    if let Some(retry_req) = next_builder {
                        let jitter_ms = (std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.subsec_millis() as u64)
                            .unwrap_or(0)
                            % 350)
                            + 50;
                        let delay = retry_backoff_delay_with_jitter(
                            attempt,
                            base_backoff,
                            retry_after,
                            jitter_ms,
                        );
                        tracing::warn!(
                            http_status = code,
                            attempt = attempt + 1,
                            max_retries,
                            backoff_ms = delay.as_millis() as u64,
                            "LLM upstream returned retryable HTTP status; backing off before retry"
                        );
                        sleep_with_cancel(delay, cancel.as_deref_mut()).await?;
                        builder = retry_req;
                        continue;
                    }
                    return Err(LlmError::UpstreamHttp(code, snippet));
                }
                if is_retryable_http_status(code) && code != 500 {
                    if let Some(retry_req) = next_builder {
                        let retry_after = parse_retry_after_secs(response.headers());
                        let jitter_ms = (std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.subsec_millis() as u64)
                            .unwrap_or(0)
                            % 350)
                            + 50;
                        let delay = retry_backoff_delay_with_jitter(
                            attempt,
                            base_backoff,
                            retry_after,
                            jitter_ms,
                        );
                        tracing::warn!(
                            http_status = code,
                            attempt = attempt + 1,
                            max_retries,
                            backoff_ms = delay.as_millis() as u64,
                            "LLM upstream returned retryable HTTP status; backing off before retry"
                        );
                        drop(response);
                        sleep_with_cancel(delay, cancel.as_deref_mut()).await?;
                        builder = retry_req;
                        continue;
                    }
                }
                return Ok(response);
            }
            Ok(Err(error)) => {
                if transport_retryable(&error) {
                    if let Some(retry_req) = next_builder {
                        let delay = retry_backoff_delay(attempt, base_backoff, None);
                        tracing::warn!(
                            error = %transport_message(&error),
                            attempt = attempt + 1,
                            max_retries,
                            backoff_ms = delay.as_millis() as u64,
                            "LLM transport error before stream; backing off before retry"
                        );
                        sleep_with_cancel(delay, cancel.as_deref_mut()).await?;
                        builder = retry_req;
                        continue;
                    }
                }
                return Err(LlmError::StreamError(transport_message(&error)));
            }
            Err(_) => {
                if header_stalls < max_header_stall_retries {
                    if let Some(retry_req) = next_builder {
                        header_stalls += 1;
                        let delay = retry_backoff_delay(attempt, base_backoff, None);
                        tracing::warn!(
                            attempt = attempt + 1,
                            header_stalls,
                            max_header_stall_retries,
                            max_retries,
                            backoff_ms = delay.as_millis() as u64,
                            "LLM response headers stalled; backing off before retry"
                        );
                        sleep_with_cancel(delay, cancel.as_deref_mut()).await?;
                        builder = retry_req;
                        continue;
                    }
                }
                return Err(LlmError::StreamError("response headers stalled".into()));
            }
        }
    }

    Err(LlmError::StreamError(
        "exhausted LLM transport retries".into(),
    ))
}

/// Total model-stream budget from `ASTMORA_NEXT_LLM_TIMEOUT_SECONDS` (fallback `ASTMORA_LLM_TIMEOUT_SECONDS`).
pub fn llm_timeout() -> Duration {
    let raw = std::env::var("ASTMORA_NEXT_LLM_TIMEOUT_SECONDS")
        .or_else(|_| std::env::var("ASTMORA_LLM_TIMEOUT_SECONDS"))
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok());
    clamp_llm_timeout(raw)
}

pub fn clamp_llm_timeout(raw: Option<u64>) -> Duration {
    Duration::from_secs(raw.unwrap_or(DEFAULT_LLM_TIMEOUT_SECS).clamp(30, 3600))
}

pub fn chunk_wait(started: Instant, budget: Duration) -> Result<Duration, LlmError> {
    chunk_wait_with_stall(started, budget, STALL_TIMEOUT)
}

pub fn chunk_wait_with_stall(
    started: Instant,
    budget: Duration,
    stall: Duration,
) -> Result<Duration, LlmError> {
    chunk_wait_at_with_stall(started.elapsed(), budget, stall)
}

pub fn chunk_wait_at(elapsed: Duration, budget: Duration) -> Result<Duration, LlmError> {
    chunk_wait_at_with_stall(elapsed, budget, STALL_TIMEOUT)
}

pub fn chunk_wait_at_with_stall(
    elapsed: Duration,
    budget: Duration,
    stall: Duration,
) -> Result<Duration, LlmError> {
    if elapsed >= budget {
        return Err(LlmError::StreamError(format!(
            "model stream exceeded {}s",
            budget.as_secs()
        )));
    }
    Ok(budget.saturating_sub(elapsed).min(stall))
}

pub fn stream_timeout_message(wait: Duration, elapsed: Duration, budget: Duration) -> String {
    stream_timeout_message_with_stall(wait, elapsed, budget, STALL_TIMEOUT)
}

pub fn stream_timeout_message_with_stall(
    wait: Duration,
    elapsed: Duration,
    budget: Duration,
    stall: Duration,
) -> String {
    if wait < stall || elapsed >= budget {
        format!("model stream exceeded {}s", budget.as_secs())
    } else {
        "stream stalled".to_owned()
    }
}

pub fn is_cancelled(cancel: Option<&watch::Receiver<bool>>) -> bool {
    cancel.is_some_and(|rx| *rx.borrow())
}

pub async fn wait_cancel(cancel: &mut watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::is_network_connect_text;

    #[test]
    fn stream_budget_clamps_and_reports_timeout_reason() {
        assert_eq!(clamp_llm_timeout(None), Duration::from_secs(600));
        assert_eq!(clamp_llm_timeout(Some(1)), Duration::from_secs(30));
        assert_eq!(clamp_llm_timeout(Some(99_999)), Duration::from_secs(3600));
        assert_eq!(
            chunk_wait_at(Duration::from_secs(10), Duration::from_secs(600)).unwrap(),
            STALL_TIMEOUT
        );
        assert_eq!(
            chunk_wait_at(Duration::from_secs(590), Duration::from_secs(600)).unwrap(),
            Duration::from_secs(10)
        );
        assert!(chunk_wait_at(Duration::from_secs(600), Duration::from_secs(600)).is_err());
        assert_eq!(
            stream_timeout_message(
                Duration::from_secs(10),
                Duration::from_secs(590),
                Duration::from_secs(600)
            ),
            "model stream exceeded 600s"
        );
        assert_eq!(
            stream_timeout_message(
                STALL_TIMEOUT,
                Duration::from_secs(10),
                Duration::from_secs(600)
            ),
            "stream stalled"
        );
    }

    #[tokio::test]
    async fn send_for_stream_honors_pre_cancelled_signal() {
        let client = streaming_http_client().unwrap();
        let req = client.get("http://127.0.0.1:1/");
        let (_tx, mut rx) = watch::channel(true);
        let err = send_for_stream(req, Some(&mut rx)).await.unwrap_err();
        assert!(matches!(err, LlmError::Cancelled));
    }

    #[tokio::test]
    async fn send_for_stream_retries_transient_503_and_429_and_cancels_during_backoff() {
        use axum::{http::StatusCode, response::Response, routing::post, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let app = Router::new().route(
            "/flaky",
            post(move || {
                let h = hits_clone.clone();
                async move {
                    match h.fetch_add(1, Ordering::SeqCst) {
                        0 => Response::builder()
                            .status(StatusCode::SERVICE_UNAVAILABLE)
                            .body(axum::body::Body::from("busy"))
                            .unwrap(),
                        1 => Response::builder()
                            .status(StatusCode::TOO_MANY_REQUESTS)
                            .header("retry-after", "0")
                            .body(axum::body::Body::from("rate limited"))
                            .unwrap(),
                        _ => Response::builder()
                            .status(StatusCode::OK)
                            .body(axum::body::Body::from("recovered"))
                            .unwrap(),
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = streaming_http_client().unwrap();
        let resp = send_for_stream_with_retry(
            client.post(format!("http://{addr}/flaky")).body("{}"),
            None,
            3,
            Duration::from_millis(15),
        )
        .await
        .expect("should recover on 3rd attempt");
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.text().await.unwrap(), "recovered");
        assert_eq!(hits.load(Ordering::SeqCst), 3);

        // Verify cancellation aborts immediately during retry backoff sleep.
        let (tx, mut rx) = watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = tx.send(true);
        });
        let started = Instant::now();
        let err = sleep_with_cancel(Duration::from_secs(10), Some(&mut rx))
            .await
            .unwrap_err();
        assert!(matches!(err, LlmError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(1));

        server.abort();
    }

    #[test]
    fn is_retryable_http_body_classifies_transient_quota_400_without_retrying_bad_requests() {
        assert!(is_retryable_http_body(429, ""));
        assert!(is_retryable_http_body(503, "unavailable"));
        assert!(is_retryable_http_body(
            400,
            r#"{"error":{"message":"Provider API error: Insufficient quota available for instant inference."}}"#
        ));
        assert!(is_retryable_http_body(
            400,
            "Too many requests, rate limit reached, try again later"
        ));
        assert!(is_retryable_http_body(
            400,
            "concurrent requests limit exceeded"
        ));

        // Deterministic client/auth/billing errors must NOT be retried.
        assert!(!is_retryable_http_body(
            400,
            r#"{"error":{"type":"invalid_request_error","message":"context_length_exceeded"}}"#
        ));
        assert!(!is_retryable_http_body(
            400,
            "You exceeded your current quota, please check your plan and billing details."
        ));
        assert!(!is_retryable_http_body(401, "invalid_api_key"));
        // Deterministic Token Plan / billing quota exhaustion wrapped in HTTP 500 must fail fast.
        assert!(!is_retryable_http_body(
            500,
            r#"{"error":{"message":"已达到 Token Plan 用量上限：请升级 Token Plan 套餐或购买积分补充用量。 (2056)","code":"server_error"}}"#
        ));
        assert!(is_retryable_http_body(500, "Internal Server Error"));
    }

    #[test]
    fn probe_target_extracts_authority_from_gateway_urls() {
        // host:port preserved
        assert_eq!(
            probe_target("http://192.168.31.216:8317/v1/responses").unwrap(),
            "192.168.31.216:8317"
        );
        // bare host gets scheme default port
        assert_eq!(probe_target("http://10.0.0.5/md").unwrap(), "10.0.0.5:80");
        assert_eq!(
            probe_target("https://api.example.com").unwrap(),
            "api.example.com:443"
        );
        // https with explicit port preserved
        assert_eq!(
            probe_target("https://api.example.com:8443/v1").unwrap(),
            "api.example.com:8443"
        );
        // no authority rejected
        assert!(probe_target("http://").is_err());
    }

    #[tokio::test]
    async fn probe_gateway_reachable_fails_fast_on_unroutable_host() {
        // 203.0.113.0/24 (TEST-NET-3, RFC 5737) is guaranteed unroutable —
        // deterministic stand-in for the 2026-12-08 incident host. The
        // pre-probe must classify it as Unreachable (network-class) within
        // the 2s budget — far under the 240s Triad step timeout.
        let started = Instant::now();
        let err = probe_gateway_reachable("http://203.0.113.7:8317/v1/responses")
            .await
            .expect_err("unroutable host must be unreachable");
        assert!(matches!(err, LlmError::Unreachable(_)));
        assert!(err.is_network_class());
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "probe must fail within budget, took {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn probe_gateway_reachable_succeeds_against_local_listener() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://{addr}/v1/responses");
        probe_gateway_reachable(&url)
            .await
            .expect("live local listener must probe reachable");
        // After the listener closes, connect must fail as Unreachable
        // (connection refused is network-class). TIME_WAIT sockets make the
        // immediate reconnect nondeterministic, so retry a bounded number of
        // times before giving up on the assertion.
        drop(listener);
        let mut saw_refused = false;
        for _ in 0..10 {
            if probe_gateway_reachable(&url).await.is_err() {
                saw_refused = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            saw_refused,
            "closed port must eventually report Unreachable"
        );
    }

    #[test]
    fn sync_probe_matches_async_classification() {
        let err = probe_gateway_reachable_sync("http://203.0.113.7:8317")
            .expect_err("unroutable host must be unreachable");
        assert!(matches!(err, LlmError::Unreachable(_)));
        assert!(err.is_network_class());
    }

    #[test]
    fn is_network_connect_text_recognizes_connect_phase_signatures() {
        // Exact reqwest/hyper signatures observed in production
        // llm_call_logs on 2026-12-07/08.
        let prod_msg = "stream stalled or failed: error sending request for url (http://192.168.31.216:8317/v1/responses): client error (Connect): tcp connect error: No route to host (os error 113)";
        assert!(is_network_connect_text(prod_msg));
        assert!(is_network_connect_text(
            "tcp connect error: Connection refused"
        ));
        assert!(is_network_connect_text("connect timeout"));
        // Mid-stream stalls are NOT connect-phase failures.
        assert!(!is_network_connect_text("model stream exceeded 600s"));
        assert!(!is_network_connect_text("stream stalled"));
    }

    #[test]
    fn quota_exhausted_recognizes_router_quota_exhaustion_and_blocks_retry() {
        let router_quota = r#"HTTP 429: {"error":{"message":"upstream stopped after quota exhaustion","type":"router_error"}}"#;
        assert!(is_non_retryable_quota_exhausted(router_quota));
        assert!(!is_retryable_http_body(429, router_quota));
        assert!(is_non_retryable_quota_exhausted("quota_exhausted"));
        assert!(is_non_retryable_quota_exhausted("Monthly quota exceeded"));
        // Normal transient 429 rate-limit stays retryable.
        assert!(!is_non_retryable_quota_exhausted("HTTP 429: rate limit exceeded, retry later"));
        assert!(is_retryable_http_body(429, "HTTP 429: rate limit exceeded, retry later"));
    }
}
