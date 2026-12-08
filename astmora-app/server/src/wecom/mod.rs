//! WeCom (企业微信) AI Bot WebSocket long-connection subsystem.
//!
//! Connects outbound to `wss://openws.work.weixin.qq.com` (or a configured endpoint),
//! authenticates via `aibot_subscribe`, maintains 30s `ping` heartbeats, routes
//! inbound messages to Astmora agents with streaming `aibot_respond_msg` updates,
//! and supports active markdown pushes via `aibot_send_msg`.

pub mod protocol;
pub mod store;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use chrono::Utc;
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot, Mutex, Notify};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::{
    config::{ConfigStore, UpsertConfigItem},
    domain::{
        validate_id, CredentialKind, CredentialScope, CredentialStore, DomainError, HotSession,
        UpsertCredentialRequest, MAIN_SESSION_ID,
    },
    runtime::{Runtime, RuntimeEvent, TurnRequest},
};

use protocol::{
    build_ping_frame, build_send_markdown_frame, build_stream_reply_frame, build_subscribe_frame,
    build_welcome_reply_frame, generate_req_id, parse_incoming_message, sanitize_json_frame,
    WsFrame, CMD_EVENT_CALLBACK, CMD_MSG_CALLBACK, CMD_PING, CMD_SUBSCRIBE, DEFAULT_WECOM_WS_URL,
};
pub use store::{WeComBinding, WeComStore, WeComStoreError};

pub const CREDENTIAL_ID_WECOM: &str = "wecom-aibot";
pub const CONFIG_KEY_WECOM_ENABLED: &str = "ASTMORA_PLUGIN_WECOM_AIBOT_ENABLED";
pub const DEFAULT_WELCOME_TEXT: &str =
    "你好！我是 Astmora 智能助手。直接发消息即可与智能体对话，发送 /help 查看快捷命令。";

const DEFAULT_AGENT_ID: &str = "intelligence-hub";
const HEARTBEAT_INTERVAL_SECS: u64 = 30;
const MAX_MISSED_PONGS: u32 = 2;
const MAX_AUTH_FAILURE_ATTEMPTS: u32 = 5;
const REPLY_ACK_TIMEOUT_SECS: u64 = 6;
const MAX_REPLY_QUEUE_SIZE: usize = 500;
const DEDUP_MSGID_CAP: usize = 512;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WeComStatus {
    pub enabled: bool,
    pub configured: bool,
    pub credential_saved: bool,
    pub connected: bool,
    pub authenticated: bool,
    pub state: String,
    pub bot_id: String,
    pub ws_url: String,
    pub default_agent_id: String,
    pub welcome_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_at: Option<String>,
    pub messages_received: u64,
    pub messages_replied: u64,
    pub bindings_count: usize,
    pub reconnect_attempts: u32,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdateWeComConfigParams {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub bot_id: Option<String>,
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default)]
    pub ws_url: Option<String>,
    #[serde(default)]
    pub default_agent_id: Option<String>,
    #[serde(default)]
    pub welcome_text: Option<String>,
}

#[derive(Clone, Debug)]
struct WeComResolvedConfig {
    enabled: bool,
    credential_saved: bool,
    bot_id: String,
    secret: String,
    ws_url: String,
    default_agent_id: String,
    welcome_text: String,
}

impl WeComResolvedConfig {
    fn is_configured(&self) -> bool {
        !self.bot_id.is_empty() && !self.secret.is_empty()
    }
}

enum OutboundCmd {
    Reply {
        req_id: String,
        frame: Value,
        skip_if_busy: bool,
        ack_tx: Option<oneshot::Sender<Result<WsFrame, String>>>,
    },
}

struct LiveState {
    connected: bool,
    authenticated: bool,
    state: String,
    last_error: Option<String>,
    last_connected_at: Option<String>,
    last_message_at: Option<String>,
    messages_received: u64,
    messages_replied: u64,
    reconnect_attempts: u32,
    outbound_tx: Option<mpsc::UnboundedSender<OutboundCmd>>,
}

impl Default for LiveState {
    fn default() -> Self {
        Self {
            connected: false,
            authenticated: false,
            state: "disabled".to_owned(),
            last_error: None,
            last_connected_at: None,
            last_message_at: None,
            messages_received: 0,
            messages_replied: 0,
            reconnect_attempts: 0,
            outbound_tx: None,
        }
    }
}

struct WeComInner {
    runtime: Runtime,
    config: ConfigStore,
    credentials: CredentialStore,
    db_path: PathBuf,
    live: Mutex<LiveState>,
    reload_notify: Notify,
    reload_gen: AtomicU64,
    shutdown: AtomicBool,
    supervisor: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[derive(Clone)]
pub struct WeComBridge {
    inner: Arc<WeComInner>,
}

fn parse_bool_flag(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

fn validate_ws_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_WECOM_WS_URL.to_owned());
    }
    let parsed =
        reqwest::Url::parse(trimmed).map_err(|e| format!("企业微信 WebSocket 地址无效: {e}"))?;
    if parsed.scheme() != "ws" && parsed.scheme() != "wss" {
        return Err("企业微信 WebSocket 地址必须以 ws:// 或 wss:// 开头".to_owned());
    }
    if parsed.host_str().map(str::trim).unwrap_or("").is_empty() {
        return Err("企业微信 WebSocket 地址缺少有效主机名".to_owned());
    }
    Ok(trimmed.trim_end_matches('/').to_owned())
}

fn sanitize_session_segment(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

impl WeComBridge {
    pub fn new(runtime: Runtime, config: ConfigStore, credentials: CredentialStore) -> Self {
        let db_path = runtime.agents().paths().data_dir().join("wecom.db");
        Self {
            inner: Arc::new(WeComInner {
                runtime,
                config,
                credentials,
                db_path,
                live: Mutex::new(LiveState::default()),
                reload_notify: Notify::new(),
                reload_gen: AtomicU64::new(0),
                shutdown: AtomicBool::new(false),
                supervisor: Mutex::new(None),
            }),
        }
    }

    pub fn open_store(&self) -> Result<WeComStore, WeComStoreError> {
        WeComStore::from_path(&self.inner.db_path)
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.is_enabled()
    }

    pub fn list_agent_options(&self) -> Vec<(String, String)> {
        let Ok(mut agents) = self.inner.runtime.agents().list() else {
            return vec![(
                DEFAULT_AGENT_ID.to_owned(),
                format!("智能中枢 ({DEFAULT_AGENT_ID})"),
            )];
        };
        if agents.is_empty() {
            return vec![(
                DEFAULT_AGENT_ID.to_owned(),
                format!("智能中枢 ({DEFAULT_AGENT_ID})"),
            )];
        }
        agents.sort_by(|a, b| {
            let a_hub = a.is_hub || a.id == DEFAULT_AGENT_ID;
            let b_hub = b.is_hub || b.id == DEFAULT_AGENT_ID;
            b_hub.cmp(&a_hub).then_with(|| a.id.cmp(&b.id))
        });
        agents
            .into_iter()
            .map(|a| {
                let display = a
                    .nickname
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(a.name.trim());
                let label = if display.is_empty() || display == a.id {
                    a.id.clone()
                } else {
                    format!("{display} ({})", a.id)
                };
                (a.id, label)
            })
            .collect()
    }

    pub async fn status(&self) -> WeComStatus {
        let cfg = self.inner.resolve_config();
        let bindings_count = self
            .open_store()
            .and_then(|s| s.list())
            .map(|items| items.len())
            .unwrap_or(0);
        let live = self.inner.live.lock().await;
        let state = if !cfg.enabled {
            "disabled".to_owned()
        } else if !cfg.is_configured() {
            "unconfigured".to_owned()
        } else if live.state == "disabled" {
            "idle".to_owned()
        } else {
            live.state.clone()
        };
        WeComStatus {
            enabled: cfg.enabled,
            configured: cfg.is_configured(),
            credential_saved: cfg.credential_saved,
            connected: cfg.enabled && live.connected,
            authenticated: cfg.enabled && live.authenticated,
            state,
            bot_id: cfg.bot_id,
            ws_url: cfg.ws_url,
            default_agent_id: cfg.default_agent_id,
            welcome_text: cfg.welcome_text,
            last_error: live.last_error.clone(),
            last_connected_at: live.last_connected_at.clone(),
            last_message_at: live.last_message_at.clone(),
            messages_received: live.messages_received,
            messages_replied: live.messages_replied,
            bindings_count,
            reconnect_attempts: live.reconnect_attempts,
        }
    }

    pub async fn start_if_configured(&self) {
        let cfg = self.inner.resolve_config();
        if cfg.enabled && cfg.is_configured() {
            self.ensure_supervisor_started().await;
        }
    }

    pub async fn trigger_reload(&self) {
        let cfg = self.inner.resolve_config();
        self.inner.reload_gen.fetch_add(1, Ordering::SeqCst);
        self.inner.reload_notify.notify_waiters();
        if cfg.enabled && cfg.is_configured() {
            self.ensure_supervisor_started().await;
        }
    }

    pub async fn reconnect(&self) -> Result<WeComStatus, String> {
        let cfg = self.inner.resolve_config();
        if !cfg.enabled {
            return Err("企业微信智能机器人通道当前已停用，请先开启开关".to_owned());
        }
        if !cfg.is_configured() {
            return Err("请先配置企业微信机器人的 Bot ID 和 Secret".to_owned());
        }
        self.trigger_reload().await;
        tokio::time::sleep(Duration::from_millis(120)).await;
        Ok(self.status().await)
    }

    pub async fn save_config(
        &self,
        params: UpdateWeComConfigParams,
    ) -> Result<WeComStatus, String> {
        let existing = self.inner.resolve_config();

        let next_bot_id = match params.bot_id {
            Some(ref raw) => raw.trim().to_owned(),
            None => existing.bot_id.clone(),
        };
        let next_ws_url = match params.ws_url {
            Some(ref raw) => validate_ws_url(raw)?,
            None => existing.ws_url.clone(),
        };
        let next_agent_id = match params.default_agent_id {
            Some(ref raw) if !raw.trim().is_empty() => {
                let candidate = raw.trim().to_owned();
                if self.inner.runtime.agents().get(&candidate).is_err() {
                    return Err(format!("默认路由智能体 `{candidate}` 不存在"));
                }
                candidate
            }
            Some(_) => DEFAULT_AGENT_ID.to_owned(),
            None => existing.default_agent_id.clone(),
        };
        let next_welcome = match params.welcome_text {
            Some(ref raw) => raw.trim().to_owned(),
            None => existing.welcome_text.clone(),
        };
        let next_secret_opt = params
            .secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let has_secret = next_secret_opt.is_some() || !existing.secret.is_empty();

        let target_enabled = params.enabled.unwrap_or(existing.enabled);
        let connection_changed = target_enabled != existing.enabled
            || next_bot_id != existing.bot_id
            || next_ws_url != existing.ws_url
            || next_secret_opt.is_some();
        let updating_fields = !next_bot_id.is_empty()
            || next_secret_opt.is_some()
            || params.ws_url.is_some()
            || params.default_agent_id.is_some()
            || params.welcome_text.is_some();

        if target_enabled && (next_bot_id.is_empty() || !has_secret) {
            return Err("启用企业微信智能机器人前请填写有效的 Bot ID 和 Secret".to_owned());
        }

        if updating_fields {
            if next_bot_id.is_empty() {
                return Err("请填写企业微信智能机器人的 Bot ID".to_owned());
            }
            let mut public_fields = std::collections::BTreeMap::new();
            public_fields.insert("bot_id".to_owned(), next_bot_id);
            public_fields.insert("ws_url".to_owned(), next_ws_url.clone());
            public_fields.insert("default_agent_id".to_owned(), next_agent_id.clone());
            public_fields.insert("welcome_text".to_owned(), next_welcome);

            let mut secrets = std::collections::BTreeMap::new();
            if let Some(sec) = next_secret_opt {
                secrets.insert("secret".to_owned(), sec);
            }

            let req = UpsertCredentialRequest {
                id: CREDENTIAL_ID_WECOM.to_owned(),
                name: Some("企业微信智能机器人".to_owned()),
                kind: Some(CredentialKind::Custom),
                system: Some("wecom".to_owned()),
                base_url: Some(next_ws_url),
                allowed_hosts: None,
                tags: Some(vec![
                    "wecom".to_owned(),
                    "im".to_owned(),
                    "channel".to_owned(),
                ]),
                description: Some(
                    "企业微信智能机器人 WebSocket 长连接凭证（Bot ID / Secret）".to_owned(),
                ),
                scope: Some(CredentialScope::Global),
                public_fields: Some(public_fields),
                secrets: if secrets.is_empty() {
                    None
                } else {
                    Some(secrets)
                },
                merge_secrets: true,
                remove_secret_fields: Vec::new(),
                env_mapping: None,
                auth_spec: None,
                require_approval: Some(false),
                enabled: Some(true),
                expires_at: None,
                created_by: Some("user".to_owned()),
            };
            self.inner
                .credentials
                .upsert(req)
                .map_err(|e| format!("保存企业微信凭证失败: {e}"))?;
        }

        if next_agent_id != existing.default_agent_id {
            if let Ok(store) = self.open_store() {
                if let Ok(bindings) = store.list() {
                    for mut b in bindings {
                        if b.agent_id == existing.default_agent_id {
                            b.agent_id = next_agent_id.clone();
                            let _ = store.upsert(b);
                        }
                    }
                }
            }
        }

        if let Some(enabled) = params.enabled {
            self.inner
                .config
                .upsert_item(UpsertConfigItem {
                    key: CONFIG_KEY_WECOM_ENABLED.to_owned(),
                    value: if enabled { "true" } else { "false" }.to_owned(),
                    category: Some("plugins".to_owned()),
                    description: Some("是否启用内置企业微信智能机器人（长连接）通道".to_owned()),
                    is_secret: Some(false),
                    inject_env: Some(false),
                    enabled: Some(true),
                    preserve_secret_if_empty: false,
                })
                .map_err(|e| format!("保存企业微信开关状态失败: {e}"))?;
        }

        let already_authed = self.inner.live.lock().await.authenticated;
        if connection_changed || (target_enabled && !already_authed) {
            {
                let mut live = self.inner.live.lock().await;
                live.last_error = None;
                if target_enabled {
                    live.state = "connecting".to_owned();
                } else {
                    live.state = "disabled".to_owned();
                    live.connected = false;
                    live.authenticated = false;
                }
            }
            self.trigger_reload().await;
        }
        Ok(self.status().await)
    }

    pub async fn send_markdown(&self, chatid: &str, content: &str) -> Result<WsFrame, String> {
        let chatid = chatid.trim();
        let content = content.trim();
        if chatid.is_empty() {
            return Err("chatid 不能为空".to_owned());
        }
        if content.is_empty() {
            return Err("发送内容不能为空".to_owned());
        }
        let tx = {
            let live = self.inner.live.lock().await;
            if !live.authenticated {
                return Err("企业微信长连接尚未完成认证，无法主动推送消息".to_owned());
            }
            live.outbound_tx.clone()
        }
        .ok_or_else(|| "企业微信长连接未连接".to_owned())?;

        let req_id = generate_req_id(protocol::CMD_SEND_MSG);
        let frame = build_send_markdown_frame(&req_id, chatid, content);
        send_and_wait_ack(&tx, req_id, frame, false).await
    }

    pub async fn shutdown(&self) {
        self.inner.shutdown.store(true, Ordering::SeqCst);
        self.inner.reload_gen.fetch_add(1, Ordering::SeqCst);
        self.inner.reload_notify.notify_waiters();
        let handle = {
            let mut guard = self.inner.supervisor.lock().await;
            guard.take()
        };
        if let Some(h) = handle {
            let mut h = h;
            tokio::select! {
                _ = &mut h => {},
                _ = tokio::time::sleep(Duration::from_millis(800)) => {
                    h.abort();
                }
            }
        }
    }

    async fn ensure_supervisor_started(&self) {
        let mut guard = self.inner.supervisor.lock().await;
        let alive = guard.as_ref().is_some_and(|h| !h.is_finished());
        if !alive {
            let inner = self.inner.clone();
            *guard = Some(tokio::spawn(run_supervisor_loop(inner)));
        }
    }
}

impl WeComInner {
    fn is_enabled(&self) -> bool {
        self.config
            .get_enabled_value(CONFIG_KEY_WECOM_ENABLED)
            .and_then(|v| parse_bool_flag(&v))
            .unwrap_or(false)
    }

    fn resolve_config(&self) -> WeComResolvedConfig {
        let enabled = self.is_enabled();
        let resolved = self.credentials.resolve_unscoped(CREDENTIAL_ID_WECOM).ok();
        match resolved {
            Some(cred) if cred.view.enabled && !cred.view.is_expired => {
                let bot_id = cred.field("bot_id").map(str::trim).unwrap_or("").to_owned();
                let secret = cred.field("secret").map(str::trim).unwrap_or("").to_owned();
                let ws_url = cred
                    .field("ws_url")
                    .and_then(|s| validate_ws_url(s).ok())
                    .unwrap_or_else(|| DEFAULT_WECOM_WS_URL.to_owned());
                let default_agent_id = cred
                    .field("default_agent_id")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(DEFAULT_AGENT_ID)
                    .to_owned();
                let welcome_text = cred
                    .field("welcome_text")
                    .map(str::trim)
                    .map(str::to_owned)
                    .unwrap_or_else(|| DEFAULT_WELCOME_TEXT.to_owned());
                let credential_saved = !bot_id.is_empty() && !secret.is_empty();
                WeComResolvedConfig {
                    enabled,
                    credential_saved,
                    bot_id,
                    secret,
                    ws_url,
                    default_agent_id,
                    welcome_text,
                }
            }
            _ => WeComResolvedConfig {
                enabled,
                credential_saved: false,
                bot_id: String::new(),
                secret: String::new(),
                ws_url: DEFAULT_WECOM_WS_URL.to_owned(),
                default_agent_id: DEFAULT_AGENT_ID.to_owned(),
                welcome_text: DEFAULT_WELCOME_TEXT.to_owned(),
            },
        }
    }
}

enum SessionExit {
    Shutdown,
    ReloadRequested,
    PeerDisconnected,
    AuthFailed(String),
    Disconnected(String),
}

struct QueuedReply {
    frame: Value,
    ack_tx: Option<oneshot::Sender<Result<WsFrame, String>>>,
}

struct PendingAck {
    deadline: Instant,
    ack_tx: Option<oneshot::Sender<Result<WsFrame, String>>>,
}

async fn send_and_wait_ack(
    tx: &mpsc::UnboundedSender<OutboundCmd>,
    req_id: String,
    frame: Value,
    skip_if_busy: bool,
) -> Result<WsFrame, String> {
    let (ack_tx, ack_rx) = oneshot::channel();
    tx.send(OutboundCmd::Reply {
        req_id,
        frame,
        skip_if_busy,
        ack_tx: Some(ack_tx),
    })
    .map_err(|_| "企业微信长连接发送通道已关闭".to_owned())?;
    match tokio::time::timeout(Duration::from_secs(REPLY_ACK_TIMEOUT_SECS + 2), ack_rx).await {
        Ok(Ok(res)) => res,
        Ok(Err(_)) => Err("等待企业微信回执时连接已断开".to_owned()),
        Err(_) => Err("等待企业微信回执超时".to_owned()),
    }
}

fn send_fire_and_forget(
    tx: &mpsc::UnboundedSender<OutboundCmd>,
    req_id: String,
    frame: Value,
    skip_if_busy: bool,
) {
    let _ = tx.send(OutboundCmd::Reply {
        req_id,
        frame,
        skip_if_busy,
        ack_tx: None,
    });
}

async fn run_supervisor_loop(inner: Arc<WeComInner>) {
    let mut auth_failures: u32 = 0;
    let mut reconnect_attempts: u32 = 0;

    loop {
        if inner.shutdown.load(Ordering::SeqCst) {
            break;
        }
        let gen_before = inner.reload_gen.load(Ordering::SeqCst);
        let cfg = inner.resolve_config();

        if !cfg.enabled {
            let mut live = inner.live.lock().await;
            live.connected = false;
            live.authenticated = false;
            live.state = "disabled".to_owned();
            live.last_error = None;
            live.reconnect_attempts = 0;
            live.outbound_tx = None;
            drop(live);
            auth_failures = 0;
            reconnect_attempts = 0;
            wait_for_reload_or_shutdown(&inner, gen_before).await;
            continue;
        }

        if !cfg.is_configured() {
            let mut live = inner.live.lock().await;
            live.connected = false;
            live.authenticated = false;
            live.state = "unconfigured".to_owned();
            live.last_error = Some("缺少企业微信 Bot ID 或 Secret".to_owned());
            live.outbound_tx = None;
            drop(live);
            wait_for_reload_or_shutdown(&inner, gen_before).await;
            continue;
        }

        {
            let mut live = inner.live.lock().await;
            live.state = "connecting".to_owned();
            live.connected = false;
            live.authenticated = false;
            live.outbound_tx = None;
        }

        match run_ws_session(&inner, &cfg, gen_before).await {
            SessionExit::Shutdown => break,
            SessionExit::ReloadRequested => {
                auth_failures = 0;
                reconnect_attempts = 0;
                continue;
            }
            SessionExit::PeerDisconnected => {
                let mut live = inner.live.lock().await;
                live.connected = false;
                live.authenticated = false;
                live.state = "disconnected_by_peer".to_owned();
                live.last_error = Some(
                    "检测到同 Bot ID 在别处建立了新连接，当前连接已被踢下线（已停止自动重连）"
                        .to_owned(),
                );
                live.outbound_tx = None;
                drop(live);
                wait_for_reload_or_shutdown(&inner, gen_before).await;
                auth_failures = 0;
                reconnect_attempts = 0;
            }
            SessionExit::AuthFailed(reason) => {
                auth_failures += 1;
                {
                    let mut live = inner.live.lock().await;
                    live.connected = false;
                    live.authenticated = false;
                    live.state = "auth_failed".to_owned();
                    live.last_error = Some(reason.clone());
                    live.reconnect_attempts = auth_failures;
                    live.outbound_tx = None;
                }
                if auth_failures >= MAX_AUTH_FAILURE_ATTEMPTS {
                    tracing::error!(
                        attempts = auth_failures,
                        %reason,
                        "wecom aibot auth failed repeatedly; pausing auto-reconnect until config update"
                    );
                    wait_for_reload_or_shutdown(&inner, gen_before).await;
                    auth_failures = 0;
                    reconnect_attempts = 0;
                    continue;
                }
                let delay_secs = (1u64 << (auth_failures - 1)).min(30);
                if wait_backoff_or_reload(&inner, gen_before, Duration::from_secs(delay_secs)).await
                {
                    auth_failures = 0;
                    reconnect_attempts = 0;
                }
            }
            SessionExit::Disconnected(reason) => {
                // If session had authenticated cleanly, reset auth failure counter.
                let was_authed = inner.live.lock().await.authenticated;
                if was_authed {
                    reconnect_attempts = 1;
                } else {
                    reconnect_attempts += 1;
                }
                auth_failures = 0;
                {
                    let mut live = inner.live.lock().await;
                    live.connected = false;
                    live.authenticated = false;
                    live.state = "disconnected".to_owned();
                    live.last_error = Some(reason);
                    live.reconnect_attempts = reconnect_attempts;
                    live.outbound_tx = None;
                }
                let delay_secs = (1u64 << (reconnect_attempts.saturating_sub(1)).min(5)).min(30);
                if wait_backoff_or_reload(&inner, gen_before, Duration::from_secs(delay_secs)).await
                {
                    reconnect_attempts = 0;
                }
            }
        }
    }

    let mut live = inner.live.lock().await;
    live.connected = false;
    live.authenticated = false;
    live.outbound_tx = None;
    if live.state != "disabled" {
        live.state = "stopped".to_owned();
    }
}

async fn wait_for_reload_or_shutdown(inner: &WeComInner, gen_before: u64) {
    loop {
        if inner.shutdown.load(Ordering::SeqCst)
            || inner.reload_gen.load(Ordering::SeqCst) != gen_before
        {
            return;
        }
        inner.reload_notify.notified().await;
    }
}

/// Returns `true` if woken by reload/shutdown before timeout expired.
async fn wait_backoff_or_reload(inner: &WeComInner, gen_before: u64, delay: Duration) -> bool {
    if inner.shutdown.load(Ordering::SeqCst)
        || inner.reload_gen.load(Ordering::SeqCst) != gen_before
    {
        return true;
    }
    tokio::select! {
        _ = tokio::time::sleep(delay) => false,
        _ = inner.reload_notify.notified() => true,
    }
}

async fn run_ws_session(
    inner: &Arc<WeComInner>,
    cfg: &WeComResolvedConfig,
    gen_before: u64,
) -> SessionExit {
    let connect_res = tokio::select! {
        res = tokio::time::timeout(
            Duration::from_secs(15),
            tokio_tungstenite::connect_async(&cfg.ws_url),
        ) => res,
        _ = inner.reload_notify.notified() => {
            return if inner.shutdown.load(Ordering::SeqCst) {
                SessionExit::Shutdown
            } else {
                SessionExit::ReloadRequested
            };
        }
    };

    let ws_stream = match connect_res {
        Ok(Ok((stream, _))) => stream,
        Ok(Err(err)) => {
            return SessionExit::Disconnected(format!("连接企微 WebSocket 失败: {err}"));
        }
        Err(_) => {
            return SessionExit::Disconnected("连接企微 WebSocket 超时".to_owned());
        }
    };

    {
        let mut live = inner.live.lock().await;
        live.connected = true;
        live.state = "authenticating".to_owned();
        live.last_error = None;
    }

    let (mut ws_sink, mut ws_source) = ws_stream.split();
    let sub_req_id = generate_req_id(CMD_SUBSCRIBE);
    let sub_frame = build_subscribe_frame(&sub_req_id, &cfg.bot_id, &cfg.secret);
    if let Err(err) = ws_sink
        .send(WsMessage::Text(sub_frame.to_string().into()))
        .await
    {
        return SessionExit::Disconnected(format!("发送订阅认证帧失败: {err}"));
    }

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<OutboundCmd>();
    let mut reply_queues: HashMap<String, VecDeque<QueuedReply>> = HashMap::new();
    let mut pending_acks: HashMap<String, PendingAck> = HashMap::new();
    let mut dedup_queue: VecDeque<String> = VecDeque::with_capacity(DEDUP_MSGID_CAP);
    let mut dedup_set: HashSet<String> = HashSet::with_capacity(DEDUP_MSGID_CAP);

    let mut heartbeat = tokio::time::interval(Duration::from_secs(HEARTBEAT_INTERVAL_SECS));
    heartbeat.tick().await;
    let mut ack_reaper = tokio::time::interval(Duration::from_secs(1));
    ack_reaper.tick().await;
    let mut missed_pongs: u32 = 0;

    let exit = loop {
        if inner.shutdown.load(Ordering::SeqCst) {
            break SessionExit::Shutdown;
        }
        if inner.reload_gen.load(Ordering::SeqCst) != gen_before {
            break SessionExit::ReloadRequested;
        }

        tokio::select! {
            _ = inner.reload_notify.notified() => {
                if inner.shutdown.load(Ordering::SeqCst) {
                    break SessionExit::Shutdown;
                }
                if inner.reload_gen.load(Ordering::SeqCst) != gen_before {
                    break SessionExit::ReloadRequested;
                }
            }
            _ = heartbeat.tick() => {
                let authed = inner.live.lock().await.authenticated;
                if !authed {
                    break SessionExit::Disconnected("订阅认证超时未收到回执".to_owned());
                }
                if missed_pongs >= MAX_MISSED_PONGS {
                    break SessionExit::Disconnected(format!("连续 {missed_pongs} 次心跳未收到响应，触发重连"));
                }
                missed_pongs += 1;
                let ping_frame = build_ping_frame(&generate_req_id(CMD_PING));
                if let Err(err) = ws_sink.send(WsMessage::Text(ping_frame.to_string().into())).await {
                    break SessionExit::Disconnected(format!("发送心跳失败: {err}"));
                }
            }
            _ = ack_reaper.tick() => {
                let now = Instant::now();
                let expired: Vec<String> = pending_acks
                    .iter()
                    .filter(|(_, p)| now >= p.deadline)
                    .map(|(k, _)| k.clone())
                    .collect();
                let mut flush_err: Option<String> = None;
                for req_id in expired {
                    if let Some(pending) = pending_acks.remove(&req_id) {
                        if let Some(tx) = pending.ack_tx {
                            let _ = tx.send(Err("等待企业微信回复回执超时".to_owned()));
                        }
                    }
                    if let Some(queue) = reply_queues.get_mut(&req_id) {
                        queue.pop_front();
                    }
                    if let Err(err) = flush_reply_queue(&req_id, &mut reply_queues, &mut pending_acks, &mut ws_sink).await {
                        flush_err = Some(err);
                        break;
                    }
                }
                if let Some(err) = flush_err {
                    break SessionExit::Disconnected(format!("发送排队回复帧失败: {err}"));
                }
            }
            Some(cmd) = out_rx.recv() => {
                match cmd {
                    OutboundCmd::Reply { req_id, frame, skip_if_busy, ack_tx } => {
                        let busy = pending_acks.contains_key(&req_id)
                            || reply_queues.get(&req_id).is_some_and(|q| !q.is_empty());
                        if skip_if_busy && busy {
                            if let Some(tx) = ack_tx {
                                let _ = tx.send(Ok(WsFrame::default()));
                            }
                            continue;
                        }
                        let q = reply_queues.entry(req_id.clone()).or_default();
                        if q.len() >= MAX_REPLY_QUEUE_SIZE {
                            if let Some(tx) = ack_tx {
                                let _ = tx.send(Err("回复发送队列已满".to_owned()));
                            }
                            continue;
                        }
                        q.push_back(QueuedReply { frame, ack_tx });
                        if q.len() == 1 {
                            if let Err(err) = flush_reply_queue(&req_id, &mut reply_queues, &mut pending_acks, &mut ws_sink).await {
                                break SessionExit::Disconnected(format!("发送回复帧失败: {err}"));
                            }
                        }
                    }
                }
            }
            ws_item = ws_source.next() => {
                match ws_item {
                    Some(Ok(WsMessage::Text(text))) => {
                        let cleaned = sanitize_json_frame(&text);
                        let frame: WsFrame = match serde_json::from_str(&cleaned) {
                            Ok(f) => f,
                            Err(err) => {
                                tracing::warn!(%err, "failed to parse wecom ws json frame");
                                continue;
                            }
                        };
                        let cmd = frame.cmd.as_deref().unwrap_or("");
                        let req_id = frame.headers.req_id.clone();

                        if cmd == CMD_MSG_CALLBACK {
                            if let Some(body) = frame.body.as_ref() {
                                if let Some(msg) = parse_incoming_message(body) {
                                    if dedup_set.contains(&msg.msgid) {
                                        continue;
                                    }
                                    if dedup_queue.len() >= DEDUP_MSGID_CAP {
                                        if let Some(old) = dedup_queue.pop_front() {
                                            dedup_set.remove(&old);
                                        }
                                    }
                                    dedup_queue.push_back(msg.msgid.clone());
                                    dedup_set.insert(msg.msgid.clone());

                                    {
                                        let mut live = inner.live.lock().await;
                                        live.messages_received += 1;
                                        live.last_message_at = Some(Utc::now().to_rfc3339());
                                    }

                                    let inner_c = inner.clone();
                                    let out_tx_c = out_tx.clone();
                                    let cfg_c = inner.resolve_config();
                                    tokio::spawn(async move {
                                        handle_incoming_message(inner_c, out_tx_c, req_id, msg, cfg_c).await;
                                    });
                                }
                            }
                            continue;
                        }

                        if cmd == CMD_EVENT_CALLBACK {
                            let event_type = frame
                                .body
                                .as_ref()
                                .and_then(|b| b.get("event"))
                                .and_then(|e| e.get("eventtype"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if event_type == "disconnected_event" {
                                break SessionExit::PeerDisconnected;
                            }
                            if event_type == "enter_chat" {
                                let live_cfg = inner.resolve_config();
                                if !live_cfg.welcome_text.trim().is_empty() {
                                    let welcome =
                                        build_welcome_reply_frame(&req_id, &live_cfg.welcome_text);
                                    send_fire_and_forget(&out_tx, req_id, welcome, false);
                                }
                            }
                            continue;
                        }

                        if req_id.starts_with(CMD_SUBSCRIBE) {
                            let code = frame.errcode.unwrap_or(-1);
                            if code != 0 {
                                let errmsg = frame.errmsg.unwrap_or_default();
                                break SessionExit::AuthFailed(format!(
                                    "企业微信认证失败 (errcode={code}): {errmsg}"
                                ));
                            }
                            missed_pongs = 0;
                            {
                                let mut live = inner.live.lock().await;
                                live.connected = true;
                                live.authenticated = true;
                                live.state = "connected".to_owned();
                                live.last_error = None;
                                live.last_connected_at = Some(Utc::now().to_rfc3339());
                                live.reconnect_attempts = 0;
                                live.outbound_tx = Some(out_tx.clone());
                            }
                            tracing::info!(bot_id = %cfg.bot_id, "wecom aibot websocket authenticated");
                            continue;
                        }

                        if req_id.starts_with(CMD_PING) {
                            if frame.errcode.unwrap_or(0) == 0 {
                                missed_pongs = 0;
                            }
                            continue;
                        }

                        if let Some(pending) = pending_acks.remove(&req_id) {
                            let code = frame.errcode.unwrap_or(0);
                            if let Some(tx) = pending.ack_tx {
                                if code == 0 {
                                    let _ = tx.send(Ok(frame.clone()));
                                } else {
                                    let errmsg = frame.errmsg.clone().unwrap_or_default();
                                    let _ = tx.send(Err(format!("企微返回错误 (errcode={code}): {errmsg}")));
                                }
                            }
                            if let Some(queue) = reply_queues.get_mut(&req_id) {
                                queue.pop_front();
                            }
                            if let Err(err) = flush_reply_queue(&req_id, &mut reply_queues, &mut pending_acks, &mut ws_sink).await {
                                break SessionExit::Disconnected(format!("发送队列下一帧失败: {err}"));
                            }
                        }
                    }
                    Some(Ok(WsMessage::Ping(payload))) => {
                        let _ = ws_sink.send(WsMessage::Pong(payload)).await;
                    }
                    Some(Ok(WsMessage::Pong(_))) => {
                        missed_pongs = 0;
                    }
                    Some(Ok(WsMessage::Close(frame_opt))) => {
                        let reason = frame_opt
                            .map(|f| format!("code={} {}", f.code, f.reason))
                            .unwrap_or_else(|| "服务端关闭连接".to_owned());
                        break SessionExit::Disconnected(reason);
                    }
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        break SessionExit::Disconnected(format!("WebSocket 读取异常: {err}"));
                    }
                    None => {
                        break SessionExit::Disconnected("WebSocket 连接已结束".to_owned());
                    }
                }
            }
        }
    };

    let _ = ws_sink.close().await;
    for (_, pending) in pending_acks.drain() {
        if let Some(tx) = pending.ack_tx {
            let _ = tx.send(Err("WebSocket 连接已关闭".to_owned()));
        }
    }
    for (_, mut queue) in reply_queues.drain() {
        while let Some(item) = queue.pop_front() {
            if let Some(tx) = item.ack_tx {
                let _ = tx.send(Err("WebSocket 连接已关闭".to_owned()));
            }
        }
    }
    exit
}

async fn flush_reply_queue<S>(
    req_id: &str,
    reply_queues: &mut HashMap<String, VecDeque<QueuedReply>>,
    pending_acks: &mut HashMap<String, PendingAck>,
    ws_sink: &mut S,
) -> Result<(), String>
where
    S: SinkExt<WsMessage> + Unpin,
    S::Error: std::fmt::Display,
{
    loop {
        let Some(queue) = reply_queues.get_mut(req_id) else {
            return Ok(());
        };
        let Some(front) = queue.front_mut() else {
            reply_queues.remove(req_id);
            return Ok(());
        };
        let payload = front.frame.to_string();
        if let Err(err) = ws_sink.send(WsMessage::Text(payload.into())).await {
            if let Some(item) = queue.pop_front() {
                if let Some(tx) = item.ack_tx {
                    let _ = tx.send(Err(format!("发送 WebSocket 帧失败: {err}")));
                }
            }
            return Err(err.to_string());
        }
        let ack_tx = front.ack_tx.take();
        pending_acks.insert(
            req_id.to_owned(),
            PendingAck {
                deadline: Instant::now() + Duration::from_secs(REPLY_ACK_TIMEOUT_SECS),
                ack_tx,
            },
        );
        return Ok(());
    }
}

fn build_wecom_session_id(chat_key: &str, suffix: Option<&str>) -> String {
    let cleaned: String = sanitize_session_segment(chat_key)
        .trim_matches(|c| c == '-' || c == '_')
        .to_owned();
    let base = if cleaned.is_empty() {
        "chat".to_owned()
    } else if cleaned.len() <= 36 {
        cleaned
    } else {
        let mut hasher = Sha256::new();
        hasher.update(chat_key.as_bytes());
        let hash = hasher.finalize();
        let hex: String = hash[..4].iter().map(|b| format!("{b:02x}")).collect();
        format!("{}-{hex}", &cleaned[..27])
    };
    match suffix.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => format!("wecom-{base}-{s}"),
        None => format!("wecom-{base}"),
    }
}

async fn ensure_wecom_session(
    runtime: &Runtime,
    agent_id: &str,
    session_id: &str,
    chat_key: &str,
) -> Result<(), String> {
    if session_id == MAIN_SESSION_ID {
        runtime
            .sessions()
            .load_or_create_main(agent_id)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    match runtime.sessions().get(agent_id, session_id).await {
        Ok(_) => Ok(()),
        Err(DomainError::SessionNotFound { .. }) => {
            let agent = runtime.agents().get(agent_id).map_err(|e| e.to_string())?;
            let mut session = HotSession::new_main_with_engine(&agent.id, agent.engine.clone());
            session.id = session_id.to_owned();
            session.goal = Some(format!("企业微信 · {chat_key}"));
            runtime
                .sessions()
                .create(&session)
                .await
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        Err(err) => Err(err.to_string()),
    }
}

fn resolve_target_binding(
    inner: &WeComInner,
    chat_key: &str,
    default_agent_id: &str,
) -> (String, String) {
    let default_session = build_wecom_session_id(chat_key, None);
    if let Ok(store) = WeComStore::from_path(&inner.db_path) {
        if let Ok(Some(binding)) = store.get(chat_key) {
            let agent = if inner.runtime.agents().get(&binding.agent_id).is_ok() {
                binding.agent_id
            } else {
                fallback_agent_id(&inner.runtime, default_agent_id)
            };
            let trimmed_sid = binding.session_id.trim();
            let session = if !trimmed_sid.is_empty() && validate_id(trimmed_sid).is_ok() {
                trimmed_sid.to_owned()
            } else {
                default_session
            };
            return (agent, session);
        }
    }
    (
        fallback_agent_id(&inner.runtime, default_agent_id),
        default_session,
    )
}

fn fallback_agent_id(runtime: &Runtime, preferred: &str) -> String {
    if !preferred.trim().is_empty() && runtime.agents().get(preferred.trim()).is_ok() {
        return preferred.trim().to_owned();
    }
    if runtime.agents().get(DEFAULT_AGENT_ID).is_ok() {
        return DEFAULT_AGENT_ID.to_owned();
    }
    runtime
        .agents()
        .list()
        .ok()
        .and_then(|list| list.into_iter().next().map(|a| a.id))
        .unwrap_or_else(|| DEFAULT_AGENT_ID.to_owned())
}

async fn reply_final_stream(
    out_tx: &mpsc::UnboundedSender<OutboundCmd>,
    req_id: &str,
    stream_id: &str,
    content: &str,
    inner: &WeComInner,
) {
    let frame = build_stream_reply_frame(req_id, stream_id, content, true);
    if send_and_wait_ack(out_tx, req_id.to_owned(), frame, false)
        .await
        .is_ok()
    {
        let mut live = inner.live.lock().await;
        live.messages_replied += 1;
    }
}

async fn handle_incoming_message(
    inner: Arc<WeComInner>,
    out_tx: mpsc::UnboundedSender<OutboundCmd>,
    req_id: String,
    msg: protocol::IncomingWeComMessage,
    cfg: WeComResolvedConfig,
) {
    let chat_key = msg.chat_key();
    let stream_id = generate_req_id("stream");
    let trimmed = msg.text.trim();

    if trimmed.starts_with('/') {
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
        let arg = parts.next().unwrap_or("").trim();

        match cmd.as_str() {
            "/help" | "/start" => {
                let (agent_id, session_id) =
                    resolve_target_binding(&inner, &chat_key, &cfg.default_agent_id);
                let help = format!(
                    "### Astmora 企业微信助手\n\n\
                     - **当前智能体**：`{agent_id}`\n\
                     - **当前会话**：`{session_id}`\n\
                     - **会话键**：`{chat_key}`\n\n\
                     **快捷命令**：\n\
                     - `/help` — 查看帮助与当前绑定\n\
                     - `/agents` — 列出可用智能体\n\
                     - `/agent <id>` — 切换当前会话绑定的智能体\n\
                     - `/new` — 开启新会话上下文\n\
                     - `/stop` — 中止当前正在生成的回复",
                );
                reply_final_stream(&out_tx, &req_id, &stream_id, &help, &inner).await;
                return;
            }
            "/agents" => {
                let (current_agent, _) =
                    resolve_target_binding(&inner, &chat_key, &cfg.default_agent_id);
                let reply = match inner.runtime.agents().list() {
                    Ok(mut list) => {
                        list.sort_by(|a, b| a.id.cmp(&b.id));
                        if list.is_empty() {
                            "当前没有可用智能体。".to_owned()
                        } else {
                            let lines: Vec<String> = list
                                .into_iter()
                                .map(|a| {
                                    let mark = if a.id == current_agent {
                                        "（当前）"
                                    } else {
                                        ""
                                    };
                                    format!("- `{}` — {}{}", a.id, a.name, mark)
                                })
                                .collect();
                            format!(
                                "### 可用智能体列表\n\n{}\n\n发送 `/agent <id>` 切换。",
                                lines.join("\n")
                            )
                        }
                    }
                    Err(err) => format!("读取智能体列表失败: {err}"),
                };
                reply_final_stream(&out_tx, &req_id, &stream_id, &reply, &inner).await;
                return;
            }
            "/agent" => {
                if arg.is_empty() {
                    let (current_agent, current_session) =
                        resolve_target_binding(&inner, &chat_key, &cfg.default_agent_id);
                    let reply = format!(
                        "当前会话绑定智能体为 `{current_agent}`（会话 `{current_session}`）。\n发送 `/agents` 查看全部可用智能体，发送 `/agent <id>` 切换。"
                    );
                    reply_final_stream(&out_tx, &req_id, &stream_id, &reply, &inner).await;
                    return;
                }
                if inner.runtime.agents().get(arg).is_err() {
                    let reply = format!("未找到智能体 `{arg}`，请发送 `/agents` 查看有效 ID。");
                    reply_final_stream(&out_tx, &req_id, &stream_id, &reply, &inner).await;
                    return;
                }
                let (_, existing_session) =
                    resolve_target_binding(&inner, &chat_key, &cfg.default_agent_id);
                let reply = match WeComStore::from_path(&inner.db_path).and_then(|store| {
                    store.upsert(WeComBinding {
                        chat_key: chat_key.clone(),
                        agent_id: arg.to_owned(),
                        session_id: existing_session.clone(),
                        user_alias: msg.userid.clone(),
                        ..Default::default()
                    })
                }) {
                    Ok(saved) => {
                        if let Err(err) = ensure_wecom_session(
                            &inner.runtime,
                            &saved.agent_id,
                            &saved.session_id,
                            &chat_key,
                        )
                        .await
                        {
                            format!("切换智能体已保存，但初始化会话失败: {err}")
                        } else {
                            format!(
                                "已将当前会话切换至智能体 `{}`（会话 `{}`）。",
                                saved.agent_id, saved.session_id
                            )
                        }
                    }
                    Err(err) => format!("保存绑定失败: {err}"),
                };
                reply_final_stream(&out_tx, &req_id, &stream_id, &reply, &inner).await;
                return;
            }
            "/new" => {
                let (current_agent, _) =
                    resolve_target_binding(&inner, &chat_key, &cfg.default_agent_id);
                let short = &uuid::Uuid::new_v4().simple().to_string()[..8];
                let new_session = build_wecom_session_id(&chat_key, Some(short));
                let reply = match WeComStore::from_path(&inner.db_path).and_then(|store| {
                    store.upsert(WeComBinding {
                        chat_key: chat_key.clone(),
                        agent_id: current_agent.clone(),
                        session_id: new_session.clone(),
                        user_alias: msg.userid.clone(),
                        ..Default::default()
                    })
                }) {
                    Ok(_) => {
                        if let Err(err) = ensure_wecom_session(
                            &inner.runtime,
                            &current_agent,
                            &new_session,
                            &chat_key,
                        )
                        .await
                        {
                            format!("保存新会话绑定成功，但初始化会话失败: {err}")
                        } else {
                            format!("已开启新会话：`{new_session}`（智能体 `{current_agent}`）。")
                        }
                    }
                    Err(err) => format!("开启新会话失败: {err}"),
                };
                reply_final_stream(&out_tx, &req_id, &stream_id, &reply, &inner).await;
                return;
            }
            "/stop" => {
                let (agent_id, session_id) =
                    resolve_target_binding(&inner, &chat_key, &cfg.default_agent_id);
                let stopped = inner.runtime.stop(&agent_id, &session_id);
                let reply = if stopped {
                    format!("已发送停止信号给 `{agent_id}`（会话 `{session_id}`）。")
                } else {
                    format!("当前会话 `{session_id}` 没有正在运行中的任务。")
                };
                reply_final_stream(&out_tx, &req_id, &stream_id, &reply, &inner).await;
                return;
            }
            _ => {}
        }
    }

    let prompt = msg.combined_prompt();
    if prompt.trim().is_empty() {
        reply_final_stream(
            &out_tx,
            &req_id,
            &stream_id,
            "请发送文本消息或命令（发送 /help 查看帮助）。",
            &inner,
        )
        .await;
        return;
    }

    let (agent_id, session_id) = resolve_target_binding(&inner, &chat_key, &cfg.default_agent_id);
    if let Err(err) = ensure_wecom_session(&inner.runtime, &agent_id, &session_id, &chat_key).await
    {
        reply_final_stream(
            &out_tx,
            &req_id,
            &stream_id,
            &format!("初始化会话失败: {err}"),
            &inner,
        )
        .await;
        return;
    }
    send_fire_and_forget(
        &out_tx,
        req_id.clone(),
        build_stream_reply_frame(&req_id, &stream_id, "正在思考...", false),
        false,
    );

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RuntimeEvent>();
    let turn_req = TurnRequest {
        agent_id,
        session_id,
        message: prompt,
        images: Vec::new(),
        model_override: None,
    };
    let turn_handle = tokio::spawn({
        let rt = inner.runtime.clone();
        async move { rt.run_turn(turn_req, Some(ev_tx)).await }
    });

    let mut acc_content = String::new();
    let mut last_sent = Instant::now();
    let mut final_sent = false;
    let mut search_count: u32 = 0;
    let mut tool_count: u32 = 0;

    while let Some(ev) = ev_rx.recv().await {
        match ev {
            RuntimeEvent::ContentDelta { delta, .. } => {
                acc_content.push_str(&delta);
                if last_sent.elapsed() >= Duration::from_millis(450)
                    && !acc_content.trim().is_empty()
                {
                    send_fire_and_forget(
                        &out_tx,
                        req_id.clone(),
                        build_stream_reply_frame(&req_id, &stream_id, &acc_content, false),
                        true,
                    );
                    last_sent = Instant::now();
                }
            }
            RuntimeEvent::ToolStart {
                name, arguments, ..
            } => {
                if crate::live_activity::is_search_tool(&name) {
                    search_count = search_count.saturating_add(1);
                } else {
                    tool_count = tool_count.saturating_add(1);
                }
                if acc_content.trim().is_empty()
                    && last_sent.elapsed() >= Duration::from_millis(500)
                {
                    let headline = crate::live_activity::format_live_tool_counts(
                        search_count,
                        tool_count,
                    )
                    .unwrap_or_else(|| "正在思考...".to_owned());
                    let preview = crate::live_activity::format_live_tool_preview(
                        &name, &arguments, 120,
                    );
                    let status_text = if preview.is_empty() {
                        headline
                    } else {
                        format!("{headline}\n\n> `{preview}`")
                    };
                    send_fire_and_forget(
                        &out_tx,
                        req_id.clone(),
                        build_stream_reply_frame(&req_id, &stream_id, &status_text, false),
                        true,
                    );
                    last_sent = Instant::now();
                }
            }
            RuntimeEvent::Done { content, .. } => {
                let final_text = if !content.trim().is_empty() {
                    content
                } else if !acc_content.trim().is_empty() {
                    acc_content.clone()
                } else {
                    "（已完成，无文本输出）".to_owned()
                };
                reply_final_stream(&out_tx, &req_id, &stream_id, &final_text, &inner).await;
                final_sent = true;
                break;
            }
            RuntimeEvent::Error { message, .. } => {
                let err_text = if acc_content.trim().is_empty() {
                    format!("处理失败: {message}")
                } else {
                    format!("{acc_content}\n\n---\n处理出错: {message}")
                };
                reply_final_stream(&out_tx, &req_id, &stream_id, &err_text, &inner).await;
                final_sent = true;
                break;
            }
            _ => {}
        }
    }

    if !final_sent {
        let fallback_text = match turn_handle.await {
            Ok(Ok(outcome)) => {
                if !outcome.content.trim().is_empty() {
                    outcome.content
                } else if !acc_content.trim().is_empty() {
                    acc_content
                } else {
                    "（已完成，无文本输出）".to_owned()
                }
            }
            Ok(Err(err)) => format!("处理失败: {err}"),
            Err(err) => format!("任务异常中断: {err}"),
        };
        reply_final_stream(&out_tx, &req_id, &stream_id, &fallback_text, &inner).await;
    } else {
        let _ = turn_handle.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wecom_session_id_respects_validate_id_and_hash_uniqueness() {
        let long_a = format!("group:{}", "a".repeat(80));
        let long_b = format!("group:{}b", "a".repeat(79));
        let sid_a = build_wecom_session_id(&long_a, Some("1234abcd"));
        let sid_b = build_wecom_session_id(&long_b, Some("1234abcd"));
        assert!(sid_a.len() <= 64, "sid_a too long: {sid_a}");
        assert!(sid_b.len() <= 64, "sid_b too long: {sid_b}");
        assert!(validate_id(&sid_a).is_ok());
        assert!(validate_id(&sid_b).is_ok());
        assert_ne!(sid_a, sid_b);

        let short_sid = build_wecom_session_id("user:13480994043", None);
        assert_eq!(short_sid, "wecom-user-13480994043");
        assert!(validate_id(&short_sid).is_ok());
    }
}
