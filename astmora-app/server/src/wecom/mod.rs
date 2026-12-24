//! WeCom (企业微信) AI Bot WebSocket long-connection subsystem.
//!
//! Full-featured multi-bot long-connection manager (`wss://openws.work.weixin.qq.com`):
//! - Multiple independent WeCom AI Bots (primary `default` + arbitrary named secondary bots)
//!   each with its own Vault-encrypted Secret, independent WebSocket supervisor & isolated bindings.
//! - Inbound file & image reception with automatic `AES-256-CBC` decryption into the bound agent's
//!   workspace `inbox/` (plus inline multimodal `ImageAttachment` for screenshots/photos).
//! - Outbound chunked media upload (`aibot_upload_media_init` → `chunk` → `finish`) and
//!   `aibot_send_msg` file/image delivery — both via explicit HTTP API and automatic post-turn
//!   deliverable push (e.g. exported `.xlsx` / `.pdf` / `.csv` files).

pub mod media;
pub mod protocol;
pub mod store;

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant, SystemTime},
};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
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
    llm::ImageAttachment,
    runtime::{Runtime, RuntimeEvent, TurnRequest},
};

use media::{
    discover_turn_deliverable_files, download_and_save_media, infer_wecom_media_type, md5_hex,
    sanitize_filename, MAX_OUTBOUND_MEDIA_BYTES, WECOM_UPLOAD_CHUNK_BYTES,
};
use protocol::{
    build_ping_frame, build_send_markdown_frame, build_send_media_frame, build_stream_reply_frame,
    build_subscribe_frame, build_upload_media_chunk_frame, build_upload_media_finish_frame,
    build_upload_media_init_frame, build_welcome_reply_frame, generate_req_id,
    parse_incoming_message, sanitize_json_frame, WsFrame, CMD_EVENT_CALLBACK, CMD_MSG_CALLBACK,
    CMD_PING, CMD_SEND_MSG, CMD_SUBSCRIBE, CMD_UPLOAD_MEDIA_CHUNK, CMD_UPLOAD_MEDIA_FINISH,
    CMD_UPLOAD_MEDIA_INIT, DEFAULT_WECOM_WS_URL,
};
pub use store::{WeComBinding, WeComBotRecord, WeComStore, WeComStoreError, DEFAULT_BOT_KEY};

pub const CREDENTIAL_ID_WECOM: &str = "wecom-aibot";
pub const CONFIG_KEY_WECOM_ENABLED: &str = "ASTMORA_PLUGIN_WECOM_AIBOT_ENABLED";
pub const DEFAULT_WELCOME_TEXT: &str =
    "你好！我是 Astmora 智能助手。直接发消息或文件即可与智能体对话，发送 /help 查看快捷命令。";

const DEFAULT_AGENT_ID: &str = "intelligence-hub";
const HEARTBEAT_INTERVAL_SECS: u64 = 30;
const MAX_MISSED_PONGS: u32 = 2;
const MAX_AUTH_FAILURE_ATTEMPTS: u32 = 5;
const REPLY_ACK_TIMEOUT_SECS: u64 = 6;
const UPLOAD_ACK_TIMEOUT_SECS: u64 = 20;
const MAX_REPLY_QUEUE_SIZE: usize = 500;
const DEDUP_MSGID_CAP: usize = 512;

/// Status snapshot of one WeCom AI Bot instance (also returned by legacy `/api/wecom/status`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WeComStatus {
    #[serde(default = "default_bot_key_string")]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub is_default: bool,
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
    #[serde(default)]
    pub files_received: u64,
    #[serde(default)]
    pub files_sent: u64,
    pub bindings_count: usize,
    pub reconnect_attempts: u32,
}

fn default_bot_key_string() -> String {
    DEFAULT_BOT_KEY.to_owned()
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdateWeComConfigParams {
    #[serde(default)]
    pub name: Option<String>,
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

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CreateWeComBotParams {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub bot_id: String,
    #[serde(default)]
    pub secret: String,
    #[serde(default)]
    pub ws_url: Option<String>,
    #[serde(default)]
    pub default_agent_id: Option<String>,
    #[serde(default)]
    pub welcome_text: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WeComFileSendResult {
    pub bot_key: String,
    pub chatid: String,
    pub filename: String,
    pub media_type: String,
    pub media_id: String,
    pub size_bytes: usize,
    pub chunks: usize,
    pub req_id: String,
}

#[derive(Clone, Debug)]
struct WeComResolvedConfig {
    id: String,
    name: String,
    is_default: bool,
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
        timeout_secs: u64,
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
    files_received: u64,
    files_sent: u64,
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
            files_received: 0,
            files_sent: 0,
            reconnect_attempts: 0,
            outbound_tx: None,
        }
    }
}

struct SharedDeps {
    runtime: Runtime,
    config: ConfigStore,
    credentials: CredentialStore,
    db_path: PathBuf,
    http: reqwest::Client,
}

struct WeComBotRunner {
    bot_key: String,
    shared: Arc<SharedDeps>,
    live: Mutex<LiveState>,
    reload_notify: Notify,
    reload_gen: AtomicU64,
    shutdown: AtomicBool,
    supervisor: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

struct WeComBridgeInner {
    shared: Arc<SharedDeps>,
    runners: Mutex<HashMap<String, Arc<WeComBotRunner>>>,
}

#[derive(Clone)]
pub struct WeComBridge {
    inner: Arc<WeComBridgeInner>,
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

fn credential_id_for_bot(bot_key: &str) -> String {
    if bot_key == DEFAULT_BOT_KEY {
        CREDENTIAL_ID_WECOM.to_owned()
    } else {
        format!("{CREDENTIAL_ID_WECOM}-{bot_key}")
    }
}

fn generate_bot_slug(raw_id: Option<&str>, name: &str) -> Result<String, String> {
    if let Some(raw) = raw_id.map(str::trim).filter(|s| !s.is_empty()) {
        let slug = raw.to_ascii_lowercase();
        if slug == DEFAULT_BOT_KEY {
            return Err("`default` 为内置主机器人保留 ID，请使用其他标识".to_owned());
        }
        if slug.len() > 40
            || !slug
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        {
            return Err("机器人 ID 仅支持小写字母、数字、`-` 与 `_`，且不超过 40 字符".to_owned());
        }
        return Ok(slug);
    }
    let ascii: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .map(|c| c.to_ascii_lowercase())
        .take(20)
        .collect();
    let short = &uuid::Uuid::new_v4().simple().to_string()[..6];
    let candidate = if ascii.is_empty() || ascii == DEFAULT_BOT_KEY {
        format!("bot-{short}")
    } else {
        format!("{ascii}-{short}")
    };
    Ok(candidate)
}

impl WeComBridge {
    pub fn new(runtime: Runtime, config: ConfigStore, credentials: CredentialStore) -> Self {
        let db_path = runtime.agents().paths().data_dir().join("wecom.db");
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let shared = Arc::new(SharedDeps {
            runtime,
            config,
            credentials,
            db_path,
            http,
        });
        let default_runner = Arc::new(WeComBotRunner::new(DEFAULT_BOT_KEY.to_owned(), shared.clone()));
        let mut runners = HashMap::new();
        runners.insert(DEFAULT_BOT_KEY.to_owned(), default_runner);
        Self {
            inner: Arc::new(WeComBridgeInner {
                shared,
                runners: Mutex::new(runners),
            }),
        }
    }

    pub fn open_store(&self) -> Result<WeComStore, WeComStoreError> {
        WeComStore::from_path(&self.inner.shared.db_path)
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.shared.is_default_enabled()
    }

    pub fn list_agent_options(&self) -> Vec<(String, String)> {
        let Ok(mut agents) = self.inner.shared.runtime.agents().list() else {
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

    async fn get_or_create_runner(&self, bot_key: &str) -> Arc<WeComBotRunner> {
        let mut guard = self.inner.runners.lock().await;
        if let Some(existing) = guard.get(bot_key) {
            return existing.clone();
        }
        let runner = Arc::new(WeComBotRunner::new(
            bot_key.to_owned(),
            self.inner.shared.clone(),
        ));
        guard.insert(bot_key.to_owned(), runner.clone());
        runner
    }

    async fn ensure_secondary_runners_loaded(&self) {
        let Ok(store) = self.open_store() else {
            return;
        };
        let Ok(records) = store.list_bots() else {
            return;
        };
        let mut guard = self.inner.runners.lock().await;
        for rec in records {
            guard.entry(rec.id.clone()).or_insert_with(|| {
                Arc::new(WeComBotRunner::new(rec.id, self.inner.shared.clone()))
            });
        }
    }

    pub async fn status(&self) -> WeComStatus {
        let runner = self.get_or_create_runner(DEFAULT_BOT_KEY).await;
        runner.status().await
    }

    pub async fn list_bot_statuses(&self) -> Vec<WeComStatus> {
        self.ensure_secondary_runners_loaded().await;
        let mut out = Vec::new();
        out.push(self.status().await);
        if let Ok(store) = self.open_store() {
            if let Ok(records) = store.list_bots() {
                for rec in records {
                    if rec.id == DEFAULT_BOT_KEY {
                        continue;
                    }
                    let runner = self.get_or_create_runner(&rec.id).await;
                    out.push(runner.status().await);
                }
            }
        }
        out
    }

    pub async fn bot_status(&self, bot_key: &str) -> Result<WeComStatus, String> {
        let key = bot_key.trim();
        if key.is_empty() || key == DEFAULT_BOT_KEY {
            return Ok(self.status().await);
        }
        let store = self.open_store().map_err(|e| e.to_string())?;
        if store.get_bot(key).map_err(|e| e.to_string())?.is_none() {
            return Err(format!("未找到企业微信机器人 `{key}`"));
        }
        let runner = self.get_or_create_runner(key).await;
        Ok(runner.status().await)
    }

    pub async fn start_if_configured(&self) {
        self.ensure_secondary_runners_loaded().await;
        let runners: Vec<Arc<WeComBotRunner>> = {
            let guard = self.inner.runners.lock().await;
            guard.values().cloned().collect()
        };
        for runner in runners {
            runner.start_if_configured().await;
        }
    }

    pub async fn trigger_reload(&self) {
        let runner = self.get_or_create_runner(DEFAULT_BOT_KEY).await;
        runner.trigger_reload().await;
    }

    pub async fn reconnect(&self) -> Result<WeComStatus, String> {
        self.reconnect_bot(DEFAULT_BOT_KEY).await
    }

    pub async fn reconnect_bot(&self, bot_key: &str) -> Result<WeComStatus, String> {
        let key = if bot_key.trim().is_empty() {
            DEFAULT_BOT_KEY
        } else {
            bot_key.trim()
        };
        if key != DEFAULT_BOT_KEY {
            let store = self.open_store().map_err(|e| e.to_string())?;
            if store.get_bot(key).map_err(|e| e.to_string())?.is_none() {
                return Err(format!("未找到企业微信机器人 `{key}`"));
            }
        }
        let runner = self.get_or_create_runner(key).await;
        runner.reconnect().await
    }

    pub async fn save_config(
        &self,
        params: UpdateWeComConfigParams,
    ) -> Result<WeComStatus, String> {
        self.update_bot(DEFAULT_BOT_KEY, params).await
    }

    pub async fn create_bot(&self, params: CreateWeComBotParams) -> Result<WeComStatus, String> {
        let name = params.name.trim().to_owned();
        if name.is_empty() {
            return Err("请填写机器人显示名称（例如：选品报价助手）".to_owned());
        }
        let bot_id = params.bot_id.trim().to_owned();
        let secret = params.secret.trim().to_owned();
        let enabled = params.enabled.unwrap_or(true);
        if bot_id.is_empty() {
            return Err("请填写企业微信机器人的 Bot ID".to_owned());
        }
        if enabled && secret.is_empty() {
            return Err("启用机器人前请填写有效的 Bot Secret".to_owned());
        }
        let ws_url = validate_ws_url(params.ws_url.as_deref().unwrap_or(DEFAULT_WECOM_WS_URL))?;
        let default_agent_id = match params.default_agent_id.as_deref().map(str::trim) {
            Some(cand) if !cand.is_empty() => {
                if self.inner.shared.runtime.agents().get(cand).is_err() {
                    return Err(format!("默认路由智能体 `{cand}` 不存在"));
                }
                cand.to_owned()
            }
            _ => DEFAULT_AGENT_ID.to_owned(),
        };
        let welcome_text = params
            .welcome_text
            .as_deref()
            .map(str::trim)
            .map(str::to_owned)
            .unwrap_or_else(|| DEFAULT_WELCOME_TEXT.to_owned());

        let slug = generate_bot_slug(params.id.as_deref(), &name)?;
        let store = self.open_store().map_err(|e| e.to_string())?;
        if store.get_bot(&slug).map_err(|e| e.to_string())?.is_some() {
            return Err(format!("机器人 ID `{slug}` 已存在"));
        }
        // Prevent duplicate Bot ID colliding with another active WeCom bot
        let default_cfg = self.inner.shared.resolve_bot_config(DEFAULT_BOT_KEY);
        if !default_cfg.bot_id.is_empty() && default_cfg.bot_id == bot_id {
            return Err(format!(
                "Bot ID `{bot_id}` 已被主机器人占用（企业微信同一 Bot ID 仅允许 1 条活跃长连接）"
            ));
        }
        if let Ok(existing_bots) = store.list_bots() {
            if let Some(dup) = existing_bots.iter().find(|b| b.bot_id == bot_id) {
                return Err(format!(
                    "Bot ID `{bot_id}` 已被机器人 `{}`（{}）占用",
                    dup.name, dup.id
                ));
            }
        }

        let cred_id = credential_id_for_bot(&slug);
        self.save_bot_credential(&cred_id, &name, &bot_id, Some(&secret), &ws_url, &default_agent_id, &welcome_text)?;

        store
            .upsert_bot(WeComBotRecord {
                id: slug.clone(),
                name,
                enabled,
                bot_id,
                ws_url,
                default_agent_id,
                welcome_text,
                credential_id: cred_id,
                ..Default::default()
            })
            .map_err(|e| format!("保存企业微信机器人配置失败: {e}"))?;

        let runner = self.get_or_create_runner(&slug).await;
        if enabled {
            {
                let mut live = runner.live.lock().await;
                live.last_error = None;
                live.state = "connecting".to_owned();
            }
            runner.trigger_reload().await;
            runner.wait_initial_handshake().await;
        }
        Ok(runner.status().await)
    }

    pub async fn update_bot(
        &self,
        bot_key: &str,
        params: UpdateWeComConfigParams,
    ) -> Result<WeComStatus, String> {
        let key = if bot_key.trim().is_empty() {
            DEFAULT_BOT_KEY
        } else {
            bot_key.trim()
        };
        let existing = if key == DEFAULT_BOT_KEY {
            self.inner.shared.resolve_bot_config(DEFAULT_BOT_KEY)
        } else {
            let store = self.open_store().map_err(|e| e.to_string())?;
            if store.get_bot(key).map_err(|e| e.to_string())?.is_none() {
                return Err(format!("未找到企业微信机器人 `{key}`"));
            }
            self.inner.shared.resolve_bot_config(key)
        };

        let next_name = match params.name {
            Some(ref raw) if !raw.trim().is_empty() => raw.trim().to_owned(),
            _ => existing.name.clone(),
        };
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
                if self.inner.shared.runtime.agents().get(&candidate).is_err() {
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

        if target_enabled && (next_bot_id.is_empty() || !has_secret) {
            return Err("启用企业微信智能机器人前请填写有效的 Bot ID 和 Secret".to_owned());
        }

        let connection_changed = target_enabled != existing.enabled
            || next_bot_id != existing.bot_id
            || next_ws_url != existing.ws_url
            || next_secret_opt.is_some();
        let updating_fields = !next_bot_id.is_empty()
            || next_secret_opt.is_some()
            || params.ws_url.is_some()
            || params.default_agent_id.is_some()
            || params.welcome_text.is_some()
            || params.name.is_some();

        let cred_id = credential_id_for_bot(key);
        if updating_fields {
            if next_bot_id.is_empty() {
                return Err("请填写企业微信智能机器人的 Bot ID".to_owned());
            }
            self.save_bot_credential(
                &cred_id,
                &next_name,
                &next_bot_id,
                next_secret_opt.as_deref(),
                &next_ws_url,
                &next_agent_id,
                &next_welcome,
            )?;
        }

        if key == DEFAULT_BOT_KEY {
            if let Some(enabled) = params.enabled {
                self.inner
                    .shared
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
        } else {
            let store = self.open_store().map_err(|e| e.to_string())?;
            store
                .upsert_bot(WeComBotRecord {
                    id: key.to_owned(),
                    name: next_name,
                    enabled: target_enabled,
                    bot_id: next_bot_id,
                    ws_url: next_ws_url,
                    default_agent_id: next_agent_id.clone(),
                    welcome_text: next_welcome,
                    credential_id: cred_id,
                    ..Default::default()
                })
                .map_err(|e| format!("更新企业微信机器人失败: {e}"))?;
        }

        if next_agent_id != existing.default_agent_id {
            if let Ok(store) = self.open_store() {
                if let Ok(bindings) = store.list_for_bot(key) {
                    for mut b in bindings {
                        if b.agent_id == existing.default_agent_id {
                            b.agent_id = next_agent_id.clone();
                            let _ = store.upsert_for_bot(key, b);
                        }
                    }
                }
            }
        }

        let runner = self.get_or_create_runner(key).await;
        let already_authed = runner.live.lock().await.authenticated;
        if connection_changed || (target_enabled && !already_authed) {
            {
                let mut live = runner.live.lock().await;
                live.last_error = None;
                if target_enabled {
                    live.state = "connecting".to_owned();
                } else {
                    live.state = "disabled".to_owned();
                    live.connected = false;
                    live.authenticated = false;
                }
            }
            runner.trigger_reload().await;
        }
        Ok(runner.status().await)
    }

    pub async fn delete_bot(&self, bot_key: &str) -> Result<(), String> {
        let key = bot_key.trim();
        if key.is_empty() || key == DEFAULT_BOT_KEY {
            return Err("默认主机器人不可删除，可通过开关停用".to_owned());
        }
        let store = self.open_store().map_err(|e| e.to_string())?;
        if store.get_bot(key).map_err(|e| e.to_string())?.is_none() {
            return Err(format!("未找到企业微信机器人 `{key}`"));
        }
        let runner_opt = {
            let mut guard = self.inner.runners.lock().await;
            guard.remove(key)
        };
        if let Some(runner) = runner_opt {
            runner.shutdown().await;
        }
        let cred_id = credential_id_for_bot(key);
        let _ = self.inner.shared.credentials.delete(&cred_id);
        let _ = store.remove_bot(key);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn save_bot_credential(
        &self,
        cred_id: &str,
        name: &str,
        bot_id: &str,
        secret: Option<&str>,
        ws_url: &str,
        default_agent_id: &str,
        welcome_text: &str,
    ) -> Result<(), String> {
        let mut public_fields = BTreeMap::new();
        public_fields.insert("bot_id".to_owned(), bot_id.to_owned());
        public_fields.insert("ws_url".to_owned(), ws_url.to_owned());
        public_fields.insert("default_agent_id".to_owned(), default_agent_id.to_owned());
        public_fields.insert("welcome_text".to_owned(), welcome_text.to_owned());
        public_fields.insert("bot_name".to_owned(), name.to_owned());

        let mut secrets = BTreeMap::new();
        if let Some(sec) = secret.map(str::trim).filter(|s| !s.is_empty()) {
            secrets.insert("secret".to_owned(), sec.to_owned());
        }

        let req = UpsertCredentialRequest {
            id: cred_id.to_owned(),
            name: Some(format!("企业微信智能机器人 · {name}")),
            kind: Some(CredentialKind::Custom),
            system: Some("wecom".to_owned()),
            base_url: Some(ws_url.to_owned()),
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
            .shared
            .credentials
            .upsert(req)
            .map_err(|e| format!("保存企业微信凭证失败: {e}"))?;
        Ok(())
    }

    pub async fn send_markdown(&self, chatid: &str, content: &str) -> Result<WsFrame, String> {
        self.send_markdown_for_bot(DEFAULT_BOT_KEY, chatid, content)
            .await
    }

    pub async fn send_markdown_for_bot(
        &self,
        bot_key: &str,
        chatid: &str,
        content: &str,
    ) -> Result<WsFrame, String> {
        let key = if bot_key.trim().is_empty() {
            DEFAULT_BOT_KEY
        } else {
            bot_key.trim()
        };
        let chatid = chatid.trim();
        let content = content.trim();
        if chatid.is_empty() {
            return Err("chatid 不能为空".to_owned());
        }
        if content.is_empty() {
            return Err("发送内容不能为空".to_owned());
        }
        let runner = self.get_or_create_runner(key).await;
        let tx = {
            let live = runner.live.lock().await;
            if !live.authenticated {
                return Err(format!("企业微信机器人 `{key}` 尚未完成认证，无法主动推送消息"));
            }
            live.outbound_tx.clone()
        }
        .ok_or_else(|| format!("企业微信机器人 `{key}` 未连接"))?;

        let req_id = generate_req_id(CMD_SEND_MSG);
        let frame = build_send_markdown_frame(&req_id, chatid, content);
        let ack = send_and_wait_ack(&tx, req_id, frame, false, REPLY_ACK_TIMEOUT_SECS).await?;
        runner.live.lock().await.messages_replied += 1;
        Ok(ack)
    }

    pub async fn send_file(
        &self,
        chatid: &str,
        file_path: &Path,
        media_type: Option<&str>,
    ) -> Result<WeComFileSendResult, String> {
        self.send_file_for_bot(DEFAULT_BOT_KEY, chatid, file_path, media_type)
            .await
    }

    pub async fn send_file_for_bot(
        &self,
        bot_key: &str,
        chatid: &str,
        file_path: &Path,
        media_type: Option<&str>,
    ) -> Result<WeComFileSendResult, String> {
        let key = if bot_key.trim().is_empty() {
            DEFAULT_BOT_KEY
        } else {
            bot_key.trim()
        };
        let chatid = chatid.trim();
        if chatid.is_empty() {
            return Err("chatid 不能为空".to_owned());
        }
        let runner = self.get_or_create_runner(key).await;
        let tx = {
            let live = runner.live.lock().await;
            if !live.authenticated {
                return Err(format!("企业微信机器人 `{key}` 尚未完成认证，无法发送文件"));
            }
            live.outbound_tx.clone()
        }
        .ok_or_else(|| format!("企业微信机器人 `{key}` 未连接"))?;

        upload_and_send_file_via_tx(&tx, &runner, chatid, file_path, media_type).await
    }

    pub async fn shutdown(&self) {
        let runners: Vec<Arc<WeComBotRunner>> = {
            let guard = self.inner.runners.lock().await;
            guard.values().cloned().collect()
        };
        for runner in runners {
            runner.shutdown().await;
        }
    }
}

impl SharedDeps {
    fn is_default_enabled(&self) -> bool {
        self.config
            .get_enabled_value(CONFIG_KEY_WECOM_ENABLED)
            .and_then(|v| parse_bool_flag(&v))
            .unwrap_or(false)
    }

    fn resolve_bot_config(&self, bot_key: &str) -> WeComResolvedConfig {
        if bot_key == DEFAULT_BOT_KEY {
            let enabled = self.is_default_enabled();
            let resolved = self.credentials.resolve_unscoped(CREDENTIAL_ID_WECOM).ok();
            match resolved {
                Some(cred) if cred.view.enabled && !cred.view.is_expired => {
                    let bot_id = cred.field("bot_id").map(str::trim).unwrap_or("").to_owned();
                    let secret = cred.field("secret").map(str::trim).unwrap_or("").to_owned();
                    let name = cred
                        .field("bot_name")
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("默认企微机器人")
                        .to_owned();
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
                        id: DEFAULT_BOT_KEY.to_owned(),
                        name,
                        is_default: true,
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
                    id: DEFAULT_BOT_KEY.to_owned(),
                    name: "默认企微机器人".to_owned(),
                    is_default: true,
                    enabled,
                    credential_saved: false,
                    bot_id: String::new(),
                    secret: String::new(),
                    ws_url: DEFAULT_WECOM_WS_URL.to_owned(),
                    default_agent_id: DEFAULT_AGENT_ID.to_owned(),
                    welcome_text: DEFAULT_WELCOME_TEXT.to_owned(),
                },
            }
        } else {
            let store_rec = WeComStore::from_path(&self.db_path)
                .ok()
                .and_then(|s| s.get_bot(bot_key).ok())
                .flatten();
            let Some(rec) = store_rec else {
                return WeComResolvedConfig {
                    id: bot_key.to_owned(),
                    name: bot_key.to_owned(),
                    is_default: false,
                    enabled: false,
                    credential_saved: false,
                    bot_id: String::new(),
                    secret: String::new(),
                    ws_url: DEFAULT_WECOM_WS_URL.to_owned(),
                    default_agent_id: DEFAULT_AGENT_ID.to_owned(),
                    welcome_text: DEFAULT_WELCOME_TEXT.to_owned(),
                };
            };
            let secret = self
                .credentials
                .resolve_unscoped(&rec.credential_id)
                .ok()
                .filter(|c| c.view.enabled && !c.view.is_expired)
                .and_then(|c| c.field("secret").map(|s| s.trim().to_owned()))
                .unwrap_or_default();
            let credential_saved = !rec.bot_id.is_empty() && !secret.is_empty();
            WeComResolvedConfig {
                id: rec.id,
                name: rec.name,
                is_default: false,
                enabled: rec.enabled,
                credential_saved,
                bot_id: rec.bot_id,
                secret,
                ws_url: validate_ws_url(&rec.ws_url)
                    .unwrap_or_else(|_| DEFAULT_WECOM_WS_URL.to_owned()),
                default_agent_id: if rec.default_agent_id.trim().is_empty() {
                    DEFAULT_AGENT_ID.to_owned()
                } else {
                    rec.default_agent_id
                },
                welcome_text: rec.welcome_text,
            }
        }
    }

    /// Resolve the actual workspace root directory for `agent_id` (falling back to global workspace).
    fn resolve_agent_workspace(&self, agent_id: &str) -> PathBuf {
        let base = self.runtime.workspace_root().to_path_buf();
        if let Ok(agent) = self.runtime.agents().get(agent_id) {
            if let Some(ws) = agent.workspace.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let p = Path::new(ws);
                let resolved = if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    base.join(p)
                };
                if resolved.exists() {
                    return resolved;
                }
            }
        }
        base
    }
}

impl WeComBotRunner {
    fn new(bot_key: String, shared: Arc<SharedDeps>) -> Self {
        Self {
            bot_key,
            shared,
            live: Mutex::new(LiveState::default()),
            reload_notify: Notify::new(),
            reload_gen: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
            supervisor: Mutex::new(None),
        }
    }

    async fn status(&self) -> WeComStatus {
        let cfg = self.shared.resolve_bot_config(&self.bot_key);
        let bindings_count = WeComStore::from_path(&self.shared.db_path)
            .and_then(|s| s.list_for_bot(&self.bot_key))
            .map(|items| items.len())
            .unwrap_or(0);
        let live = self.live.lock().await;
        let configured = cfg.is_configured();
        let state = if !cfg.enabled {
            "disabled".to_owned()
        } else if !configured {
            "unconfigured".to_owned()
        } else if live.state == "disabled" {
            "idle".to_owned()
        } else {
            live.state.clone()
        };
        WeComStatus {
            id: cfg.id,
            name: cfg.name,
            is_default: cfg.is_default,
            enabled: cfg.enabled,
            configured,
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
            files_received: live.files_received,
            files_sent: live.files_sent,
            bindings_count,
            reconnect_attempts: live.reconnect_attempts,
        }
    }

    async fn start_if_configured(self: &Arc<Self>) {
        let cfg = self.shared.resolve_bot_config(&self.bot_key);
        if cfg.enabled && cfg.is_configured() {
            self.ensure_supervisor_started().await;
        }
    }

    async fn trigger_reload(self: &Arc<Self>) {
        let cfg = self.shared.resolve_bot_config(&self.bot_key);
        self.reload_gen.fetch_add(1, Ordering::SeqCst);
        self.reload_notify.notify_waiters();
        if cfg.enabled && cfg.is_configured() {
            self.ensure_supervisor_started().await;
        }
    }

    async fn wait_initial_handshake(&self) {
        for _ in 0..20 {
            let st = self.status().await;
            if st.authenticated
                || matches!(
                    st.state.as_str(),
                    "auth_failed" | "disconnected" | "disconnected_by_peer"
                )
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn reconnect(self: &Arc<Self>) -> Result<WeComStatus, String> {
        let cfg = self.shared.resolve_bot_config(&self.bot_key);
        if !cfg.enabled {
            return Err(format!("企业微信机器人 `{}` 当前已停用，请先开启开关", self.bot_key));
        }
        if !cfg.is_configured() {
            return Err("请先配置企业微信机器人的 Bot ID 和 Secret".to_owned());
        }
        self.trigger_reload().await;
        tokio::time::sleep(Duration::from_millis(120)).await;
        Ok(self.status().await)
    }

    async fn ensure_supervisor_started(self: &Arc<Self>) {
        let mut guard = self.supervisor.lock().await;
        let alive = guard.as_ref().is_some_and(|h| !h.is_finished());
        if !alive {
            let runner = self.clone();
            *guard = Some(tokio::spawn(run_supervisor_loop(runner)));
        }
    }

    async fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.reload_gen.fetch_add(1, Ordering::SeqCst);
        self.reload_notify.notify_waiters();
        let handle = {
            let mut guard = self.supervisor.lock().await;
            guard.take()
        };
        if let Some(mut h) = handle {
            tokio::select! {
                _ = &mut h => {},
                _ = tokio::time::sleep(Duration::from_millis(800)) => {
                    h.abort();
                }
            }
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
    timeout_secs: u64,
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
    timeout_secs: u64,
) -> Result<WsFrame, String> {
    let (ack_tx, ack_rx) = oneshot::channel();
    tx.send(OutboundCmd::Reply {
        req_id,
        frame,
        skip_if_busy,
        timeout_secs,
        ack_tx: Some(ack_tx),
    })
    .map_err(|_| "企业微信长连接发送通道已关闭".to_owned())?;
    match tokio::time::timeout(Duration::from_secs(timeout_secs + 2), ack_rx).await {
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
        timeout_secs: REPLY_ACK_TIMEOUT_SECS,
        ack_tx: None,
    });
}

/// Upload a local file over the WeCom WebSocket chunked-media protocol and push it to `chatid`.
async fn upload_and_send_file_via_tx(
    tx: &mpsc::UnboundedSender<OutboundCmd>,
    runner: &WeComBotRunner,
    chatid: &str,
    file_path: &Path,
    explicit_media_type: Option<&str>,
) -> Result<WeComFileSendResult, String> {
    if !file_path.is_file() {
        return Err(format!("待发送文件不存在: {}", file_path.display()));
    }
    let bytes = tokio::fs::read(file_path)
        .await
        .map_err(|e| format!("读取待发送文件失败: {e}"))?;
    if bytes.is_empty() {
        return Err("待发送文件为空，无法上传".to_owned());
    }
    if bytes.len() > MAX_OUTBOUND_MEDIA_BYTES {
        return Err(format!(
            "文件体积 ({:.1} MB) 超过企业微信 20 MB 限制",
            bytes.len() as f64 / (1024.0 * 1024.0)
        ));
    }

    let raw_name = file_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment.bin");
    let filename = sanitize_filename(raw_name);
    let filename = if filename.is_empty() {
        "attachment.bin".to_owned()
    } else {
        filename
    };
    let media_type = infer_wecom_media_type(file_path, explicit_media_type);
    let total_size = bytes.len();
    let total_chunks = total_size.div_ceil(WECOM_UPLOAD_CHUNK_BYTES).max(1);
    let digest = md5_hex(&bytes);

    // 1. Init chunked upload
    let init_req_id = generate_req_id(CMD_UPLOAD_MEDIA_INIT);
    let init_frame = build_upload_media_init_frame(
        &init_req_id,
        &media_type,
        &filename,
        total_size,
        total_chunks,
        &digest,
    );
    let init_ack = send_and_wait_ack(tx, init_req_id, init_frame, false, UPLOAD_ACK_TIMEOUT_SECS)
        .await
        .map_err(|e| format!("初始化企微媒体上传失败: {e}"))?;
    let upload_id = init_ack
        .body
        .as_ref()
        .and_then(|b| b.get("upload_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("企微未返回有效 upload_id: {:?}", init_ack.body))?
        .to_owned();

    // 2. Upload chunks strictly sequentially (per WeCom SDK requirement)
    for (idx, slice) in bytes.chunks(WECOM_UPLOAD_CHUNK_BYTES).enumerate() {
        let chunk_req_id = generate_req_id(CMD_UPLOAD_MEDIA_CHUNK);
        let b64 = BASE64.encode(slice);
        let chunk_frame = build_upload_media_chunk_frame(&chunk_req_id, &upload_id, idx, &b64);
        send_and_wait_ack(tx, chunk_req_id, chunk_frame, false, UPLOAD_ACK_TIMEOUT_SECS)
            .await
            .map_err(|e| format!("上传企微媒体分片 {idx}/{total_chunks} 失败: {e}"))?;
    }

    // 3. Finalize upload to obtain media_id
    let fin_req_id = generate_req_id(CMD_UPLOAD_MEDIA_FINISH);
    let fin_frame = build_upload_media_finish_frame(&fin_req_id, &upload_id);
    let fin_ack = send_and_wait_ack(tx, fin_req_id, fin_frame, false, UPLOAD_ACK_TIMEOUT_SECS)
        .await
        .map_err(|e| format!("完成企微媒体上传失败: {e}"))?;
    let media_id = fin_ack
        .body
        .as_ref()
        .and_then(|b| b.get("media_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("企微未返回有效 media_id: {:?}", fin_ack.body))?
        .to_owned();

    // 4. Push media message to target chatid
    let send_req_id = generate_req_id(CMD_SEND_MSG);
    let send_frame = build_send_media_frame(&send_req_id, chatid, &media_type, &media_id);
    send_and_wait_ack(tx, send_req_id.clone(), send_frame, false, UPLOAD_ACK_TIMEOUT_SECS)
        .await
        .map_err(|e| format!("推送企微媒体消息失败: {e}"))?;

    {
        let mut live = runner.live.lock().await;
        live.files_sent += 1;
        live.messages_replied += 1;
    }

    Ok(WeComFileSendResult {
        bot_key: runner.bot_key.clone(),
        chatid: chatid.to_owned(),
        filename,
        media_type,
        media_id,
        size_bytes: total_size,
        chunks: total_chunks,
        req_id: send_req_id,
    })
}

async fn run_supervisor_loop(runner: Arc<WeComBotRunner>) {
    let mut auth_failures: u32 = 0;
    let mut reconnect_attempts: u32 = 0;

    loop {
        if runner.shutdown.load(Ordering::SeqCst) {
            break;
        }
        let gen_before = runner.reload_gen.load(Ordering::SeqCst);
        let cfg = runner.shared.resolve_bot_config(&runner.bot_key);

        if !cfg.enabled {
            let mut live = runner.live.lock().await;
            live.connected = false;
            live.authenticated = false;
            live.state = "disabled".to_owned();
            live.last_error = None;
            live.reconnect_attempts = 0;
            live.outbound_tx = None;
            drop(live);
            auth_failures = 0;
            reconnect_attempts = 0;
            wait_for_reload_or_shutdown(&runner, gen_before).await;
            continue;
        }

        if !cfg.is_configured() {
            let mut live = runner.live.lock().await;
            live.connected = false;
            live.authenticated = false;
            live.state = "unconfigured".to_owned();
            live.last_error = Some("缺少企业微信 Bot ID 或 Secret".to_owned());
            live.outbound_tx = None;
            drop(live);
            wait_for_reload_or_shutdown(&runner, gen_before).await;
            continue;
        }

        {
            let mut live = runner.live.lock().await;
            live.state = "connecting".to_owned();
            live.connected = false;
            live.authenticated = false;
            live.outbound_tx = None;
        }

        match run_ws_session(&runner, &cfg, gen_before).await {
            SessionExit::Shutdown => break,
            SessionExit::ReloadRequested => {
                auth_failures = 0;
                reconnect_attempts = 0;
                continue;
            }
            SessionExit::PeerDisconnected => {
                let mut live = runner.live.lock().await;
                live.connected = false;
                live.authenticated = false;
                live.state = "disconnected_by_peer".to_owned();
                live.last_error = Some(
                    "检测到同 Bot ID 在别处建立了新连接，当前连接已被踢下线（已停止自动重连）"
                        .to_owned(),
                );
                live.outbound_tx = None;
                drop(live);
                wait_for_reload_or_shutdown(&runner, gen_before).await;
                auth_failures = 0;
                reconnect_attempts = 0;
            }
            SessionExit::AuthFailed(reason) => {
                auth_failures += 1;
                {
                    let mut live = runner.live.lock().await;
                    live.connected = false;
                    live.authenticated = false;
                    live.state = "auth_failed".to_owned();
                    live.last_error = Some(reason.clone());
                    live.reconnect_attempts = auth_failures;
                    live.outbound_tx = None;
                }
                if auth_failures >= MAX_AUTH_FAILURE_ATTEMPTS {
                    tracing::error!(
                        bot_key = %runner.bot_key,
                        attempts = auth_failures,
                        %reason,
                        "wecom aibot auth failed repeatedly; pausing auto-reconnect until config update"
                    );
                    wait_for_reload_or_shutdown(&runner, gen_before).await;
                    auth_failures = 0;
                    reconnect_attempts = 0;
                    continue;
                }
                let delay_secs = (1u64 << (auth_failures - 1)).min(30);
                if wait_backoff_or_reload(&runner, gen_before, Duration::from_secs(delay_secs))
                    .await
                {
                    auth_failures = 0;
                    reconnect_attempts = 0;
                }
            }
            SessionExit::Disconnected(reason) => {
                let was_authed = runner.live.lock().await.authenticated;
                if was_authed {
                    reconnect_attempts = 1;
                } else {
                    reconnect_attempts += 1;
                }
                auth_failures = 0;
                {
                    let mut live = runner.live.lock().await;
                    live.connected = false;
                    live.authenticated = false;
                    live.state = "disconnected".to_owned();
                    live.last_error = Some(reason);
                    live.reconnect_attempts = reconnect_attempts;
                    live.outbound_tx = None;
                }
                let delay_secs = (1u64 << (reconnect_attempts.saturating_sub(1)).min(5)).min(30);
                if wait_backoff_or_reload(&runner, gen_before, Duration::from_secs(delay_secs))
                    .await
                {
                    reconnect_attempts = 0;
                }
            }
        }
    }

    let mut live = runner.live.lock().await;
    live.connected = false;
    live.authenticated = false;
    live.outbound_tx = None;
    if live.state != "disabled" {
        live.state = "stopped".to_owned();
    }
}

async fn wait_for_reload_or_shutdown(runner: &WeComBotRunner, gen_before: u64) {
    loop {
        if runner.shutdown.load(Ordering::SeqCst)
            || runner.reload_gen.load(Ordering::SeqCst) != gen_before
        {
            return;
        }
        runner.reload_notify.notified().await;
    }
}

async fn wait_backoff_or_reload(runner: &WeComBotRunner, gen_before: u64, delay: Duration) -> bool {
    if runner.shutdown.load(Ordering::SeqCst)
        || runner.reload_gen.load(Ordering::SeqCst) != gen_before
    {
        return true;
    }
    tokio::select! {
        _ = tokio::time::sleep(delay) => false,
        _ = runner.reload_notify.notified() => true,
    }
}

async fn run_ws_session(
    runner: &Arc<WeComBotRunner>,
    cfg: &WeComResolvedConfig,
    gen_before: u64,
) -> SessionExit {
    let connect_res = tokio::select! {
        res = tokio::time::timeout(
            Duration::from_secs(15),
            tokio_tungstenite::connect_async(&cfg.ws_url),
        ) => res,
        _ = runner.reload_notify.notified() => {
            return if runner.shutdown.load(Ordering::SeqCst) {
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
        let mut live = runner.live.lock().await;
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
        if runner.shutdown.load(Ordering::SeqCst) {
            break SessionExit::Shutdown;
        }
        if runner.reload_gen.load(Ordering::SeqCst) != gen_before {
            break SessionExit::ReloadRequested;
        }

        tokio::select! {
            _ = runner.reload_notify.notified() => {
                if runner.shutdown.load(Ordering::SeqCst) {
                    break SessionExit::Shutdown;
                }
                if runner.reload_gen.load(Ordering::SeqCst) != gen_before {
                    break SessionExit::ReloadRequested;
                }
            }
            _ = heartbeat.tick() => {
                let authed = runner.live.lock().await.authenticated;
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
                    OutboundCmd::Reply { req_id, frame, skip_if_busy, timeout_secs, ack_tx } => {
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
                        q.push_back(QueuedReply { frame, timeout_secs, ack_tx });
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
                                        let mut live = runner.live.lock().await;
                                        live.messages_received += 1;
                                        live.last_message_at = Some(Utc::now().to_rfc3339());
                                    }

                                    let runner_c = runner.clone();
                                    let out_tx_c = out_tx.clone();
                                    let cfg_c = runner.shared.resolve_bot_config(&runner.bot_key);
                                    tokio::spawn(async move {
                                        handle_incoming_message(runner_c, out_tx_c, req_id, msg, cfg_c).await;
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
                                let live_cfg = runner.shared.resolve_bot_config(&runner.bot_key);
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
                                let mut live = runner.live.lock().await;
                                live.connected = true;
                                live.authenticated = true;
                                live.state = "connected".to_owned();
                                live.last_error = None;
                                live.last_connected_at = Some(Utc::now().to_rfc3339());
                                live.reconnect_attempts = 0;
                                live.outbound_tx = Some(out_tx.clone());
                            }
                            tracing::info!(bot_key = %runner.bot_key, bot_id = %cfg.bot_id, "wecom aibot websocket authenticated");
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
        let timeout = front.timeout_secs.max(REPLY_ACK_TIMEOUT_SECS);
        pending_acks.insert(
            req_id.to_owned(),
            PendingAck {
                deadline: Instant::now() + Duration::from_secs(timeout),
                ack_tx,
            },
        );
        return Ok(());
    }
}

fn build_wecom_session_id(bot_key: &str, chat_key: &str, suffix: Option<&str>) -> String {
    let scoped_key = if bot_key == DEFAULT_BOT_KEY {
        chat_key.to_owned()
    } else {
        format!("{bot_key}-{chat_key}")
    };
    let cleaned: String = sanitize_session_segment(&scoped_key)
        .trim_matches(|c| c == '-' || c == '_')
        .to_owned();
    let base = if cleaned.is_empty() {
        "chat".to_owned()
    } else if cleaned.len() <= 36 {
        cleaned
    } else {
        let mut hasher = Sha256::new();
        hasher.update(scoped_key.as_bytes());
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
    bot_label: &str,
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
            session.goal = Some(format!("企业微信({bot_label}) · {chat_key}"));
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
    runner: &WeComBotRunner,
    chat_key: &str,
    default_agent_id: &str,
) -> (String, String) {
    let default_session = build_wecom_session_id(&runner.bot_key, chat_key, None);
    if let Ok(store) = WeComStore::from_path(&runner.shared.db_path) {
        if let Ok(Some(binding)) = store.get_for_bot(&runner.bot_key, chat_key) {
            let agent = if runner.shared.runtime.agents().get(&binding.agent_id).is_ok() {
                binding.agent_id
            } else {
                fallback_agent_id(&runner.shared.runtime, default_agent_id)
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
        fallback_agent_id(&runner.shared.runtime, default_agent_id),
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
    runner: &WeComBotRunner,
) {
    let frame = build_stream_reply_frame(req_id, stream_id, content, true);
    if send_and_wait_ack(
        out_tx,
        req_id.to_owned(),
        frame,
        false,
        REPLY_ACK_TIMEOUT_SECS,
    )
    .await
    .is_ok()
    {
        let mut live = runner.live.lock().await;
        live.messages_replied += 1;
    }
}

async fn handle_incoming_message(
    runner: Arc<WeComBotRunner>,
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
                    resolve_target_binding(&runner, &chat_key, &cfg.default_agent_id);
                let help = format!(
                    "### Astmora 企业微信助手（{}）\n\n\
                     - **当前机器人**：`{}`\n\
                     - **当前智能体**：`{agent_id}`\n\
                     - **当前会话**：`{session_id}`\n\
                     - **会话键**：`{chat_key}`\n\
                     - **文件收发**：支持直接发 Excel/PDF/图片（自动 AES 解密落盘），智能体导出的报表/报价单自动回传到聊天窗口\n\n\
                     **快捷命令**：\n\
                     - `/help` — 查看帮助与当前绑定\n\
                     - `/agents` — 列出可用智能体\n\
                     - `/agent <id>` — 切换当前会话绑定的智能体\n\
                     - `/new` — 开启新会话上下文\n\
                     - `/stop` — 中止当前正在生成的回复",
                    cfg.name, runner.bot_key
                );
                reply_final_stream(&out_tx, &req_id, &stream_id, &help, &runner).await;
                return;
            }
            "/agents" => {
                let (current_agent, _) =
                    resolve_target_binding(&runner, &chat_key, &cfg.default_agent_id);
                let reply = match runner.shared.runtime.agents().list() {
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
                reply_final_stream(&out_tx, &req_id, &stream_id, &reply, &runner).await;
                return;
            }
            "/agent" => {
                if arg.is_empty() {
                    let (current_agent, current_session) =
                        resolve_target_binding(&runner, &chat_key, &cfg.default_agent_id);
                    let reply = format!(
                        "当前会话绑定智能体为 `{current_agent}`（会话 `{current_session}`）。\n发送 `/agents` 查看全部可用智能体，发送 `/agent <id>` 切换。"
                    );
                    reply_final_stream(&out_tx, &req_id, &stream_id, &reply, &runner).await;
                    return;
                }
                if runner.shared.runtime.agents().get(arg).is_err() {
                    let reply = format!("未找到智能体 `{arg}`，请发送 `/agents` 查看有效 ID。");
                    reply_final_stream(&out_tx, &req_id, &stream_id, &reply, &runner).await;
                    return;
                }
                let (_, existing_session) =
                    resolve_target_binding(&runner, &chat_key, &cfg.default_agent_id);
                let reply = match WeComStore::from_path(&runner.shared.db_path).and_then(|store| {
                    store.upsert_for_bot(
                        &runner.bot_key,
                        WeComBinding {
                            bot_key: runner.bot_key.clone(),
                            chat_key: chat_key.clone(),
                            agent_id: arg.to_owned(),
                            session_id: existing_session.clone(),
                            user_alias: msg.userid.clone(),
                            ..Default::default()
                        },
                    )
                }) {
                    Ok(saved) => {
                        if let Err(err) = ensure_wecom_session(
                            &runner.shared.runtime,
                            &saved.agent_id,
                            &saved.session_id,
                            &cfg.name,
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
                reply_final_stream(&out_tx, &req_id, &stream_id, &reply, &runner).await;
                return;
            }
            "/new" => {
                let (current_agent, _) =
                    resolve_target_binding(&runner, &chat_key, &cfg.default_agent_id);
                let short = &uuid::Uuid::new_v4().simple().to_string()[..8];
                let new_session = build_wecom_session_id(&runner.bot_key, &chat_key, Some(short));
                let reply = match WeComStore::from_path(&runner.shared.db_path).and_then(|store| {
                    store.upsert_for_bot(
                        &runner.bot_key,
                        WeComBinding {
                            bot_key: runner.bot_key.clone(),
                            chat_key: chat_key.clone(),
                            agent_id: current_agent.clone(),
                            session_id: new_session.clone(),
                            user_alias: msg.userid.clone(),
                            ..Default::default()
                        },
                    )
                }) {
                    Ok(_) => {
                        if let Err(err) = ensure_wecom_session(
                            &runner.shared.runtime,
                            &current_agent,
                            &new_session,
                            &cfg.name,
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
                reply_final_stream(&out_tx, &req_id, &stream_id, &reply, &runner).await;
                return;
            }
            "/stop" => {
                let (agent_id, session_id) =
                    resolve_target_binding(&runner, &chat_key, &cfg.default_agent_id);
                let stopped = runner.shared.runtime.stop(&agent_id, &session_id);
                let reply = if stopped {
                    format!("已发送停止信号给 `{agent_id}`（会话 `{session_id}`）。")
                } else {
                    format!("当前会话 `{session_id}` 没有正在运行中的任务。")
                };
                reply_final_stream(&out_tx, &req_id, &stream_id, &reply, &runner).await;
                return;
            }
            _ => {}
        }
    }

    let (agent_id, session_id) =
        resolve_target_binding(&runner, &chat_key, &cfg.default_agent_id);
    let agent_workspace = runner.shared.resolve_agent_workspace(&agent_id);
    let inbox_dir = agent_workspace.join("inbox");

    // Download & AES-decrypt any inbound WeCom files/images into the bound agent's inbox/
    let mut prompt = msg.combined_prompt();
    let mut images: Vec<ImageAttachment> = Vec::new();
    let mut media_notes: Vec<String> = Vec::new();

    if !msg.media.is_empty() {
        send_fire_and_forget(
            &out_tx,
            req_id.clone(),
            build_stream_reply_frame(
                &req_id,
                &stream_id,
                &format!("正在接收并解密 {} 个企微附件...", msg.media.len()),
                false,
            ),
            false,
        );
        for (idx, item) in msg.media.iter().enumerate() {
            match download_and_save_media(
                &runner.shared.http,
                &item.kind,
                &item.url,
                item.aeskey.as_deref(),
                item.filename.as_deref(),
                &agent_workspace,
                &inbox_dir,
            )
            .await
            {
                Ok(saved) => {
                    runner.live.lock().await.files_received += 1;
                    let src_tag = if item.from_quote { "引用" } else { "发送" };
                    media_notes.push(format!(
                        "- 附件 {}（{}{}, {} · {:.1} KB）：工作区相对路径 `{}`（绝对路径 `{}`）",
                        idx + 1,
                        src_tag,
                        saved.kind,
                        saved.filename,
                        saved.size_bytes as f64 / 1024.0,
                        saved.relative_path,
                        saved.saved_path.display()
                    ));
                    if let Some(img) = saved.inline_image {
                        images.push(img);
                    }
                }
                Err(err) => {
                    tracing::warn!(bot_key = %runner.bot_key, %err, "failed to download/decrypt wecom media");
                    media_notes.push(format!(
                        "- 附件 {}（{}）接收失败：{}",
                        idx + 1,
                        item.kind,
                        err
                    ));
                }
            }
        }
    }

    if !media_notes.is_empty() {
        let block = format!("[企业微信已接收并解密附件]\n{}", media_notes.join("\n"));
        if prompt.trim().is_empty() {
            prompt = format!(
                "{block}\n\n用户通过企业微信发送了上述附件，请直接识别、处理或按工作流要求入库并汇报结果。"
            );
        } else {
            prompt = format!("{prompt}\n\n{block}");
        }
    }

    if prompt.trim().is_empty() {
        reply_final_stream(
            &out_tx,
            &req_id,
            &stream_id,
            "请发送文本、图片、文件或命令（发送 /help 查看帮助）。",
            &runner,
        )
        .await;
        return;
    }

    if let Err(err) = ensure_wecom_session(
        &runner.shared.runtime,
        &agent_id,
        &session_id,
        &cfg.name,
        &chat_key,
    )
    .await
    {
        reply_final_stream(
            &out_tx,
            &req_id,
            &stream_id,
            &format!("初始化会话失败: {err}"),
            &runner,
        )
        .await;
        return;
    }

    if msg.media.is_empty() {
        send_fire_and_forget(
            &out_tx,
            req_id.clone(),
            build_stream_reply_frame(&req_id, &stream_id, "正在思考...", false),
            false,
        );
    }

    let turn_started = SystemTime::now();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RuntimeEvent>();
    let turn_req = TurnRequest {
        agent_id,
        session_id,
        message: prompt,
        images,
        model_override: None,
    };
    let turn_handle = tokio::spawn({
        let rt = runner.shared.runtime.clone();
        async move { rt.run_turn(turn_req, Some(ev_tx)).await }
    });

    let mut acc_content = String::new();
    let mut last_sent = Instant::now();
    let mut final_sent = false;
    let mut final_reply_text = String::new();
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
                    let preview =
                        crate::live_activity::format_live_tool_preview(&name, &arguments, 120);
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
                reply_final_stream(&out_tx, &req_id, &stream_id, &final_text, &runner).await;
                final_reply_text = final_text;
                final_sent = true;
                break;
            }
            RuntimeEvent::Error { message, .. } => {
                let err_text = if acc_content.trim().is_empty() {
                    format!("处理失败: {message}")
                } else {
                    format!("{acc_content}\n\n---\n处理出错: {message}")
                };
                reply_final_stream(&out_tx, &req_id, &stream_id, &err_text, &runner).await;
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
        reply_final_stream(&out_tx, &req_id, &stream_id, &fallback_text, &runner).await;
        final_reply_text = fallback_text;
    } else {
        let _ = turn_handle.await;
    }

    // Automatically upload & push any deliverable files created/referenced during this turn
    let deliverables =
        discover_turn_deliverable_files(&final_reply_text, &agent_workspace, turn_started, 5);
    if !deliverables.is_empty() {
        let target_chatid = msg.reply_target_chatid();
        for path in deliverables {
            if let Err(err) =
                upload_and_send_file_via_tx(&out_tx, &runner, target_chatid, &path, None).await
            {
                tracing::warn!(
                    bot_key = %runner.bot_key,
                    chatid = %target_chatid,
                    path = %path.display(),
                    %err,
                    "failed to auto-push deliverable file to wecom"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wecom_session_id_respects_validate_id_and_hash_uniqueness() {
        let long_a = format!("group:{}", "a".repeat(80));
        let long_b = format!("group:{}b", "a".repeat(79));
        let sid_a = build_wecom_session_id(DEFAULT_BOT_KEY, &long_a, Some("1234abcd"));
        let sid_b = build_wecom_session_id(DEFAULT_BOT_KEY, &long_b, Some("1234abcd"));
        assert!(sid_a.len() <= 64, "sid_a too long: {sid_a}");
        assert!(sid_b.len() <= 64, "sid_b too long: {sid_b}");
        assert!(validate_id(&sid_a).is_ok());
        assert!(validate_id(&sid_b).is_ok());
        assert_ne!(sid_a, sid_b);

        let short_sid = build_wecom_session_id(DEFAULT_BOT_KEY, "user:13480994043", None);
        assert_eq!(short_sid, "wecom-user-13480994043");
        assert!(validate_id(&short_sid).is_ok());

        // Secondary bot gets distinct isolated session ID for the same WeCom user
        let sec_sid = build_wecom_session_id("selector", "user:13480994043", None);
        assert_ne!(short_sid, sec_sid);
        assert!(validate_id(&sec_sid).is_ok());
    }

    #[tokio::test]
    async fn multi_bot_and_chunked_file_upload_e2e_over_mock_ws() {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_url = format!("ws://{addr}");

        let received_file = Arc::new(Mutex::new((String::new(), Vec::<u8>::new(), String::new())));
        let received_file_srv = received_file.clone();

        // Mock WeCom AI Bot WebSocket server supporting subscribe + chunked media upload + send_msg
        let srv = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let (mut sink, mut src) = ws.split();
            let mut buf = Vec::<u8>::new();
            let mut expected_md5 = String::new();
            let mut expected_name = String::new();

            while let Some(Ok(WsMessage::Text(txt))) = src.next().await {
                let frame: WsFrame = serde_json::from_str(&txt).unwrap();
                let cmd = frame.cmd.as_deref().unwrap_or("");
                let req_id = frame.headers.req_id.clone();
                let resp = match cmd {
                    CMD_SUBSCRIBE => serde_json::json!({
                        "headers": { "req_id": req_id },
                        "errcode": 0,
                        "errmsg": "ok"
                    }),
                    CMD_UPLOAD_MEDIA_INIT => {
                        let b = frame.body.unwrap();
                        expected_md5 = b["md5"].as_str().unwrap().to_owned();
                        expected_name = b["filename"].as_str().unwrap().to_owned();
                        serde_json::json!({
                            "headers": { "req_id": req_id },
                            "errcode": 0,
                            "errmsg": "ok",
                            "body": { "upload_id": "up_mock_1" }
                        })
                    }
                    CMD_UPLOAD_MEDIA_CHUNK => {
                        let b = frame.body.unwrap();
                        assert_eq!(b["upload_id"].as_str(), Some("up_mock_1"));
                        let raw = BASE64.decode(b["base64_data"].as_str().unwrap()).unwrap();
                        buf.extend_from_slice(&raw);
                        serde_json::json!({
                            "headers": { "req_id": req_id },
                            "errcode": 0,
                            "errmsg": "ok"
                        })
                    }
                    CMD_UPLOAD_MEDIA_FINISH => {
                        assert_eq!(md5_hex(&buf), expected_md5);
                        serde_json::json!({
                            "headers": { "req_id": req_id },
                            "errcode": 0,
                            "errmsg": "ok",
                            "body": { "media_id": "MEDIA_MOCK_OK" }
                        })
                    }
                    CMD_SEND_MSG => {
                        let b = frame.body.unwrap();
                        assert_eq!(b["msgtype"].as_str(), Some("file"));
                        assert_eq!(b["file"]["media_id"].as_str(), Some("MEDIA_MOCK_OK"));
                        let mut lock = received_file_srv.lock().await;
                        *lock = (expected_name.clone(), buf.clone(), b["chatid"].as_str().unwrap().to_owned());
                        serde_json::json!({
                            "headers": { "req_id": req_id },
                            "errcode": 0,
                            "errmsg": "ok"
                        })
                    }
                    _ => serde_json::json!({
                        "headers": { "req_id": req_id },
                        "errcode": 0,
                        "errmsg": "ok"
                    }),
                };
                let _ = sink.send(WsMessage::Text(resp.to_string().into())).await;
            }
        });

        use async_trait::async_trait;
        use tokio::sync::watch;
        use crate::{
            capability::CapabilityRegistry,
            domain::{
                open_shared_in_memory, AgentStore, ArchiveStore, DataPaths, HubTaskStore,
                SessionStore,
            },
            llm::{
                AcpRuntime, CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError,
                LlmStreamEvent,
            },
            memory::MemoryStore,
            runtime::CompactPolicy,
        };

        struct DummyLlm;
        #[async_trait]
        impl LlmClient for DummyLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                if let Some(tx) = events {
                    let _ = tx.send(LlmStreamEvent::ContentDelta("ok".to_owned()));
                }
                Ok(CompletionResponse {
                    id: "mock".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "ok".to_owned(),
                    ..Default::default()
                })
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let shared_db = open_shared_in_memory().unwrap();
        let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
        let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
        let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
        let caps = CapabilityRegistry::discover(tmp.path());
        let runtime = Runtime::with_custom_client(
            Arc::new(DummyLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            tmp.path(),
        );
        let config = ConfigStore::in_memory().unwrap();
        let bridge = WeComBridge::new(runtime.clone(), config, runtime.credentials().clone());

        let created = bridge
            .create_bot(CreateWeComBotParams {
                id: Some("selector-test".to_owned()),
                name: "选品测试机器人".to_owned(),
                enabled: Some(true),
                bot_id: "aib_test_123".to_owned(),
                secret: "sec_test_456".to_owned(),
                ws_url: Some(ws_url),
                default_agent_id: Some("intelligence-hub".to_owned()),
                welcome_text: Some("欢迎".to_owned()),
            })
            .await
            .expect("create_bot");
        assert!(created.authenticated, "expected mock bot to authenticate: {created:?}");

        // Create a >512KB multi-chunk xlsx file to test multi-chunk serial upload!
        let sample_path = tmp.path().join("10万报价单.xlsx");
        let mut payload = b"PK\x03\x04xl/workbook.xml".to_vec();
        payload.extend(std::iter::repeat_n(0x5Au8, WECOM_UPLOAD_CHUNK_BYTES + 12345));
        std::fs::write(&sample_path, &payload).unwrap();

        let send_res = bridge
            .send_file_for_bot("selector-test", "wrGroupTest", &sample_path, None)
            .await
            .expect("send_file_for_bot");
        assert_eq!(send_res.media_id, "MEDIA_MOCK_OK");
        assert_eq!(send_res.chunks, 2);
        assert_eq!(send_res.media_type, "file");

        let (got_name, got_bytes, got_chat) = received_file.lock().await.clone();
        assert_eq!(got_name, "10万报价单.xlsx");
        assert_eq!(got_chat, "wrGroupTest");
        assert_eq!(got_bytes, payload);

        let st = bridge.bot_status("selector-test").await.unwrap();
        assert_eq!(st.files_sent, 1);
        assert_eq!(bridge.list_bot_statuses().await.len(), 2);

        bridge.delete_bot("selector-test").await.expect("delete_bot");
        assert_eq!(bridge.list_bot_statuses().await.len(), 1);
        bridge.shutdown().await;
        srv.abort();
    }
}
