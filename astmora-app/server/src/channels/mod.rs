pub mod crypto;
pub mod feishu;
pub mod store;
pub mod telegram;
pub mod webhook;
pub mod wechat_ilink;
pub mod wecom;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::{watch, Mutex, RwLock};

use crate::{
    bus::{AttentionBus, AttentionLevel, NewNotice, ServiceNoticeLevel},
    domain::{HUB_AGENT_ID, MAIN_SESSION_ID},
    openilink::OpeniLinkStore,
    runtime::{Runtime, TurnRequest},
};

pub use store::{
    ChannelBinding, ChannelConfig, ChannelKind, ChannelStore, ChannelStoreError, SessionMode,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelRunState {
    #[default]
    Stopped,
    Starting,
    WaitingQr,
    Connected,
    Error,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChannelRuntimeStatus {
    pub state: ChannelRunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_at: Option<String>,
    pub inbound_count: u64,
    pub outbound_count: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct QrLoginStatusView {
    pub status: String,
    #[serde(default)]
    pub qrcode_token: String,
    #[serde(default)]
    pub qr_content: String,
    #[serde(default)]
    pub qr_svg: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ilink_bot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ilink_user_id: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ChannelView {
    pub id: String,
    pub kind: ChannelKind,
    pub kind_label: &'static str,
    pub name: String,
    pub enabled: bool,
    pub default_agent_id: String,
    pub require_binding: bool,
    pub allowed_peers: Vec<String>,
    pub session_mode: SessionMode,
    pub config: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webhook_path: Option<String>,
    pub status: ChannelRuntimeStatus,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug)]
pub struct InboundMessage {
    pub channel_id: String,
    pub external_msg_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub chat_id: String,
    pub text: String,
    pub reply_context: Value,
}

#[derive(Clone, Debug)]
struct CachedToken {
    token: String,
    expires_at: Instant,
}

/// RAII guard for an active background "typing..." keepalive task.
struct TypingGuard {
    stop_tx: watch::Sender<bool>,
    sent_start: Arc<AtomicBool>,
}

impl TypingGuard {
    async fn finish(self, manager: &ChannelManager, channel: &ChannelConfig, msg: &InboundMessage) {
        let _ = self.stop_tx.send(true);
        if channel.kind == ChannelKind::WechatIlink && self.sent_start.load(Ordering::Acquire) {
            let target = if !msg.sender_id.trim().is_empty() {
                msg.sender_id.as_str()
            } else {
                msg.chat_id.as_str()
            };
            if let Err(err) =
                wechat_ilink::send_typing(manager, channel, target, &msg.reply_context, false).await
            {
                tracing::debug!(%err, channel_id = %channel.id, "clear wechat typing indicator failed");
            }
        }
    }
}

impl Drop for TypingGuard {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
    }
}

struct ChannelManagerInner {
    store: ChannelStore,
    runtime: Runtime,
    bus: AttentionBus,
    data_dir: PathBuf,
    http: reqwest::Client,
    statuses: RwLock<HashMap<String, ChannelRuntimeStatus>>,
    qr_states: RwLock<HashMap<String, QrLoginStatusView>>,
    workers: Mutex<HashMap<String, watch::Sender<bool>>>,
    qr_tasks: Mutex<HashMap<String, watch::Sender<bool>>>,
    token_cache: Mutex<HashMap<String, CachedToken>>,
}

#[derive(Clone)]
pub struct ChannelManager {
    inner: Arc<ChannelManagerInner>,
}

pub fn secret_keys_for_kind(kind: ChannelKind) -> &'static [&'static str] {
    match kind {
        ChannelKind::WechatIlink => &["bot_token"],
        ChannelKind::Wecom => &[
            "corp_secret",
            "callback_token",
            "encoding_aes_key",
            "group_webhook_url",
        ],
        ChannelKind::Feishu => &["app_secret", "verification_token", "encrypt_key"],
        ChannelKind::Telegram => &["bot_token"],
        ChannelKind::Webhook => &["inbound_secret", "outbound_bearer_token"],
    }
}

pub fn merge_settings_preserving_secrets(
    kind: ChannelKind,
    existing: &Value,
    incoming: &Value,
) -> Value {
    let mut merged = existing.as_object().cloned().unwrap_or_default();
    let Some(incoming_map) = incoming.as_object() else {
        return Value::Object(merged);
    };
    let secret_keys = secret_keys_for_kind(kind);
    for (k, v) in incoming_map {
        if secret_keys.contains(&k.as_str()) {
            match v {
                Value::String(raw) => {
                    let trimmed = raw.trim();
                    if trimmed == "__CLEAR__" {
                        merged.remove(k);
                    } else if !trimmed.is_empty() {
                        merged.insert(k.clone(), Value::String(trimmed.to_owned()));
                    }
                    // Empty string retains existing secret untouched.
                }
                Value::Null => {}
                other => {
                    merged.insert(k.clone(), other.clone());
                }
            }
        } else {
            merged.insert(k.clone(), v.clone());
        }
    }
    Value::Object(merged)
}

pub fn sanitize_settings_for_view(kind: ChannelKind, raw: &Value) -> Value {
    let mut map = raw.as_object().cloned().unwrap_or_default();
    for key in secret_keys_for_kind(kind) {
        let present = map
            .get(*key)
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        map.remove(*key);
        map.insert(format!("has_{key}"), Value::Bool(present));
    }
    Value::Object(map)
}

pub fn setting_str<'a>(settings: &'a Value, key: &str) -> &'a str {
    settings
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
}

pub fn webhook_path_for(kind: ChannelKind, id: &str) -> Option<String> {
    match kind {
        ChannelKind::Wecom => Some(format!("/api/channels/wecom/{id}/webhook")),
        ChannelKind::Feishu => Some(format!("/api/channels/feishu/{id}/webhook")),
        ChannelKind::Webhook => Some(format!("/api/channels/webhook/{id}/inbound")),
        ChannelKind::WechatIlink | ChannelKind::Telegram => None,
    }
}

pub fn validate_required_settings(cfg: &ChannelConfig) -> Option<String> {
    match cfg.kind {
        ChannelKind::WechatIlink => None,
        ChannelKind::Telegram => {
            if setting_str(&cfg.settings, "bot_token").is_empty() {
                Some("缺少 bot_token".into())
            } else {
                None
            }
        }
        ChannelKind::Wecom => {
            let corp_id = setting_str(&cfg.settings, "corp_id");
            let corp_secret = setting_str(&cfg.settings, "corp_secret");
            let agent_id = setting_str(&cfg.settings, "agent_id");
            let group_webhook = setting_str(&cfg.settings, "group_webhook_url");
            let aes_key = setting_str(&cfg.settings, "encoding_aes_key");

            if group_webhook.is_empty()
                && (corp_id.is_empty() || corp_secret.is_empty() || agent_id.is_empty())
            {
                return Some("缺少 corp_id / corp_secret / agent_id".into());
            }
            if !aes_key.is_empty() && crypto::wecom_aes_key(aes_key).is_err() {
                return Some("encoding_aes_key 格式无效（需 43 位 Base64 字符）".into());
            }
            None
        }
        ChannelKind::Feishu => {
            let app_id = setting_str(&cfg.settings, "app_id");
            let app_secret = setting_str(&cfg.settings, "app_secret");
            if app_id.is_empty() || app_secret.is_empty() {
                Some("缺少 app_id / app_secret".into())
            } else {
                None
            }
        }
        ChannelKind::Webhook => None,
    }
}

impl ChannelManager {
    pub fn new(data_dir: PathBuf, runtime: Runtime, bus: AttentionBus) -> Result<Self, String> {
        let store = ChannelStore::from_path(&data_dir.join("channels.db"))
            .map_err(|e| format!("open channels store: {e}"))?;
        Self::with_store(data_dir, store, runtime, bus)
    }

    pub fn in_memory(
        data_dir: PathBuf,
        runtime: Runtime,
        bus: AttentionBus,
    ) -> Result<Self, String> {
        let store = ChannelStore::open_in_memory()
            .map_err(|e| format!("open in-memory channels store: {e}"))?;
        Self::with_store(data_dir, store, runtime, bus)
    }

    fn with_store(
        data_dir: PathBuf,
        store: ChannelStore,
        runtime: Runtime,
        bus: AttentionBus,
    ) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| format!("build channels http client: {e}"))?;
        Ok(Self {
            inner: Arc::new(ChannelManagerInner {
                store,
                runtime,
                bus,
                data_dir,
                http,
                statuses: RwLock::new(HashMap::new()),
                qr_states: RwLock::new(HashMap::new()),
                workers: Mutex::new(HashMap::new()),
                qr_tasks: Mutex::new(HashMap::new()),
                token_cache: Mutex::new(HashMap::new()),
            }),
        })
    }

    pub fn store(&self) -> &ChannelStore {
        &self.inner.store
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.inner.http
    }

    pub fn runtime(&self) -> &Runtime {
        &self.inner.runtime
    }

    pub async fn get_status(&self, channel_id: &str) -> ChannelRuntimeStatus {
        self.inner
            .statuses
            .read()
            .await
            .get(channel_id)
            .cloned()
            .unwrap_or_default()
    }

    pub async fn set_status(
        &self,
        channel_id: &str,
        updater: impl FnOnce(&mut ChannelRuntimeStatus),
    ) {
        let mut guard = self.inner.statuses.write().await;
        let entry = guard.entry(channel_id.to_owned()).or_default();
        updater(entry);
    }

    pub async fn get_qr_status(&self, channel_id: &str) -> QrLoginStatusView {
        self.inner
            .qr_states
            .read()
            .await
            .get(channel_id)
            .cloned()
            .unwrap_or_else(|| QrLoginStatusView {
                status: "idle".into(),
                message: "尚未发起扫码登录".into(),
                ..Default::default()
            })
    }

    pub async fn set_qr_status(&self, channel_id: &str, view: QrLoginStatusView) {
        self.inner
            .qr_states
            .write()
            .await
            .insert(channel_id.to_owned(), view);
    }

    pub async fn replace_qr_task(&self, channel_id: &str) -> watch::Receiver<bool> {
        let (tx, rx) = watch::channel(false);
        let mut guard = self.inner.qr_tasks.lock().await;
        if let Some(prev) = guard.insert(channel_id.to_owned(), tx) {
            let _ = prev.send(true);
        }
        rx
    }

    pub async fn cancel_qr_task(&self, channel_id: &str) {
        if let Some(prev) = self.inner.qr_tasks.lock().await.remove(channel_id) {
            let _ = prev.send(true);
        }
    }

    pub async fn get_cached_token(&self, cache_key: &str) -> Option<String> {
        let guard = self.inner.token_cache.lock().await;
        let entry = guard.get(cache_key)?;
        if Instant::now() < entry.expires_at {
            Some(entry.token.clone())
        } else {
            None
        }
    }

    pub async fn set_cached_token(&self, cache_key: String, token: String, expires_in_secs: u64) {
        let ttl = expires_in_secs.saturating_sub(120).max(30);
        let mut guard = self.inner.token_cache.lock().await;
        guard.insert(
            cache_key,
            CachedToken {
                token,
                expires_at: Instant::now() + Duration::from_secs(ttl),
            },
        );
    }

    pub async fn clear_cached_token(&self, cache_key: &str) {
        self.inner.token_cache.lock().await.remove(cache_key);
    }

    pub fn publish_channel_notice(
        &self,
        kind: ChannelKind,
        level: ServiceNoticeLevel,
        title: &str,
        detail: &str,
        agent_id: &str,
    ) {
        let category = match kind {
            ChannelKind::WechatIlink | ChannelKind::Wecom => "wechat",
            _ => "channel_hub",
        };
        let attention_level = match level {
            ServiceNoticeLevel::Error => AttentionLevel::L2,
            ServiceNoticeLevel::Warning => AttentionLevel::L1,
            ServiceNoticeLevel::Info => AttentionLevel::L1,
        };
        let _ = self.inner.bus.publish_notice(NewNotice {
            level,
            attention_level,
            category: category.into(),
            title: title.into(),
            detail: detail.into(),
            agent_id: agent_id.into(),
            agent_name: String::new(),
            session_id: String::new(),
            deduplicate: true,
        });
    }

    pub async fn view_for(&self, cfg: ChannelConfig) -> ChannelView {
        let mut status = self.get_status(&cfg.id).await;
        if status.connected_account.is_none() && cfg.kind == ChannelKind::WechatIlink {
            let bot_id = setting_str(&cfg.settings, "ilink_bot_id");
            if !bot_id.is_empty() {
                status.connected_account = Some(bot_id.to_owned());
            }
        }
        ChannelView {
            webhook_path: webhook_path_for(cfg.kind, &cfg.id),
            config: sanitize_settings_for_view(cfg.kind, &cfg.settings),
            kind_label: cfg.kind.display_label(),
            id: cfg.id,
            kind: cfg.kind,
            name: cfg.name,
            enabled: cfg.enabled,
            default_agent_id: cfg.default_agent_id,
            require_binding: cfg.require_binding,
            allowed_peers: cfg.allowed_peers,
            session_mode: cfg.session_mode,
            status,
            created_at: cfg.created_at,
            updated_at: cfg.updated_at,
        }
    }

    pub async fn list_views(&self) -> Result<Vec<ChannelView>, ChannelStoreError> {
        let list = self.inner.store.list_channels()?;
        let mut out = Vec::with_capacity(list.len());
        for ch in list {
            out.push(self.view_for(ch).await);
        }
        Ok(out)
    }

    pub async fn start_all_enabled(&self) {
        let Ok(list) = self.inner.store.list_channels() else {
            return;
        };
        for ch in list {
            self.sync_channel_worker(&ch.id).await;
        }
    }

    pub async fn sync_channel_worker(&self, channel_id: &str) {
        if let Some(prev) = self.inner.workers.lock().await.remove(channel_id) {
            let _ = prev.send(true);
        }
        self.clear_cached_token(&format!("wecom:{channel_id}"))
            .await;
        self.clear_cached_token(&format!("feishu:{channel_id}"))
            .await;

        let Ok(Some(cfg)) = self.inner.store.get_channel(channel_id) else {
            self.inner.statuses.write().await.remove(channel_id);
            return;
        };

        if !cfg.enabled {
            self.set_status(channel_id, |st| {
                st.state = ChannelRunState::Stopped;
                st.last_error = None;
            })
            .await;
            return;
        }

        match cfg.kind {
            ChannelKind::WechatIlink => {
                let token = setting_str(&cfg.settings, "bot_token");
                if token.is_empty() {
                    self.set_status(channel_id, |st| {
                        st.state = ChannelRunState::WaitingQr;
                        st.connected_account = None;
                        st.last_error = None;
                    })
                    .await;
                    return;
                }
                let bot_id = setting_str(&cfg.settings, "ilink_bot_id").to_owned();
                self.set_status(channel_id, |st| {
                    st.state = ChannelRunState::Starting;
                    if !bot_id.is_empty() {
                        st.connected_account = Some(bot_id);
                    }
                    st.last_error = None;
                })
                .await;
                let (tx, rx) = watch::channel(false);
                self.inner
                    .workers
                    .lock()
                    .await
                    .insert(channel_id.to_owned(), tx);
                let mgr = self.clone();
                let cid = channel_id.to_owned();
                tokio::spawn(async move {
                    wechat_ilink::run_polling_loop(mgr, cid, rx).await;
                });
            }
            ChannelKind::Telegram => {
                if let Some(err) = validate_required_settings(&cfg) {
                    self.set_status(channel_id, |st| {
                        st.state = ChannelRunState::Error;
                        st.last_error = Some(err);
                    })
                    .await;
                    return;
                }
                self.set_status(channel_id, |st| {
                    st.state = ChannelRunState::Starting;
                    st.last_error = None;
                })
                .await;
                let (tx, rx) = watch::channel(false);
                self.inner
                    .workers
                    .lock()
                    .await
                    .insert(channel_id.to_owned(), tx);
                let mgr = self.clone();
                let cid = channel_id.to_owned();
                tokio::spawn(async move {
                    telegram::run_polling_loop(mgr, cid, rx).await;
                });
            }
            ChannelKind::Wecom | ChannelKind::Feishu | ChannelKind::Webhook => {
                if let Some(err) = validate_required_settings(&cfg) {
                    self.set_status(channel_id, |st| {
                        st.state = ChannelRunState::Error;
                        st.last_error = Some(err);
                    })
                    .await;
                } else {
                    let account = match cfg.kind {
                        ChannelKind::Wecom => {
                            let corp = setting_str(&cfg.settings, "corp_id");
                            if corp.is_empty() {
                                Some("群机器人 Webhook".to_owned())
                            } else {
                                Some(corp.to_owned())
                            }
                        }
                        ChannelKind::Feishu => {
                            let app = setting_str(&cfg.settings, "app_id");
                            (!app.is_empty()).then(|| app.to_owned())
                        }
                        _ => None,
                    };
                    self.set_status(channel_id, |st| {
                        st.state = ChannelRunState::Connected;
                        st.connected_account = account;
                        st.last_error = None;
                    })
                    .await;
                }
            }
        }
    }

    pub async fn stop_channel_worker(&self, channel_id: &str) {
        if let Some(tx) = self.inner.workers.lock().await.remove(channel_id) {
            let _ = tx.send(true);
        }
        self.cancel_qr_task(channel_id).await;
    }

    pub async fn shutdown(&self) {
        let workers: Vec<watch::Sender<bool>> = self
            .inner
            .workers
            .lock()
            .await
            .drain()
            .map(|(_, v)| v)
            .collect();
        for tx in workers {
            let _ = tx.send(true);
        }
        let qrs: Vec<watch::Sender<bool>> = self
            .inner
            .qr_tasks
            .lock()
            .await
            .drain()
            .map(|(_, v)| v)
            .collect();
        for tx in qrs {
            let _ = tx.send(true);
        }
    }

    /// List legacy OpeniLink bindings (`<data_dir>/openilink.db`) if the file exists.
    pub fn list_legacy_openilink_bindings(&self) -> Vec<crate::openilink::OpeniLinkBinding> {
        let db_path = self.inner.data_dir.join("openilink.db");
        if !db_path.is_file() {
            return Vec::new();
        }
        OpeniLinkStore::from_path(&db_path)
            .and_then(|s| s.list())
            .unwrap_or_default()
    }

    fn lookup_legacy_openilink(&self, sender_id: &str) -> Option<(String, String)> {
        let db_path = self.inner.data_dir.join("openilink.db");
        if !db_path.is_file() {
            return None;
        }
        let store = OpeniLinkStore::from_path(&db_path).ok()?;
        let binding = store.get(sender_id).ok().flatten()?;
        Some((binding.agent_id, binding.user_alias))
    }

    /// Process an inbound message and automatically send the reply via the channel's outbound adapter.
    pub async fn handle_inbound(&self, msg: InboundMessage) -> Result<Option<String>, String> {
        let res = self.handle_inbound_inner(msg, true).await?;
        Ok(res.map(|(reply, _, _)| reply))
    }

    /// Process an inbound message synchronously and return `(reply_text, agent_id, session_id)`
    /// without invoking outbound delivery (used by synchronous Webhook responses).
    pub async fn handle_inbound_sync(
        &self,
        msg: InboundMessage,
    ) -> Result<Option<(String, String, String)>, String> {
        self.handle_inbound_inner(msg, false).await
    }

    async fn handle_inbound_inner(
        &self,
        msg: InboundMessage,
        send_outbound: bool,
    ) -> Result<Option<(String, String, String)>, String> {
        let Some(channel) = self
            .inner
            .store
            .get_channel(&msg.channel_id)
            .map_err(|e| e.to_string())?
        else {
            return Err(format!("channel '{}' not found", msg.channel_id));
        };
        if !channel.enabled {
            return Ok(None);
        }

        if !msg.external_msg_id.trim().is_empty() {
            let fresh = self
                .inner
                .store
                .record_seen_message(&channel.id, &msg.external_msg_id)
                .map_err(|e| e.to_string())?;
            if !fresh {
                return Ok(None);
            }
        }

        let binding = self
            .inner
            .store
            .resolve_binding(&channel.id, &msg.sender_id)
            .map_err(|e| e.to_string())?;
        let legacy_binding = if binding.is_none() && channel.kind == ChannelKind::WechatIlink {
            self.lookup_legacy_openilink(&msg.sender_id)
        } else {
            None
        };
        let has_any_binding = binding.is_some() || legacy_binding.is_some();

        if !channel.allowed_peers.is_empty() && !has_any_binding {
            let sender_ok = channel.allowed_peers.iter().any(|p| p == &msg.sender_id);
            let chat_ok = channel.allowed_peers.iter().any(|p| p == &msg.chat_id);
            if !sender_ok && !chat_ok {
                tracing::warn!(
                    channel_id = %channel.id,
                    sender_id = %msg.sender_id,
                    chat_id = %msg.chat_id,
                    "blocked inbound message from peer outside allowlist"
                );
                return Ok(None);
            }
        }

        if channel.require_binding && !has_any_binding {
            let notice =
                "当前账号尚未绑定 Astmora 智能体，请联系管理员在设置 → 消息通道中添加绑定。"
                    .to_owned();
            if send_outbound {
                let _ = self
                    .send_outbound_message(
                        &channel,
                        &msg.chat_id,
                        &msg.sender_id,
                        &notice,
                        &msg.reply_context,
                    )
                    .await;
            }
            return Ok(Some((
                notice,
                HUB_AGENT_ID.to_owned(),
                MAIN_SESSION_ID.to_owned(),
            )));
        }

        let requested_agent = binding
            .as_ref()
            .map(|b| b.agent_id.clone())
            .or_else(|| legacy_binding.as_ref().map(|(a, _)| a.clone()))
            .unwrap_or_else(|| channel.default_agent_id.clone());

        let agent_id = if self.inner.runtime.agents().get(&requested_agent).is_ok() {
            requested_agent
        } else {
            HUB_AGENT_ID.to_owned()
        };

        let effective_mode = binding
            .as_ref()
            .and_then(|b| b.session_mode_override)
            .unwrap_or(channel.session_mode);

        let now = Utc::now().to_rfc3339();
        self.set_status(&channel.id, |st| {
            st.inbound_count = st.inbound_count.saturating_add(1);
            st.last_event_at = Some(now.clone());
        })
        .await;

        let trimmed_text = msg.text.trim();
        let peer_key = if msg.chat_id.trim().is_empty() {
            msg.sender_id.trim()
        } else {
            msg.chat_id.trim()
        };

        // Built-in slash commands
        let cmd_token = trimmed_text
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if cmd_token == "/new" || cmd_token == "/reset" {
            let _ = self.inner.store.clear_peer_sessions(&channel.id, peer_key);
            let reply = "已开启全新会话，接下来的消息将在新上下文中处理。".to_owned();
            if send_outbound {
                self.deliver_and_count(&channel, &msg, &reply).await?;
            }
            return Ok(Some((reply, agent_id, String::new())));
        }
        if cmd_token == "/status" {
            let mode_label = match effective_mode {
                SessionMode::PerPeer => "独立会话 (per_peer)",
                SessionMode::Main => "共享主会话 (main)",
            };
            let reply = format!(
                "通道：{} ({})\n智能体：{}\n会话模式：{}",
                channel.name,
                channel.kind.display_label(),
                agent_id,
                mode_label
            );
            if send_outbound {
                self.deliver_and_count(&channel, &msg, &reply).await?;
            }
            return Ok(Some((reply, agent_id, String::new())));
        }
        if cmd_token == "/stop" {
            let target_session = match effective_mode {
                SessionMode::Main => MAIN_SESSION_ID.to_owned(),
                SessionMode::PerPeer => self
                    .inner
                    .store
                    .get_session_id(&channel.id, peer_key, &agent_id)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| MAIN_SESSION_ID.to_owned()),
            };
            let _ = self.inner.runtime.stop(&agent_id, &target_session);
            let reply = "已发送停止指令。".to_owned();
            if send_outbound {
                self.deliver_and_count(&channel, &msg, &reply).await?;
            }
            return Ok(Some((reply, agent_id, target_session)));
        }

        if trimmed_text.is_empty() {
            return Ok(None);
        }

        let session_id = match effective_mode {
            SessionMode::Main => {
                self.inner
                    .runtime
                    .sessions()
                    .load_or_create_main(&agent_id)
                    .await
                    .map_err(|e| format!("load main session for '{agent_id}': {e}"))?;
                MAIN_SESSION_ID.to_owned()
            }
            SessionMode::PerPeer => {
                let existing = self
                    .inner
                    .store
                    .get_session_id(&channel.id, peer_key, &agent_id)
                    .ok()
                    .flatten();
                let valid_existing = match existing {
                    Some(sid)
                        if self
                            .inner
                            .runtime
                            .sessions()
                            .get(&agent_id, &sid)
                            .await
                            .is_ok() =>
                    {
                        Some(sid)
                    }
                    _ => None,
                };
                match valid_existing {
                    Some(sid) => sid,
                    None => {
                        let sender_label = binding
                            .as_ref()
                            .map(|b| b.user_alias.trim())
                            .filter(|s| !s.is_empty())
                            .or_else(|| {
                                legacy_binding
                                    .as_ref()
                                    .map(|(_, alias)| alias.trim())
                                    .filter(|s| !s.is_empty())
                            })
                            .or_else(|| {
                                let s = msg.sender_name.trim();
                                (!s.is_empty()).then_some(s)
                            })
                            .unwrap_or(peer_key);
                        let title = format!("{} · {}", channel.name, sender_label);
                        let created = self
                            .inner
                            .runtime
                            .create_chat_session(&agent_id, Some(&title))
                            .await
                            .map_err(|e| format!("create channel session: {e}"))?;
                        let _ = self.inner.store.set_session_id(
                            &channel.id,
                            peer_key,
                            &agent_id,
                            &created.id,
                        );
                        created.id
                    }
                }
            }
        };

        let sender_display = binding
            .as_ref()
            .map(|b| b.user_alias.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let s = msg.sender_name.trim();
                (!s.is_empty()).then_some(s)
            })
            .unwrap_or(&msg.sender_id);

        let prompt_message = match effective_mode {
            SessionMode::Main => format!(
                "[来自 {} · {}]\n{}",
                channel.kind.display_label(),
                sender_display,
                trimmed_text
            ),
            SessionMode::PerPeer => trimmed_text.to_owned(),
        };

        let typing_guard = if send_outbound {
            self.start_typing_keepalive(&channel, &msg)
        } else {
            None
        };

        let turn_res = self
            .inner
            .runtime
            .run_turn(
                TurnRequest {
                    agent_id: agent_id.clone(),
                    session_id: session_id.clone(),
                    message: prompt_message,
                    images: Vec::new(),
                    model_override: None,
                },
                None,
            )
            .await;

        let reply_text = match turn_res {
            Ok(outcome) => {
                if outcome.content.trim().is_empty() {
                    "（已完成处理，但智能体未返回文本内容）".to_owned()
                } else {
                    outcome.content
                }
            }
            Err(err) => {
                let err_str = err.to_string();
                self.publish_channel_notice(
                    channel.kind,
                    ServiceNoticeLevel::Error,
                    &format!("{} 处理消息失败", channel.name),
                    &err_str,
                    &agent_id,
                );
                format!("处理请求时出错：{err_str}")
            }
        };

        if send_outbound {
            let deliver_res = self.deliver_and_count(&channel, &msg, &reply_text).await;
            if let Some(guard) = typing_guard {
                guard.finish(self, &channel, &msg).await;
            }
            deliver_res?;
        }
        Ok(Some((reply_text, agent_id, session_id)))
    }

    fn start_typing_keepalive(
        &self,
        channel: &ChannelConfig,
        msg: &InboundMessage,
    ) -> Option<TypingGuard> {
        let interval = match channel.kind {
            ChannelKind::WechatIlink => Duration::from_secs(5),
            ChannelKind::Telegram => Duration::from_secs(4),
            _ => return None,
        };

        let (stop_tx, mut stop_rx) = watch::channel(false);
        let sent_start = Arc::new(AtomicBool::new(false));
        let sent_flag = sent_start.clone();
        let mgr = self.clone();
        let ch = channel.clone();
        let sender_id = msg.sender_id.clone();
        let chat_id = msg.chat_id.clone();
        let reply_context = msg.reply_context.clone();

        tokio::spawn(async move {
            while !*stop_rx.borrow() {
                let res = match ch.kind {
                    ChannelKind::WechatIlink => {
                        let target = if !sender_id.trim().is_empty() {
                            sender_id.as_str()
                        } else {
                            chat_id.as_str()
                        };
                        tokio::select! {
                            _ = stop_rx.changed() => break,
                            r = wechat_ilink::send_typing(&mgr, &ch, target, &reply_context, true) => r,
                        }
                    }
                    ChannelKind::Telegram => {
                        let target = if !chat_id.trim().is_empty() {
                            chat_id.as_str()
                        } else {
                            sender_id.as_str()
                        };
                        tokio::select! {
                            _ = stop_rx.changed() => break,
                            r = telegram::send_typing(&mgr, &ch, target) => r,
                        }
                    }
                    _ => break,
                };
                match res {
                    Ok(()) => sent_flag.store(true, Ordering::Release),
                    Err(err) => {
                        tracing::debug!(%err, channel_id = %ch.id, "send typing indicator failed");
                    }
                }
                tokio::select! {
                    _ = stop_rx.changed() => break,
                    _ = tokio::time::sleep(interval) => {}
                }
            }
        });

        Some(TypingGuard {
            stop_tx,
            sent_start,
        })
    }

    async fn deliver_and_count(
        &self,
        channel: &ChannelConfig,
        msg: &InboundMessage,
        reply_text: &str,
    ) -> Result<(), String> {
        let res = self
            .send_outbound_message(
                channel,
                &msg.chat_id,
                &msg.sender_id,
                reply_text,
                &msg.reply_context,
            )
            .await;
        match res {
            Ok(()) => {
                let now = Utc::now().to_rfc3339();
                self.set_status(&channel.id, |st| {
                    st.outbound_count = st.outbound_count.saturating_add(1);
                    st.last_event_at = Some(now);
                    st.last_error = None;
                })
                .await;
                Ok(())
            }
            Err(err) => {
                self.set_status(&channel.id, |st| {
                    st.last_error = Some(err.clone());
                })
                .await;
                self.publish_channel_notice(
                    channel.kind,
                    ServiceNoticeLevel::Error,
                    &format!("{} 回复发送失败", channel.name),
                    &err,
                    &channel.default_agent_id,
                );
                Err(err)
            }
        }
    }

    pub async fn send_outbound_message(
        &self,
        channel: &ChannelConfig,
        chat_id: &str,
        sender_id: &str,
        text: &str,
        reply_context: &Value,
    ) -> Result<(), String> {
        match channel.kind {
            ChannelKind::WechatIlink => {
                let target = if !sender_id.trim().is_empty() {
                    sender_id
                } else {
                    chat_id
                };
                wechat_ilink::send_text(self, channel, target, text, reply_context).await
            }
            ChannelKind::Wecom => {
                let target = if !sender_id.trim().is_empty() {
                    sender_id
                } else {
                    chat_id
                };
                wecom::send_text(self, channel, target, text).await
            }
            ChannelKind::Feishu => {
                let target = if !sender_id.trim().is_empty() {
                    sender_id
                } else {
                    chat_id
                };
                feishu::send_text(self, channel, target, text, reply_context).await
            }
            ChannelKind::Telegram => {
                let target = if !chat_id.trim().is_empty() {
                    chat_id
                } else {
                    sender_id
                };
                telegram::send_text(self, channel, target, text, reply_context).await
            }
            ChannelKind::Webhook => {
                webhook::send_text(self, channel, chat_id, sender_id, text, reply_context).await
            }
        }
    }

    pub async fn test_send(&self, channel_id: &str, to: &str, text: &str) -> Result<(), String> {
        let channel = self
            .inner
            .store
            .get_channel(channel_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("channel '{channel_id}' not found"))?;
        let target = to.trim();
        let body = if text.trim().is_empty() {
            "Astmora 消息通道连通性测试"
        } else {
            text.trim()
        };
        let empty = Value::Object(Map::new());
        self.send_outbound_message(&channel, target, target, body, &empty)
            .await?;
        let now = Utc::now().to_rfc3339();
        self.set_status(&channel.id, |st| {
            st.outbound_count = st.outbound_count.saturating_add(1);
            st.last_event_at = Some(now);
            st.last_error = None;
        })
        .await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sanitize_and_preserve_secrets_works() {
        let existing = json!({
            "corp_id": "ww1",
            "corp_secret": "sec-old",
            "callback_token": "tok-old"
        });
        let incoming = json!({
            "corp_id": "ww2",
            "corp_secret": "",
            "callback_token": "tok-new",
            "encoding_aes_key": "   "
        });
        let merged = merge_settings_preserving_secrets(ChannelKind::Wecom, &existing, &incoming);
        assert_eq!(merged["corp_id"], json!("ww2"));
        assert_eq!(merged["corp_secret"], json!("sec-old"));
        assert_eq!(merged["callback_token"], json!("tok-new"));
        assert!(merged.get("encoding_aes_key").is_none());

        let sanitized = sanitize_settings_for_view(ChannelKind::Wecom, &merged);
        assert!(sanitized.get("corp_secret").is_none());
        assert!(sanitized.get("callback_token").is_none());
        assert_eq!(sanitized["has_corp_secret"], json!(true));
        assert_eq!(sanitized["has_callback_token"], json!(true));
        assert_eq!(sanitized["has_encoding_aes_key"], json!(false));
    }
}
