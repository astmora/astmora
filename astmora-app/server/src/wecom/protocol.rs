//! WeCom AI Bot WebSocket long-connection frame protocol.
//!
//! Aligned with official `@wecom/aibot-node-sdk` (`wss://openws.work.weixin.qq.com`).

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const DEFAULT_WECOM_WS_URL: &str = "wss://openws.work.weixin.qq.com";
pub const CMD_SUBSCRIBE: &str = "aibot_subscribe";
pub const CMD_PING: &str = "ping";
pub const CMD_RESPOND_MSG: &str = "aibot_respond_msg";
pub const CMD_RESPOND_WELCOME: &str = "aibot_respond_welcome_msg";
pub const CMD_SEND_MSG: &str = "aibot_send_msg";
pub const CMD_MSG_CALLBACK: &str = "aibot_msg_callback";
pub const CMD_EVENT_CALLBACK: &str = "aibot_event_callback";

/// WeCom stream content hard limit is 20,480 UTF-8 bytes; cap safely below it.
pub const MAX_STREAM_CONTENT_BYTES: usize = 20_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WsHeaders {
    #[serde(default)]
    pub req_id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WsFrame {
    #[serde(default)]
    pub cmd: Option<String>,
    #[serde(default)]
    pub headers: WsHeaders,
    #[serde(default)]
    pub body: Option<Value>,
    #[serde(default)]
    pub errcode: Option<i64>,
    #[serde(default)]
    pub errmsg: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncomingWeComMessage {
    pub msgid: String,
    pub aibotid: String,
    pub chatid: Option<String>,
    pub chattype: String,
    pub userid: String,
    pub msgtype: String,
    pub text: String,
    pub quote_text: Option<String>,
}

impl IncomingWeComMessage {
    pub fn chat_key(&self) -> String {
        if self.chattype == "group" {
            if let Some(ref cid) = self.chatid {
                if !cid.trim().is_empty() {
                    return format!("group:{}", cid.trim());
                }
            }
        }
        format!("user:{}", self.userid.trim())
    }

    pub fn reply_target_chatid(&self) -> &str {
        if self.chattype == "group" {
            if let Some(ref cid) = self.chatid {
                if !cid.trim().is_empty() {
                    return cid.trim();
                }
            }
        }
        self.userid.trim()
    }

    /// Combine quote context (if any) with the normalized user message text.
    pub fn combined_prompt(&self) -> String {
        match (&self.quote_text, self.text.trim()) {
            (Some(q), body) if !q.trim().is_empty() && !body.is_empty() => {
                format!("> 引用消息: {}\n\n{}", q.trim(), body)
            }
            (Some(q), _) if !q.trim().is_empty() => q.trim().to_owned(),
            (_, body) => body.to_owned(),
        }
    }
}

pub fn generate_req_id(prefix: &str) -> String {
    let ts_ms = Utc::now().timestamp_millis();
    let uuid = uuid::Uuid::new_v4().simple().to_string();
    format!("{prefix}_{ts_ms}_{}", &uuid[..8])
}

/// Remove ASCII control bytes disallowed by JSON except `\t` (0x09) and `\n` (0x0A),
/// matching the official `@wecom/aibot-node-sdk` parser sanitization.
pub fn sanitize_json_frame(raw: &str) -> String {
    raw.chars()
        .filter(|&ch| {
            let code = ch as u32;
            !((code <= 0x08) || (0x0B..=0x0D).contains(&code) || (0x0E..=0x1F).contains(&code))
        })
        .collect()
}

/// Truncate UTF-8 text so its byte length never exceeds `max_bytes`.
pub fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    const SUFFIX: &str = "\n...(内容过长已截断)";
    if max_bytes <= SUFFIX.len() {
        let mut end = max_bytes;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        return s[..end].to_owned();
    }
    let limit = max_bytes - SUFFIX.len();
    let mut end = limit;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{SUFFIX}", &s[..end])
}

pub fn build_subscribe_frame(req_id: &str, bot_id: &str, secret: &str) -> Value {
    json!({
        "cmd": CMD_SUBSCRIBE,
        "headers": { "req_id": req_id },
        "body": {
            "bot_id": bot_id,
            "secret": secret,
        }
    })
}

pub fn build_ping_frame(req_id: &str) -> Value {
    json!({
        "cmd": CMD_PING,
        "headers": { "req_id": req_id }
    })
}

pub fn build_stream_reply_frame(
    req_id: &str,
    stream_id: &str,
    content: &str,
    finish: bool,
) -> Value {
    let safe_content = truncate_utf8_bytes(content, MAX_STREAM_CONTENT_BYTES);
    json!({
        "cmd": CMD_RESPOND_MSG,
        "headers": { "req_id": req_id },
        "body": {
            "msgtype": "stream",
            "stream": {
                "id": stream_id,
                "finish": finish,
                "content": safe_content,
            }
        }
    })
}

pub fn build_welcome_reply_frame(req_id: &str, content: &str) -> Value {
    let safe_content = truncate_utf8_bytes(content, MAX_STREAM_CONTENT_BYTES);
    json!({
        "cmd": CMD_RESPOND_WELCOME,
        "headers": { "req_id": req_id },
        "body": {
            "msgtype": "text",
            "text": {
                "content": safe_content,
            }
        }
    })
}

pub fn build_send_markdown_frame(req_id: &str, chatid: &str, content: &str) -> Value {
    let safe_content = truncate_utf8_bytes(content, MAX_STREAM_CONTENT_BYTES);
    json!({
        "cmd": CMD_SEND_MSG,
        "headers": { "req_id": req_id },
        "body": {
            "chatid": chatid,
            "msgtype": "markdown",
            "markdown": {
                "content": safe_content,
            }
        }
    })
}

fn is_wecom_sep(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{2005}'
}

/// Strip leading `@BotName ` mentions commonly present in group chat callbacks.
pub fn strip_leading_mentions(raw: &str) -> String {
    let mut s = raw.trim_start_matches(is_wecom_sep);
    while s.starts_with('@') {
        let rest = &s[1..];
        if let Some(pos) = rest.find(is_wecom_sep) {
            s = rest[pos..].trim_start_matches(is_wecom_sep);
        } else {
            return String::new();
        }
    }
    s.trim().to_owned()
}

fn extract_mixed_text(mixed: &Value) -> String {
    let Some(items) = mixed.get("msg_item").and_then(Value::as_array) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in items {
        let kind = item.get("msgtype").and_then(Value::as_str).unwrap_or("");
        match kind {
            "text" => {
                if let Some(t) = item
                    .get("text")
                    .and_then(|v| v.get("content"))
                    .and_then(Value::as_str)
                {
                    let trimmed = t.trim();
                    if !trimmed.is_empty() {
                        parts.push(trimmed.to_owned());
                    }
                }
            }
            "image" => parts.push("[图片]".to_owned()),
            _ => {}
        }
    }
    parts.join("\n")
}

fn extract_quote_text(quote: &Value) -> Option<String> {
    let kind = quote.get("msgtype").and_then(Value::as_str).unwrap_or("");
    let raw = match kind {
        "text" => quote
            .get("text")
            .and_then(|v| v.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned(),
        "voice" => quote
            .get("voice")
            .and_then(|v| v.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned(),
        "mixed" => quote
            .get("mixed")
            .map(extract_mixed_text)
            .unwrap_or_default(),
        "image" => "[引用图片]".to_owned(),
        "file" => "[引用文件]".to_owned(),
        _ => String::new(),
    };
    if raw.is_empty() {
        None
    } else {
        Some(raw)
    }
}

pub fn parse_incoming_message(body: &Value) -> Option<IncomingWeComMessage> {
    let msgid = body
        .get("msgid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let userid = body
        .get("from")
        .and_then(|v| v.get("userid"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let aibotid = body
        .get("aibotid")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let chattype = body
        .get("chattype")
        .and_then(Value::as_str)
        .unwrap_or("single")
        .trim()
        .to_ascii_lowercase();
    let chatid = body
        .get("chatid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let msgtype = body
        .get("msgtype")
        .and_then(Value::as_str)
        .unwrap_or("text")
        .trim()
        .to_ascii_lowercase();

    let raw_text = match msgtype.as_str() {
        "text" => body
            .get("text")
            .and_then(|v| v.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        "voice" => body
            .get("voice")
            .and_then(|v| v.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        "mixed" => body
            .get("mixed")
            .map(extract_mixed_text)
            .unwrap_or_default(),
        "image" => "[用户发送了一张图片]".to_owned(),
        "file" => "[用户发送了一个文件]".to_owned(),
        "video" => "[用户发送了一段视频]".to_owned(),
        other => format!("[暂不支持的企微消息类型: {other}]"),
    };

    let text = if chattype == "group" {
        strip_leading_mentions(&raw_text)
    } else {
        raw_text.trim().to_owned()
    };
    let quote_text = body.get("quote").and_then(extract_quote_text);

    Some(IncomingWeComMessage {
        msgid,
        aibotid,
        chatid,
        chattype,
        userid,
        msgtype,
        text,
        quote_text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_disallowed_control_chars_only() {
        let raw = "{\"text\":\"hello\x00\x0B\x0C\x0D\n\tworld\"}";
        let cleaned = sanitize_json_frame(raw);
        assert_eq!(cleaned, "{\"text\":\"hello\n\tworld\"}");
    }

    #[test]
    fn truncate_utf8_respects_char_boundaries_and_limit() {
        let input = "你好世界".repeat(3000);
        let truncated = truncate_utf8_bytes(&input, MAX_STREAM_CONTENT_BYTES);
        assert!(truncated.len() <= MAX_STREAM_CONTENT_BYTES);
        assert!(truncated.ends_with("...(内容过长已截断)"));
    }

    #[test]
    fn frame_builders_match_sdk_contract() {
        let sub = build_subscribe_frame("aibot_subscribe_1_abcd", "bot123", "sec456");
        assert_eq!(sub["cmd"], "aibot_subscribe");
        assert_eq!(sub["headers"]["req_id"], "aibot_subscribe_1_abcd");
        assert_eq!(sub["body"]["bot_id"], "bot123");
        assert_eq!(sub["body"]["secret"], "sec456");

        let ping = build_ping_frame("ping_1_abcd");
        assert_eq!(ping["cmd"], "ping");
        assert!(ping.get("body").is_none());

        let reply = build_stream_reply_frame("req_cb_1", "stream_1", "hello", true);
        assert_eq!(reply["cmd"], "aibot_respond_msg");
        assert_eq!(reply["headers"]["req_id"], "req_cb_1");
        assert_eq!(reply["body"]["msgtype"], "stream");
        assert_eq!(reply["body"]["stream"]["id"], "stream_1");
        assert_eq!(reply["body"]["stream"]["finish"], true);
        assert_eq!(reply["body"]["stream"]["content"], "hello");

        let welcome = build_welcome_reply_frame("req_enter_1", "你好！");
        assert_eq!(welcome["cmd"], "aibot_respond_welcome_msg");
        assert_eq!(welcome["body"]["msgtype"], "text");
        assert_eq!(welcome["body"]["text"]["content"], "你好！");

        let send = build_send_markdown_frame("aibot_send_msg_1", "user_1", "**hi**");
        assert_eq!(send["cmd"], "aibot_send_msg");
        assert_eq!(send["body"]["chatid"], "user_1");
        assert_eq!(send["body"]["msgtype"], "markdown");
        assert_eq!(send["body"]["markdown"]["content"], "**hi**");
    }

    #[test]
    fn parse_group_and_quote_messages() {
        let group_body = json!({
            "msgid": "m1",
            "aibotid": "bot1",
            "chatid": "wrGroup1",
            "chattype": "group",
            "from": { "userid": "u1" },
            "msgtype": "text",
            "text": { "content": "@Astmora\u{2005}/agents" },
            "quote": {
                "msgtype": "text",
                "text": { "content": "之前的上下文" }
            }
        });
        let msg = parse_incoming_message(&group_body).unwrap();
        assert_eq!(msg.chat_key(), "group:wrGroup1");
        assert_eq!(msg.reply_target_chatid(), "wrGroup1");
        assert_eq!(msg.text, "/agents");
        assert_eq!(msg.quote_text.as_deref(), Some("之前的上下文"));

        let mixed_body = json!({
            "msgid": "m2",
            "aibotid": "bot1",
            "chattype": "single",
            "from": { "userid": "u2" },
            "msgtype": "mixed",
            "mixed": {
                "msg_item": [
                    { "msgtype": "text", "text": { "content": "看下这张图" } },
                    { "msgtype": "image" }
                ]
            }
        });
        let msg2 = parse_incoming_message(&mixed_body).unwrap();
        assert_eq!(msg2.chat_key(), "user:u2");
        assert_eq!(msg2.text, "看下这张图\n[图片]");
    }
}
