use axum::http::{header, HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    crypto::{constant_time_eq, hmac_sha256_hex},
    setting_str, ChannelConfig, ChannelKind, ChannelManager, InboundMessage,
};

#[derive(Debug, Default, Deserialize)]
pub struct GenericWebhookInboundBody {
    #[serde(default)]
    pub message_id: String,
    #[serde(default)]
    pub sender_id: String,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reply_url: String,
    #[serde(default)]
    pub sync_reply: Option<bool>,
    #[serde(default)]
    pub metadata: Value,
}

fn verify_inbound_auth(secret: &str, headers: &HeaderMap, raw_body: &[u8]) -> bool {
    let trimmed_secret = secret.trim();
    if trimmed_secret.is_empty() {
        return true;
    }

    if let Some(sig_hdr) = headers
        .get("x-signature-256")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    {
        let provided = sig_hdr.strip_prefix("sha256=").unwrap_or(sig_hdr);
        let expected = hmac_sha256_hex(trimmed_secret.as_bytes(), raw_body);
        if constant_time_eq(
            expected.as_bytes(),
            provided.to_ascii_lowercase().as_bytes(),
        ) {
            return true;
        }
    }

    if let Some(auth_hdr) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    {
        if let Some(token) = auth_hdr
            .strip_prefix("Bearer ")
            .or_else(|| auth_hdr.strip_prefix("bearer "))
        {
            if constant_time_eq(trimmed_secret.as_bytes(), token.trim().as_bytes()) {
                return true;
            }
        }
    }

    false
}

pub async fn handle_inbound(
    manager: &ChannelManager,
    channel_id: &str,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<(StatusCode, Value), (StatusCode, String)> {
    let cfg = manager
        .store()
        .get_channel(channel_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| (StatusCode::NOT_FOUND, "channel not found".into()))?;
    if cfg.kind != ChannelKind::Webhook {
        return Err((StatusCode::BAD_REQUEST, "channel is not webhook".into()));
    }
    if !cfg.enabled {
        return Err((StatusCode::SERVICE_UNAVAILABLE, "channel disabled".into()));
    }

    let inbound_secret = setting_str(&cfg.settings, "inbound_secret");
    if !verify_inbound_auth(inbound_secret, headers, raw_body) {
        return Err((
            StatusCode::UNAUTHORIZED,
            "invalid webhook signature or token".into(),
        ));
    }

    let body: GenericWebhookInboundBody = serde_json::from_slice(raw_body)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    if body.text.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "text cannot be empty".into()));
    }

    let sender_id = if body.sender_id.trim().is_empty() {
        "webhook-user".to_owned()
    } else {
        body.sender_id.trim().to_owned()
    };
    let chat_id = if body.chat_id.trim().is_empty() {
        sender_id.clone()
    } else {
        body.chat_id.trim().to_owned()
    };
    let reply_url = body.reply_url.trim().to_owned();
    let outbound_url = setting_str(&cfg.settings, "outbound_url").to_owned();

    let inbound = InboundMessage {
        channel_id: cfg.id.clone(),
        external_msg_id: body.message_id.trim().to_owned(),
        sender_id,
        sender_name: body.sender_name.trim().to_owned(),
        chat_id,
        text: body.text,
        reply_context: json!({
            "reply_url": reply_url,
            "metadata": body.metadata,
        }),
    };

    let want_sync =
        body.sync_reply == Some(true) && reply_url.is_empty() && outbound_url.is_empty();

    if want_sync {
        let outcome = manager
            .handle_inbound_sync(inbound)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        match outcome {
            Some((reply, agent_id, session_id)) => Ok((
                StatusCode::OK,
                json!({
                    "ok": true,
                    "reply": reply,
                    "agent_id": agent_id,
                    "session_id": session_id,
                }),
            )),
            None => Ok((
                StatusCode::OK,
                json!({
                    "ok": true,
                    "skipped": true,
                }),
            )),
        }
    } else {
        let mgr = manager.clone();
        tokio::spawn(async move {
            if let Err(err) = mgr.handle_inbound(inbound).await {
                tracing::warn!(%err, "webhook inbound handling failed");
            }
        });
        Ok((
            StatusCode::ACCEPTED,
            json!({
                "ok": true,
                "accepted": true,
            }),
        ))
    }
}

pub async fn send_text(
    manager: &ChannelManager,
    channel: &ChannelConfig,
    chat_id: &str,
    sender_id: &str,
    text: &str,
    reply_context: &Value,
) -> Result<(), String> {
    let ctx_url = reply_context
        .get("reply_url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let cfg_url = setting_str(&channel.settings, "outbound_url");
    let target_url = if !ctx_url.is_empty() {
        ctx_url
    } else {
        cfg_url
    };
    if target_url.is_empty() {
        return Err("通用 Webhook 通道未配置 outbound_url 或 reply_url".into());
    }

    let mut req = manager.http().post(target_url).json(&json!({
        "channel_id": channel.id,
        "chat_id": chat_id,
        "to": sender_id,
        "text": text,
        "reply": text,
    }));

    let bearer = setting_str(&channel.settings, "outbound_bearer_token");
    if !bearer.is_empty() {
        req = req.bearer_auth(bearer);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("Webhook 出站请求失败：{e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("Webhook 出站返回 HTTP {status}: {body}"));
    }
    Ok(())
}
