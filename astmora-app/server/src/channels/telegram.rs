use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::watch;

use crate::bus::ServiceNoticeLevel;

use super::{
    crypto::split_text_chunks, setting_str, ChannelConfig, ChannelKind, ChannelManager,
    ChannelRunState, InboundMessage,
};

pub const DEFAULT_TELEGRAM_API_BASE: &str = "https://api.telegram.org";

fn api_base_url(settings: &Value) -> String {
    let raw = setting_str(settings, "api_base_url");
    if raw.is_empty() {
        DEFAULT_TELEGRAM_API_BASE.to_owned()
    } else {
        raw.trim_end_matches('/').to_owned()
    }
}

pub async fn run_polling_loop(
    manager: ChannelManager,
    channel_id: String,
    mut cancel_rx: watch::Receiver<bool>,
) {
    let Ok(Some(cfg)) = manager.store().get_channel(&channel_id) else {
        return;
    };
    let bot_token = setting_str(&cfg.settings, "bot_token").to_owned();
    if bot_token.is_empty() {
        manager
            .set_status(&channel_id, |st| {
                st.state = ChannelRunState::Error;
                st.last_error = Some("缺少 Telegram bot_token".into());
            })
            .await;
        return;
    }

    let base = api_base_url(&cfg.settings);
    let poll_timeout_secs = cfg
        .settings
        .get("poll_timeout_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(25)
        .clamp(1, 50);

    // Verify bot token via getMe
    let me_req = manager
        .http()
        .get(format!("{base}/bot{bot_token}/getMe"))
        .timeout(Duration::from_secs(15));
    let me_resp = tokio::select! {
        _ = cancel_rx.changed() => return,
        res = me_req.send() => res,
    };

    match me_resp {
        Ok(resp) => {
            if let Ok(body) = resp.json::<Value>().await {
                if body.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    let username = body
                        .get("result")
                        .and_then(|r| r.get("username"))
                        .and_then(|v| v.as_str())
                        .map(|u| format!("@{u}"));
                    manager
                        .set_status(&channel_id, |st| {
                            st.state = ChannelRunState::Connected;
                            st.connected_account = username;
                            st.last_error = None;
                        })
                        .await;
                } else {
                    let desc = body
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("getMe failed")
                        .to_owned();
                    manager
                        .set_status(&channel_id, |st| {
                            st.state = ChannelRunState::Error;
                            st.last_error = Some(desc.clone());
                        })
                        .await;
                    manager.publish_channel_notice(
                        ChannelKind::Telegram,
                        ServiceNoticeLevel::Error,
                        "Telegram Bot Token 校验失败",
                        &desc,
                        &cfg.default_agent_id,
                    );
                    return;
                }
            }
        }
        Err(err) => {
            manager
                .set_status(&channel_id, |st| {
                    st.state = ChannelRunState::Error;
                    st.last_error = Some(format!("Telegram getMe 失败：{err}"));
                })
                .await;
        }
    }

    let mut offset: i64 = manager
        .store()
        .get_kv(&channel_id, "tg_offset")
        .ok()
        .flatten()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0);

    while !*cancel_rx.borrow() {
        let req = manager
            .http()
            .get(format!("{base}/bot{bot_token}/getUpdates"))
            .query(&[
                ("offset", offset.to_string()),
                ("timeout", poll_timeout_secs.to_string()),
                ("allowed_updates", r#"["message"]"#.to_owned()),
            ])
            .timeout(Duration::from_secs(poll_timeout_secs + 15));

        let resp = tokio::select! {
            _ = cancel_rx.changed() => break,
            res = req.send() => res,
        };

        let resp = match resp {
            Ok(r) => r,
            Err(err) => {
                if !err.is_timeout() {
                    manager
                        .set_status(&channel_id, |st| {
                            st.last_error = Some(format!("Telegram getUpdates 失败：{err}"));
                        })
                        .await;
                }
                tokio::select! {
                    _ = cancel_rx.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                }
            }
        };

        let Ok(body) = resp.json::<Value>().await else {
            tokio::select! {
                _ = cancel_rx.changed() => break,
                _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
            }
        };

        if body.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            let desc = body
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown error")
                .to_owned();
            manager
                .set_status(&channel_id, |st| {
                    st.state = ChannelRunState::Error;
                    st.last_error = Some(desc);
                })
                .await;
            tokio::select! {
                _ = cancel_rx.changed() => break,
                _ = tokio::time::sleep(Duration::from_secs(3)) => continue,
            }
        }

        manager
            .set_status(&channel_id, |st| {
                st.state = ChannelRunState::Connected;
                st.last_error = None;
            })
            .await;

        let Some(updates) = body.get("result").and_then(|v| v.as_array()) else {
            continue;
        };

        for upd in updates {
            if let Some(uid) = upd.get("update_id").and_then(|v| v.as_i64()) {
                if uid + 1 > offset {
                    offset = uid + 1;
                    let _ = manager
                        .store()
                        .set_kv(&channel_id, "tg_offset", &offset.to_string());
                }
            }

            let Some(msg) = upd.get("message") else {
                continue;
            };
            if msg
                .get("from")
                .and_then(|f| f.get("is_bot"))
                .and_then(|v| v.as_bool())
                == Some(true)
            {
                continue;
            }

            let text = msg
                .get("text")
                .or_else(|| msg.get("caption"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_owned();
            if text.is_empty() {
                continue;
            }

            let chat_id = msg
                .get("chat")
                .and_then(|c| c.get("id"))
                .and_then(|v| v.as_i64())
                .map(|n| n.to_string())
                .unwrap_or_default();
            if chat_id.is_empty() {
                continue;
            }
            let sender_id = msg
                .get("from")
                .and_then(|f| f.get("id"))
                .and_then(|v| v.as_i64())
                .map(|n| n.to_string())
                .unwrap_or_else(|| chat_id.clone());
            let sender_name = msg
                .get("from")
                .map(|f| {
                    let first = f.get("first_name").and_then(|v| v.as_str()).unwrap_or("");
                    let last = f.get("last_name").and_then(|v| v.as_str()).unwrap_or("");
                    let full = format!("{first} {last}").trim().to_owned();
                    if !full.is_empty() {
                        full
                    } else {
                        f.get("username")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_owned()
                    }
                })
                .unwrap_or_default();
            let message_id = msg.get("message_id").and_then(|v| v.as_i64()).unwrap_or(0);

            let mgr = manager.clone();
            let cid = channel_id.clone();
            tokio::spawn(async move {
                if let Err(err) = mgr
                    .handle_inbound(InboundMessage {
                        channel_id: cid,
                        external_msg_id: if message_id > 0 {
                            message_id.to_string()
                        } else {
                            String::new()
                        },
                        sender_id,
                        sender_name,
                        chat_id,
                        text,
                        reply_context: json!({ "reply_to_message_id": message_id }),
                    })
                    .await
                {
                    tracing::warn!(%err, "telegram inbound handling failed");
                }
            });
        }
    }
}

pub async fn send_text(
    manager: &ChannelManager,
    channel: &ChannelConfig,
    chat_id: &str,
    text: &str,
    reply_context: &Value,
) -> Result<(), String> {
    let bot_token = setting_str(&channel.settings, "bot_token");
    if bot_token.is_empty() {
        return Err("缺少 Telegram bot_token".into());
    }
    let target_chat = chat_id.trim();
    if target_chat.is_empty() {
        return Err("缺少 Telegram chat_id".into());
    }

    let base = api_base_url(&channel.settings);
    let reply_to = reply_context
        .get("reply_to_message_id")
        .and_then(|v| v.as_i64())
        .filter(|&id| id > 0);

    for (idx, chunk) in split_text_chunks(text, 4000, false).into_iter().enumerate() {
        let mut payload = json!({
            "chat_id": target_chat,
            "text": chunk,
        });
        if idx == 0 {
            if let Some(mid) = reply_to {
                payload["reply_to_message_id"] = json!(mid);
            }
        }
        let resp = manager
            .http()
            .post(format!("{base}/bot{bot_token}/sendMessage"))
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("Telegram sendMessage 请求失败：{e}"))?;

        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析 Telegram sendMessage 响应失败：{e}"))?;
        if body.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            let desc = body
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            return Err(format!("Telegram sendMessage 错误：{desc}"));
        }
    }
    Ok(())
}

/// Trigger Telegram's native "typing..." chat action indicator (expires after ~5s unless refreshed).
pub async fn send_typing(
    manager: &ChannelManager,
    channel: &ChannelConfig,
    chat_id: &str,
) -> Result<(), String> {
    let bot_token = setting_str(&channel.settings, "bot_token");
    if bot_token.is_empty() {
        return Err("缺少 Telegram bot_token".into());
    }
    let target_chat = chat_id.trim();
    if target_chat.is_empty() {
        return Err("缺少 Telegram chat_id".into());
    }
    let base = api_base_url(&channel.settings);
    let resp = manager
        .http()
        .post(format!("{base}/bot{bot_token}/sendChatAction"))
        .timeout(Duration::from_secs(8))
        .json(&json!({
            "chat_id": target_chat,
            "action": "typing"
        }))
        .send()
        .await
        .map_err(|e| format!("Telegram sendChatAction 请求失败：{e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let err_body = resp.text().await.unwrap_or_default();
        return Err(format!("Telegram sendChatAction HTTP {status}: {err_body}"));
    }
    Ok(())
}
