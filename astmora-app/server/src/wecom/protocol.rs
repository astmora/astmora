//! WeCom AI Bot WebSocket long-connection frame protocol.
//!
//! Aligned with official `@wecom/aibot-node-sdk` (`wss://openws.work.weixin.qq.com`),
//! including inbound media (`file` / `image` / `video` / `mixed` / `quote`) and
//! outbound chunked media upload (`aibot_upload_media_init` / `chunk` / `finish`) +
//! `aibot_send_msg` file/image delivery.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const DEFAULT_WECOM_WS_URL: &str = "wss://openws.work.weixin.qq.com";
pub const CMD_SUBSCRIBE: &str = "aibot_subscribe";
pub const CMD_PING: &str = "ping";
pub const CMD_RESPOND_MSG: &str = "aibot_respond_msg";
pub const CMD_RESPOND_WELCOME: &str = "aibot_respond_welcome_msg";
pub const CMD_SEND_MSG: &str = "aibot_send_msg";
pub const CMD_UPLOAD_MEDIA_INIT: &str = "aibot_upload_media_init";
pub const CMD_UPLOAD_MEDIA_CHUNK: &str = "aibot_upload_media_chunk";
pub const CMD_UPLOAD_MEDIA_FINISH: &str = "aibot_upload_media_finish";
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncomingWeComMedia {
    pub kind: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aeskey: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default)]
    pub from_quote: bool,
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
    pub media: Vec<IncomingWeComMedia>,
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

pub fn build_upload_media_init_frame(
    req_id: &str,
    media_type: &str,
    filename: &str,
    total_size: usize,
    total_chunks: usize,
    md5: &str,
) -> Value {
    json!({
        "cmd": CMD_UPLOAD_MEDIA_INIT,
        "headers": { "req_id": req_id },
        "body": {
            "type": media_type,
            "filename": filename,
            "total_size": total_size,
            "total_chunks": total_chunks,
            "md5": md5,
        }
    })
}

pub fn build_upload_media_chunk_frame(
    req_id: &str,
    upload_id: &str,
    chunk_index: usize,
    base64_data: &str,
) -> Value {
    json!({
        "cmd": CMD_UPLOAD_MEDIA_CHUNK,
        "headers": { "req_id": req_id },
        "body": {
            "upload_id": upload_id,
            "chunk_index": chunk_index,
            "base64_data": base64_data,
        }
    })
}

pub fn build_upload_media_finish_frame(req_id: &str, upload_id: &str) -> Value {
    json!({
        "cmd": CMD_UPLOAD_MEDIA_FINISH,
        "headers": { "req_id": req_id },
        "body": {
            "upload_id": upload_id,
        }
    })
}

pub fn build_send_media_frame(
    req_id: &str,
    chatid: &str,
    media_type: &str,
    media_id: &str,
) -> Value {
    let kind = match media_type.trim().to_ascii_lowercase().as_str() {
        "image" => "image",
        "voice" => "voice",
        "video" => "video",
        _ => "file",
    };
    json!({
        "cmd": CMD_SEND_MSG,
        "headers": { "req_id": req_id },
        "body": {
            "chatid": chatid,
            "msgtype": kind,
            kind: {
                "media_id": media_id,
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

fn extract_media_obj(
    parent: &Value,
    field: &str,
    kind: &str,
    from_quote: bool,
) -> Option<IncomingWeComMedia> {
    let obj = parent.get(field)?;
    let url = obj
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let aeskey = obj
        .get("aeskey")
        .or_else(|| obj.get("aes_key"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let filename = obj
        .get("filename")
        .or_else(|| obj.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(IncomingWeComMedia {
        kind: kind.to_owned(),
        url,
        aeskey,
        filename,
        from_quote,
    })
}

fn extract_mixed_parts(mixed: &Value, from_quote: bool, media_out: &mut Vec<IncomingWeComMedia>) -> String {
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
            "image" => {
                if let Some(m) = extract_media_obj(item, "image", "image", from_quote) {
                    media_out.push(m);
                } else {
                    parts.push("[图片]".to_owned());
                }
            }
            "file" => {
                if let Some(m) = extract_media_obj(item, "file", "file", from_quote) {
                    media_out.push(m);
                } else {
                    parts.push("[文件]".to_owned());
                }
            }
            _ => {}
        }
    }
    parts.join("\n")
}

fn extract_quote_parts(quote: &Value, media_out: &mut Vec<IncomingWeComMedia>) -> Option<String> {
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
            .map(|v| extract_mixed_parts(v, true, media_out))
            .unwrap_or_default(),
        "image" => {
            if let Some(m) = extract_media_obj(quote, "image", "image", true) {
                media_out.push(m);
            }
            "[引用图片]".to_owned()
        }
        "file" => {
            if let Some(m) = extract_media_obj(quote, "file", "file", true) {
                let label = m
                    .filename
                    .as_deref()
                    .map(|f| format!("[引用文件: {f}]"))
                    .unwrap_or_else(|| "[引用文件]".to_owned());
                media_out.push(m);
                label
            } else {
                "[引用文件]".to_owned()
            }
        }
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

    let mut media = Vec::new();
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
            .map(|v| extract_mixed_parts(v, false, &mut media))
            .unwrap_or_default(),
        "image" => {
            if let Some(m) = extract_media_obj(body, "image", "image", false) {
                media.push(m);
                String::new()
            } else {
                "[用户发送了一张图片]".to_owned()
            }
        }
        "file" => {
            if let Some(m) = extract_media_obj(body, "file", "file", false) {
                media.push(m);
                String::new()
            } else {
                "[用户发送了一个文件]".to_owned()
            }
        }
        "video" => {
            if let Some(m) = extract_media_obj(body, "video", "video", false) {
                media.push(m);
                String::new()
            } else {
                "[用户发送了一段视频]".to_owned()
            }
        }
        other => format!("[暂不支持的企微消息类型: {other}]"),
    };

    let text = if chattype == "group" {
        strip_leading_mentions(&raw_text)
    } else {
        raw_text.trim().to_owned()
    };
    let quote_text = body.get("quote").and_then(|q| extract_quote_parts(q, &mut media));

    Some(IncomingWeComMessage {
        msgid,
        aibotid,
        chatid,
        chattype,
        userid,
        msgtype,
        text,
        quote_text,
        media,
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
        assert_eq!(reply["body"]["stream"]["finish"], true);

        let init = build_upload_media_init_frame("init_1", "file", "报价单.xlsx", 1024, 1, "abcd");
        assert_eq!(init["cmd"], "aibot_upload_media_init");
        assert_eq!(init["body"]["type"], "file");
        assert_eq!(init["body"]["filename"], "报价单.xlsx");
        assert_eq!(init["body"]["total_size"], 1024);
        assert_eq!(init["body"]["total_chunks"], 1);
        assert_eq!(init["body"]["md5"], "abcd");

        let chunk = build_upload_media_chunk_frame("chunk_1", "up_1", 0, "AA==");
        assert_eq!(chunk["cmd"], "aibot_upload_media_chunk");
        assert_eq!(chunk["body"]["upload_id"], "up_1");
        assert_eq!(chunk["body"]["chunk_index"], 0);
        assert_eq!(chunk["body"]["base64_data"], "AA==");

        let fin = build_upload_media_finish_frame("fin_1", "up_1");
        assert_eq!(fin["cmd"], "aibot_upload_media_finish");
        assert_eq!(fin["body"]["upload_id"], "up_1");

        let send_file = build_send_media_frame("send_1", "wrGroup1", "file", "MEDIA_123");
        assert_eq!(send_file["cmd"], "aibot_send_msg");
        assert_eq!(send_file["body"]["chatid"], "wrGroup1");
        assert_eq!(send_file["body"]["msgtype"], "file");
        assert_eq!(send_file["body"]["file"]["media_id"], "MEDIA_123");

        let send_img = build_send_media_frame("send_2", "user_1", "image", "IMG_456");
        assert_eq!(send_img["body"]["msgtype"], "image");
        assert_eq!(send_img["body"]["image"]["media_id"], "IMG_456");
    }

    #[test]
    fn parse_group_quote_and_file_media_messages() {
        let file_body = json!({
            "msgid": "m_file",
            "aibotid": "bot1",
            "chattype": "single",
            "from": { "userid": "u1" },
            "msgtype": "file",
            "file": {
                "url": "https://cdn.example/enc.bin",
                "aeskey": "AAAA",
                "filename": "康复设备报价单.xlsx"
            }
        });
        let msg = parse_incoming_message(&file_body).unwrap();
        assert_eq!(msg.media.len(), 1);
        assert_eq!(msg.media[0].kind, "file");
        assert_eq!(msg.media[0].url, "https://cdn.example/enc.bin");
        assert_eq!(msg.media[0].aeskey.as_deref(), Some("AAAA"));
        assert_eq!(msg.media[0].filename.as_deref(), Some("康复设备报价单.xlsx"));

        let quote_file_body = json!({
            "msgid": "m_qfile",
            "aibotid": "bot1",
            "chatid": "wrGroup1",
            "chattype": "group",
            "from": { "userid": "u1" },
            "msgtype": "text",
            "text": { "content": "@选品助手 帮我把这份入库" },
            "quote": {
                "msgtype": "file",
                "file": {
                    "url": "https://cdn.example/q.bin",
                    "aeskey": "BBBB",
                    "filename": "价目表.xlsx"
                }
            }
        });
        let msg2 = parse_incoming_message(&quote_file_body).unwrap();
        assert_eq!(msg2.text, "帮我把这份入库");
        assert_eq!(msg2.media.len(), 1);
        assert!(msg2.media[0].from_quote);
        assert_eq!(msg2.media[0].filename.as_deref(), Some("价目表.xlsx"));

        let mixed_body = json!({
            "msgid": "m2",
            "aibotid": "bot1",
            "chattype": "single",
            "from": { "userid": "u2" },
            "msgtype": "mixed",
            "mixed": {
                "msg_item": [
                    { "msgtype": "text", "text": { "content": "看下这张图" } },
                    { "msgtype": "image", "image": { "url": "https://cdn.example/i.enc", "aeskey": "CCCC" } }
                ]
            }
        });
        let msg3 = parse_incoming_message(&mixed_body).unwrap();
        assert_eq!(msg3.text, "看下这张图");
        assert_eq!(msg3.media.len(), 1);
        assert_eq!(msg3.media[0].kind, "image");
        assert_eq!(msg3.media[0].aeskey.as_deref(), Some("CCCC"));
    }
}
