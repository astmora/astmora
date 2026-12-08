use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    crypto::{constant_time_eq, sha1_sorted_signature, split_text_chunks, wecom_decrypt_envelope},
    setting_str, ChannelConfig, ChannelKind, ChannelManager, InboundMessage,
};

pub const DEFAULT_WECOM_API_BASE: &str = "https://qyapi.weixin.qq.com";

#[derive(Debug, Default, Deserialize)]
pub struct WeComWebhookQuery {
    #[serde(default)]
    pub msg_signature: String,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub nonce: String,
    #[serde(default)]
    pub echostr: String,
}

fn api_base_url(settings: &Value) -> String {
    let raw = setting_str(settings, "api_base_url");
    if raw.is_empty() {
        DEFAULT_WECOM_API_BASE.to_owned()
    } else {
        raw.trim_end_matches('/').to_owned()
    }
}

/// Extract inner text (or CDATA content) for `<tag>...</tag>` from WeCom callback XML.
pub fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let inner = xml[start..end].trim();
    if let Some(after) = inner.strip_prefix("<![CDATA[") {
        if let Some(cdata) = after.strip_suffix("]]>") {
            return Some(cdata.to_owned());
        }
    }
    Some(inner.to_owned())
}

fn load_wecom_channel(
    manager: &ChannelManager,
    channel_id: &str,
) -> Result<ChannelConfig, (StatusCode, String)> {
    let cfg = manager
        .store()
        .get_channel(channel_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| (StatusCode::NOT_FOUND, "channel not found".into()))?;
    if cfg.kind != ChannelKind::Wecom {
        return Err((StatusCode::BAD_REQUEST, "channel is not wecom".into()));
    }
    if !cfg.enabled {
        return Err((StatusCode::SERVICE_UNAVAILABLE, "channel disabled".into()));
    }
    Ok(cfg)
}

pub async fn handle_webhook_verify(
    manager: &ChannelManager,
    channel_id: &str,
    query: WeComWebhookQuery,
) -> Result<String, (StatusCode, String)> {
    let cfg = load_wecom_channel(manager, channel_id)?;
    let token = setting_str(&cfg.settings, "callback_token");
    let aes_key = setting_str(&cfg.settings, "encoding_aes_key");
    let corp_id = setting_str(&cfg.settings, "corp_id");

    if token.is_empty() || aes_key.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "missing callback_token or encoding_aes_key".into(),
        ));
    }
    if query.msg_signature.trim().is_empty()
        || query.timestamp.trim().is_empty()
        || query.nonce.trim().is_empty()
        || query.echostr.trim().is_empty()
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "missing wecom verify query params".into(),
        ));
    }

    let expected = sha1_sorted_signature(&[
        token,
        query.timestamp.trim(),
        query.nonce.trim(),
        query.echostr.trim(),
    ]);
    if !constant_time_eq(expected.as_bytes(), query.msg_signature.trim().as_bytes()) {
        return Err((StatusCode::FORBIDDEN, "invalid msg_signature".into()));
    }

    wecom_decrypt_envelope(aes_key, corp_id, &query.echostr)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))
}

pub async fn handle_webhook_event(
    manager: &ChannelManager,
    channel_id: &str,
    query: WeComWebhookQuery,
    raw_xml: String,
) -> Result<String, (StatusCode, String)> {
    let cfg = load_wecom_channel(manager, channel_id)?;
    let token = setting_str(&cfg.settings, "callback_token");
    let aes_key = setting_str(&cfg.settings, "encoding_aes_key");
    let corp_id = setting_str(&cfg.settings, "corp_id");

    let inner_xml = if let Some(encrypt) = extract_xml_tag(&raw_xml, "Encrypt") {
        if token.is_empty() || aes_key.is_empty() {
            return Err((
                StatusCode::BAD_REQUEST,
                "missing callback_token or encoding_aes_key".into(),
            ));
        }
        let expected = sha1_sorted_signature(&[
            token,
            query.timestamp.trim(),
            query.nonce.trim(),
            encrypt.trim(),
        ]);
        if !constant_time_eq(expected.as_bytes(), query.msg_signature.trim().as_bytes()) {
            return Err((StatusCode::FORBIDDEN, "invalid msg_signature".into()));
        }
        wecom_decrypt_envelope(aes_key, corp_id, &encrypt)
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?
    } else {
        return Err((StatusCode::BAD_REQUEST, "missing <Encrypt> XML tag".into()));
    };

    let msg_type = extract_xml_tag(&inner_xml, "MsgType")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let sender_id = extract_xml_tag(&inner_xml, "FromUserName")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let msg_id = extract_xml_tag(&inner_xml, "MsgId")
        .unwrap_or_default()
        .trim()
        .to_owned();

    let text = match msg_type.as_str() {
        "text" => extract_xml_tag(&inner_xml, "Content").unwrap_or_default(),
        "voice" => extract_xml_tag(&inner_xml, "Recognition").unwrap_or_default(),
        _ => String::new(),
    };

    if !sender_id.is_empty() && !text.trim().is_empty() {
        let mgr = manager.clone();
        let cid = cfg.id.clone();
        tokio::spawn(async move {
            if let Err(err) = mgr
                .handle_inbound(InboundMessage {
                    channel_id: cid,
                    external_msg_id: msg_id,
                    sender_id: sender_id.clone(),
                    sender_name: String::new(),
                    chat_id: sender_id,
                    text,
                    reply_context: Value::Null,
                })
                .await
            {
                tracing::warn!(%err, "wecom inbound handling failed");
            }
        });
    }

    Ok("success".to_owned())
}

async fn get_access_token(
    manager: &ChannelManager,
    channel: &ChannelConfig,
    force_refresh: bool,
) -> Result<String, String> {
    let cache_key = format!("wecom:{}", channel.id);
    if !force_refresh {
        if let Some(tok) = manager.get_cached_token(&cache_key).await {
            return Ok(tok);
        }
    } else {
        manager.clear_cached_token(&cache_key).await;
    }

    let corp_id = setting_str(&channel.settings, "corp_id");
    let corp_secret = setting_str(&channel.settings, "corp_secret");
    if corp_id.is_empty() || corp_secret.is_empty() {
        return Err("缺少企业微信 corp_id 或 corp_secret".into());
    }

    let base = api_base_url(&channel.settings);
    let resp = manager
        .http()
        .get(format!("{base}/cgi-bin/gettoken"))
        .query(&[("corpid", corp_id), ("corpsecret", corp_secret)])
        .send()
        .await
        .map_err(|e| format!("请求企业微信 gettoken 失败：{e}"))?;

    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析企业微信 gettoken 响应失败：{e}"))?;
    let errcode = body.get("errcode").and_then(|v| v.as_i64()).unwrap_or(-1);
    if errcode != 0 {
        let errmsg = body
            .get("errmsg")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        return Err(format!("企业微信 gettoken 错误 ({errcode}): {errmsg}"));
    }

    let token = body
        .get("access_token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "企业微信 gettoken 未返回 access_token".to_owned())?
        .to_owned();
    let expires_in = body
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(7200);
    manager
        .set_cached_token(cache_key, token.clone(), expires_in)
        .await;
    Ok(token)
}

pub async fn send_text(
    manager: &ChannelManager,
    channel: &ChannelConfig,
    to_user: &str,
    text: &str,
) -> Result<(), String> {
    let target = to_user.trim();
    let group_webhook = setting_str(&channel.settings, "group_webhook_url");

    if target.is_empty() && !group_webhook.is_empty() {
        for chunk in split_text_chunks(text, 1800, true) {
            let resp = manager
                .http()
                .post(group_webhook)
                .json(&json!({
                    "msgtype": "text",
                    "text": { "content": chunk }
                }))
                .send()
                .await
                .map_err(|e| format!("发送企业微信群机器人失败：{e}"))?;
            let body: Value = resp
                .json()
                .await
                .map_err(|e| format!("解析企业微信群机器人响应失败：{e}"))?;
            let errcode = body.get("errcode").and_then(|v| v.as_i64()).unwrap_or(0);
            if errcode != 0 {
                let errmsg = body
                    .get("errmsg")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                return Err(format!("企业微信群机器人错误 ({errcode}): {errmsg}"));
            }
        }
        return Ok(());
    }

    if target.is_empty() {
        return Err("缺少目标企业微信用户 ID (touser)".into());
    }

    let agent_id_raw = setting_str(&channel.settings, "agent_id");
    if agent_id_raw.is_empty() {
        return Err("缺少企业微信应用 agent_id".into());
    }
    let agent_id_val = match agent_id_raw.parse::<i64>() {
        Ok(num) => json!(num),
        Err(_) => json!(agent_id_raw),
    };

    let base = api_base_url(&channel.settings);
    for chunk in split_text_chunks(text, 1800, true) {
        let mut force_refresh = false;
        loop {
            let token = get_access_token(manager, channel, force_refresh).await?;
            let resp = manager
                .http()
                .post(format!("{base}/cgi-bin/message/send"))
                .query(&[("access_token", token.as_str())])
                .json(&json!({
                    "touser": target,
                    "msgtype": "text",
                    "agentid": agent_id_val,
                    "text": { "content": chunk }
                }))
                .send()
                .await
                .map_err(|e| format!("企业微信 message/send 请求失败：{e}"))?;

            let body: Value = resp
                .json()
                .await
                .map_err(|e| format!("解析企业微信 message/send 响应失败：{e}"))?;
            let errcode = body.get("errcode").and_then(|v| v.as_i64()).unwrap_or(0);
            if errcode == 0 {
                break;
            }
            if !force_refresh && (errcode == 40014 || errcode == 42001) {
                force_refresh = true;
                continue;
            }
            let errmsg = body
                .get("errmsg")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            return Err(format!("企业微信 message/send 错误 ({errcode}): {errmsg}"));
        }
    }
    Ok(())
}
