use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as B64_STD, Engine as _};
use chrono::Utc;
use qrcode::{render::svg, QrCode};
use serde_json::{json, Value};
use tokio::sync::watch;
use uuid::Uuid;

use crate::bus::ServiceNoticeLevel;

use super::{
    crypto::split_text_chunks, setting_str, ChannelConfig, ChannelKind, ChannelManager,
    ChannelRunState, ChannelView, InboundMessage, QrLoginStatusView,
};

pub const DEFAULT_ILINK_BASE_URL: &str = "https://ilinkai.weixin.qq.com";
const DEFAULT_BOT_TYPE: &str = "3";
const DEFAULT_CHANNEL_VERSION: &str = "1.0.0";

fn effective_base_url(settings: &Value) -> String {
    let active = setting_str(settings, "active_base_url");
    let configured = setting_str(settings, "base_url");
    let chosen = if !active.is_empty() {
        active
    } else if !configured.is_empty() {
        configured
    } else {
        DEFAULT_ILINK_BASE_URL
    };
    chosen.trim_end_matches('/').to_owned()
}

fn login_base_url(settings: &Value) -> String {
    let configured = setting_str(settings, "base_url");
    let chosen = if !configured.is_empty() {
        configured
    } else {
        DEFAULT_ILINK_BASE_URL
    };
    chosen.trim_end_matches('/').to_owned()
}

fn bot_type(settings: &Value) -> &str {
    let raw = setting_str(settings, "bot_type");
    if raw.is_empty() {
        DEFAULT_BOT_TYPE
    } else {
        raw
    }
}

fn channel_version(settings: &Value) -> &str {
    let raw = setting_str(settings, "channel_version");
    if raw.is_empty() {
        DEFAULT_CHANNEL_VERSION
    } else {
        raw
    }
}

pub fn random_wechat_uin_b64() -> String {
    let id = Uuid::new_v4();
    let b = id.as_bytes();
    let num = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    B64_STD.encode(num.to_string().as_bytes())
}

pub async fn start_qr_login(
    manager: &ChannelManager,
    channel_id: &str,
) -> Result<QrLoginStatusView, String> {
    let cfg = manager
        .store()
        .get_channel(channel_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("channel '{channel_id}' not found"))?;
    if cfg.kind != ChannelKind::WechatIlink {
        return Err("仅个人微信 (OpeniLink) 通道支持扫码登录".into());
    }

    let mut cancel_rx = manager.replace_qr_task(channel_id).await;
    let base_url = login_base_url(&cfg.settings);
    let btype = bot_type(&cfg.settings).to_owned();

    let url = format!("{base_url}/ilink/bot/get_bot_qrcode?bot_type={btype}");
    let resp = manager
        .http()
        .get(&url)
        .header("iLink-App-ClientVersion", "1")
        .send()
        .await
        .map_err(|e| format!("请求微信登录二维码失败：{e}"))?;

    if !resp.status().is_success() {
        let code = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("获取微信登录二维码失败 ({code})：{text}"));
    }

    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析二维码响应失败：{e}"))?;
    let qrcode_token = body
        .get("qrcode")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("微信接口未返回 qrcode 字段：{body}"))?
        .to_owned();
    let qr_content = body
        .get("qrcode_img_content")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&qrcode_token)
        .to_owned();

    let qr = QrCode::new(qr_content.as_bytes()).map_err(|e| format!("生成二维码失败：{e}"))?;
    let qr_svg = qr
        .render::<svg::Color<'_>>()
        .min_dimensions(220, 220)
        .dark_color(svg::Color("#111827"))
        .light_color(svg::Color("#ffffff"))
        .build();

    let view = QrLoginStatusView {
        status: "wait".into(),
        qrcode_token: qrcode_token.clone(),
        qr_content: qr_content.clone(),
        qr_svg: qr_svg.clone(),
        ilink_bot_id: None,
        ilink_user_id: None,
        message: "请使用手机微信扫描二维码".into(),
        updated_at: Utc::now().to_rfc3339(),
    };
    manager.set_qr_status(channel_id, view.clone()).await;
    manager
        .set_status(channel_id, |st| {
            st.state = ChannelRunState::WaitingQr;
            st.last_error = None;
        })
        .await;

    let mgr = manager.clone();
    let cid = channel_id.to_owned();
    tokio::spawn(async move {
        let poll_url = format!("{base_url}/ilink/bot/get_qrcode_status?qrcode={qrcode_token}");
        for attempt in 0..180u32 {
            let delay = if attempt == 0 {
                Duration::from_millis(120)
            } else {
                Duration::from_millis(1200)
            };
            tokio::select! {
                _ = cancel_rx.changed() => return,
                _ = tokio::time::sleep(delay) => {}
            }
            if *cancel_rx.borrow() {
                return;
            }

            let req = mgr
                .http()
                .get(&poll_url)
                .header("iLink-App-ClientVersion", "1")
                .timeout(Duration::from_secs(38));

            let resp = tokio::select! {
                _ = cancel_rx.changed() => return,
                res = req.send() => res,
            };

            let Ok(resp) = resp else {
                continue;
            };
            let Ok(payload) = resp.json::<Value>().await else {
                continue;
            };
            let status = payload
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("wait")
                .trim()
                .to_ascii_lowercase();

            match status.as_str() {
                "wait" => {
                    mgr.set_qr_status(
                        &cid,
                        QrLoginStatusView {
                            status: "wait".into(),
                            qrcode_token: qrcode_token.clone(),
                            qr_content: qr_content.clone(),
                            qr_svg: qr_svg.clone(),
                            ilink_bot_id: None,
                            ilink_user_id: None,
                            message: "等待手机微信扫码...".into(),
                            updated_at: Utc::now().to_rfc3339(),
                        },
                    )
                    .await;
                }
                "scaned" | "scanned" => {
                    mgr.set_qr_status(
                        &cid,
                        QrLoginStatusView {
                            status: "scanned".into(),
                            qrcode_token: qrcode_token.clone(),
                            qr_content: qr_content.clone(),
                            qr_svg: qr_svg.clone(),
                            ilink_bot_id: None,
                            ilink_user_id: None,
                            message: "已扫码，请在微信上点击确认登录".into(),
                            updated_at: Utc::now().to_rfc3339(),
                        },
                    )
                    .await;
                }
                "confirmed" => {
                    let bot_token = payload
                        .get("bot_token")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_owned();
                    let ilink_bot_id = payload
                        .get("ilink_bot_id")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let ilink_user_id = payload
                        .get("ilink_user_id")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let baseurl = payload
                        .get("baseurl")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| s.trim_end_matches('/').to_owned());

                    if bot_token.is_empty() {
                        mgr.set_qr_status(
                            &cid,
                            QrLoginStatusView {
                                status: "error".into(),
                                qrcode_token,
                                qr_content,
                                qr_svg,
                                ilink_bot_id,
                                ilink_user_id,
                                message: "微信确认成功但未返回 bot_token".into(),
                                updated_at: Utc::now().to_rfc3339(),
                            },
                        )
                        .await;
                        return;
                    }

                    if let Ok(Some(mut latest)) = mgr.store().get_channel(&cid) {
                        let prev_bot_id = setting_str(&latest.settings, "ilink_bot_id").to_owned();
                        if !latest.settings.is_object() {
                            latest.settings = json!({});
                        }
                        if let Some(obj) = latest.settings.as_object_mut() {
                            obj.insert("bot_token".into(), Value::String(bot_token));
                            if let Some(ref bid) = ilink_bot_id {
                                obj.insert("ilink_bot_id".into(), Value::String(bid.clone()));
                                if prev_bot_id != *bid {
                                    let _ = mgr.store().delete_kv(&cid, "get_updates_buf");
                                }
                            }
                            if let Some(ref uid) = ilink_user_id {
                                obj.insert("ilink_user_id".into(), Value::String(uid.clone()));
                            }
                            if let Some(ref bu) = baseurl {
                                obj.insert("active_base_url".into(), Value::String(bu.clone()));
                            }
                        }
                        latest.enabled = true;
                        let _ = mgr.store().upsert_channel(latest);
                    }

                    mgr.set_qr_status(
                        &cid,
                        QrLoginStatusView {
                            status: "confirmed".into(),
                            qrcode_token,
                            qr_content,
                            qr_svg,
                            ilink_bot_id,
                            ilink_user_id,
                            message: "微信登录成功，长轮询监听已启动".into(),
                            updated_at: Utc::now().to_rfc3339(),
                        },
                    )
                    .await;
                    mgr.sync_channel_worker(&cid).await;
                    return;
                }
                "expired" => {
                    mgr.set_qr_status(
                        &cid,
                        QrLoginStatusView {
                            status: "expired".into(),
                            qrcode_token,
                            qr_content,
                            qr_svg,
                            ilink_bot_id: None,
                            ilink_user_id: None,
                            message: "二维码已过期，请刷新重新扫码".into(),
                            updated_at: Utc::now().to_rfc3339(),
                        },
                    )
                    .await;
                    return;
                }
                _ => {}
            }
        }
    });

    Ok(view)
}

pub async fn logout(manager: &ChannelManager, channel_id: &str) -> Result<ChannelView, String> {
    manager.stop_channel_worker(channel_id).await;
    let mut cfg = manager
        .store()
        .get_channel(channel_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("channel '{channel_id}' not found"))?;
    if let Some(obj) = cfg.settings.as_object_mut() {
        obj.remove("bot_token");
        obj.remove("ilink_bot_id");
        obj.remove("ilink_user_id");
        obj.remove("active_base_url");
    }
    let saved = manager
        .store()
        .upsert_channel(cfg)
        .map_err(|e| e.to_string())?;
    let _ = manager.store().delete_kv(channel_id, "get_updates_buf");
    manager
        .set_qr_status(
            channel_id,
            QrLoginStatusView {
                status: "idle".into(),
                message: "已退出微信登录".into(),
                updated_at: Utc::now().to_rfc3339(),
                ..Default::default()
            },
        )
        .await;
    manager
        .set_status(channel_id, |st| {
            st.state = if saved.enabled {
                ChannelRunState::WaitingQr
            } else {
                ChannelRunState::Stopped
            };
            st.connected_account = None;
            st.last_error = None;
        })
        .await;
    Ok(manager.view_for(saved).await)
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
                st.state = ChannelRunState::WaitingQr;
            })
            .await;
        return;
    }

    let base_url = effective_base_url(&cfg.settings);
    let version = channel_version(&cfg.settings).to_owned();
    let bot_account = setting_str(&cfg.settings, "ilink_bot_id").to_owned();

    manager
        .set_status(&channel_id, |st| {
            st.state = ChannelRunState::Connected;
            if !bot_account.is_empty() {
                st.connected_account = Some(bot_account.clone());
            }
            st.last_error = None;
        })
        .await;

    let mut cursor = manager
        .store()
        .get_kv(&channel_id, "get_updates_buf")
        .ok()
        .flatten()
        .unwrap_or_default();

    while !*cancel_rx.borrow() {
        let poll_url = format!("{base_url}/ilink/bot/getupdates");
        let payload = json!({
            "get_updates_buf": cursor,
            "base_info": {
                "channel_version": version,
            }
        });

        let req = manager
            .http()
            .post(&poll_url)
            .header("Content-Type", "application/json")
            .header("AuthorizationType", "ilink_bot_token")
            .header("Authorization", format!("Bearer {bot_token}"))
            .header("X-WECHAT-UIN", random_wechat_uin_b64())
            .timeout(Duration::from_secs(45))
            .json(&payload);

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
                            st.last_error = Some(format!("OpeniLink 拉取异常：{err}"));
                        })
                        .await;
                }
                tokio::select! {
                    _ = cancel_rx.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                }
            }
        };

        if !resp.status().is_success() {
            let status_code = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            manager
                .set_status(&channel_id, |st| {
                    st.state = ChannelRunState::Error;
                    st.last_error = Some(format!("OpeniLink HTTP {status_code}: {err_body}"));
                })
                .await;
            tokio::select! {
                _ = cancel_rx.changed() => break,
                _ = tokio::time::sleep(Duration::from_secs(3)) => continue,
            }
        }

        let body: Value = match resp.json().await {
            Ok(v) => v,
            Err(err) => {
                manager
                    .set_status(&channel_id, |st| {
                        st.last_error = Some(format!("解析 OpeniLink 响应失败：{err}"));
                    })
                    .await;
                tokio::select! {
                    _ = cancel_rx.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                }
            }
        };

        let errcode = body.get("errcode").and_then(|v| v.as_i64()).unwrap_or(0);
        let ret = body.get("ret").and_then(|v| v.as_i64()).unwrap_or(0);

        if errcode == -14 {
            let msg = "微信 OpeniLink 登录已过期 (errcode=-14)，请重新扫码登录".to_owned();
            manager
                .set_status(&channel_id, |st| {
                    st.state = ChannelRunState::Error;
                    st.last_error = Some(msg.clone());
                })
                .await;
            manager.publish_channel_notice(
                ChannelKind::WechatIlink,
                ServiceNoticeLevel::Error,
                "个人微信 OpeniLink 登录态已过期",
                &msg,
                &cfg.default_agent_id,
            );
            tokio::select! {
                _ = cancel_rx.changed() => break,
                _ = tokio::time::sleep(Duration::from_secs(30)) => continue,
            }
        }

        if errcode != 0 || ret != 0 {
            let errmsg = body
                .get("errmsg")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            manager
                .set_status(&channel_id, |st| {
                    st.last_error =
                        Some(format!("OpeniLink ret={ret} errcode={errcode}: {errmsg}"));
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

        if let Some(next_buf) = body.get("get_updates_buf").and_then(|v| v.as_str()) {
            if !next_buf.is_empty() && next_buf != cursor {
                cursor = next_buf.to_owned();
                let _ = manager
                    .store()
                    .set_kv(&channel_id, "get_updates_buf", &cursor);
            }
        }

        if let Some(msgs) = body.get("msgs").and_then(|v| v.as_array()) {
            for item in msgs {
                let message_type = item
                    .get("message_type")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(1);
                if message_type != 1 {
                    continue;
                }
                let from_user_id = item
                    .get("from_user_id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("")
                    .to_owned();
                if from_user_id.is_empty() {
                    continue;
                }
                let context_token = item
                    .get("context_token")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("")
                    .to_owned();
                if !context_token.is_empty() {
                    let _ = manager.store().set_kv(
                        &channel_id,
                        &format!("ctx:{from_user_id}"),
                        &context_token,
                    );
                }

                let text = extract_ilink_text(item);
                if text.trim().is_empty() {
                    continue;
                }

                let external_msg_id = extract_msg_id(item);
                let mgr = manager.clone();
                let cid = channel_id.clone();
                tokio::spawn(async move {
                    if let Err(err) = mgr
                        .handle_inbound(InboundMessage {
                            channel_id: cid,
                            external_msg_id,
                            sender_id: from_user_id.clone(),
                            sender_name: String::new(),
                            chat_id: from_user_id,
                            text,
                            reply_context: json!({ "context_token": context_token }),
                        })
                        .await
                    {
                        tracing::warn!(%err, "wechat_ilink inbound handling failed");
                    }
                });
            }
        }
    }
}

fn extract_msg_id(msg: &Value) -> String {
    for key in ["msg_id", "message_id", "client_id"] {
        if let Some(v) = msg.get(key) {
            if let Some(s) = v.as_str() {
                if !s.trim().is_empty() {
                    return s.trim().to_owned();
                }
            } else if let Some(n) = v.as_i64() {
                return n.to_string();
            } else if let Some(n) = v.as_u64() {
                return n.to_string();
            }
        }
    }
    String::new()
}

fn extract_ilink_text(msg: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(items) = msg.get("item_list").and_then(|v| v.as_array()) {
        for item in items {
            let item_type = item.get("type").and_then(|v| v.as_i64()).unwrap_or(0);
            if let Some(ref_msg) = item.get("ref_msg") {
                let ref_text = ref_msg
                    .get("message_item")
                    .and_then(|m| m.get("text_item"))
                    .and_then(|t| t.get("text"))
                    .and_then(|v| v.as_str())
                    .or_else(|| ref_msg.get("title").and_then(|v| v.as_str()))
                    .map(str::trim)
                    .unwrap_or("");
                if !ref_text.is_empty() {
                    parts.push(format!("[引用: {ref_text}]"));
                }
            }
            match item_type {
                1 => {
                    if let Some(txt) = item
                        .get("text_item")
                        .and_then(|t| t.get("text"))
                        .and_then(|v| v.as_str())
                    {
                        let clean = txt.trim();
                        if !clean.is_empty() {
                            parts.push(clean.to_owned());
                        }
                    }
                }
                3 => {
                    if let Some(txt) = item
                        .get("voice_item")
                        .and_then(|t| t.get("text"))
                        .and_then(|v| v.as_str())
                    {
                        let clean = txt.trim();
                        if !clean.is_empty() {
                            parts.push(clean.to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    parts.join("\n")
}

pub async fn send_text(
    manager: &ChannelManager,
    channel: &ChannelConfig,
    to_user_id: &str,
    text: &str,
    reply_context: &Value,
) -> Result<(), String> {
    let bot_token = setting_str(&channel.settings, "bot_token");
    if bot_token.is_empty() {
        return Err("个人微信通道尚未登录，请先扫码获取 bot_token".into());
    }
    let to_user = to_user_id.trim();
    if to_user.is_empty() {
        return Err("缺少目标微信用户 ID (to_user_id)".into());
    }

    let ctx_from_reply = reply_context
        .get("context_token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let context_token = match ctx_from_reply {
        Some(t) => t,
        None => manager
            .store()
            .get_kv(&channel.id, &format!("ctx:{to_user}"))
            .map_err(|e| e.to_string())?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                "缺少该用户的 context_token，请先由该微信用户向机器人发送一条消息".to_owned()
            })?,
    };

    let base_url = effective_base_url(&channel.settings);
    let version = channel_version(&channel.settings);
    let url = format!("{base_url}/ilink/bot/sendmessage");

    for chunk in split_text_chunks(text, 2000, false) {
        let client_id = format!("astmora-{}", Uuid::new_v4().simple());
        let payload = json!({
            "msg": {
                "from_user_id": "",
                "to_user_id": to_user,
                "client_id": client_id,
                "message_type": 2,
                "message_state": 2,
                "context_token": context_token,
                "item_list": [
                    {
                        "type": 1,
                        "text_item": {
                            "text": chunk
                        }
                    }
                ]
            },
            "base_info": {
                "channel_version": version
            }
        });

        let resp = manager
            .http()
            .post(&url)
            .header("Content-Type", "application/json")
            .header("AuthorizationType", "ilink_bot_token")
            .header("Authorization", format!("Bearer {bot_token}"))
            .header("X-WECHAT-UIN", random_wechat_uin_b64())
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("OpeniLink sendmessage 请求失败：{e}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            return Err(format!("OpeniLink sendmessage HTTP {status}: {err_body}"));
        }

        let body_text = resp.text().await.unwrap_or_default();
        if !body_text.trim().is_empty() {
            if let Ok(json_body) = serde_json::from_str::<Value>(&body_text) {
                let errcode = json_body
                    .get("errcode")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                let ret = json_body.get("ret").and_then(|v| v.as_i64()).unwrap_or(0);
                if errcode != 0 || ret != 0 {
                    let errmsg = json_body
                        .get("errmsg")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown");
                    return Err(format!(
                        "OpeniLink sendmessage 错误 (ret={ret}, errcode={errcode}): {errmsg}"
                    ));
                }
            }
        }
    }
    Ok(())
}

async fn get_typing_ticket(
    manager: &ChannelManager,
    channel: &ChannelConfig,
    ilink_user_id: &str,
    context_token: &str,
    force_refresh: bool,
) -> Result<String, String> {
    let cache_key = format!("ilink_typing:{}:{}", channel.id, ilink_user_id);
    if !force_refresh {
        if let Some(cached) = manager.get_cached_token(&cache_key).await {
            return Ok(cached);
        }
    } else {
        manager.clear_cached_token(&cache_key).await;
    }

    let bot_token = setting_str(&channel.settings, "bot_token");
    if bot_token.is_empty() {
        return Err("个人微信通道尚未登录".into());
    }
    let base_url = effective_base_url(&channel.settings);
    let version = channel_version(&channel.settings);
    let url = format!("{base_url}/ilink/bot/getconfig");

    let resp = manager
        .http()
        .post(&url)
        .header("Content-Type", "application/json")
        .header("AuthorizationType", "ilink_bot_token")
        .header("Authorization", format!("Bearer {bot_token}"))
        .header("X-WECHAT-UIN", random_wechat_uin_b64())
        .timeout(Duration::from_secs(10))
        .json(&json!({
            "ilink_user_id": ilink_user_id,
            "context_token": context_token,
            "base_info": {
                "channel_version": version
            }
        }))
        .send()
        .await
        .map_err(|e| format!("OpeniLink getconfig 请求失败：{e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let err_body = resp.text().await.unwrap_or_default();
        return Err(format!("OpeniLink getconfig HTTP {status}: {err_body}"));
    }

    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析 OpeniLink getconfig 响应失败：{e}"))?;
    let errcode = body.get("errcode").and_then(|v| v.as_i64()).unwrap_or(0);
    let ret = body.get("ret").and_then(|v| v.as_i64()).unwrap_or(0);
    if errcode != 0 || ret != 0 {
        let errmsg = body
            .get("errmsg")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        return Err(format!(
            "OpeniLink getconfig 错误 (ret={ret}, errcode={errcode}): {errmsg}"
        ));
    }

    let ticket = body
        .get("typing_ticket")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "OpeniLink getconfig 未返回 typing_ticket".to_owned())?
        .to_owned();

    // Cache typing_ticket for 20 hours (server refresh window ~20-24h).
    manager
        .set_cached_token(cache_key, ticket.clone(), 20 * 3600 + 120)
        .await;
    Ok(ticket)
}

/// Send or cancel native WeChat "对方正在输入..." status (`typing=true -> status=1`, `false -> status=2`).
pub async fn send_typing(
    manager: &ChannelManager,
    channel: &ChannelConfig,
    ilink_user_id: &str,
    reply_context: &Value,
    typing: bool,
) -> Result<(), String> {
    let bot_token = setting_str(&channel.settings, "bot_token");
    if bot_token.is_empty() {
        return Err("个人微信通道尚未登录".into());
    }
    let user_id = ilink_user_id.trim();
    if user_id.is_empty() {
        return Err("缺少 ilink_user_id".into());
    }

    let ctx_from_reply = reply_context
        .get("context_token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let context_token = match ctx_from_reply {
        Some(t) => t,
        None => manager
            .store()
            .get_kv(&channel.id, &format!("ctx:{user_id}"))
            .map_err(|e| e.to_string())?
            .unwrap_or_default(),
    };

    let base_url = effective_base_url(&channel.settings);
    let version = channel_version(&channel.settings);
    let url = format!("{base_url}/ilink/bot/sendtyping");
    let status_val = if typing { 1 } else { 2 };

    let mut force_refresh = false;
    loop {
        let ticket =
            get_typing_ticket(manager, channel, user_id, &context_token, force_refresh).await?;
        let resp = manager
            .http()
            .post(&url)
            .header("Content-Type", "application/json")
            .header("AuthorizationType", "ilink_bot_token")
            .header("Authorization", format!("Bearer {bot_token}"))
            .header("X-WECHAT-UIN", random_wechat_uin_b64())
            .timeout(Duration::from_secs(8))
            .json(&json!({
                "ilink_user_id": user_id,
                "typing_ticket": ticket,
                "status": status_val,
                "base_info": {
                    "channel_version": version
                }
            }))
            .send()
            .await
            .map_err(|e| format!("OpeniLink sendtyping 请求失败：{e}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            return Err(format!("OpeniLink sendtyping HTTP {status}: {err_body}"));
        }

        let body_text = resp.text().await.unwrap_or_default();
        if body_text.trim().is_empty() {
            return Ok(());
        }
        let Ok(json_body) = serde_json::from_str::<Value>(&body_text) else {
            return Ok(());
        };
        let errcode = json_body
            .get("errcode")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let ret = json_body.get("ret").and_then(|v| v.as_i64()).unwrap_or(0);
        if errcode == 0 && ret == 0 {
            return Ok(());
        }
        if !force_refresh {
            force_refresh = true;
            continue;
        }
        let errmsg = json_body
            .get("errmsg")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        return Err(format!(
            "OpeniLink sendtyping 错误 (ret={ret}, errcode={errcode}): {errmsg}"
        ));
    }
}
