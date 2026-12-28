//! 根据上游错误决定是否停用这条凭证。
//! 只读状态码和错误字段，不改写出站请求。

use serde_json::Value;
use std::time::Duration;

/// 封禁或 403 后停用一小时，到点再探测一次。
pub const BAN_HOLD: Duration = Duration::from_secs(60 * 60);
/// 配额停用的最短时间。挡住亚秒级 Retry-After 造成的连续重试。
pub const QUOTA_FLOOR: Duration = Duration::from_secs(60);
/// 配额停用的最长时间。不把上游给的遥远截止时间当成永久停用。
pub const QUOTA_CAP: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldKind {
    Ban,
    Quota,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoldDecision {
    pub kind: HoldKind,
    pub duration: Duration,
}

/// 403、账号封禁、402，以及写明配额耗尽的 429 需要停用。
/// 内容安全拦截和普通限流继续交给调用方。
pub fn classify(status: u16, retry_after: Option<Duration>, body: &[u8]) -> Option<HoldDecision> {
    let text = signal_text(body);
    if is_account_ban(&text) {
        return Some(HoldDecision {
            kind: HoldKind::Ban,
            duration: BAN_HOLD,
        });
    }
    if is_content_policy(&text) {
        return None;
    }
    if status == 403 {
        return Some(HoldDecision {
            kind: HoldKind::Ban,
            duration: BAN_HOLD,
        });
    }
    if status == 402 || (status == 429 && is_quota(&text)) {
        return Some(HoldDecision {
            kind: HoldKind::Quota,
            duration: clamp_quota(retry_after),
        });
    }
    None
}

pub fn parse_retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let seconds: f64 = value.parse().ok()?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Some(Duration::from_secs(seconds.floor() as u64))
}

fn clamp_quota(retry_after: Option<Duration>) -> Duration {
    match retry_after {
        Some(duration) if duration < QUOTA_FLOOR => QUOTA_FLOOR,
        Some(duration) if duration > QUOTA_CAP => QUOTA_CAP,
        Some(duration) => duration,
        None => QUOTA_CAP,
    }
}

fn is_account_ban(text: &str) -> bool {
    const NEEDLES: &[&str] = &[
        "suspended",
        "banned",
        "been disabled",
        "account disabled",
        "consumer_suspended",
        "reported as leaked",
        "deactivated",
    ];
    NEEDLES.iter().any(|needle| text.contains(needle))
}

fn is_content_policy(text: &str) -> bool {
    const NEEDLES: &[&str] = &[
        "safety",
        "harm_category",
        "content policy",
        "content_filter",
        "blocked_reason",
        "prompt was blocked",
        "recitation",
    ];
    NEEDLES.iter().any(|needle| text.contains(needle))
}

fn is_quota(text: &str) -> bool {
    const NEEDLES: &[&str] = &[
        "quota",
        "resource_exhausted",
        "insufficient_quota",
        "insufficient_balance",
        "insufficient balance",
        "exceeded your current",
        "free tier",
        "free_tier",
        "spending limit",
        "余额不足",
        "无可用资源包",
        "欠费",
        "额度不足",
        "额度已用完",
    ];
    NEEDLES.iter().any(|needle| text.contains(needle))
}

/// 只取错误字段，避免用户原文里的词触发停用。
fn signal_text(body: &[u8]) -> String {
    let Ok(parsed) = serde_json::from_slice::<Value>(body) else {
        return raw_text(body);
    };
    let value = parsed
        .as_array()
        .and_then(|items| items.first())
        .unwrap_or(&parsed);
    let mut parts = Vec::new();
    for pointer in [
        "/error/message",
        "/error/status",
        "/error/type",
        "/error/code",
        "/message",
        "/status",
        "/type",
    ] {
        match value.pointer(pointer) {
            Some(Value::String(text)) => parts.push(text.clone()),
            Some(Value::Number(code)) => parts.push(code.to_string()),
            _ => {}
        }
    }
    if parts.is_empty() {
        return raw_text(body);
    }
    parts.join(" ").to_ascii_lowercase()
}

fn raw_text(body: &[u8]) -> String {
    let end = body.len().min(4096);
    String::from_utf8_lossy(&body[..end]).to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::{classify, parse_retry_after, HoldKind, BAN_HOLD, QUOTA_CAP, QUOTA_FLOOR};
    use std::time::Duration;

    fn kind(status: u16, retry_after: Option<Duration>, body: &str) -> Option<HoldKind> {
        classify(status, retry_after, body.as_bytes()).map(|decision| decision.kind)
    }

    #[test]
    fn zhipu_429_insufficient_balance_holds_as_quota() {
        let body = r#"{"type":"error","error":{"type":"rate_limit_error","code":"1113","message":"[1113] 余额不足或无可用资源包,请充值。"}}"#;
        assert_eq!(kind(429, None, body), Some(HoldKind::Quota));
    }

    #[test]
    fn gemini_permission_denied_stops_the_credential() {
        let body = r#"{"error":{"code":403,"message":"The caller does not have permission","status":"PERMISSION_DENIED"}}"#;
        let decision = classify(403, None, body.as_bytes()).unwrap();
        assert_eq!(decision.kind, HoldKind::Ban);
        assert_eq!(decision.duration, BAN_HOLD);
    }

    #[test]
    fn empty_403_stops_without_reading_a_phrase() {
        assert_eq!(kind(403, None, ""), Some(HoldKind::Ban));
    }

    #[test]
    fn leaked_key_and_suspension_stop_even_below_403() {
        assert_eq!(
            kind(
                400,
                None,
                r#"{"error":{"message":"Your API key was reported as leaked"}}"#
            ),
            Some(HoldKind::Ban)
        );
        assert_eq!(
            kind(
                401,
                None,
                r#"{"error":{"message":"Consumer google has been suspended"}}"#
            ),
            Some(HoldKind::Ban)
        );
    }

    #[test]
    fn safety_block_stays_a_normal_response() {
        let body = r#"{"error":{"code":403,"message":"The prompt was blocked by safety filters","status":"INVALID_ARGUMENT"}}"#;
        assert_eq!(kind(403, None, body), None);
    }

    #[test]
    fn suspension_wins_when_the_message_also_mentions_safety() {
        let body = r#"{"error":{"message":"Your account was suspended for safety violations"}}"#;
        assert_eq!(
            kind(403, Some(Duration::from_secs(1)), body),
            Some(HoldKind::Ban)
        );
        assert_eq!(
            classify(403, Some(Duration::from_secs(1)), body.as_bytes())
                .unwrap()
                .duration,
            BAN_HOLD
        );
    }

    #[test]
    fn prompt_text_inside_the_request_does_not_count() {
        let body = r#"{"error":{"message":"invalid argument"},"request":{"text":"this account was banned"}}"#;
        assert_eq!(kind(400, None, body), None);
    }

    #[test]
    fn quota_exhaustion_uses_retry_after_inside_the_window() {
        let body = r#"{"error":{"code":429,"message":"You exceeded your current quota, please check your plan and billing details.","status":"RESOURCE_EXHAUSTED"}}"#;
        let decision = classify(429, Some(Duration::from_secs(120)), body.as_bytes()).unwrap();
        assert_eq!(decision.kind, HoldKind::Quota);
        assert_eq!(decision.duration, Duration::from_secs(120));
    }

    #[test]
    fn quota_retry_after_is_clamped() {
        let body = r#"{"error":{"message":"insufficient_quota"}}"#;
        assert_eq!(
            classify(429, Some(Duration::from_secs(0)), body.as_bytes())
                .unwrap()
                .duration,
            QUOTA_FLOOR
        );
        assert_eq!(
            classify(429, parse_retry_after("0.2"), body.as_bytes())
                .unwrap()
                .duration,
            QUOTA_FLOOR
        );
        assert_eq!(
            classify(429, Some(Duration::from_secs(86_400)), body.as_bytes())
                .unwrap()
                .duration,
            QUOTA_CAP
        );
        assert_eq!(
            classify(
                402,
                None,
                r#"{"error":{"message":"spending limit reached"}}"#.as_bytes()
            )
            .unwrap()
            .duration,
            QUOTA_CAP
        );
    }

    #[test]
    fn plain_rate_limit_is_not_quota_exhaustion() {
        assert_eq!(
            kind(
                429,
                Some(Duration::from_secs(1)),
                r#"{"error":{"message":"Rate limit exceeded"}}"#
            ),
            None
        );
        assert_eq!(kind(429, None, ""), None);
        assert_eq!(
            kind(400, None, r#"{"error":{"message":"model not found"}}"#),
            None
        );
        assert_eq!(
            kind(401, None, r#"{"error":{"message":"invalid api key"}}"#),
            None
        );
    }
}
