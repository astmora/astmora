use axum::http::StatusCode;
use serde_json::{json, Value};

use super::{
    crypto::{constant_time_eq, feishu_decrypt_payload, split_text_chunks},
    setting_str, ChannelConfig, ChannelKind, ChannelManager, InboundMessage,
};

pub const DEFAULT_FEISHU_API_BASE: &str = "https://open.feishu.cn";

fn api_base_url(settings: &Value) -> String {
    let raw = setting_str(settings, "api_base_url");
    if raw.is_empty() {
        DEFAULT_FEISHU_API_BASE.to_owned()
    } else {
        raw.trim_end_matches('/').to_owned()
    }
}

/// Strip `@_user_1`, `@_user_2` mention placeholders produced by Feishu v2 message events.
pub fn strip_feishu_mentions(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find("@_user_") {
        out.push_str(&rest[..pos]);
        let after_prefix = &rest[pos + "@_user_".len()..];
        let digits = after_prefix
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits > 0 {
            rest = &after_prefix[digits..];
        } else {
            out.push_str("@_user_");
            rest = after_prefix;
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub async fn handle_webhook(
    manager: &ChannelManager,
    channel_id: &str,
    raw_body: &[u8],
) -> Result<Value, (StatusCode, String)> {
    let cfg = manager
        .store()
        .get_channel(channel_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| (StatusCode::NOT_FOUND, "channel not found".into()))?;
    if cfg.kind != ChannelKind::Feishu {
        return Err((StatusCode::BAD_REQUEST, "channel is not feishu".into()));
    }
    if !cfg.enabled {
        return Err((StatusCode::SERVICE_UNAVAILABLE, "channel disabled".into()));
    }

    let mut payload: Value = serde_json::from_slice(raw_body)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;

    if let Some(encrypted) = payload.get("encrypt").and_then(|v| v.as_str()) {
        let encrypt_key = setting_str(&cfg.settings, "encrypt_key");
        let decrypted = feishu_decrypt_payload(encrypt_key, encrypted)
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        payload = serde_json::from_str(&decrypted).map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                format!("invalid decrypted json: {e}"),
            )
        })?;
    }

    let expected_token = setting_str(&cfg.settings, "verification_token");
    if !expected_token.is_empty() {
        let actual_token = payload
            .get("header")
            .and_then(|h| h.get("token"))
            .and_then(|v| v.as_str())
            .or_else(|| payload.get("token").and_then(|v| v.as_str()))
            .unwrap_or("")
            .trim();
        if !constant_time_eq(expected_token.as_bytes(), actual_token.as_bytes()) {
            return Err((
                StatusCode::UNAUTHORIZED,
                "invalid verification_token".into(),
            ));
        }
    }

    if payload.get("type").and_then(|v| v.as_str()) == Some("url_verification") {
        let challenge = payload
            .get("challenge")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        return Ok(json!({ "challenge": challenge }));
    }

    let event_type = payload
        .get("header")
        .and_then(|h| h.get("event_type"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    if event_type == "im.message.receive_v1" {
        if let Some(event) = payload.get("event") {
            let sender_type = event
                .get("sender")
                .and_then(|s| s.get("sender_type"))
                .and_then(|v| v.as_str())
                .unwrap_or("user");
            if sender_type == "user" {
                let sender_id = event
                    .get("sender")
                    .and_then(|s| s.get("sender_id"))
                    .and_then(|ids| {
                        ids.get("open_id")
                            .or_else(|| ids.get("user_id"))
                            .or_else(|| ids.get("union_id"))
                    })
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("")
                    .to_owned();

                let message = event.get("message").unwrap_or(&Value::Null);
                let message_id = message
                    .get("message_id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("")
                    .to_owned();
                let chat_id = message
                    .get("chat_id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&sender_id)
                    .to_owned();
                let msg_type = message
                    .get("message_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");

                let text = if msg_type == "text" {
                    let raw_content = message
                        .get("content")
                        .and_then(|v| v.as_str())
                        .unwrap_or("{}");
                    let parsed_content: Value =
                        serde_json::from_str(raw_content).unwrap_or(Value::Null);
                    let raw_text = parsed_content
                        .get("text")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    strip_feishu_mentions(raw_text)
                } else {
                    String::new()
                };

                if !sender_id.is_empty() && !text.trim().is_empty() {
                    let mgr = manager.clone();
                    let cid = cfg.id.clone();
                    let reply_ctx = json!({
                        "message_id": message_id,
                        "chat_id": chat_id,
                    });
                    tokio::spawn(async move {
                        if let Err(err) = mgr
                            .handle_inbound(InboundMessage {
                                channel_id: cid,
                                external_msg_id: message_id,
                                sender_id,
                                sender_name: String::new(),
                                chat_id,
                                text,
                                reply_context: reply_ctx,
                            })
                            .await
                        {
                            tracing::warn!(%err, "feishu inbound handling failed");
                        }
                    });
                }
            }
        }
    }

    Ok(json!({ "ok": true }))
}

async fn get_tenant_access_token(
    manager: &ChannelManager,
    channel: &ChannelConfig,
    force_refresh: bool,
) -> Result<String, String> {
    let cache_key = format!("feishu:{}", channel.id);
    if !force_refresh {
        if let Some(tok) = manager.get_cached_token(&cache_key).await {
            return Ok(tok);
        }
    } else {
        manager.clear_cached_token(&cache_key).await;
    }

    let app_id = setting_str(&channel.settings, "app_id");
    let app_secret = setting_str(&channel.settings, "app_secret");
    if app_id.is_empty() || app_secret.is_empty() {
        return Err("缺少飞书 app_id 或 app_secret".into());
    }

    let base = api_base_url(&channel.settings);
    let resp = manager
        .http()
        .post(format!(
            "{base}/open-apis/auth/v3/tenant_access_token/internal"
        ))
        .json(&json!({
            "app_id": app_id,
            "app_secret": app_secret,
        }))
        .send()
        .await
        .map_err(|e| format!("请求飞书 tenant_access_token 失败：{e}"))?;

    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析飞书 token 响应失败：{e}"))?;
    let code = body.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
    if code != 0 {
        let msg = body
            .get("msg")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        return Err(format!("飞书 tenant_access_token 错误 ({code}): {msg}"));
    }

    let token = body
        .get("tenant_access_token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "飞书未返回 tenant_access_token".to_owned())?
        .to_owned();
    let expire = body.get("expire").and_then(|v| v.as_u64()).unwrap_or(7200);
    manager
        .set_cached_token(cache_key, token.clone(), expire)
        .await;
    Ok(token)
}

pub async fn send_text(
    manager: &ChannelManager,
    channel: &ChannelConfig,
    to_open_id: &str,
    text: &str,
    reply_context: &Value,
) -> Result<(), String> {
    let message_id = reply_context
        .get("message_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let target_open_id = to_open_id.trim();
    if message_id.is_empty() && target_open_id.is_empty() {
        return Err("缺少飞书 message_id 或接收者 open_id".into());
    }

    let base = api_base_url(&channel.settings);
    for chunk in split_text_chunks(text, 4000, false) {
        let content_json = json!({ "text": chunk }).to_string();
        let mut force_refresh = false;
        loop {
            let token = get_tenant_access_token(manager, channel, force_refresh).await?;
            let resp = if !message_id.is_empty() {
                manager
                    .http()
                    .post(format!(
                        "{base}/open-apis/im/v1/messages/{message_id}/reply"
                    ))
                    .bearer_auth(&token)
                    .json(&json!({
                        "msg_type": "text",
                        "content": content_json,
                    }))
                    .send()
                    .await
            } else {
                manager
                    .http()
                    .post(format!(
                        "{base}/open-apis/im/v1/messages?receive_id_type=open_id"
                    ))
                    .bearer_auth(&token)
                    .json(&json!({
                        "receive_id": target_open_id,
                        "msg_type": "text",
                        "content": content_json,
                    }))
                    .send()
                    .await
            }
            .map_err(|e| format!("飞书发送消息请求失败：{e}"))?;

            let body: Value = resp
                .json()
                .await
                .map_err(|e| format!("解析飞书发送响应失败：{e}"))?;
            let code = body.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
            if code == 0 {
                break;
            }
            if !force_refresh && (code == 99991663 || code == 99991661 || code == 99991668) {
                force_refresh = true;
                continue;
            }
            let msg = body
                .get("msg")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            return Err(format!("飞书发送消息错误 ({code}): {msg}"));
        }
    }
    Ok(())
}
